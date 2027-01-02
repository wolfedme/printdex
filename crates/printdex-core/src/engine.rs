//! The engine handle: the one entry point for the app and the CLI.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::db::{
    ChangeMode, Db, Grouping, Library, LibraryKind, ModelDetail, ModelHit, Scope, SearchFilter,
    SearchRefs, SmartCounts, SortOrder, Stats,
};
use crate::error::{CoreError, Result};
use crate::events::EngineEvent;
use crate::fit::{FitState, model_state, part_fits, summary};
use crate::fs::{Fs, RealFs};
use crate::ids::{LibraryId, ModelId, PrinterId};
use crate::scan::{ScanSummary, SidecarCtx, scan_library, scan_subtrees};
use crate::sidecar::SidecarWriter;
use crate::thumbs::ThumbnailService;

/// The database file in the data folder.
const DB_FILE: &str = "printdex.db";

/// Event channel capacity. Slow subscribers miss old events (`Lagged`).
const EVENT_CAPACITY: usize = 1024;

/// How long a reachability check may take before the library counts as offline.
pub const STATUS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether a library's folder is reachable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryStatus {
    Online,
    Offline,
}

/// Like [`folder_status`], from the same single listing: `None` when the
/// folder is offline, else whether it is empty.
pub(crate) async fn folder_is_empty(fs: Arc<dyn Fs>, path: PathBuf) -> Option<bool> {
    let check = tokio::task::spawn_blocking(move || fs.read_dir(&path).map(|e| e.is_empty()));
    match tokio::time::timeout(STATUS_TIMEOUT, check).await {
        Ok(Ok(Ok(empty))) => Some(empty),
        _ => None,
    }
}

pub(crate) async fn folder_status(fs: Arc<dyn Fs>, path: PathBuf) -> LibraryStatus {
    let check = tokio::task::spawn_blocking(move || fs.read_dir(&path).is_ok());
    match tokio::time::timeout(STATUS_TIMEOUT, check).await {
        Ok(Ok(true)) => LibraryStatus::Online,
        _ => LibraryStatus::Offline,
    }
}

/// Handle to a Printdex engine. Cheap to clone; clones share everything.
#[derive(Clone, Debug)]
pub struct Engine {
    pub(crate) db: Db,
    pub(crate) events: broadcast::Sender<EngineEvent>,
    scanning: Arc<Mutex<HashSet<LibraryId>>>,
    thumbs: ThumbnailService,
    pub(crate) sidecars: SidecarWriter,
    pub(crate) install: crate::ids::Uuid,
    pub(crate) fs: Arc<dyn Fs>,
    pub(crate) data_dir: PathBuf,
    /// Models whose file action a crash interrupted and opening finished.
    recovered: Arc<Mutex<Vec<String>>>,
    /// Interrupted file actions whose library was offline, and when that
    /// was last seen: not probed again for a while, so every file action
    /// doesn't wait on a hung share (#198).
    pub(crate) offline_ops: Arc<Mutex<HashMap<i64, std::time::Instant>>>,
    /// Running backup jobs and the open repository.
    pub(crate) backup: Arc<crate::backup::run::BackupState>,
    pub(crate) cache_dir: PathBuf,
    /// Backup secrets (session and OS credential store).
    pub(crate) secrets: Arc<crate::backup::secrets::Store>,
    /// The ChatGPT sign-in for print advice.
    pub(crate) chatgpt: Arc<crate::advice::chatgpt::ChatGpt>,
    /// Sync jobs, keys and the changes waiting to be published.
    pub(crate) sync: Arc<crate::sync::run::SyncState>,
    /// Holds `locks/instance.lock` until `close` or the last clone drops, so only
    /// one Printdex runs on a data folder.
    pub(crate) instance: Arc<Mutex<Option<std::fs::File>>>,
    data_on_share: bool,
    /// Display-copy decodes running at once ([`crate::photos::DISPLAY_DECODES`]).
    pub(crate) photo_decodes: Arc<tokio::sync::Semaphore>,
    /// Grams per print of queued models, read from their 3MFs, until the
    /// entry's parts or the files change.
    pub(crate) grams_cache: Arc<Mutex<crate::queue_api::GramsCache>>,
    /// Slicer preset capture: where to look, and the pass lock.
    pub(crate) presets: Arc<crate::presets_api::PresetState>,
}

/// Removes a library from the "scanning" set on every exit path. Holds the
/// library's lock file, so another process cannot scan it at the same time; the OS drops the lock if the
/// process dies.
pub(crate) struct ScanGuard<'a> {
    scanning: &'a Mutex<HashSet<LibraryId>>,
    id: LibraryId,
    _lock: std::fs::File,
}

/// Removes stale temporary files a crash left in the data folder and in each
/// photo attempt folder. Runs on the blocking pool.
async fn sweep_data_dir(data_dir: &Path) {
    let data_dir = data_dir.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        let hour = std::time::Duration::from_secs(3600);
        crate::fsx::sweep_temp_files(&data_dir, hour);
        crate::photos::prune_deleted(&data_dir, crate::time::now_ms());
        crate::backup::restore::remove_pre_restore(&data_dir, crate::time::now_ms(), false);
        if let Ok(rd) = std::fs::read_dir(data_dir.join("photos")) {
            for e in rd.flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    crate::fsx::sweep_temp_files(&e.path(), hour);
                }
            }
        }
    })
    .await;
}

/// Opens (creating it, and `locks/`, when missing) the lock file `name`
/// in the data folder, without locking it.
fn lock_file(data_dir: &Path, name: &str) -> Result<(std::fs::File, PathBuf)> {
    let dir = data_dir.join("locks");
    std::fs::create_dir_all(&dir).map_err(|source| CoreError::Io {
        path: dir.clone(),
        source,
    })?;
    let path = dir.join(name);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|source| CoreError::Io {
            path: path.clone(),
            source,
        })?;
    Ok((file, path))
}

/// Whether a lock failure means the file system can't lock at all (an
/// NFSv3 mount without lockd gives ENOLCK, some SMB mounts ENOTSUP), not
/// that the lock is held or the folder is broken.
fn lock_unsupported(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    if let Some(code) = e.raw_os_error() {
        use rustix::io::Errno;
        return [Errno::NOLCK, Errno::NOTSUP, Errno::OPNOTSUPP]
            .iter()
            .any(|n| n.raw_os_error() == code);
    }
    false
}

/// How often, and how far apart, a busy lock is tried again.
const SCAN_LOCK_RETRIES: u32 = 10;
const SCAN_LOCK_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(25);

/// `try_lock`, with a few short retries while the lock is busy: a child
/// process spawned elsewhere (the trash crate runs `osascript` on macOS)
/// can hold a lock for a moment between fork and exec, which must not read
/// as a second Printdex (#160).
fn try_lock_briefly(file: &std::fs::File) -> std::result::Result<(), std::fs::TryLockError> {
    let mut tries = 0;
    loop {
        match file.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) if tries < SCAN_LOCK_RETRIES => {
                tries += 1;
                std::thread::sleep(SCAN_LOCK_RETRY_DELAY);
            }
            other => return other,
        }
    }
}

/// Takes the cross-process scan lock for library `id`. On a file system
/// that can't lock, goes on without it (the in-process claim still holds).
fn scan_lock(data_dir: &Path, id: LibraryId) -> Result<std::fs::File> {
    let (file, path) = lock_file(data_dir, &format!("scan-{id}.lock"))?;
    match try_lock_briefly(&file) {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(CoreError::AlreadyScanning(id)),
        Err(std::fs::TryLockError::Error(source)) if lock_unsupported(&source) => {
            tracing::warn!(path = %path.display(), error = %source, "this file system can't lock; scanning without the cross-process lock");
            Ok(file)
        }
        Err(std::fs::TryLockError::Error(source)) => Err(CoreError::Io { path, source }),
    }
}

/// Takes the lock that keeps a second Printdex off this data folder. The OS
/// drops it if the process dies. A folder that can't be written or a full
/// disk is reported like the database's own failures (`db` is the database
/// file the errors carry). On a file system that can't lock at all,
/// Printdex opens without the lock and logs a warning rather than refusing.
fn instance_lock(data_dir: &Path, db: &Path) -> Result<std::fs::File> {
    let (file, path) =
        lock_file(data_dir, "instance.lock").map_err(|e| crate::db::classify_open_error(e, db))?;
    match try_lock_briefly(&file) {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => {
            Err(CoreError::AlreadyRunning(data_dir.to_path_buf()))
        }
        Err(std::fs::TryLockError::Error(source)) if lock_unsupported(&source) => {
            tracing::warn!(path = %path.display(), error = %source, "this file system can't lock; opening without the single-instance lock");
            Ok(file)
        }
        Err(std::fs::TryLockError::Error(source)) => Err(crate::db::classify_open_error(
            CoreError::Io { path, source },
            db,
        )),
    }
}

impl Drop for ScanGuard<'_> {
    fn drop(&mut self) {
        lock(self.scanning).remove(&self.id);
    }
}

/// Locks `m`, recovering it from a panic elsewhere.
pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Knobs for [`Engine::open_with_options`]. The default is what production
/// uses: everything detected.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpenOptions {
    /// Treat the data folder as this kind of storage instead of detecting
    /// it (tests only).
    pub force_data_kind: Option<LibraryKind>,
}

impl Engine {
    /// Opens the engine with its database at `data_dir/printdex.db` and its
    /// caches in `data_dir/cache`, creating folders and database if needed.
    pub async fn open(data_dir: &Path) -> Result<Engine> {
        Engine::open_with_cache(data_dir, &data_dir.join("cache")).await
    }

    /// Like [`Engine::open`], with caches (thumbnails) in `cache_dir`.
    /// Must be called inside a tokio runtime: it starts the thumbnail
    /// workers.
    pub async fn open_with_cache(data_dir: &Path, cache_dir: &Path) -> Result<Engine> {
        Engine::open_with_fs(data_dir, cache_dir, Arc::new(RealFs)).await
    }

    /// Like [`Engine::open_with_cache`], scanning through `fs` (tests and
    /// the bench pass a [`crate::fs::ChaosFs`]).
    pub async fn open_with_fs(
        data_dir: &Path,
        cache_dir: &Path,
        fs: Arc<dyn Fs>,
    ) -> Result<Engine> {
        Engine::open_with_options(data_dir, cache_dir, fs, OpenOptions::default()).await
    }

    /// Like [`Engine::open_with_fs`], with `options` (tests force the
    /// storage kind of the data folder).
    pub async fn open_with_options(
        data_dir: &Path,
        cache_dir: &Path,
        fs: Arc<dyn Fs>,
        options: OpenOptions,
    ) -> Result<Engine> {
        let db_path = data_dir.join(DB_FILE);
        std::fs::create_dir_all(data_dir).map_err(|source| {
            crate::db::classify_open_error(
                CoreError::Io {
                    path: data_dir.to_path_buf(),
                    source,
                },
                &db_path,
            )
        })?;
        // First, before anything touches the database or staged restores.
        let instance = instance_lock(data_dir, &db_path)?;
        crate::backup::restore::apply_staged(data_dir)?;
        sweep_data_dir(data_dir).await;
        // A share has no shared memory for WAL: use the rollback journal.
        // Listing mounts can stall on a hung share: off the runtime (#198).
        let kind = match options.force_data_kind {
            Some(kind) => kind,
            None => {
                let dir = data_dir.to_path_buf();
                tokio::task::spawn_blocking(move || {
                    crate::volume::data_kind(&dir, &crate::volume::mounts())
                })
                .await
                .unwrap_or(LibraryKind::Local)
            }
        };
        let data_on_share = kind == LibraryKind::Network;
        let opened = async {
            let db = Db::open_with(&db_path, crate::db::journal_mode_for(kind)).await?;
            let install = db.install_id().await?;
            Ok::<_, CoreError>((db, install))
        };
        let (db, install) = match opened.await {
            Ok(v) => v,
            Err(e) => return Err(crate::db::diagnose_open_error(e, &db_path).await),
        };
        let (events, _) = broadcast::channel(EVENT_CAPACITY);
        let disk_full = Arc::new(crate::disk_full::DiskFullNotice::new(events.clone()));
        let thumbs = ThumbnailService::start(
            db.clone(),
            events.clone(),
            cache_dir,
            disk_full.clone(),
            fs.clone(),
        );
        let sidecars = SidecarWriter::start(
            db.clone(),
            install,
            crate::sidecar::DEBOUNCE,
            events.clone(),
            disk_full,
        );
        // Writes a full disk kept from finishing last time.
        sidecars.queue_owed(&db).await;
        let engine = Engine {
            db,
            events,
            scanning: Arc::new(Mutex::new(HashSet::new())),
            thumbs,
            sidecars,
            install,
            fs,
            data_dir: data_dir.to_path_buf(),
            recovered: Arc::new(Mutex::new(Vec::new())),
            offline_ops: Arc::new(Mutex::new(HashMap::new())),
            backup: Arc::new(crate::backup::run::BackupState::default()),
            cache_dir: cache_dir.to_path_buf(),
            secrets: Arc::new(crate::backup::secrets::Store::default()),
            chatgpt: Arc::default(),
            sync: Arc::new(crate::sync::run::SyncState::default()),
            instance: Arc::new(Mutex::new(Some(instance))),
            data_on_share,
            photo_decodes: Arc::new(tokio::sync::Semaphore::new(
                crate::photos::DISPLAY_DECODES as usize,
            )),
            grams_cache: Arc::default(),
            presets: Arc::default(),
        };
        match engine.reconcile_ops().await {
            Ok(names) => *engine.recovered.lock().unwrap_or_else(|p| p.into_inner()) = names,
            Err(e) => tracing::warn!(error = %e, "could not check interrupted file actions"),
        }
        engine.sweep_display_copies().await;
        if let Err(e) = engine.db.fill_preset_volumes().await {
            tracing::warn!(error = %e, "could not fill printer build volumes");
        }
        let cutoff = crate::time::now_ms() - crate::queue::DONE_KEEP_MS;
        if let Err(e) = engine.db.purge_done_queue(cutoff).await {
            tracing::warn!(error = %e, "could not drop old finished queue entries");
        }
        Ok(engine)
    }

    /// Moves a damaged `printdex.db` (and its `-wal` and `-shm`, when
    /// there) out of the way as `printdex.db.broken-<ms>` (`…-wal`,
    /// `…-shm`), never replacing anything, so the next open starts an empty
    /// database. Returns the database's new path. Call it only while no
    /// engine has the folder open.
    ///
    /// The companions move first: a `-wal` left next to a new database
    /// could be replayed into it. If the database itself can't be moved,
    /// they are moved back.
    pub fn set_aside_database(data_dir: &Path) -> Result<PathBuf> {
        let db = data_dir.join(DB_FILE);
        let io = |path: &Path, source: std::io::Error| {
            crate::db::classify_open_error(
                CoreError::Io {
                    path: path.to_path_buf(),
                    source,
                },
                &db,
            )
        };
        db.symlink_metadata().map_err(|e| io(&db, e))?;
        let aside = data_dir.join(format!("{DB_FILE}.broken-{}", crate::time::now_ms()));
        let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
        let undo = |moved: &[(PathBuf, PathBuf)]| {
            for (from, to) in moved {
                if let Err(e) = crate::fsx::rename_no_replace(to, from) {
                    tracing::warn!(error = %e, path = %to.display(), "could not move back");
                }
            }
        };
        for suffix in ["-wal", "-shm"] {
            let from = data_dir.join(format!("{DB_FILE}{suffix}"));
            if from.symlink_metadata().is_err() {
                continue;
            }
            let mut to = aside.clone().into_os_string();
            to.push(suffix);
            let to = PathBuf::from(to);
            if let Err(e) = crate::fsx::rename_no_replace(&from, &to) {
                undo(&moved);
                return Err(io(&from, e));
            }
            moved.push((from, to));
        }
        if let Err(e) = crate::fsx::rename_no_replace(&db, &aside) {
            undo(&moved);
            return Err(io(&db, e));
        }
        tracing::warn!(path = %aside.display(), "set the damaged database aside");
        Ok(aside)
    }

    /// Whether the data folder is on a network share (it then uses the
    /// slower rollback journal instead of WAL).
    pub fn data_on_share(&self) -> bool {
        self.data_on_share
    }

    /// This install's id (the host name of its backups).
    pub fn install_id(&self) -> crate::ids::Uuid {
        self.install
    }

    /// Names of models whose rename, move or trash a crash interrupted and
    /// opening finished. Returns them once.
    pub fn take_recovered(&self) -> Vec<String> {
        std::mem::take(&mut *self.recovered.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// The per-user data folder for Printdex on this OS.
    pub fn default_data_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "Printdex").map(|d| d.data_dir().to_path_buf())
    }

    /// The per-user cache folder for Printdex on this OS.
    pub fn default_cache_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "Printdex").map(|d| d.cache_dir().to_path_buf())
    }

    /// The thumbnail queue.
    pub fn thumbnails(&self) -> &ThumbnailService {
        &self.thumbs
    }

    /// Switches measuring every part in the background on or off (the
    /// Settings › Storage switch). Off when the engine opens: the app
    /// calls this at boot with its setting.
    pub fn set_background_measuring(&self, on: bool) {
        self.thumbs.set_measuring(on);
    }

    /// Parts still waiting to be measured, offline libraries left out.
    pub async fn measure_left(&self) -> Result<u64> {
        self.thumbs.measure_left().await
    }

    /// Subscribes to engine events from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    /// Runs a command the user started that writes the database. Every
    /// public command that writes (here, in `user_data.rs`,
    /// `filament_api.rs`, `backup/config.rs` and `sync/api.rs`, and file
    /// actions through `execute`) goes through it, so a full disk under the
    /// database is [`CoreError::DiskFull`] with the database file rather
    /// than a raw `SQLITE_FULL`. Background work classifies its own errors.
    pub(crate) async fn user_write<T>(
        &self,
        f: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        f.await.map_err(|e| self.db.classify(e))
    }

    /// Registers a library folder. The path must be an existing directory
    /// with a UTF-8 path that neither contains nor lies inside another library.
    pub async fn add_library(&self, path: &Path, display_name: Option<String>) -> Result<Library> {
        self.user_write(async {
            let path = match dunce::canonicalize(path) {
                Ok(p) => p,
                // A symlink (or mount point) whose target is unreachable is an
                // offline share, not a bad path.
                Err(_) if std::fs::symlink_metadata(path).is_ok() => {
                    return Err(CoreError::LibraryOffline(path.to_path_buf()));
                }
                Err(_) => return Err(CoreError::LibraryPathInvalid(path.to_path_buf())),
            };
            if !path.is_dir() || path.to_str().is_none() {
                return Err(CoreError::LibraryPathInvalid(path));
            }
            for existing in self.db.libraries().await? {
                if path.starts_with(&existing.path) || existing.path.starts_with(&path) {
                    return Err(CoreError::LibraryOverlaps {
                        existing: existing.path,
                    });
                }
            }
            let display_name = display_name
                .filter(|n| !n.trim().is_empty())
                .or_else(|| path.file_name().and_then(|n| n.to_str()).map(str::to_owned))
                .unwrap_or_else(|| path.to_string_lossy().into_owned());
            let probe = path.clone();
            let kind = tokio::task::spawn_blocking(move || crate::volume::detect(&probe))
                .await
                .unwrap_or(LibraryKind::Local);
            let lib = Library {
                id: LibraryId::new(),
                path,
                display_name,
                kind,
                change_mode: ChangeMode::Auto,
                sidecar_enabled: true,
                last_full_scan_at: None,
                read_only: false,
                folder_count: None,
            };
            self.db.insert_library(&lib).await?;
            let _ = self.events.send(EngineEvent::LibraryAdded(lib.clone()));
            Ok(lib)
        })
        .await
    }

    /// All libraries, oldest first.
    pub async fn libraries(&self) -> Result<Vec<Library>> {
        self.db.libraries().await
    }

    /// How many paths scans skipped in library `lib` (names that are not
    /// UTF-8, folders that could not be read), and the first `limit` of
    /// them by path.
    pub async fn skipped_files(
        &self,
        lib: LibraryId,
        limit: u32,
    ) -> Result<(u64, Vec<crate::db::SkippedFile>)> {
        self.db.skipped_files(lib, limit).await
    }

    /// The library registered at `path`, if any.
    pub async fn library_by_path(&self, path: &Path) -> Result<Option<Library>> {
        let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok(self
            .db
            .libraries()
            .await?
            .into_iter()
            .find(|l| l.path == path))
    }

    /// Scans library `id`. Only one scan per library runs at a time.
    pub async fn rescan(&self, id: LibraryId, cancel: CancellationToken) -> Result<ScanSummary> {
        self.scan(id, cancel, None).await
    }

    /// Scans only `paths` (folders or files relative to library `id`'s
    /// root) of library `id`; the rest of the library keeps what the
    /// database knows. Used after the watcher saw changes.
    pub async fn rescan_paths(
        &self,
        id: LibraryId,
        paths: Vec<String>,
        cancel: CancellationToken,
    ) -> Result<ScanSummary> {
        if paths.is_empty() {
            return Ok(ScanSummary {
                partial: true,
                ..ScanSummary::default()
            });
        }
        self.scan(id, cancel, Some(paths)).await
    }

    async fn scan(
        &self,
        id: LibraryId,
        cancel: CancellationToken,
        subtrees: Option<Vec<String>>,
    ) -> Result<ScanSummary> {
        let _guard = self.claim(id)?;
        // Measuring waits, so the scan reads files alone; it starts a new
        // pass when the scan ends.
        let _measuring = self.thumbs.pause_measuring();
        let lib = self.db.library(id).await?;
        let ctx = SidecarCtx {
            writer: &self.sidecars,
            install: self.install,
        };
        let summary = match subtrees {
            None => {
                scan_library(
                    self.fs.clone(),
                    &self.db,
                    &lib,
                    &self.events,
                    cancel,
                    Some(ctx),
                )
                .await
            }
            Some(paths) => {
                scan_subtrees(
                    self.fs.clone(),
                    &self.db,
                    &lib,
                    &self.events,
                    cancel,
                    Some(ctx),
                    &paths,
                )
                .await
            }
        };
        if summary.is_ok()
            && let Ok(spaces) = self.db.spaces_of_library(id).await
            && !spaces.is_empty()
        {
            // New models may be ones another install has data for.
            self.sync.rematch_all(spaces);
            self.sync.poke.notify_one();
        }
        summary
    }

    /// Takes library `id` for a scan or a file action: no other scan or
    /// file action of it runs, in this process or another, until the
    /// guard drops.
    /// Libraries this engine is scanning (or holding for a file action)
    /// right now.
    pub fn scanning_libraries(&self) -> Vec<LibraryId> {
        lock(&self.scanning).iter().copied().collect()
    }

    pub(crate) fn claim(&self, id: LibraryId) -> Result<ScanGuard<'_>> {
        if !lock(&self.scanning).insert(id) {
            return Err(CoreError::AlreadyScanning(id));
        }
        let file_lock = match scan_lock(&self.data_dir, id) {
            Ok(f) => f,
            Err(e) => {
                lock(&self.scanning).remove(&id);
                return Err(e);
            }
        };
        Ok(ScanGuard {
            scanning: &self.scanning,
            id,
            _lock: file_lock,
        })
    }

    /// Sets how library `id` notices changes; a running monitor picks it
    /// up at once.
    pub async fn set_change_mode(&self, id: LibraryId, mode: ChangeMode) -> Result<Library> {
        self.user_write(async {
            self.db.set_change_mode(id, mode).await?;
            let lib = self.db.library(id).await?;
            let _ = self.events.send(EngineEvent::LibraryChanged(lib.clone()));
            Ok(lib)
        })
        .await
    }

    /// Searches models; see [`Db::search_models`].
    pub async fn search(&self, query: &str, limit: u32) -> Result<Vec<ModelHit>> {
        self.thumbs.note_activity();
        self.db.search_models(query, limit).await
    }

    /// Searches models in `scope`, narrowed by `filter`, in `sort` order.
    pub async fn search_in(
        &self,
        scope: &Scope,
        query: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        limit: u32,
    ) -> Result<Vec<ModelHit>> {
        self.thumbs.note_activity();
        self.db
            .search_models_in(scope, query, filter, sort, limit)
            .await
    }

    /// [`Engine::search_in`] arranged by `grouping` (folder sections).
    pub async fn search_grouped(
        &self,
        scope: &Scope,
        query: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        grouping: Grouping,
        limit: u32,
    ) -> Result<Vec<ModelHit>> {
        self.thumbs.note_activity();
        self.db
            .search_models_grouped(scope, query, filter, sort, grouping, limit)
            .await
    }

    /// Every model a search matches, in order, as ids with their folder
    /// sections; see [`Db::search_refs`]. Load card facts per page with
    /// [`Engine::hits`].
    pub async fn search_refs(
        &self,
        scope: &Scope,
        query: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        grouping: Grouping,
    ) -> Result<SearchRefs> {
        self.thumbs.note_activity();
        self.db
            .search_refs(scope, query, filter, sort, grouping)
            .await
    }

    /// Card facts of models `ids`, in no set order; ids of forgotten
    /// models are left out.
    pub async fn hits(&self, ids: &[ModelId]) -> Result<Vec<ModelHit>> {
        self.hits_for(ids, None).await
    }

    /// [`Engine::hits`] with each hit's `fit` judged against the printers
    /// in `fits_scope` (`None`: every printer that counts: not archived,
    /// with a build volume). With none of them, every fit is `Unknown`.
    pub async fn hits_for(
        &self,
        ids: &[ModelId],
        fits_scope: Option<&[PrinterId]>,
    ) -> Result<Vec<ModelHit>> {
        self.thumbs.note_activity();
        let mut hits = self.db.hits_by_id(ids).await?;
        let mut printers = self.db.fit_printers().await?;
        if let Some(scope) = fits_scope {
            printers.retain(|(id, ..)| scope.contains(id));
        }
        if printers.is_empty() {
            return Ok(hits);
        }
        let ids: Vec<ModelId> = hits.iter().map(|h| h.id).collect();
        let parts = self.db.part_fits(&ids).await?;
        for hit in &mut hits {
            let Some(parts) = parts.get(&hit.id) else {
                continue;
            };
            let per: Vec<FitState> = printers
                .iter()
                .map(|(_, _, vol)| model_state(parts, vol))
                .collect();
            hit.fit = summary(&per);
            hit.fit_largest = parts.iter().flatten().map(|f| f[0]).max_by(f32::total_cmp);
        }
        Ok(hits)
    }

    /// Number of models a search would return without a limit.
    pub async fn count(&self, scope: &Scope, query: &str, filter: &SearchFilter) -> Result<u64> {
        self.db.count_models(scope, query, filter).await
    }

    /// How many models a search matches, whatever its `fits_on`, that still
    /// have a part to measure (see [`Db::count_unmeasured`]).
    pub async fn unmeasured_in(
        &self,
        scope: &Scope,
        query: &str,
        filter: &SearchFilter,
    ) -> Result<u64> {
        self.db.count_unmeasured(scope, query, filter).await
    }

    /// Model `id` with its present files (a missing model: the files it
    /// last had, and `missing_since` set); `None` when it was forgotten.
    pub async fn model(&self, id: ModelId) -> Result<Option<ModelDetail>> {
        let Some(mut detail) = self.db.model_detail(id).await? else {
            return Ok(None);
        };
        let printers = self.db.fit_printers().await?;
        let fits: Vec<Option<[f32; 3]>> = detail.parts.iter().map(|p| p.fit).collect();
        detail.fit = printers
            .iter()
            .map(|(pid, name, vol)| (*pid, name.clone(), model_state(&fits, vol)))
            .collect();
        for part in &mut detail.parts {
            if let Some(fit) = part.fit {
                part.too_big_for = printers
                    .iter()
                    .filter(|(_, _, vol)| !part_fits(fit, vol))
                    .map(|(_, name, _)| name.clone())
                    .collect();
            }
        }
        Ok(Some(detail))
    }

    /// Removes library `id` and everything Printdex knows about it. Files
    /// on disk are never touched. Fails while the library is scanning.
    pub async fn remove_library(&self, id: LibraryId) -> Result<()> {
        self.user_write(async {
            if lock(&self.scanning).contains(&id) {
                return Err(CoreError::AlreadyScanning(id));
            }
            if !self.db.delete_library(id).await? {
                return Err(CoreError::LibraryNotFound(id));
            }
            let _ = self.events.send(EngineEvent::LibraryRemoved(id));
            Ok(())
        })
        .await
    }

    /// Renames library `id`. Blank names are rejected.
    pub async fn rename_library(&self, id: LibraryId, name: &str) -> Result<Library> {
        self.user_write(async {
            let name = name.trim();
            if name.is_empty() {
                return Err(CoreError::LibraryNameInvalid);
            }
            self.db.rename_library(id, name).await?;
            let lib = self.db.library(id).await?;
            let _ = self.events.send(EngineEvent::LibraryRenamed(lib.clone()));
            Ok(lib)
        })
        .await
    }

    /// Whether library `id`'s folder can be listed right now. Gives up
    /// after [`STATUS_TIMEOUT`] (a hung network share counts as offline).
    pub async fn library_status(&self, id: LibraryId) -> Result<LibraryStatus> {
        let lib = self.db.library(id).await?;
        Ok(folder_status(self.fs.clone(), lib.path).await)
    }

    /// Present-model counts per library; libraries without models are absent.
    pub async fn library_counts(&self) -> Result<HashMap<LibraryId, u64>> {
        self.db.library_model_counts().await
    }

    /// Model counts for the sidebar's smart filters.
    pub async fn smart_counts(&self) -> Result<SmartCounts> {
        self.db.smart_counts().await
    }

    /// Folders holding present models, for the sidebar's folder tree.
    pub async fn model_folders(&self) -> Result<Vec<crate::db::FolderCount>> {
        self.db.model_folders().await
    }

    /// Row counts.
    pub async fn stats(&self) -> Result<Stats> {
        self.db.stats().await
    }
}

#[cfg(test)]
mod lock_tests {
    use super::*;
    use std::io;

    /// A file system that can't lock (NFSv3 without lockd, some SMB
    /// mounts) is told apart from a lock someone holds or a real failure.
    #[test]
    fn unsupported_locks_are_recognized() {
        assert!(lock_unsupported(&io::Error::from(
            io::ErrorKind::Unsupported
        )));
        #[cfg(unix)]
        for e in [
            rustix::io::Errno::NOLCK,
            rustix::io::Errno::NOTSUP,
            rustix::io::Errno::OPNOTSUPP,
        ] {
            assert!(
                lock_unsupported(&io::Error::from_raw_os_error(e.raw_os_error())),
                "{e:?}"
            );
        }
        assert!(!lock_unsupported(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
        assert!(!lock_unsupported(&io::Error::from(
            io::ErrorKind::StorageFull
        )));
    }
}

#[cfg(test)]
mod disk_full_tests {
    use super::*;

    /// A user command that writes the database on a full disk: the
    /// database may not grow (`max_page_count` at its current size), so a
    /// long new name can't be stored.
    #[tokio::test]
    async fn rename_library_on_full_database_is_disk_full() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let data = dir.path().join("data");
        let engine = Engine::open_with_cache(&data, &dir.path().join("cache"))
            .await
            .unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        let (pages,): (i64,) = sqlx::query_as("PRAGMA page_count")
            .fetch_one(engine.db.writer())
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA max_page_count = {pages}"
        )))
        .execute(engine.db.writer())
        .await
        .unwrap();
        let name = "n".repeat(512 * 1024);
        let r = engine.rename_library(lib.id, &name).await;
        assert!(
            matches!(&r, Err(CoreError::DiskFull(p)) if *p == data.join(DB_FILE)),
            "{r:?}"
        );
    }

    /// The filament drawer's writes are user commands too.
    #[tokio::test]
    async fn save_filament_on_full_database_is_disk_full() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let engine = Engine::open_with_cache(&data, &dir.path().join("cache"))
            .await
            .unwrap();
        let (pages,): (i64,) = sqlx::query_as("PRAGMA page_count")
            .fetch_one(engine.db.writer())
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "PRAGMA max_page_count = {pages}"
        )))
        .execute(engine.db.writer())
        .await
        .unwrap();
        let mut f = crate::filament::Filament::new(crate::model_data::Material::Petg);
        f.notes = "n".repeat(512 * 1024);
        let r = engine.save_filament(&f).await;
        assert!(
            matches!(&r, Err(CoreError::DiskFull(p)) if *p == data.join(DB_FILE)),
            "{r:?}"
        );
    }
}
