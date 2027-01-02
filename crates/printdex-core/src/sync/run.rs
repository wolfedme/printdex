//! One sync of one space (plan Task 7): capture local changes and write
//! them as a batch, read every other install's new batches, merge them,
//! bring local models up to date, and compact this install's log.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::crypto::{self, KdfParams, SpaceKey};
use super::identity::LocalIndex;
use super::log::{
    self, AttemptField, Batch, CollectionField, FORMAT, Hlc, Key, ModelField, QueueField,
    RecipeField, Record, Stamp,
};
use super::merge::{self, NumberOutcome, Outcome};
use super::state::{self, Identity};
use super::store::SpaceStore;
use crate::db::{Db, DeviceRow, FieldRow, Organize, SpaceRow};
use crate::engine::Engine;
use crate::error::{CoreError, Result, SyncError};
use crate::events::EngineEvent;
use crate::ids::{AttemptId, CollectionId, LibraryId, ModelId, PhotoId};
use crate::model_data::{Attempt, AttemptResult, PrintSettings, Recipe, SlicedRef};
use crate::queue::{DONE_KEEP_MS, QueueEntry};
use crate::time::now_ms;

/// Most records in one batch file.
pub const BATCH_RECORDS: usize = 5_000;
/// Records written since the last snapshot after which this install
/// compacts its log.
pub const SNAPSHOT_AFTER: u64 = 2_000;
/// How often `device.toml` is rewritten when nothing else changes.
const DEVICE_REFRESH_MS: i64 = 6 * 60 * 60 * 1000;

/// `space.toml`: what every install needs to open the space.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SpaceFile {
    pub format: u32,
    pub space_id: Uuid,
    pub created_at: i64,
    /// The one library of a library space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf: Option<KdfParams>,
    /// Sealed check value (encrypted spaces).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// The space's key, sealed with the stretched passphrase (format 2).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Whether `key` needs a passphrase (an empty one opens it otherwise).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub passphrase: bool,
    /// Files from before the space had a key are still there, unencrypted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mixed: bool,
}

/// Format of `space.toml`. 2 seals a random key with the passphrase; in 1
/// the passphrase is the key. Batches have their own format number.
pub const SPACE_FORMAT: u32 = 2;

impl SpaceFile {
    /// Whether the space needs a passphrase.
    pub fn locked(&self) -> bool {
        match self.key {
            Some(_) => self.passphrase,
            None => self.kdf.is_some(),
        }
    }

    /// A new space locked with `pass` ("": none), and its key.
    pub(crate) async fn create(pass: &str, library: Option<Uuid>) -> Result<(SpaceFile, SpaceKey)> {
        let key = crypto::random_key();
        let file = SpaceFile {
            format: SPACE_FORMAT,
            space_id: Uuid::now_v7(),
            created_at: now_ms(),
            library,
            kdf: None,
            check: None,
            key: None,
            passphrase: false,
            mixed: false,
        };
        Ok((file.lock_with(pass, &key).await?, key))
    }

    /// This file with `key` locked by `pass` instead.
    async fn lock_with(mut self, pass: &str, key: &SpaceKey) -> Result<SpaceFile> {
        let kdf = crypto::params_for(pass);
        let lock = stretch(pass, &kdf).await?;
        self.format = SPACE_FORMAT;
        self.key = Some(crypto::wrap(&lock, key)?);
        self.kdf = Some(kdf);
        self.check = None;
        self.passphrase = !pass.is_empty();
        Ok(self)
    }

    /// The same space under passphrase `new`, given its key (`None` for a
    /// space that never had one: it gets one now, and what is already
    /// there stays readable).
    pub(crate) async fn relock(
        &self,
        key: Option<&SpaceKey>,
        new: &str,
    ) -> Result<(SpaceFile, SpaceKey)> {
        let mut file = self.clone();
        let key = key.cloned().unwrap_or_else(|| {
            file.mixed = true;
            crypto::random_key()
        });
        Ok((file.lock_with(new, &key).await?, key))
    }

    /// The key files of this space are sealed with (`None`: they aren't).
    pub(crate) async fn open_key(&self, pass: &str) -> Result<Option<SpaceKey>> {
        let Some(kdf) = &self.kdf else {
            return Ok(None);
        };
        let lock = stretch(pass, kdf).await?;
        if let Some(sealed) = &self.key {
            return Ok(Some(crypto::unwrap(&lock, sealed)?));
        }
        crypto::verify(&lock, self.check.as_deref().ok_or(SyncError::Corrupt)?)?;
        Ok(Some(lock))
    }
}

/// Stretches a passphrase off the async workers.
async fn stretch(pass: &str, kdf: &KdfParams) -> Result<SpaceKey> {
    let (pass, kdf) = (pass.to_owned(), kdf.clone());
    Ok(
        tokio::task::spawn_blocking(move || crypto::derive(&pass, &kdf))
            .await
            .map_err(|e| SyncError::Storage(e.to_string()))??,
    )
}

/// `libraries/<id>.toml`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LibraryFile {
    pub id: Uuid,
    pub name: String,
    #[serde(default)]
    pub created_by: String,
}

/// `installs/<id>/device.toml`
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DeviceFile {
    pub name: String,
    #[serde(default)]
    pub app_version: String,
    pub last_seen: i64,
}

pub const SPACE_FILE: &str = "space.toml";

pub fn library_path(id: Uuid) -> String {
    format!("libraries/{}.toml", id.hyphenated())
}

/// Shared sync state of an engine.
#[derive(Debug, Default)]
pub struct SyncState {
    /// One sync at a time.
    pub(crate) running: tokio::sync::Mutex<()>,
    /// Derived keys of encrypted spaces, by space row id.
    pub(crate) keys: Mutex<HashMap<i64, SpaceKey>>,
    /// Spaces whose stored passphrase no longer fits (changed on another
    /// computer).
    pub(crate) rejected: Mutex<HashSet<i64>>,
    /// Models changed in this session, not yet persisted as dirty.
    pub(crate) dirty: Mutex<HashSet<ModelId>>,
    /// When device.toml was last written, per space.
    pub(crate) device_written: Mutex<HashMap<i64, i64>>,
    /// Spaces whose libraries need a matching pass (first sync, links,
    /// scans).
    pub(crate) rematch: Mutex<HashSet<i64>>,
    /// Whether this session did its first-capture reconcile.
    pub(crate) reconciled: std::sync::atomic::AtomicBool,
    /// Wakes the scheduler.
    pub(crate) poke: tokio::sync::Notify,
    pub(crate) scheduler: std::sync::atomic::AtomicBool,
    /// Compaction threshold override (tests); 0 = [`SNAPSHOT_AFTER`].
    pub(crate) snapshot_after: std::sync::atomic::AtomicU64,
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl SyncState {
    pub(crate) fn mark(&self, id: ModelId) {
        lock(&self.dirty).insert(id);
        self.poke.notify_one();
    }

    pub(crate) fn rematch_all(&self, spaces: impl IntoIterator<Item = i64>) {
        lock(&self.rematch).extend(spaces);
    }
}

/// What one space's sync did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyncReport {
    pub space: i64,
    pub sent: usize,
    pub applied: usize,
    pub parked: usize,
    /// Kept losing edits.
    pub history: usize,
    /// A problem that didn't stop the sync (an unreadable batch).
    pub warning: Option<String>,
}

/// Names secrets of spaces had before places.
pub(crate) fn pass_key(space: i64) -> String {
    format!("sync-{space}-passphrase")
}

pub(crate) fn secret_key(space: i64) -> String {
    format!("sync-{space}-secret")
}

/// A space opened for one sync.
pub(crate) struct Open {
    pub row: SpaceRow,
    pub store: Arc<dyn SpaceStore>,
    pub key: Option<SpaceKey>,
    /// Unencrypted files from before the key are still there.
    pub mixed: bool,
    pub me: Uuid,
    pub device: String,
}

impl Engine {
    /// This install's name in sync spaces (the host name until changed).
    pub async fn device_name(&self) -> Result<String> {
        if let Some(n) = self.db.sync_meta("device_name").await? {
            return Ok(n);
        }
        Ok(gethostname::gethostname()
            .to_str()
            .map(str::to_owned)
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| "Printdex".into()))
    }

    /// Renames this install in sync spaces.
    pub async fn set_device_name(&self, name: &str) -> Result<()> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 64 {
            return Err(CoreError::NameInvalid);
        }
        self.db.set_sync_meta("device_name", name).await?;
        lock(&self.sync.device_written).clear();
        Ok(())
    }

    /// Whether sync runs (Settings › Sync "On"). On until turned off.
    pub async fn sync_enabled(&self) -> Result<bool> {
        Ok(self.db.sync_meta("enabled").await?.as_deref() != Some("0"))
    }

    /// Turns sync on or off. Off keeps the spaces and the local data;
    /// changes made meanwhile go out when it is turned on again.
    pub async fn set_sync_enabled(&self, on: bool) -> Result<()> {
        self.db
            .set_sync_meta("enabled", if on { "1" } else { "0" })
            .await?;
        if on {
            self.sync.poke.notify_one();
        }
        Ok(())
    }

    /// How many changed models wait for the next sync.
    pub async fn sync_queued(&self) -> Result<usize> {
        let mut ids: HashSet<ModelId> = lock(&self.sync.dirty).clone();
        ids.extend(self.db.sync_dirty().await?);
        Ok(ids.len())
    }

    /// Compacts after `n` records instead of [`SNAPSHOT_AFTER`] (tests).
    #[doc(hidden)]
    pub fn set_sync_snapshot_after(&self, n: u64) {
        self.sync
            .snapshot_after
            .store(n, std::sync::atomic::Ordering::Relaxed);
    }

    pub(crate) fn mark_sync_dirty(&self, id: ModelId) {
        self.sync.mark(id);
        let db = self.db.clone();
        tokio::spawn(crate::diagnostics::recovering_future(async move {
            if let Err(e) = db.mark_sync_dirty(&[id]).await {
                tracing::warn!(error = %e, "could not remember a change for sync");
            }
        }));
    }

    async fn hlc(&self) -> Result<Hlc> {
        let last = self
            .db
            .sync_meta("hlc")
            .await?
            .and_then(|s| serde_json::from_str::<Stamp>(&s).ok());
        Ok(Hlc::new(self.install, last))
    }

    async fn save_hlc(&self, hlc: &Hlc) -> Result<()> {
        self.db
            .set_sync_meta(
                "hlc",
                &serde_json::to_string(&hlc.last()).unwrap_or_default(),
            )
            .await
    }

    /// The store of a space row.
    pub(crate) async fn space_store(&self, row: &SpaceRow) -> Result<Arc<dyn SpaceStore>> {
        match row.kind {
            crate::db::SpaceKind::Library => {
                let lib = row.library_id.ok_or(SyncError::SpaceNotFound)?;
                let lib = self.db.library(lib).await?;
                Ok(Arc::new(super::store::FolderStore::new(library_space_dir(
                    &lib.path,
                ))))
            }
            crate::db::SpaceKind::Target => {
                let target: crate::backup::Target =
                    serde_json::from_str(row.target.as_deref().unwrap_or("null"))
                        .map_err(|_| SyncError::SpaceNotFound)?;
                let secrets = crate::backup::TargetSecrets {
                    secret: self.space_login(row),
                    passphrase: String::new(),
                };
                // Servers can ban a computer for logins that keep failing.
                if secrets.secret.is_none() && crate::backup::config::needs_secret(&target) {
                    return Err(SyncError::Credentials.into());
                }
                let limit = self.backup_config().await?.schedule.upload_limit_kib;
                Ok(super::store::SubStore::within(
                    super::store::open_store(&target, &secrets, limit)?,
                    &row.folder,
                ))
            }
        }
    }

    /// The key of an encrypted space, from the cache or the stored
    /// passphrase.
    pub(crate) async fn space_key(
        &self,
        row: &SpaceRow,
        file: &SpaceFile,
    ) -> Result<Option<SpaceKey>> {
        if file.locked() != row.encrypted {
            // Another computer added or removed the passphrase.
            self.db
                .set_place_encrypted(row.place, file.locked())
                .await?;
        }
        if file.kdf.is_none() {
            return Ok(None);
        }
        if let Some(k) = lock(&self.sync.keys).get(&row.id) {
            return Ok(Some(k.clone()));
        }
        let pass = if file.locked() {
            self.space_passphrase(row)
                .ok_or(SyncError::PassphraseNeeded)?
        } else {
            String::new()
        };
        match file.open_key(&pass).await {
            Ok(Some(key)) => {
                lock(&self.sync.rejected).remove(&row.id);
                lock(&self.sync.keys).insert(row.id, key.clone());
                Ok(Some(key))
            }
            Err(CoreError::Sync(SyncError::WrongPassphrase)) => {
                lock(&self.sync.rejected).insert(row.id);
                Err(SyncError::WrongPassphrase.into())
            }
            other => other,
        }
    }

    pub(crate) async fn open_space(&self, row: SpaceRow) -> Result<Open> {
        let store = self.space_store(&row).await?;
        let bytes = store
            .read(SPACE_FILE)
            .await?
            .ok_or(SyncError::Unreachable("space.toml is missing".into()))?;
        let file = parse_space_file(&bytes)?;
        if file.space_id != row.space_id {
            return Err(SyncError::SpaceNotFound.into());
        }
        let key = self.space_key(&row, &file).await?;
        Ok(Open {
            row,
            store,
            key,
            mixed: file.mixed,
            me: self.install,
            device: self.device_name().await?,
        })
    }

    /// Syncs every space now. Spaces that fail report through
    /// [`EngineEvent::SyncFailed`] and their `last_error`.
    pub async fn sync_now(&self) -> Result<Vec<SyncReport>> {
        let _guard = self.sync.running.lock().await;
        if !self.sync_enabled().await? {
            return Ok(Vec::new());
        }
        let mut spaces = self.db.sync_spaces().await?;
        spaces.retain(|s| s.active);
        if spaces.is_empty() {
            return Ok(Vec::new());
        }
        // Changes of this session plus those an earlier one left.
        let mut dirty: BTreeSet<ModelId> = std::mem::take(&mut *lock(&self.sync.dirty))
            .into_iter()
            .collect();
        dirty.extend(self.db.sync_dirty().await?);
        if !self
            .sync
            .reconciled
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            // A crash can lose the dirty marks of the last seconds; the
            // change times still tell.
            let since: i64 = self
                .db
                .sync_meta("captured_at")
                .await?
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            for s in &spaces {
                for (lib, _) in self.db.sync_links(s.id).await? {
                    dirty.extend(self.db.models_changed_since(lib, since).await?);
                }
            }
        }
        let started = now_ms();
        let mut hlc = self.hlc().await?;
        let mut reports = Vec::new();
        let mut all_ok = true;
        for row in spaces {
            let id = row.id;
            let _ = self.events.send(EngineEvent::SyncStarted { space: id });
            let res = match self.open_space(row).await {
                Ok(open) => self.sync_space(&open, &dirty, &mut hlc).await,
                Err(e) => Err(e),
            };
            match res {
                Ok(r) => {
                    self.db
                        .set_space_result(id, Some(now_ms()), r.warning.as_deref())
                        .await?;
                    let _ = self.events.send(EngineEvent::SyncFinished {
                        space: id,
                        sent: r.sent,
                        applied: r.applied,
                    });
                    if r.parked > 0 {
                        let _ = self.events.send(EngineEvent::SyncParked {
                            space: id,
                            count: r.parked,
                        });
                    }
                    reports.push(r);
                }
                Err(e) => {
                    all_ok = false;
                    tracing::warn!(space = id, error = %e, "sync failed");
                    self.db
                        .set_space_result(id, None, Some(&e.to_string()))
                        .await?;
                    let _ = self.events.send(EngineEvent::SyncFailed {
                        space: id,
                        error: Arc::new(crate::scan::clone_error(&e)),
                    });
                }
            }
        }
        self.save_hlc(&hlc).await?;
        if all_ok {
            let ids: Vec<ModelId> = dirty.into_iter().collect();
            self.db.clear_sync_dirty(&ids).await?;
            self.db
                .set_sync_meta("captured_at", &started.to_string())
                .await?;
        } else {
            let ids: Vec<ModelId> = dirty.into_iter().collect();
            self.db.mark_sync_dirty(&ids).await?;
        }
        Ok(reports)
    }

    async fn sync_space(
        &self,
        open: &Open,
        dirty: &BTreeSet<ModelId>,
        hlc: &mut Hlc,
    ) -> Result<SyncReport> {
        let space = open.row.id;
        let mut report = SyncReport {
            space,
            ..SyncReport::default()
        };
        // 1. Publish.
        let captured = self.capture(open, dirty, hlc).await?;
        report.sent = captured.records.len();
        self.publish(open, captured).await?;
        self.write_device(open).await?;
        // 2. Read the others.
        let mut touched = Touched::default();
        let installs = open.store.list_dirs("installs").await?;
        for name in installs {
            let Ok(other) = Uuid::parse_str(&name) else {
                continue;
            };
            if other == open.me {
                continue;
            }
            match self.read_install(open, other, hlc, &mut touched).await {
                Ok(n) => report.applied += n,
                Err(
                    e @ CoreError::Sync(
                        SyncError::Truncated | SyncError::Corrupt | SyncError::NewerFormat(_),
                    ),
                ) => {
                    // That install's next batch is unreadable: stop reading
                    // it for now, keep the cursor, report it.
                    tracing::warn!(install = %other, error = %e, "skipping an unreadable sync batch");
                    let _ = self.events.send(EngineEvent::SyncFailed {
                        space,
                        error: Arc::new(crate::scan::clone_error(&e)),
                    });
                    report.warning = Some(e.to_string());
                }
                Err(e) => return Err(e),
            }
        }
        // 3. Bring local data up to date.
        report.history = touched.losers.len();
        self.apply_touched(open, touched).await?;
        // 3b. Re-point merged fake models' ids at the model they went into.
        // After reading, so the target's rows hold every edit seen so far.
        let mut repointed = self.capture_merged_fakes(open, hlc).await?;
        report.sent += repointed.records.len();
        let folded = std::mem::take(&mut repointed.folded);
        self.publish(open, repointed).await?;
        // The gone model's id, now published as the model it went into, is
        // folded into that model's id here too, as other installs do.
        for (alias, winner) in folded {
            self.merge_ids(space, alias, winner).await?;
        }
        report.parked = self.db.parked(space).await?.len();
        // 4. Compact.
        let row = self
            .db
            .sync_space(space)
            .await?
            .ok_or(SyncError::SpaceNotFound)?;
        let threshold = match self
            .sync
            .snapshot_after
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            0 => SNAPSHOT_AFTER,
            n => n,
        };
        if row.since_snap >= threshold {
            self.compact(open, &row).await?;
        }
        Ok(report)
    }

    // ---------------------------------------------------------------
    // Capture and publish
    // ---------------------------------------------------------------

    pub(crate) async fn capture(
        &self,
        open: &Open,
        dirty: &BTreeSet<ModelId>,
        hlc: &mut Hlc,
    ) -> Result<Captured> {
        let space = open.row.id;
        let now = now_ms();
        let mut out = Captured::default();

        // Collections first: memberships refer to their sync ids.
        let (ctx, local_colls) = self.model_ctx(space).await?;
        let mapped_colls: HashSet<Uuid> = self
            .db
            .collection_maps(space)
            .await?
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        let published: Vec<FieldRow> = self
            .db
            .space_fields(space)
            .await?
            .into_iter()
            .filter(|r| match Key::parse(&r.key) {
                // Only collections this install has had can be deleted by it.
                Some(Key::Collection { id, .. }) => mapped_colls.contains(&id),
                _ => false,
            })
            .collect();
        let current = state::collection_state(&local_colls, now);
        for ch in state::diff(&published, &current) {
            out.push(None, &ch, hlc, now);
        }
        // The filament drawer: install-wide, in every space.
        let drawer = self.db.drawer().await?;
        let events = self.db.drawer_events().await?;
        let tombs = self.db.drawer_tombstones().await?;
        let drawer_published: Vec<FieldRow> = self
            .db
            .space_fields(space)
            .await?
            .into_iter()
            .filter(|r| match Key::parse(&r.key) {
                // A row only counts as deleted here when this install deleted
                // it, never because it hasn't been applied yet.
                Some(
                    Key::Filament { id, .. } | Key::Spool { id, .. } | Key::SpoolEvent { id, .. },
                ) => tombs.contains(&id),
                _ => false,
            })
            .collect();
        let drawer_now = state::drawer_state(&drawer, &events);
        let drawer_rows: Vec<FieldRow> = self
            .db
            .space_fields(space)
            .await?
            .into_iter()
            .filter(|r| Key::parse(&r.key).is_some_and(|k| k.is_drawer()))
            .collect();
        for ch in state::diff(&drawer_rows, &drawer_now)
            .into_iter()
            .filter(|c| drawer_now.contains_key(&c.key))
            .chain(
                state::diff(&drawer_published, &state::ModelState::new())
                    .into_iter()
                    .filter(|c| !drawer_now.contains_key(&c.key)),
            )
        {
            out.push(None, &ch, hlc, now);
        }
        // Printers and maintenance: install-wide, in every space.
        let devices = self.db.maintenance_data().await?;
        let dev_tombs = self.db.printer_tombstones().await?;
        let mut dev_now = super::printers::device_state(&devices);
        let dev_rows: Vec<FieldRow> = self
            .db
            .space_fields(space)
            .await?
            .into_iter()
            .filter(|r| Key::parse(&r.key).is_some_and(|k| k.is_device()))
            .collect();
        super::printers::match_rows_without_build(&mut dev_now, &dev_rows);
        let dev_deleted = super::printers::deleted_here(&dev_rows, &dev_tombs);
        for ch in state::diff(&dev_rows, &dev_now)
            .into_iter()
            .filter(|c| dev_now.contains_key(&c.key))
            .chain(
                state::diff(&dev_deleted, &state::ModelState::new())
                    .into_iter()
                    .filter(|c| !dev_now.contains_key(&c.key)),
            )
        {
            out.push(None, &ch, hlc, now);
        }
        // Each changed model under its own sync id.
        for &id in dirty {
            self.capture_model(open, &ctx, id, None, &mut out, hlc, now)
                .await?;
        }
        Ok(out)
    }

    /// Library links and collection sync ids, for capturing models; also
    /// the local collections by sync id and name.
    async fn model_ctx(&self, space: i64) -> Result<(ModelCtx, Vec<(Uuid, String)>)> {
        let links: HashMap<LibraryId, Uuid> =
            self.db.sync_links(space).await?.into_iter().collect();
        let mut coll_ids: HashMap<CollectionId, Uuid> = HashMap::new();
        let mut local_colls = Vec::new();
        for c in self.db.collections().await? {
            let sid = self.db.collection_sync_id(space, c.id).await?;
            coll_ids.insert(c.id, sid);
            local_colls.push((sid, c.name));
        }
        let local_coll_sids = coll_ids.values().copied().collect();
        Ok((
            ModelCtx {
                links,
                coll_ids,
                local_coll_sids,
            },
            local_colls,
        ))
    }

    /// For each model a merged fake sliced model went into: its state
    /// under the fake's sync id, so other installs match that id to it
    /// and fold it in (`match_identity`) instead of listing it as on
    /// another computer. Only the keys the fold would otherwise get wrong
    /// are sent (see [`repoint_stamp`]).
    async fn capture_merged_fakes(&self, open: &Open, hlc: &mut Hlc) -> Result<Captured> {
        let space = open.row.id;
        let mut out = Captured::default();
        let leftovers = self.db.alias_leftovers(space).await?;
        if leftovers.is_empty() {
            return Ok(out);
        }
        let now = now_ms();
        let (ctx, _) = self.model_ctx(space).await?;
        for (alias, winner, model) in leftovers {
            self.capture_model(open, &ctx, model, Some((alias, winner)), &mut out, hlc, now)
                .await?;
        }
        Ok(out)
    }

    /// Captures one model's changes: under its own sync id, or with
    /// `alias` (alias, winner) under a merged fake's id.
    #[allow(clippy::too_many_arguments)]
    async fn capture_model(
        &self,
        open: &Open,
        ctx: &ModelCtx,
        id: ModelId,
        alias: Option<(Uuid, Uuid)>,
        out: &mut Captured,
        hlc: &mut Hlc,
        now: i64,
    ) -> Result<()> {
        let space = open.row.id;
        let ModelCtx {
            links,
            coll_ids,
            local_coll_sids,
        } = ctx;
        {
            let Some((lib, path, fps)) = self.db.model_identity(id).await? else {
                return Ok(());
            };
            let Some(&lib_sync) = links.get(&lib) else {
                return Ok(());
            };
            let Some(data) = self.db.model_data(id).await? else {
                return Ok(());
            };
            let org = self.db.organize(id).await?;
            let number = self.db.model_number(id).await?;
            let sid = match alias {
                Some((alias, _)) => alias,
                None => self.db.model_sync_id(space, lib_sync, id).await?,
            };
            let published: Vec<FieldRow> = self
                .db
                .model_fields(space, sid)
                .await?
                .into_iter()
                .filter(|r| match Key::parse(&r.key) {
                    Some(Key::Member { id, .. }) => local_coll_sids.contains(&id),
                    Some(_) => true,
                    None => false,
                })
                .collect();
            let by_key: HashMap<String, Value> = published
                .iter()
                .map(|r| (r.key.clone(), r.value.clone()))
                .collect();
            let photo_dir = self.db.photo_dir().to_path_buf();
            let mut uploads = Vec::new();
            let mut photo = |pid: PhotoId| -> Option<Value> {
                let (attempt, file) = data
                    .attempts
                    .iter()
                    .find_map(|a| a.photos.iter().find(|p| p.id == pid).map(|p| (a.id, p)))?;
                let key = Key::Photo {
                    lib: lib_sync,
                    model: sid,
                    attempt: attempt.0,
                    photo: pid.0,
                }
                .text();
                if let Some(v) = by_key.get(&key).filter(|v| !v.is_null()) {
                    return Some(v.clone());
                }
                let bytes = std::fs::read(&file.path).ok()?;
                let hash = format!("{:032x}", xxhash_rust::xxh3::xxh3_128(&bytes));
                let ext = file
                    .path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("jpg")
                    .to_owned();
                let name = file.path.file_name()?.to_str()?.to_owned();
                uploads.push((log::photo_path(&hash, &ext), file.path.clone()));
                let _ = &photo_dir;
                Some(json!({ "hash": hash, "ext": ext, "name": name }))
            };
            let identity = Identity { path, fps };
            let mut cur = state::model_state(
                lib_sync,
                sid,
                &data,
                org.map_or(0, |o| o.updated_at),
                number,
                &identity,
                coll_ids,
                &mut photo,
                now,
            );
            out.uploads.extend(uploads);
            let queued = self.db.queue_entry(id).await?;
            if let Some((e, links)) = &queued {
                // Attempts this install has, or has deleted (their links
                // went with them).
                let mut known: HashSet<Uuid> = data.attempts.iter().map(|a| a.id.0).collect();
                known.extend(published.iter().filter_map(|r| match Key::parse(&r.key) {
                    Some(Key::Attempt {
                        attempt,
                        field: AttemptField::Deleted,
                        ..
                    }) if r.value == json!(true) => Some(attempt),
                    _ => None,
                }));
                let mut counted: Vec<(Uuid, i64)> = links
                    .iter()
                    .map(|l| {
                        let at = data
                            .attempts
                            .iter()
                            .find(|a| a.id == *l)
                            .map_or(e.updated_at, |a| a.updated_at);
                        (l.0, at)
                    })
                    .collect();
                // Counted on an attempt this install doesn't have yet: it
                // waits for the attempt, it isn't uncounted.
                for r in &published {
                    if let Some(Key::QueueCount { attempt, .. }) = Key::parse(&r.key)
                        && r.value == json!(true)
                        && !known.contains(&attempt)
                    {
                        counted.push((attempt, r.stamp.wall_ms));
                    }
                }
                cur.extend(state::queue_state(lib_sync, sid, Some(e), &counted));
            }
            // A done entry purged at open: every install purges its own.
            let expired = queued.is_none() && state::queue_expired(&published, now - DONE_KEEP_MS);
            // Under a merged fake's id: the target's own rows, to stamp
            // against.
            let target_stamps: HashMap<String, Stamp> = match alias {
                Some((_, winner)) => self
                    .db
                    .model_fields(space, winner)
                    .await?
                    .into_iter()
                    .map(|r| (r.key, r.stamp))
                    .collect(),
                None => HashMap::new(),
            };
            let fake_stamps: HashMap<&str, Stamp> = published
                .iter()
                .map(|r| (r.key.as_str(), r.stamp))
                .collect();
            for ch in state::diff(&published, &cur) {
                if expired && matches!(ch.key, Key::Queue { .. } | Key::QueueCount { .. }) {
                    continue;
                }
                match alias {
                    None => out.push(Some(sid), &ch, hlc, now),
                    Some((_, winner)) => {
                        let fake = fake_stamps.get(ch.key.text().as_str()).copied();
                        let target = target_stamps
                            .get(&ch.key.with_model(winner).text())
                            .copied();
                        let identity = matches!(ch.key, Key::Identity { .. });
                        if let Some(stamp) = repoint_stamp(identity, fake, target, hlc, now) {
                            out.push_at(Some(sid), &ch, stamp);
                        }
                    }
                }
            }
            if let Some(pair) = alias {
                out.folded.push(pair);
            }
        }
        Ok(())
    }

    /// Writes captured records as batches, uploads new photos, and keeps
    /// the rows once written.
    async fn publish(&self, open: &Open, captured: Captured) -> Result<()> {
        let space = open.row.id;
        for (path, local) in &captured.uploads {
            let bytes = match tokio::fs::read(local).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(path = %local.display(), error = %e, "cannot read photo for sync");
                    continue;
                }
            };
            let bytes = match &open.key {
                Some(k) => crypto::seal(k, &bytes)?,
                None => bytes,
            };
            open.store.write_once(path, bytes).await?;
        }
        if captured.records.is_empty() {
            return Ok(());
        }
        let row = self
            .db
            .sync_space(space)
            .await?
            .ok_or(SyncError::SpaceNotFound)?;
        let mut seq = row.next_seq;
        let mut since = row.since_snap;
        let observed = self.db.sync_cursors(space).await?;
        let mut rows = captured.rows;
        for (chunk_no, chunk) in captured.records.chunks(BATCH_RECORDS).enumerate() {
            let batch = Batch {
                format: FORMAT,
                install: open.me,
                seq,
                observed: observed.clone(),
                records: chunk.to_vec(),
            };
            open.store
                .write(
                    &log::batch_path(open.me, seq),
                    log::encode(&batch, open.key.as_ref())?,
                )
                .await?;
            let start = chunk_no * BATCH_RECORDS;
            let end = (start + chunk.len()).min(rows.len());
            if let Some(stamped) = rows.get_mut(start..end) {
                for r in &mut *stamped {
                    r.seq = seq;
                }
                self.db.put_fields(space, stamped).await?;
            } else {
                // Can't happen (the chunks come from `rows`); if it did, the
                // rows would be published again next time, so say so.
                tracing::warn!(
                    start,
                    end,
                    rows = rows.len(),
                    "sync batch rows out of range; not stamped"
                );
            }
            since += chunk.len() as u64;
            seq += 1;
            self.db.set_space_seq(space, seq, since).await?;
        }
        Ok(())
    }

    async fn write_device(&self, open: &Open) -> Result<()> {
        let now = now_ms();
        let due = lock(&self.sync.device_written)
            .get(&open.row.id)
            .is_none_or(|at| now - at > DEVICE_REFRESH_MS);
        if !due {
            return Ok(());
        }
        let file = DeviceFile {
            name: open.device.clone(),
            app_version: crate::VERSION.to_owned(),
            last_seen: now,
        };
        let text = toml::to_string(&file).unwrap_or_default();
        open.store
            .write(&log::device_path(open.me), text.into_bytes())
            .await?;
        lock(&self.sync.device_written).insert(open.row.id, now);
        Ok(())
    }

    // ---------------------------------------------------------------
    // Reading other installs
    // ---------------------------------------------------------------

    /// Applies another install's new snapshot and batches. Returns how many
    /// records were taken.
    async fn read_install(
        &self,
        open: &Open,
        other: Uuid,
        hlc: &mut Hlc,
        touched: &mut Touched,
    ) -> Result<usize> {
        let space = open.row.id;
        let cursor = self
            .db
            .sync_cursors(space)
            .await?
            .get(&other)
            .copied()
            .unwrap_or(0);
        let logs: Vec<u64> = {
            let mut v: Vec<u64> = open
                .store
                .list(&log::log_dir(other))
                .await?
                .iter()
                .filter_map(|n| log::parse_seq(n, "chg"))
                .filter(|s| *s > cursor)
                .collect();
            v.sort_unstable();
            v
        };
        let snaps: Vec<u64> = open
            .store
            .list(&log::snap_dir(other))
            .await?
            .iter()
            .filter_map(|n| log::parse_seq(n, "snap"))
            .collect();
        let newest_snap = snaps.iter().copied().max().unwrap_or(0);
        let first_log = logs.first().copied();
        // Read the snapshot when batches we haven't seen are gone already.
        let need_snap = newest_snap > cursor && first_log.is_none_or(|f| f > cursor + 1);
        // Also without changes: its name and when it was last seen.
        self.read_device(open, other).await?;
        if logs.is_empty() && !need_snap {
            return Ok(0);
        }
        let mut taken = 0;
        let mut cursor = cursor;
        if need_snap {
            let bytes = open
                .store
                .read(&log::snap_path(other, newest_snap))
                .await?
                .ok_or(SyncError::Truncated)?;
            let snap = log::decode(&bytes, open.key.as_ref())?;
            taken += self.apply_batch(open, &snap, true, hlc, touched).await?;
            cursor = newest_snap;
            self.db.set_sync_cursor(space, other, cursor).await?;
        }
        for seq in logs.into_iter().filter(|s| *s > cursor) {
            let Some(bytes) = open.store.read(&log::batch_path(other, seq)).await? else {
                continue;
            };
            let batch = log::decode(&bytes, open.key.as_ref())?;
            if batch.install != other || batch.seq != seq {
                return Err(SyncError::Corrupt.into());
            }
            taken += self.apply_batch(open, &batch, false, hlc, touched).await?;
            self.db.set_sync_cursor(space, other, seq).await?;
        }
        Ok(taken)
    }

    async fn read_device(&self, open: &Open, other: Uuid) -> Result<()> {
        let Some(bytes) = open.store.read(&log::device_path(other)).await? else {
            return Ok(());
        };
        let Ok(file) = toml::from_str::<DeviceFile>(&String::from_utf8_lossy(&bytes)) else {
            return Ok(());
        };
        self.db
            .upsert_device(
                open.row.id,
                &DeviceRow {
                    install: other,
                    name: file.name.chars().take(64).collect(),
                    app_version: file.app_version.chars().take(32).collect(),
                    last_seen: file.last_seen,
                },
            )
            .await
    }

    /// Merges one batch (or snapshot) into the field rows. Local data is
    /// brought up to date afterwards, per touched model
    /// ([`Engine::apply_touched`]). A snapshot holds everything its writer
    /// knew, other installs' changes included.
    async fn apply_batch(
        &self,
        open: &Open,
        batch: &Batch,
        snapshot: bool,
        hlc: &mut Hlc,
        touched: &mut Touched,
    ) -> Result<usize> {
        let space = open.row.id;
        // Records by (model sync id) so each model's rows load once.
        let mut groups: BTreeMap<Option<(Uuid, Uuid)>, Vec<&Record>> = BTreeMap::new();
        // An install whose clock runs far ahead would win every concurrent
        // edit and drag this clock along with it: its stamps are held to at
        // most a day ahead of ours (#154 F7).
        let now = crate::time::now_ms();
        let limit = now.saturating_add(crate::sync::log::MAX_CLOCK_LEAD_MS);
        // Values are bounded like a hand-edited sidecar's before anything
        // is stored (#208).
        let records: Vec<Record> = batch
            .records
            .iter()
            .filter_map(|r| {
                if r.stamp.wall_ms > limit {
                    tracing::warn!(install = %r.stamp.install, "a change from another install is stamped far in the future; holding it to a day ahead");
                }
                let rec = Record {
                    stamp: r.stamp.clamped(limit),
                    ..r.clone()
                };
                let clean = super::sanitize::record(rec, now);
                if clean.is_none() {
                    tracing::warn!(install = %r.stamp.install, "skipping a synced change no data could hold");
                }
                clean
            })
            .collect();
        for r in &records {
            hlc.observe(r.stamp);
            if r.stamp.install != batch.install && !snapshot {
                // A batch only carries its writer's own changes.
                continue;
            }
            groups.entry(r.key.model()).or_default().push(r);
        }
        let mut taken = 0;
        for (model, recs) in groups {
            let (sid, existing): (Option<Uuid>, Vec<FieldRow>) = match model {
                Some((lib, m)) => {
                    let w = self.db.resolve_sync_id(space, lib, m).await?;
                    (Some(w), self.db.model_fields(space, w).await?)
                }
                None => (None, self.db.space_fields(space).await?),
            };
            let mut rows: HashMap<String, FieldRow> =
                existing.into_iter().map(|r| (r.key.clone(), r)).collect();
            let mut changed = Vec::new();
            for r in recs {
                let key = merge::canonical(&r.key, sid);
                let rec = Record {
                    key: key.clone(),
                    ..r.clone()
                };
                let text = key.text();
                let own = rec.stamp.install == batch.install;
                let writer = if own {
                    batch.install
                } else {
                    rec.stamp.install
                };
                let outcome = merge::decide(rows.get(&text), &rec, writer, &batch.observed);
                match outcome {
                    Outcome::Ignore => continue,
                    Outcome::Apply => {}
                    Outcome::ApplyKeepLoser { loser, loser_stamp } => {
                        touched.losers.push(Loser {
                            key: key.clone(),
                            value: loser,
                            stamp: loser_stamp,
                        });
                    }
                }
                // Where another install's change was first published isn't
                // known from a snapshot; 0 counts as seen by everyone.
                let row = merge::row_for(&rec, sid, if own { batch.seq } else { 0 });
                rows.insert(text, row.clone());
                changed.push(row);
                taken += 1;
                match (&key, model) {
                    (Key::Identity { lib, .. }, _) => {
                        touched.identities.insert((*lib, sid.unwrap_or_default()));
                    }
                    (Key::Collection { .. }, _) => touched.collections = true,
                    (k, _) if k.is_drawer() => touched.drawer = true,
                    (k, _) if k.is_device() => touched.devices = true,
                    (_, Some((lib, _))) => {
                        touched.models.insert((lib, sid.unwrap_or_default()));
                    }
                    _ => {}
                }
            }
            if !changed.is_empty() {
                self.db.put_fields(space, &changed).await?;
            }
        }
        Ok(taken)
    }

    // ---------------------------------------------------------------
    // Bringing local data up to date
    // ---------------------------------------------------------------

    async fn apply_touched(&self, open: &Open, mut touched: Touched) -> Result<()> {
        let space = open.row.id;
        let links: HashMap<Uuid, LibraryId> = self
            .db
            .sync_links(space)
            .await?
            .into_iter()
            .map(|(l, s)| (s, l))
            .collect();
        if touched.collections {
            self.apply_collections(space).await?;
        }
        // Before models, so recipes can link the filaments.
        if touched.drawer {
            self.apply_drawer(space).await?;
        }
        if touched.devices {
            self.apply_devices(space).await?;
        }
        // Matching: new identities, plus parked ones when asked (first
        // sync, a link, a scan).
        let rematch = lock(&self.sync.rematch).remove(&space);
        let mut to_match: BTreeSet<(Uuid, Uuid)> = touched.identities.clone();
        if rematch {
            to_match.extend(self.db.parked(space).await?);
            for lib_sync in links.keys() {
                for sid in self.unmapped_identities(space, *lib_sync).await? {
                    to_match.insert((*lib_sync, sid));
                }
            }
        }
        let mut indexes: HashMap<Uuid, LocalIndex> = HashMap::new();
        for (lib_sync, sid) in to_match {
            let Some(&lib) = links.get(&lib_sync) else {
                continue;
            };
            if let Some(winner) = self
                .match_identity(space, lib, lib_sync, sid, &mut indexes)
                .await?
            {
                touched.models.insert((lib_sync, winner));
            }
        }
        // History of kept losing edits.
        let me = open.me;
        for l in &touched.losers {
            let Some((lib_sync, sid)) = l.key.model() else {
                continue;
            };
            let Some((Some(model), _)) = self.db.sync_model(space, lib_sync, sid).await? else {
                continue;
            };
            let device = if l.stamp.install == me {
                open.device.clone()
            } else {
                self.device_of(space, l.stamp.install).await?
            };
            self.db
                .add_edit_history(model, &l.key.text(), &l.value, &device, l.stamp.wall_ms)
                .await?;
        }
        let mut lists = touched.collections;
        let mut models_changed = false;
        let mut queue_changed = false;
        for (lib_sync, sid) in touched.models {
            if !links.contains_key(&lib_sync) {
                continue;
            }
            let Some((Some(model), None)) = self.db.sync_model(space, lib_sync, sid).await? else {
                continue;
            };
            match self.rebuild(open, lib_sync, sid, model).await {
                Ok(r) => {
                    if r.queue {
                        queue_changed = true;
                        if !r.changed {
                            let _ = self.events.send(EngineEvent::ModelDataChanged(model));
                        }
                    }
                    if r.changed {
                        models_changed = true;
                        self.sidecars.queue(model);
                        let _ = self.events.send(EngineEvent::ModelDataChanged(model));
                    }
                    lists |= r.lists;
                }
                Err(e) => tracing::warn!(model = %model, error = %e, "could not apply synced data"),
            }
        }
        // Prints that arrived with this batch: link their spool usage.
        if models_changed && self.db.has_unlinked_uses().await? {
            self.apply_drawer(space).await?;
        }
        if lists {
            let _ = self.events.send(EngineEvent::OrganizeChanged);
        }
        if queue_changed {
            let _ = self.events.send(EngineEvent::QueueChanged);
        }
        Ok(())
    }

    async fn device_of(&self, space: i64, install: Uuid) -> Result<String> {
        Ok(self
            .db
            .sync_devices(space)
            .await?
            .into_iter()
            .find(|d| d.install == install)
            .map_or_else(|| "another device".into(), |d| d.name))
    }

    /// Identity rows of a library whose model has no local mapping yet.
    async fn unmapped_identities(&self, space: i64, lib_sync: Uuid) -> Result<Vec<Uuid>> {
        let mapped: HashSet<Uuid> = self
            .db
            .mapped_models(space, lib_sync)
            .await?
            .into_iter()
            .map(|(s, _)| s)
            .collect();
        let mut out = Vec::new();
        for r in self.db.identity_rows(space, lib_sync).await? {
            if let Some(Key::Identity { model, .. }) = Key::parse(&r.key)
                && !mapped.contains(&model)
            {
                out.push(model);
            }
        }
        Ok(out)
    }

    /// Maps sync id `sid` to a local model if one matches. Returns the
    /// winning sync id when a model's data should be rebuilt.
    async fn match_identity(
        &self,
        space: i64,
        lib: LibraryId,
        lib_sync: Uuid,
        sid: Uuid,
        indexes: &mut HashMap<Uuid, LocalIndex>,
    ) -> Result<Option<Uuid>> {
        let sid = self.db.resolve_sync_id(space, lib_sync, sid).await?;
        if let Some((Some(_), _)) = self.db.sync_model(space, lib_sync, sid).await? {
            return Ok(Some(sid));
        }
        let key = Key::Identity {
            lib: lib_sync,
            model: sid,
        };
        let Some(row) = self.db.sync_field(space, &key.text()).await? else {
            return Ok(None);
        };
        let Some(identity) = Identity::from_value(&row.value) else {
            return Ok(None);
        };
        if let std::collections::hash_map::Entry::Vacant(slot) = indexes.entry(lib_sync) {
            let models = self.db.library_identities(lib).await?;
            slot.insert(LocalIndex::new(&models));
        }
        let Some(local) = indexes[&lib_sync].match_model(&identity) else {
            // Not on this computer: parked until a scan finds it.
            self.db.map_model(space, lib_sync, sid, None).await?;
            return Ok(None);
        };
        let own = self.db.model_sync_id(space, lib_sync, local).await?;
        if own == sid {
            return Ok(Some(sid));
        }
        // The same model under two ids: the smaller id wins everywhere.
        let (win, lose) = super::identity::winner(own, sid);
        self.db.map_model(space, lib_sync, win, Some(local)).await?;
        self.db.set_alias(space, lib_sync, lose, win).await?;
        self.merge_ids(space, lose, win).await?;
        Ok(Some(win))
    }

    /// Moves the rows of a losing model sync id to the winner (newest
    /// stamp per key).
    async fn merge_ids(&self, space: i64, lose: Uuid, win: Uuid) -> Result<()> {
        let theirs = self.db.model_fields(space, lose).await?;
        if theirs.is_empty() {
            return Ok(());
        }
        let mut mine: HashMap<String, FieldRow> = self
            .db
            .model_fields(space, win)
            .await?
            .into_iter()
            .map(|r| (r.key.clone(), r))
            .collect();
        let mut out = Vec::new();
        let mut old_keys = Vec::new();
        for r in theirs {
            old_keys.push(r.key.clone());
            let Some(key) = Key::parse(&r.key) else {
                continue;
            };
            let moved = FieldRow {
                key: key.with_model(win).text(),
                model: Some(win),
                ..r
            };
            let merged = match mine.remove(&moved.key) {
                Some(m) => merge::newer(m, moved),
                None => moved,
            };
            out.push(merged);
        }
        self.db.delete_fields(space, &old_keys).await?;
        self.db.put_fields(space, &out).await?;
        Ok(())
    }

    /// Brings the local drawer in line with the merged rows of `space`.
    async fn apply_drawer(&self, space: i64) -> Result<()> {
        use super::log::{FilamentField as Ff, SpoolEventField as Ef, SpoolField as Sf};
        use crate::db::filament::DrawerApply;
        use crate::filament::{EventKind, Filament, Spool, SpoolEvent, StockRule, parse_color};
        use crate::ids::{FilamentId, SpoolEventId, SpoolId};
        use crate::model_data::Material;

        type Fields<F> = BTreeMap<Uuid, (BTreeMap<F, Value>, i64)>;
        let mut fil: Fields<Ff> = BTreeMap::new();
        let mut spo: Fields<Sf> = BTreeMap::new();
        let mut eve: Fields<Ef> = BTreeMap::new();
        for r in self.db.space_fields(space).await? {
            let at = r.stamp.wall_ms;
            let slot = match Key::parse(&r.key) {
                Some(Key::Filament { id, field }) => {
                    let e = fil.entry(id).or_default();
                    e.0.insert(field, r.value);
                    &mut e.1
                }
                Some(Key::Spool { id, field }) => {
                    let e = spo.entry(id).or_default();
                    e.0.insert(field, r.value);
                    &mut e.1
                }
                Some(Key::SpoolEvent { id, field }) => {
                    let e = eve.entry(id).or_default();
                    e.0.insert(field, r.value);
                    &mut e.1
                }
                _ => continue,
            };
            *slot = (*slot).max(at);
        }
        let u32v = |v: Option<&Value>| {
            v.and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
        };
        let strv = |v: Option<&Value>| v.and_then(Value::as_str).unwrap_or_default().to_owned();
        let uuidv = |v: Option<&Value>| {
            v.and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
        };
        fn deleted<F: Ord>(m: &BTreeMap<F, Value>, k: F) -> bool {
            m.get(&k) == Some(&json!(true))
        }
        let mut changed = false;
        // Deletions first, children before parents.
        for (id, (m, _)) in &eve {
            if deleted(m, Ef::Deleted) {
                changed |= self
                    .db
                    .apply_drawer(DrawerApply::DeleteEvent(SpoolEventId(*id)))
                    .await?;
            }
        }
        for (id, (m, _)) in &spo {
            if deleted(m, Sf::Deleted) {
                changed |= self
                    .db
                    .apply_drawer(DrawerApply::DeleteSpool(SpoolId(*id)))
                    .await?;
            }
        }
        for (id, (m, _)) in &fil {
            if deleted(m, Ff::Deleted) {
                changed |= self
                    .db
                    .apply_drawer(DrawerApply::DeleteFilament(FilamentId(*id)))
                    .await?;
            }
        }
        // Then what exists, parents before children, where it differs.
        let local = self.db.drawer().await?;
        for (id, (m, at)) in &fil {
            if deleted(m, Ff::Deleted) {
                continue;
            }
            let Some(material) = m
                .get(&Ff::Material)
                .and_then(Value::as_str)
                .and_then(Material::parse)
            else {
                continue;
            };
            let rule = m.get(&Ff::Rule).and_then(|v| {
                StockRule::from_parts(v.get("kind")?.as_str(), v.get("value")?.as_i64())
            });
            #[expect(clippy::cast_possible_truncation, reason = "diameters are a few mm")]
            let diameter = m
                .get(&Ff::DiameterMm)
                .and_then(Value::as_f64)
                .map_or(crate::filament::DEFAULT_DIAMETER_MM, |d| d as f32);
            let f = Filament {
                id: FilamentId(*id),
                brand: strv(m.get(&Ff::Brand)),
                name: strv(m.get(&Ff::Name)),
                material,
                color: m
                    .get(&Ff::Color)
                    .and_then(Value::as_str)
                    .and_then(parse_color),
                diameter_mm: diameter,
                net_g: u32v(m.get(&Ff::NetG)).unwrap_or(crate::filament::DEFAULT_NET_G),
                tare_g: u32v(m.get(&Ff::TareG)),
                notes: strv(m.get(&Ff::Notes)),
                rule,
                archived: m.get(&Ff::Archived) == Some(&json!(true)),
                updated_at: *at,
            };
            let same = local
                .iter()
                .find(|l| l.filament.id == f.id)
                .is_some_and(|l| {
                    Filament {
                        updated_at: f.updated_at,
                        ..l.filament.clone()
                    } == f
                });
            if f.validate().is_err() {
                tracing::debug!(id = %id, "synced filament not applied: out of range");
                continue;
            }
            if !same {
                changed |= self.db.apply_drawer(DrawerApply::Filament(&f)).await?;
            }
        }
        let local_spools: HashMap<SpoolId, Spool> = local
            .iter()
            .flat_map(|f| f.spools.iter().map(|s| (s.spool.id, s.spool.clone())))
            .collect();
        for (id, (m, at)) in &spo {
            if deleted(m, Sf::Deleted) {
                continue;
            }
            let (Some(filament), Some(number), Some(net)) = (
                uuidv(m.get(&Sf::Filament)),
                u32v(m.get(&Sf::Number)),
                u32v(m.get(&Sf::NetG)),
            ) else {
                continue;
            };
            let s = Spool {
                id: SpoolId(*id),
                filament: FilamentId(filament),
                number,
                net_g: net,
                tare_g: u32v(m.get(&Sf::TareG)),
                location: strv(m.get(&Sf::Location)),
                added_at: m.get(&Sf::AddedAt).and_then(Value::as_i64).unwrap_or(0),
                opened: m.get(&Sf::Opened) == Some(&json!(true)),
                last_dried: m.get(&Sf::LastDried).and_then(Value::as_i64),
                used_up_at: m.get(&Sf::UsedUpAt).and_then(Value::as_i64),
                updated_at: *at,
            };
            let same = local_spools.get(&s.id).is_some_and(|l| {
                Spool {
                    updated_at: s.updated_at,
                    ..l.clone()
                } == s
            });
            if s.validate().is_err() {
                tracing::debug!(id = %id, "synced spool not applied: out of range");
                continue;
            }
            if !same {
                changed |= self.db.apply_drawer(DrawerApply::Spool(&s)).await?;
            }
        }
        let local_events: HashMap<SpoolEventId, SpoolEvent> = self
            .db
            .drawer_events()
            .await?
            .into_iter()
            .map(|e| (e.id, e))
            .collect();
        for (id, (m, at)) in &eve {
            if deleted(m, Ef::Deleted) {
                continue;
            }
            let (Some(spool), Some(when), Some(kind)) = (
                uuidv(m.get(&Ef::Spool)),
                m.get(&Ef::At).and_then(Value::as_i64),
                m.get(&Ef::Kind).and_then(Value::as_str),
            ) else {
                continue;
            };
            let grams = m.get(&Ef::Grams).and_then(Value::as_i64).unwrap_or(0);
            let g32 = u32::try_from(grams.max(0)).unwrap_or(0);
            let kind = match kind {
                "weigh_in" => EventKind::WeighIn { remaining_g: g32 },
                "used" => EventKind::Used {
                    grams: g32,
                    attempt: AttemptId(uuidv(m.get(&Ef::Attempt)).unwrap_or_else(Uuid::nil)),
                },
                "adjust" => EventKind::Adjust {
                    grams: i32::try_from(grams).unwrap_or(0),
                },
                "dried" => EventKind::Dried,
                _ => continue,
            };
            let e = SpoolEvent {
                id: SpoolEventId(*id),
                spool: SpoolId(spool),
                at: when,
                kind,
                note: strv(m.get(&Ef::Note)),
                updated_at: *at,
            };
            let same = local_events.get(&e.id).is_some_and(|l| {
                SpoolEvent {
                    updated_at: e.updated_at,
                    ..l.clone()
                } == e
            });
            if !same {
                changed |= self.db.apply_drawer(DrawerApply::Event(&e)).await?;
            }
        }
        if changed {
            let _ = self.events.send(EngineEvent::FilamentChanged);
        }
        Ok(())
    }

    async fn apply_collections(&self, space: i64) -> Result<()> {
        let rows = self.db.space_fields(space).await?;
        let mut names: BTreeMap<Uuid, (Option<String>, bool)> = BTreeMap::new();
        for r in rows {
            match Key::parse(&r.key) {
                Some(Key::Collection {
                    id,
                    field: CollectionField::Name,
                }) => {
                    names.entry(id).or_default().0 = r.value.as_str().map(str::to_owned);
                }
                Some(Key::Collection {
                    id,
                    field: CollectionField::Deleted,
                }) => {
                    names.entry(id).or_default().1 = r.value == json!(true);
                }
                _ => {}
            }
        }
        let locals = self.db.collections().await?;
        for (sid, (name, deleted)) in names {
            let local = self.db.local_collection(space, sid).await?;
            let exists = local.and_then(|l| locals.iter().find(|c| c.id == l));
            if deleted {
                if let Some(c) = exists {
                    self.db.delete_collection(c.id).await?;
                }
                continue;
            }
            let Some(name) = name else { continue };
            match exists {
                Some(c) if c.name != name => {
                    if let Err(e) = self.db.rename_collection(c.id, &name).await {
                        tracing::warn!(error = %e, "could not rename a synced collection");
                    }
                }
                Some(_) => {}
                None => {
                    let key = crate::model_data::name_key(&name);
                    let found = locals
                        .iter()
                        .find(|c| crate::model_data::name_key(&c.name) == key)
                        .map(|c| c.id);
                    let id = match found {
                        Some(id) => id,
                        None => match self.db.create_collection(&name).await {
                            Ok(c) => c.id,
                            Err(e) => {
                                tracing::warn!(error = %e, "could not create a synced collection");
                                continue;
                            }
                        },
                    };
                    self.db.map_collection(space, sid, Some(id)).await?;
                }
            }
        }
        Ok(())
    }

    /// Writes what the rows of model sync id `sid` say into local model
    /// `model`, where it differs.
    async fn rebuild(
        &self,
        open: &Open,
        lib_sync: Uuid,
        sid: Uuid,
        model: ModelId,
    ) -> Result<Rebuilt> {
        let space = open.row.id;
        let rows = self.db.model_fields(space, sid).await?;
        let Some(current) = self.db.model_data(model).await? else {
            return Ok(Rebuilt::default());
        };
        let want = Wanted::from_rows(&rows);
        let mut out = Rebuilt::default();

        // Notes, source, tags, collections.
        let mut coll_names = Vec::new();
        let locals = self.db.collections().await?;
        for cid in &want.members {
            if let Some(local) = self.db.local_collection(space, *cid).await?
                && let Some(c) = locals.iter().find(|c| c.id == local)
            {
                coll_names.push(c.name.clone());
            }
        }
        let org = Organize {
            notes: want.notes.clone().unwrap_or_else(|| current.notes.clone()),
            source: want
                .source
                .clone()
                .unwrap_or_else(|| current.source.clone()),
            tags: want.tags.values().cloned().collect(),
            collections: coll_names,
            favourite: want.favourite.unwrap_or(current.favourite),
            updated_at: want.organize_at.max(1),
        };
        let cur_tags: BTreeSet<String> = current
            .tags
            .iter()
            .map(|t| crate::model_data::name_key(t))
            .collect();
        let want_tags: BTreeSet<String> = want.tags.keys().cloned().collect();
        let cur_colls: BTreeSet<String> =
            current.collections.iter().map(|c| c.name.clone()).collect();
        let want_colls: BTreeSet<String> = org.collections.iter().cloned().collect();
        if org.notes != current.notes
            || org.source != current.source
            || org.favourite != current.favourite
            || cur_tags != want_tags
            || cur_colls != want_colls
        {
            out.lists |= cur_tags != want_tags || cur_colls != want_colls;
            out.queue |= org.favourite != current.favourite;
            self.db.import_organize(model, &org).await?;
            out.changed = true;
        }

        // Recipe.
        match (&want.recipe, &current.recipe) {
            (WantRecipe::Deleted, Some(_)) => {
                self.db.set_recipe(model, None).await?;
                out.changed = true;
            }
            (WantRecipe::Set(r), cur) => {
                let same = cur.as_ref().is_some_and(|c| {
                    c.settings == r.settings
                        && c.required == r.required
                        && c.notes == r.notes
                        && c.parts == r.parts
                        && c.from_attempt == r.from_attempt
                });
                if !same {
                    match self.db.import_recipe(model, r).await {
                        Ok(()) => out.changed = true,
                        Err(e) => tracing::warn!(error = %e, "skipping an invalid synced recipe"),
                    }
                }
            }
            _ => {}
        }

        // Attempts and photos.
        for (aid, w) in &want.attempts {
            let cur = current.attempts.iter().find(|a| a.id.0 == *aid);
            if w.deleted {
                if cur.is_some() {
                    let (_, photos) = self.db.delete_attempt(AttemptId(*aid)).await?;
                    let paths: Vec<_> = photos.into_iter().map(|p| p.path).collect();
                    let _ =
                        tokio::task::spawn_blocking(move || crate::photos::set_aside_files(&paths))
                            .await;
                    out.changed = true;
                }
                continue;
            }
            let Some(a) = w.attempt(*aid) else { continue };
            let same = cur.is_some_and(|c| {
                c.printed_at == a.printed_at
                    && c.result == a.result
                    && c.settings == a.settings
                    && c.duration_min == a.duration_min
                    && c.notes == a.notes
                    && c.parts == a.parts
                    && c.sliced_from == a.sliced_from
            });
            if !same {
                if self.db.apply_attempt(model, &a).await? {
                    out.changed = true;
                } else {
                    continue;
                }
            }
            let have: HashSet<Uuid> = cur
                .map(|c| c.photos.iter().map(|p| p.id.0).collect())
                .unwrap_or_default();
            for (pid, photo) in &w.photos {
                match photo {
                    Some(p) if !have.contains(pid) => {
                        if self
                            .fetch_photo(open, AttemptId(*aid), PhotoId(*pid), p)
                            .await?
                        {
                            out.changed = true;
                        }
                    }
                    None if have.contains(pid) => {
                        if let Ok((_, r)) = self.db.remove_photo_row(PhotoId(*pid)).await {
                            let p = vec![r.path];
                            let _ = tokio::task::spawn_blocking(move || {
                                crate::photos::set_aside_files(&p)
                            })
                            .await;
                            out.changed = true;
                        }
                    }
                    _ => {}
                }
            }
        }

        // Print queue: after the attempts, so counted prints find theirs.
        let have = self.db.queue_entry(model).await?.is_some();
        let target = match &want.queue.deleted {
            Some(true) => have.then_some(None),
            Some(false) => want
                .queue
                .entry(model)
                // A done entry every install has purged stays purged.
                .filter(|_| have || !state::queue_expired(&rows, now_ms() - DONE_KEEP_MS))
                .map(Some),
            None => None,
        };
        if let Some(entry) = target {
            let counted: BTreeMap<AttemptId, bool> = want
                .queue
                .counted
                .iter()
                .map(|(a, on)| (AttemptId(*a), *on))
                .collect();
            let (changed, settled) = self
                .db
                .apply_synced_queue(model, entry.as_ref(), &counted)
                .await?;
            out.queue |= changed;
            if settled {
                self.mark_sync_dirty(model);
            }
        }

        // Catalogue number.
        if let Some((n, stamp)) = want.number {
            let lib = self
                .db
                .model_library(model)
                .await?
                .ok_or(CoreError::ModelNotFound)?;
            let cur = self.db.model_number(model).await?;
            if cur != Some(n) {
                match self.db.number_holder(lib, n).await? {
                    None => {
                        self.db.force_number(model, n).await?;
                        out.changed = true;
                    }
                    Some(holder) => {
                        let holder_stamp = self.number_stamp(space, lib_sync, holder).await?;
                        match merge::resolve_number(holder_stamp, stamp) {
                            NumberOutcome::HolderKeeps => {
                                // This model gets a new number, published as
                                // this install's change.
                                if cur.is_none() {
                                    self.db.renumber(model).await?;
                                }
                                self.mark_sync_dirty(model);
                            }
                            NumberOutcome::IncomingTakes => {
                                self.db.clear_number(holder).await?;
                                self.db.force_number(model, n).await?;
                                self.db.renumber(holder).await?;
                                self.mark_sync_dirty(holder);
                                self.sidecars.queue(holder);
                                let _ = self.events.send(EngineEvent::ModelDataChanged(holder));
                                out.changed = true;
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    async fn number_stamp(
        &self,
        space: i64,
        lib_sync: Uuid,
        model: ModelId,
    ) -> Result<Option<Stamp>> {
        let sid = self.db.model_sync_id(space, lib_sync, model).await?;
        let key = Key::Model {
            lib: lib_sync,
            model: sid,
            field: ModelField::Number,
        };
        Ok(self
            .db
            .sync_field(space, &key.text())
            .await?
            .map(|r| r.stamp))
    }

    /// Downloads a synced photo into the photo folder and records it.
    async fn fetch_photo(
        &self,
        open: &Open,
        attempt: AttemptId,
        photo: PhotoId,
        p: &WantPhoto,
    ) -> Result<bool> {
        let path = log::photo_path(&p.hash, &p.ext);
        let Some(bytes) = open.store.read(&path).await? else {
            tracing::info!(photo = %photo, "synced photo not uploaded yet");
            return Ok(false);
        };
        let bytes = match &open.key {
            Some(k) => match crypto::open(k, &bytes) {
                Ok(plain) => plain,
                // Uploaded before the space had a key.
                Err(_) if open.mixed => bytes,
                Err(e) => return Err(e.into()),
            },
            None => bytes,
        };
        let head = bytes.get(..32).unwrap_or(&bytes);
        if bytes.len() as u64 > crate::photos::MAX_PHOTO_BYTES
            || crate::photos::photo_extension(head).is_none()
        {
            return Ok(false);
        }
        let ext = crate::photos::photo_extension(head).unwrap_or("jpg");
        let name = format!("{photo}.{ext}");
        let dir = self.db.photo_dir().join(attempt.to_string());
        let dest = dir.join(&name);
        let write = {
            let dest = dest.clone();
            tokio::task::spawn_blocking(move || {
                std::fs::create_dir_all(&dir)?;
                crate::fsx::durable_write(&dest, &bytes, crate::fsx::Durability::UserData)
            })
        };
        match write.await {
            Ok(Ok(())) => {}
            Ok(Err(source)) => return Err(CoreError::Io { path: dest, source }),
            Err(_) => return Ok(false),
        }
        match self.db.add_photo_row(attempt, photo, &name).await {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::warn!(error = %e, "could not record a synced photo");
                let p = vec![dest];
                let _ = tokio::task::spawn_blocking(move || crate::photos::delete_files(&p)).await;
                Ok(false)
            }
        }
    }

    // ---------------------------------------------------------------
    // Compaction
    // ---------------------------------------------------------------

    /// Writes a snapshot of every field this install knows (whoever wrote
    /// it: ids merged on this install carry others' stamps) and removes
    /// its batches the previous snapshot already covered.
    pub(crate) async fn compact(&self, open: &Open, row: &SpaceRow) -> Result<()> {
        let space = row.id;
        let last = row.next_seq.saturating_sub(1);
        if last == 0 || last <= row.snap_seq {
            return Ok(());
        }
        let records: Vec<Record> = self
            .db
            .all_fields(space)
            .await?
            .into_iter()
            .filter_map(|r| {
                Some(Record {
                    stamp: r.stamp,
                    key: Key::parse(&r.key)?,
                    value: r.value,
                })
            })
            .collect();
        let snap = Batch {
            format: FORMAT,
            install: open.me,
            seq: last,
            observed: self.db.sync_cursors(space).await?,
            records,
        };
        open.store
            .write(
                &log::snap_path(open.me, last),
                log::encode(&snap, open.key.as_ref())?,
            )
            .await?;
        // Keep one generation back for installs reading right now.
        let prev = row.snap_seq;
        for name in open.store.list(&log::log_dir(open.me)).await? {
            if log::parse_seq(&name, "chg").is_some_and(|s| s <= prev) {
                open.store
                    .delete(&format!("{}/{name}", log::log_dir(open.me)))
                    .await?;
            }
        }
        for name in open.store.list(&log::snap_dir(open.me)).await? {
            if log::parse_seq(&name, "snap").is_some_and(|s| s < prev) {
                open.store
                    .delete(&format!("{}/{name}", log::snap_dir(open.me)))
                    .await?;
            }
        }
        self.db.set_space_snap(space, last).await?;
        Ok(())
    }
}

/// `<library>/.printdex/sync`
pub fn library_space_dir(root: &std::path::Path) -> std::path::PathBuf {
    root.join(".printdex").join("sync")
}

pub(crate) fn parse_space_file(bytes: &[u8]) -> Result<SpaceFile> {
    let file: SpaceFile =
        toml::from_str(&String::from_utf8_lossy(bytes)).map_err(|_| SyncError::Corrupt)?;
    if file.format > SPACE_FORMAT {
        return Err(SyncError::NewerFormat(file.format).into());
    }
    Ok(file)
}

/// What a capture found.
#[derive(Debug, Default)]
pub(crate) struct Captured {
    pub records: Vec<Record>,
    /// The rows they leave (seq filled in when written).
    pub rows: Vec<FieldRow>,
    /// Photos to upload: path in the space, local file.
    pub uploads: Vec<(String, std::path::PathBuf)>,
    /// Alias sync ids published as their winner (alias, winner): folded
    /// into the winner once written.
    pub folded: Vec<(Uuid, Uuid)>,
}

impl Captured {
    fn push(&mut self, model: Option<Uuid>, ch: &state::Change, hlc: &mut Hlc, now: i64) {
        self.push_at(model, ch, state::stamp(ch, hlc, now));
    }

    fn push_at(&mut self, model: Option<Uuid>, ch: &state::Change, stamp: Stamp) {
        let rec = Record {
            stamp,
            key: ch.key.clone(),
            value: ch.value.clone(),
        };
        self.rows.push(merge::row_for(&rec, model, 0));
        self.records.push(rec);
    }
}

/// What capturing a model needs to know about the space.
struct ModelCtx {
    links: HashMap<LibraryId, Uuid>,
    coll_ids: HashMap<CollectionId, Uuid>,
    local_coll_sids: HashSet<Uuid>,
}

/// The stamp a key of the target is republished with under a merged fake's
/// id, or `None` to leave the key out. `fake` and `target` are the stamps
/// of the key's rows under the fake's id and the target's id.
///
/// Every install folds the two ids by keeping the newer row per key
/// (`merge_ids`). So a key only needs sending when the fake's row would win
/// that fold: it is then sent with the smallest stamp that beats the fake's
/// row, never a fresh one, so an edit another install made to the target
/// meanwhile (stamped later) still wins. A key whose target row is already
/// newer, or that the fake never had, is left to the target's own row. The
/// identity always goes, since it is what makes other installs match the
/// fake's id to the target.
fn repoint_stamp(
    identity: bool,
    fake: Option<Stamp>,
    target: Option<Stamp>,
    hlc: &mut Hlc,
    now: i64,
) -> Option<Stamp> {
    let me = hlc.last().install;
    let after = |s: Stamp| match s.counter.checked_add(1) {
        Some(counter) => Stamp {
            counter,
            install: me,
            ..s
        },
        None => Stamp {
            wall_ms: s.wall_ms + 1,
            counter: 0,
            install: me,
        },
    };
    match (fake, target) {
        _ if identity => Some(fake.max(target).map_or_else(|| hlc.tick(now), after)),
        (Some(f), None) => Some(after(f)),
        (Some(f), Some(t)) if f > t => Some(after(f)),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct Touched {
    /// (library sync id, model sync id)
    models: BTreeSet<(Uuid, Uuid)>,
    identities: BTreeSet<(Uuid, Uuid)>,
    collections: bool,
    drawer: bool,
    devices: bool,
    losers: Vec<Loser>,
}

#[derive(Debug)]
struct Loser {
    key: Key,
    value: Value,
    stamp: Stamp,
}

#[derive(Debug, Default)]
struct Rebuilt {
    changed: bool,
    lists: bool,
    /// The queue entry, its counted prints or the star changed.
    queue: bool,
}

/// What a model's rows say about its queue entry.
#[derive(Debug, Default)]
struct WantQueue {
    /// `None` when the rows say nothing about it.
    deleted: Option<bool>,
    wanted: Option<u32>,
    position: Option<f64>,
    parts: Vec<String>,
    note: String,
    added_at: i64,
    done_at: Option<i64>,
    /// attempt → counted
    counted: BTreeMap<Uuid, bool>,
}

impl WantQueue {
    /// The entry, when the rows hold a whole one.
    fn entry(&self, model: ModelId) -> Option<QueueEntry> {
        Some(QueueEntry {
            model,
            wanted: self.wanted?,
            position: self.position.filter(|p| p.is_finite())?,
            parts: self.parts.clone(),
            note: self.note.clone(),
            added_at: self.added_at,
            done_at: self.done_at,
            updated_at: 0,
        })
    }
}

#[derive(Debug, Default)]
enum WantRecipe {
    #[default]
    Unknown,
    Deleted,
    Set(Box<Recipe>),
}

#[derive(Debug, Clone, PartialEq)]
struct WantPhoto {
    hash: String,
    ext: String,
}

#[derive(Debug, Default)]
struct WantAttempt {
    deleted: bool,
    printed_at: Option<i64>,
    result: Option<AttemptResult>,
    settings: PrintSettings,
    duration_min: Option<u32>,
    notes: String,
    parts: Vec<String>,
    sliced_from: Option<SlicedRef>,
    updated_at: i64,
    photos: BTreeMap<Uuid, Option<WantPhoto>>,
}

impl WantAttempt {
    fn attempt(&self, id: Uuid) -> Option<Attempt> {
        Some(Attempt {
            id: AttemptId(id),
            printed_at: self.printed_at?,
            result: self.result?,
            settings: self.settings.clone(),
            duration_min: self.duration_min,
            notes: self.notes.clone(),
            parts: self.parts.clone(),
            spools: Vec::new(),
            photos: Vec::new(),
            number: 0,
            updated_at: self.updated_at.max(1),
            // Applying a synced attempt never counts the queue down.
            queue_count: false,
            // One the database would refuse is left out, not the attempt.
            sliced_from: self.sliced_from.clone().filter(|r| r.validate().is_ok()),
            from_queue: false,
        })
    }
}

/// What a model's rows say it should look like.
#[derive(Debug, Default)]
struct Wanted {
    notes: Option<String>,
    source: Option<Option<String>>,
    /// name key → as typed
    tags: BTreeMap<String, String>,
    members: BTreeSet<Uuid>,
    favourite: Option<bool>,
    organize_at: i64,
    number: Option<(u32, Stamp)>,
    recipe: WantRecipe,
    attempts: BTreeMap<Uuid, WantAttempt>,
    queue: WantQueue,
}

impl Wanted {
    fn from_rows(rows: &[FieldRow]) -> Wanted {
        let mut w = Wanted::default();
        let mut recipe = Recipe::default();
        let mut recipe_deleted = None;
        let mut recipe_seen = false;
        for r in rows {
            let Some(key) = Key::parse(&r.key) else {
                continue;
            };
            let v = &r.value;
            match key {
                Key::Model { field, .. } => {
                    w.organize_at = w.organize_at.max(r.stamp.wall_ms);
                    match field {
                        ModelField::Notes => {
                            w.notes = Some(v.as_str().unwrap_or_default().to_owned())
                        }
                        ModelField::Source => w.source = Some(v.as_str().map(str::to_owned)),
                        ModelField::Number => {
                            if let Some(n) = v
                                .as_u64()
                                .and_then(|n| u32::try_from(n).ok())
                                .filter(|n| *n > 0)
                            {
                                w.number = Some((n, r.stamp));
                            }
                        }
                        ModelField::Favourite => w.favourite = v.as_bool(),
                    }
                }
                Key::Tag { tag, .. } => {
                    w.organize_at = w.organize_at.max(r.stamp.wall_ms);
                    if let Some(name) = v.as_str() {
                        w.tags.insert(tag, name.to_owned());
                    }
                }
                Key::Member { id, .. } => {
                    w.organize_at = w.organize_at.max(r.stamp.wall_ms);
                    if v == &json!(true) {
                        w.members.insert(id);
                    }
                }
                Key::Recipe { field, .. } => {
                    recipe.updated_at = recipe.updated_at.max(r.stamp.wall_ms);
                    match field {
                        RecipeField::Deleted => recipe_deleted = Some(v == &json!(true)),
                        RecipeField::Settings => {
                            recipe_seen = true;
                            recipe.settings = serde_json::from_value(v.clone()).unwrap_or_default();
                        }
                        RecipeField::Required => {
                            recipe_seen = true;
                            recipe.required = serde_json::from_value(v.clone()).unwrap_or_default();
                        }
                        RecipeField::Notes => {
                            recipe_seen = true;
                            recipe.notes = serde_json::from_value(v.clone()).unwrap_or_default();
                        }
                        RecipeField::Parts => {
                            recipe_seen = true;
                            recipe.parts = serde_json::from_value(v.clone()).unwrap_or_default();
                        }
                        RecipeField::FromAttempt => {
                            recipe.from_attempt = v
                                .as_str()
                                .and_then(|s| Uuid::parse_str(s).ok())
                                .map(AttemptId);
                        }
                        RecipeField::Filament => {
                            recipe.filament = v
                                .as_str()
                                .and_then(|s| Uuid::parse_str(s).ok())
                                .map(crate::ids::FilamentId);
                        }
                    }
                }
                Key::Attempt { attempt, field, .. } => {
                    let a = w.attempts.entry(attempt).or_default();
                    a.updated_at = a.updated_at.max(r.stamp.wall_ms);
                    match field {
                        AttemptField::Deleted => a.deleted = v == &json!(true),
                        AttemptField::PrintedAt => a.printed_at = v.as_i64(),
                        AttemptField::Result => a.result = serde_json::from_value(v.clone()).ok(),
                        AttemptField::Settings => {
                            a.settings = serde_json::from_value(v.clone()).unwrap_or_default();
                        }
                        AttemptField::DurationMin => {
                            a.duration_min = v.as_u64().and_then(|d| u32::try_from(d).ok());
                        }
                        AttemptField::Notes => a.notes = v.as_str().unwrap_or_default().to_owned(),
                        AttemptField::Parts => {
                            a.parts = serde_json::from_value(v.clone()).unwrap_or_default()
                        }
                        AttemptField::SlicedFrom => {
                            a.sliced_from = serde_json::from_value(v.clone()).ok().flatten();
                        }
                    }
                }
                Key::Photo { attempt, photo, .. } => {
                    let p = v.as_object().and_then(|o| {
                        let hash = o.get("hash")?.as_str()?;
                        let ext = o.get("ext")?.as_str()?;
                        // Only content hashes and image extensions, nothing
                        // that could leave the photos folder.
                        (hash.len() == 32
                            && hash.bytes().all(|b| b.is_ascii_hexdigit())
                            && matches!(ext, "png" | "jpg" | "webp"))
                        .then(|| WantPhoto {
                            hash: hash.to_owned(),
                            ext: ext.to_owned(),
                        })
                    });
                    w.attempts
                        .entry(attempt)
                        .or_default()
                        .photos
                        .insert(photo, p);
                }
                Key::Queue { field, .. } => {
                    let q = &mut w.queue;
                    match field {
                        QueueField::Deleted => q.deleted = v.as_bool(),
                        QueueField::Wanted => {
                            q.wanted = v.as_u64().and_then(|n| u32::try_from(n).ok());
                        }
                        QueueField::Position => q.position = v.as_f64(),
                        QueueField::Parts => {
                            q.parts = serde_json::from_value(v.clone()).unwrap_or_default();
                        }
                        QueueField::Note => q.note = v.as_str().unwrap_or_default().to_owned(),
                        QueueField::AddedAt => q.added_at = v.as_i64().unwrap_or(r.stamp.wall_ms),
                        QueueField::DoneAt => q.done_at = v.as_i64(),
                    }
                }
                Key::QueueCount { attempt, .. } => {
                    w.queue.counted.insert(attempt, v == &json!(true));
                }
                Key::Identity { .. }
                | Key::Collection { .. }
                | Key::Filament { .. }
                | Key::Spool { .. }
                | Key::SpoolEvent { .. }
                | Key::Device { .. } => {}
            }
        }
        w.recipe = match recipe_deleted {
            Some(true) => WantRecipe::Deleted,
            Some(false) | None if recipe_seen => WantRecipe::Set(Box::new(recipe)),
            _ => WantRecipe::Unknown,
        };
        w
    }
}

impl Db {
    /// Identity rows of library `lib_sync`.
    pub(crate) async fn identity_rows(&self, space: i64, lib_sync: Uuid) -> Result<Vec<FieldRow>> {
        let prefix = format!("{{\"identity\":{{\"lib\":\"{}\"", lib_sync.hyphenated());
        let all = self.space_identity_rows(space, &prefix).await?;
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Uuid = Uuid::from_u128(9);
    const OTHER: Uuid = Uuid::from_u128(5);

    fn at(wall_ms: i64, counter: u32) -> Stamp {
        Stamp {
            wall_ms,
            counter,
            install: OTHER,
        }
    }

    #[test]
    fn repoint_sends_only_what_the_fake_would_win() {
        let mut hlc = Hlc::new(ME, None);
        let next = |s: Stamp| Stamp {
            counter: s.counter + 1,
            install: ME,
            ..s
        };
        // The fake's row is newer: just past it, not a fresh stamp.
        assert_eq!(
            repoint_stamp(false, Some(at(200, 3)), Some(at(100, 0)), &mut hlc, 9_000),
            Some(next(at(200, 3)))
        );
        assert_eq!(
            repoint_stamp(false, Some(at(200, 3)), None, &mut hlc, 9_000),
            Some(next(at(200, 3)))
        );
        // The target's row is newer, or the fake never had the key.
        assert_eq!(
            repoint_stamp(false, Some(at(100, 0)), Some(at(200, 0)), &mut hlc, 9_000),
            None
        );
        assert_eq!(
            repoint_stamp(false, None, Some(at(200, 0)), &mut hlc, 9_000),
            None
        );
        assert_eq!(repoint_stamp(false, None, None, &mut hlc, 9_000), None);
        // The identity always goes, past both rows.
        assert_eq!(
            repoint_stamp(true, Some(at(100, 0)), Some(at(200, 0)), &mut hlc, 9_000),
            Some(next(at(200, 0)))
        );
        let fresh = repoint_stamp(true, None, None, &mut hlc, 9_000).unwrap();
        assert_eq!((fresh.wall_ms, fresh.install), (9_000, ME));
        // A full counter rolls over to the next millisecond.
        assert_eq!(
            repoint_stamp(false, Some(at(200, u32::MAX)), None, &mut hlc, 9_000),
            Some(Stamp {
                wall_ms: 201,
                counter: 0,
                install: ME
            })
        );
    }
}
