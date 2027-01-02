//! Remote backup targets as a rustic backend: S3, WebDAV and SFTP over
//! OpenDAL, FTPS over Printdex's own client ([`super::ftps`]).
//!
//! `rustic_backend`'s own OpenDAL backend compiles two dozen storage
//! services; this one is built with only the three Printdex offers. The
//! file layout is restic's (`config`, `keys/`, `snapshots/`, `index/`,
//! `data/<2 hex>/<id>`), adapted from rustic_backend 0.8
//! (`src/opendal.rs`, MIT OR Apache-2.0).

use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use opendal::blocking::Operator;
use opendal::layers::{RetryLayer, ThrottleLayer};
use opendal::options::{ListOptions, ReadOptions};
use rustic_core::{
    ALL_FILE_TYPES, BytesList, ErrorKind, FileType, Id, ReadBackend, RusticError, RusticResult,
    WriteBackend,
};
use tokio::runtime::Runtime;

use super::ftps::Ftps;
use super::transfer::Transfer;

/// Retries per request before an error counts.
const RETRIES: usize = 5;
/// How long removing a cancelled upload may take.
const CLEAN_UP: std::time::Duration = std::time::Duration::from_secs(5);

/// The runtime OpenDAL's blocking API runs its futures on. Backups run on
/// blocking threads, never on the engine's async workers.
fn runtime() -> std::io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(rt) = RUNTIME.get() {
        return Ok(rt);
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("printdex-backup-io")
        .enable_all()
        .build()?;
    // Two threads may race to build it: the loser shuts its spare down
    // without waiting on its idle workers.
    if let Err(spare) = RUNTIME.set(rt) {
        spare.shutdown_background();
    }
    RUNTIME
        .get()
        .ok_or_else(|| std::io::Error::other("backup runtime not set"))
}

/// An upload limit in bytes per second (with a one-second burst).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Throttle(pub u32);

#[derive(Clone, Debug)]
pub struct RemoteBackend {
    inner: Inner,
    location: String,
    /// Follows uploads and stops them when the operation is cancelled.
    transfer: Arc<Transfer>,
}

#[derive(Clone, Debug)]
enum Inner {
    /// The same operator, blocking and async.
    Dal(Box<Operator>, opendal::Operator),
    Ftps(Arc<Ftps>),
}

fn backend_err(
    what: &'static str,
    err: impl std::error::Error + Send + Sync + 'static,
) -> Box<RusticError> {
    RusticError::with_source(ErrorKind::Backend, what, err)
}

/// An async OpenDAL operator for `builder` with retries and an optional
/// upload limit. Backup wraps it in a blocking operator; sync uses it as is.
pub(crate) fn layered_operator(
    builder: impl opendal::Builder,
    throttle: Option<Throttle>,
) -> Result<opendal::Operator, opendal::Error> {
    // Registers the reqwest HTTP transport (once per process).
    opendal::install_default();
    let mut op = opendal::Operator::new(builder)?
        .layer(RetryLayer::new().with_max_times(RETRIES).with_jitter());
    if let Some(Throttle(bps)) = throttle {
        op = op.layer(ThrottleLayer::new(bps.max(1024), bps.max(1024)));
    }
    Ok(op)
}

impl RemoteBackend {
    /// Wraps a layered operator (see [`layered_operator`]).
    pub fn from_operator(op: opendal::Operator, location: String) -> RusticResult<Self> {
        let rt = runtime().map_err(|e| {
            RusticError::with_source(
                ErrorKind::Backend,
                "Starting the backup I/O runtime failed.",
                e,
            )
        })?;
        let _guard = rt.enter();
        let blocking = Operator::new(op.clone())
            .map_err(|e| backend_err("Setting up the backup target failed.", e))?;
        Ok(Self {
            inner: Inner::Dal(Box::new(blocking), op),
            location,
            transfer: Arc::default(),
        })
    }

    /// A backend on an FTPS server.
    pub fn from_ftps(ftps: Arc<Ftps>) -> Self {
        Self {
            location: ftps.location(),
            inner: Inner::Ftps(ftps),
            transfer: Arc::default(),
        }
    }

    /// Uploads report to `transfer` and stop when it is cancelled.
    pub fn watched_by(mut self, transfer: Arc<Transfer>) -> Self {
        self.transfer = transfer;
        self
    }

    /// Uploads `bytes`, giving up (and removing what arrived) when the
    /// operation is cancelled.
    fn write_dal(
        &self,
        op: &opendal::Operator,
        path: &str,
        content: BytesList,
    ) -> RusticResult<()> {
        const WHAT: &str = "Writing to the backup target failed.";
        let cancel = self.transfer.token();
        runtime()
            .map_err(|e| backend_err(WHAT, e))?
            .block_on(async {
                tokio::select! {
                    done = op.write(path, content.into_vec()) => {
                        done.map(|_| ()).map_err(|e| backend_err(WHAT, e))
                    }
                    () = cancel.cancelled() => {
                        // Best effort: a pack no index names is harmless.
                        let _ = tokio::time::timeout(CLEAN_UP, op.delete(path)).await;
                        Err(RusticError::new(ErrorKind::Other, "cancelled"))
                    }
                }
            })
    }

    /// Writes and removes `name` at the target's root.
    pub fn probe(&self, name: &str) -> RusticResult<()> {
        match &self.inner {
            Inner::Dal(op, _) => {
                op.write(name, b"printdex".to_vec())
                    .map_err(|e| backend_err("Writing to the backup target failed.", e))?;
                op.delete(name)
                    .map_err(|e| backend_err("Deleting from the backup target failed.", e))
            }
            Inner::Ftps(f) => {
                f.write(name, b"printdex")
                    .map_err(|e| backend_err("Writing to the backup target failed.", e))?;
                f.delete(name)
                    .map_err(|e| backend_err("Deleting from the backup target failed.", e))
            }
        }
    }

    fn path(tpe: FileType, id: &Id) -> String {
        let hex = id.to_hex();
        match tpe {
            FileType::Config => "config".to_owned(),
            FileType::Pack => format!("data/{}/{}", &hex[0..2], &hex[..]),
            _ => format!("{}/{}", tpe.dirname(), &hex[..]),
        }
    }

    fn list_entries(&self, tpe: FileType) -> RusticResult<Vec<(Id, u64)>> {
        let op = match &self.inner {
            Inner::Dal(op, _) => op,
            Inner::Ftps(f) => {
                let files = f
                    .list_files_recursive(tpe.dirname())
                    .map_err(|e| backend_err("Listing the backup target failed.", e))?;
                return Ok(files
                    .into_iter()
                    .filter_map(|(path, len)| {
                        let name = path.rsplit('/').next()?;
                        Some((Id::parse_some(name, tpe)?, len))
                    })
                    .collect());
            }
        };
        let opts = ListOptions {
            recursive: true,
            ..Default::default()
        };
        let lister = op
            .lister_options(&format!("{}/", tpe.dirname()), opts)
            .map_err(|e| backend_err("Listing the backup target failed.", e))?;
        let mut out = Vec::new();
        for entry in lister {
            let entry = entry.map_err(|e| backend_err("Listing the backup target failed.", e))?;
            if !entry.metadata().is_file() {
                continue;
            }
            if let Some(id) = Id::parse_some(entry.name(), tpe) {
                out.push((id, entry.metadata().content_length()));
            }
        }
        Ok(out)
    }
}

impl ReadBackend for RemoteBackend {
    fn location(&self) -> String {
        self.location.clone()
    }

    fn list(&self, tpe: FileType) -> RusticResult<Vec<Id>> {
        if tpe == FileType::Config {
            return Ok(if self.config_exists()? {
                vec![Id::default()]
            } else {
                Vec::new()
            });
        }
        Ok(self
            .list_entries(tpe)?
            .into_iter()
            .map(|(id, _)| id)
            .collect())
    }

    fn list_with_size(&self, tpe: FileType) -> RusticResult<Vec<(Id, u32)>> {
        if tpe == FileType::Config {
            let op = match &self.inner {
                Inner::Dal(op, _) => op,
                Inner::Ftps(f) => {
                    return match f.size("config") {
                        Ok(Some(n)) => {
                            Ok(vec![(Id::default(), u32::try_from(n).unwrap_or(u32::MAX))])
                        }
                        Ok(None) => Ok(Vec::new()),
                        Err(e) => Err(backend_err("Reading the backup target failed.", e)),
                    };
                }
            };
            return match op.stat("config") {
                Ok(meta) => Ok(vec![(
                    Id::default(),
                    u32::try_from(meta.content_length()).unwrap_or(u32::MAX),
                )]),
                Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(Vec::new()),
                Err(e) => Err(backend_err("Reading the backup target failed.", e)),
            };
        }
        Ok(self
            .list_entries(tpe)?
            .into_iter()
            .filter_map(|(id, len)| Some((id, u32::try_from(len).ok()?)))
            .collect())
    }

    fn read_full(&self, tpe: FileType, id: &Id) -> RusticResult<Bytes> {
        const WHAT: &str = "Reading the backup target failed.";
        let path = Self::path(tpe, id);
        match &self.inner {
            Inner::Dal(op, _) => Ok(op.read(&path).map_err(|e| backend_err(WHAT, e))?.to_bytes()),
            Inner::Ftps(f) => match f.read(&path).map_err(|e| backend_err(WHAT, e))? {
                Some(b) => Ok(Bytes::from(b)),
                None => Err(backend_err(
                    WHAT,
                    std::io::Error::new(std::io::ErrorKind::NotFound, path),
                )),
            },
        }
    }

    fn read_partial(
        &self,
        tpe: FileType,
        id: &Id,
        _cacheable: bool,
        offset: u32,
        length: u32,
    ) -> RusticResult<Bytes> {
        let op = match &self.inner {
            Inner::Dal(op, _) => op,
            Inner::Ftps(f) => {
                return f
                    .read_range(&Self::path(tpe, id), u64::from(offset), u64::from(length))
                    .map(Bytes::from)
                    .map_err(|e| backend_err("Reading the backup target failed.", e));
            }
        };
        let opts = ReadOptions {
            range: (u64::from(offset)..u64::from(offset) + u64::from(length)).into(),
            ..Default::default()
        };
        Ok(op
            .read_options(&Self::path(tpe, id), opts)
            .map_err(|e| backend_err("Reading the backup target failed.", e))?
            .to_bytes())
    }

    fn warmup_path(&self, tpe: FileType, id: &Id) -> String {
        Self::path(tpe, id)
    }
}

impl RemoteBackend {
    fn config_exists(&self) -> RusticResult<bool> {
        let op = match &self.inner {
            Inner::Dal(op, _) => op,
            Inner::Ftps(f) => {
                return f
                    .size("config")
                    .map(|s| s.is_some())
                    .map_err(|e| backend_err("Reading the backup target failed.", e));
            }
        };
        match op.exists("config") {
            Ok(e) => Ok(e),
            Err(e) if e.kind() == opendal::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(backend_err("Reading the backup target failed.", e)),
        }
    }
}

impl WriteBackend for RemoteBackend {
    fn create(&self) -> RusticResult<()> {
        const WHAT: &str = "Creating the backup repository failed.";
        let mk = |p: String| match &self.inner {
            Inner::Dal(op, _) => op.create_dir(&p).map_err(|e| backend_err(WHAT, e)),
            Inner::Ftps(f) => f.create_dir(&p).map_err(|e| backend_err(WHAT, e)),
        };
        for tpe in ALL_FILE_TYPES {
            mk(format!("{}/", tpe.dirname()))?;
        }
        for i in 0u8..=255 {
            mk(format!("data/{i:02x}/"))?;
        }
        Ok(())
    }

    fn write_bytes(
        &self,
        tpe: FileType,
        id: &Id,
        _cacheable: bool,
        content: BytesList,
    ) -> RusticResult<()> {
        const WHAT: &str = "Writing to the backup target failed.";
        match &self.inner {
            Inner::Dal(_, op) => self.write_dal(op, &Self::path(tpe, id), content)?,
            Inner::Ftps(f) => {
                let bytes: Vec<u8> = content.into_vec().concat();
                f.write_watched(&Self::path(tpe, id), &bytes, &*self.transfer)
                    .map_err(|e| backend_err(WHAT, e))?;
            }
        }
        Ok(())
    }

    fn remove(&self, tpe: FileType, id: &Id, _cacheable: bool) -> RusticResult<()> {
        const WHAT: &str = "Deleting from the backup target failed.";
        match &self.inner {
            Inner::Dal(op, _) => op
                .delete(&Self::path(tpe, id))
                .map_err(|e| backend_err(WHAT, e)),
            Inner::Ftps(f) => f
                .delete(&Self::path(tpe, id))
                .map_err(|e| backend_err(WHAT, e)),
        }
    }
}
