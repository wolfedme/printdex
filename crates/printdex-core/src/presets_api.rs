//! Slicer preset history on [`Engine`]: the capture pass, config folders,
//! listing, alerts (slicer presets design §6, §7).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use crate::db::presets::{
    AlertKind, AlertRow, NewVersion, PresetFilter, PresetKey, PresetListRow, RootOrigin, RootRow,
    VersionSource,
};
use crate::engine::Engine;
use crate::error::{CoreError, Result};
use crate::events::EngineEvent;
use crate::ids::{PresetId, PresetRootId, PresetVersionId};
use crate::presets::store::BlobStore;
use crate::presets::{
    Change, MAX_PRESET_BYTES, PresetEnv, PresetKind, Slicer, candidate_roots, change_list,
    left_behind, mass_deleted, parse_preset, thin,
};
use crate::time::now_ms;

/// Preset state shared by engine clones.
#[derive(Debug)]
pub struct PresetState {
    env: Mutex<PresetEnv>,
    /// Held for a whole pass, so passes never overlap.
    pub(crate) pass: tokio::sync::Mutex<()>,
    enabled: AtomicBool,
    /// Woken when the set of folders to watch changed.
    pub(crate) roots_changed: tokio::sync::Notify,
}

impl Default for PresetState {
    fn default() -> Self {
        PresetState {
            env: Mutex::new(PresetEnv::default()),
            pass: tokio::sync::Mutex::new(()),
            enabled: AtomicBool::new(true),
            roots_changed: tokio::sync::Notify::new(),
        }
    }
}

/// What one capture pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureSummary {
    pub new_versions: usize,
    pub deleted: usize,
    pub roots_gone: usize,
}

/// A config folder as Settings shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetRootView {
    pub id: PresetRootId,
    pub slicer: Slicer,
    pub path: PathBuf,
    pub added_by: RootOrigin,
    pub enabled: bool,
    /// Its `user/` folder is missing.
    pub gone: bool,
    /// Presets it has now (not deleted).
    pub presets: usize,
    /// Its folder is gone and more than one detected folder of the same
    /// slicer could take its history: the user picks one of these.
    /// Empty when there is nothing to choose.
    pub choices: Vec<PathBuf>,
}

/// One version of a preset, with what changed against the one before.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetVersionView {
    pub id: PresetVersionId,
    pub seen_at: i64,
    pub source: VersionSource,
    pub json_size: i64,
    /// At most [`CHANGES_SHOWN`] keys.
    pub changes: Vec<Change>,
    pub total_changes: usize,
}

/// Changed keys shown per version.
pub const CHANGES_SHOWN: usize = 20;

/// A preset file found in a pass.
#[derive(Debug)]
struct Found {
    key: PresetKey,
    json: PathBuf,
    /// JSON plus `.info` size.
    size: i64,
    /// Newer of the JSON and `.info` modified times, ms.
    mtime: i64,
}

fn mtime_ms(m: &std::fs::Metadata) -> i64 {
    m.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn i64_of(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Every preset file under `<root>/user/` (symlinks not followed, files
/// over [`MAX_PRESET_BYTES`] skipped), and each account's newest file time.
fn walk_root(root: PresetRootId, user_dir: &Path) -> (Vec<Found>, HashMap<String, i64>) {
    let mut found = Vec::new();
    let mut newest = HashMap::new();
    let Ok(accounts) = std::fs::read_dir(user_dir) else {
        return (found, newest);
    };
    for account in accounts.flatten() {
        if !account.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = account.file_name().to_string_lossy().into_owned();
        if let Ok(meta) = account.metadata() {
            newest.insert(name.clone(), mtime_ms(&meta));
        }
        for kind in PresetKind::ALL {
            let dir = account.path().join(kind.dir());
            walk_kind(&dir, &dir, &mut |rel, json, size, mtime| {
                let t = newest.entry(name.clone()).or_insert(0);
                *t = (*t).max(mtime);
                found.push(Found {
                    key: PresetKey {
                        root,
                        account: name.clone(),
                        kind,
                        rel_path: rel,
                    },
                    json,
                    size,
                    mtime,
                });
            });
        }
    }
    (found, newest)
}

fn walk_kind(base: &Path, dir: &Path, out: &mut dyn FnMut(String, PathBuf, i64, i64)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            walk_kind(base, &path, out);
            continue;
        }
        if !kind.is_file() || path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.len() > MAX_PRESET_BYTES {
            tracing::info!(path = %path.display(), "skipping an oversized preset file");
            continue;
        }
        let info = std::fs::symlink_metadata(path.with_extension("info"))
            .ok()
            .filter(std::fs::Metadata::is_file);
        let size = i64_of(meta.len()) + info.as_ref().map_or(0, |m| i64_of(m.len()));
        let mtime = mtime_ms(&meta).max(info.as_ref().map_or(0, mtime_ms));
        let Ok(rel) = path
            .with_extension("")
            .strip_prefix(base)
            .map(Path::to_path_buf)
        else {
            continue;
        };
        let rel = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        out(rel, path, size, mtime);
    }
}

/// The JSON and `.info` bytes of a preset file, read for a new version.
fn read_preset(json: &Path) -> Option<(Vec<u8>, Option<Vec<u8>>)> {
    let bytes = std::fs::read(json).ok()?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_PRESET_BYTES {
        return None;
    }
    let info = std::fs::read(json.with_extension("info"))
        .ok()
        .filter(|b| b.len() <= 64 * 1024);
    Some((bytes, info))
}

fn io_err(path: &Path) -> impl FnOnce(std::io::Error) -> CoreError + '_ {
    move |source| CoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

impl Engine {
    /// Where to look for slicer folders (tests point it at a temp home).
    pub fn set_preset_env(&self, env: PresetEnv) {
        *self
            .presets
            .env
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = env;
        self.presets.roots_changed.notify_one();
    }

    pub(crate) fn preset_env(&self) -> PresetEnv {
        self.presets
            .env
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Turns preset capture on or off (Settings › Presets). History stays.
    pub fn set_presets_enabled(&self, on: bool) {
        self.presets.enabled.store(on, Ordering::Relaxed);
        self.presets.roots_changed.notify_one();
    }

    pub fn presets_enabled(&self) -> bool {
        self.presets.enabled.load(Ordering::Relaxed)
    }

    pub(crate) fn blob_store(&self) -> BlobStore {
        BlobStore::new(&self.data_dir)
    }

    /// Detected config folders that exist now, added to the table.
    async fn sync_detected_roots(&self) -> Result<()> {
        let env = self.preset_env();
        let Some(home) = env.home else {
            return Ok(());
        };
        for d in candidate_roots(&home, env.appdata.as_deref(), env.os) {
            if d.path.join("user").is_dir() {
                self.db
                    .upsert_preset_root(d.slicer, &d.path, RootOrigin::Detected)
                    .await?;
            }
        }
        Ok(())
    }

    /// One capture pass over every enabled config folder.
    pub async fn capture_presets(&self) -> Result<CaptureSummary> {
        let _pass = self.presets.pass.lock().await;
        let mut summary = CaptureSummary::default();
        if !self.presets_enabled() {
            return Ok(summary);
        }
        self.sync_detected_roots().await?;
        self.repoint_moved_roots().await?;
        let now = now_ms();
        let mut changed = false;
        let mut touched: Vec<PresetId> = Vec::new();
        for root in self.db.preset_roots().await? {
            if !root.enabled {
                continue;
            }
            let r = self.capture_root(&root, now, &mut touched).await?;
            changed |= r.new_versions > 0 || r.deleted > 0 || r.roots_gone > 0;
            summary.new_versions += r.new_versions;
            summary.deleted += r.deleted;
            summary.roots_gone += r.roots_gone;
        }
        self.thin_presets(&touched).await?;
        self.close_settled_alerts(now).await?;
        if changed {
            let _ = self.events.send(EngineEvent::PresetsChanged);
        }
        Ok(summary)
    }

    async fn capture_root(
        &self,
        root: &RootRow,
        now: i64,
        touched: &mut Vec<PresetId>,
    ) -> Result<CaptureSummary> {
        let mut summary = CaptureSummary::default();
        let user_dir = root.path.join("user");
        let existing = self.db.presets_of(root.id).await?;
        let present: Vec<PresetId> = existing
            .iter()
            .filter(|p| p.deleted_at.is_none())
            .map(|p| p.id)
            .collect();
        if !user_dir.is_dir() {
            summary.roots_gone = 1;
            if root.gone_since.is_none() {
                self.db.set_preset_root_gone(root.id, Some(now)).await?;
                if root.added_by == RootOrigin::Detected && !present.is_empty() {
                    self.raise_alert(AlertKind::RootGone, root.id, None, None, &present, now)
                        .await?;
                }
            }
            return Ok(summary);
        }
        if root.gone_since.is_some() {
            self.db.set_preset_root_gone(root.id, None).await?;
            for a in self.db.open_preset_alerts().await? {
                if a.root == root.id && a.kind == AlertKind::RootGone {
                    self.db.close_preset_alert(a.id, now).await?;
                }
            }
        }
        let (rid, dir) = (root.id, user_dir.clone());
        let (found, newest) = tokio::task::spawn_blocking(move || walk_root(rid, &dir))
            .await
            .map_err(|e| CoreError::Io {
                path: user_dir.clone(),
                source: std::io::Error::other(e.to_string()),
            })?;
        let by_key: HashMap<&PresetKey, &crate::db::presets::PresetRow> =
            existing.iter().map(|p| (&p.key, p)).collect();
        let store = self.blob_store();
        let mut seen_keys: HashSet<PresetKey> = HashSet::new();
        let mut unchanged: Vec<PresetId> = Vec::new();
        for f in found {
            seen_keys.insert(f.key.clone());
            if let Some(p) = by_key.get(&f.key)
                && p.deleted_at.is_none()
                && p.file_size == f.size
                && p.file_mtime == f.mtime
            {
                unchanged.push(p.id);
                continue;
            }
            let json = f.json.clone();
            let read = tokio::task::spawn_blocking(move || read_preset(&json))
                .await
                .ok()
                .flatten();
            let Some((bytes, info)) = read else {
                continue;
            };
            let Some(meta) = parse_preset(&bytes) else {
                // Half-written or not a preset: try again next pass.
                continue;
            };
            let json_hash = store.put(&bytes).map_err(io_err(store.dir()))?;
            let info_hash = match &info {
                Some(b) => Some(store.put(b).map_err(io_err(store.dir()))?),
                None => None,
            };
            let (id, version) = self
                .db
                .record_preset_version(&NewVersion {
                    key: &f.key,
                    meta: &meta,
                    json_hash: &json_hash,
                    info_hash: info_hash.as_deref(),
                    json_size: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
                    file_size: f.size,
                    file_mtime: f.mtime,
                    source: VersionSource::Capture,
                    now,
                })
                .await?;
            if version.is_some() {
                summary.new_versions += 1;
                touched.push(id);
            }
        }
        self.db.mark_presets_seen(&unchanged, now).await?;
        // Gone files: deleted (half-written ones were seen above).
        let mut deleted_by_account: BTreeMap<String, Vec<PresetId>> = BTreeMap::new();
        for p in &existing {
            if p.deleted_at.is_none() && !seen_keys.contains(&p.key) {
                deleted_by_account
                    .entry(p.key.account.clone())
                    .or_default()
                    .push(p.id);
            }
        }
        for (account, ids) in &deleted_by_account {
            self.db.mark_presets_deleted(ids, now).await?;
            summary.deleted += ids.len();
            if mass_deleted(ids.len()) {
                self.raise_alert(AlertKind::Deleted, root.id, Some(account), None, ids, now)
                    .await?;
            }
        }
        self.check_left_behind(root.id, &newest, now).await?;
        Ok(summary)
    }

    /// Opens a "left behind" alert when the slicer moved to a new account
    /// folder and an older one has presets the new one lacks.
    async fn check_left_behind(
        &self,
        root: PresetRootId,
        newest: &HashMap<String, i64>,
        now: i64,
    ) -> Result<()> {
        let presets = self.db.presets_of(root).await?;
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for p in presets.iter().filter(|p| p.deleted_at.is_none()) {
            names
                .entry(p.key.account.clone())
                .or_default()
                .insert(format!("{}/{}", p.key.kind.dir(), p.name));
        }
        let mut accounts: Vec<_> = names
            .iter()
            .map(|(a, set)| (a.clone(), newest.get(a).copied().unwrap_or(0), set.clone()))
            .collect();
        // A new account folder with no presets yet (just signed in) is
        // the active one too, by its folder's time. Not "default": signing
        // out leaves the account's presets where they belong.
        for (a, t) in newest {
            if a != "default" && !names.contains_key(a) {
                accounts.push((a.clone(), *t, BTreeSet::new()));
            }
        }
        let Some((from, to, _)) = left_behind(&accounts) else {
            return Ok(());
        };
        let in_to = names.get(&to).cloned().unwrap_or_default();
        let ids: Vec<PresetId> = presets
            .iter()
            .filter(|p| {
                p.deleted_at.is_none()
                    && p.key.account == from
                    && !in_to.contains(&format!("{}/{}", p.key.kind.dir(), p.name))
            })
            .map(|p| p.id)
            .collect();
        // Raised once: open, or dismissed for these same presets. Only
        // presets that weren't in it yet raise it again.
        let earlier = self.db.preset_alerts_of(root).await?;
        let already = earlier.iter().any(|a| {
            a.kind == AlertKind::LeftBehind
                && a.from_account.as_deref() == Some(from.as_str())
                && a.to_account.as_deref() == Some(to.as_str())
                && (a.closed_at.is_none() || ids.iter().all(|id| a.presets.contains(id)))
        });
        if already || ids.is_empty() {
            return Ok(());
        }
        self.raise_alert(
            AlertKind::LeftBehind,
            root,
            Some(&from),
            Some(&to),
            &ids,
            now,
        )
        .await
    }

    async fn raise_alert(
        &self,
        kind: AlertKind,
        root: PresetRootId,
        from: Option<&str>,
        to: Option<&str>,
        ids: &[PresetId],
        now: i64,
    ) -> Result<()> {
        let alert = self
            .db
            .open_preset_alert(kind, root, from, to, ids, now)
            .await?;
        tracing::warn!(?kind, count = ids.len(), "slicer presets need attention");
        let _ = self.events.send(EngineEvent::PresetAlert(alert));
        Ok(())
    }

    /// Closes "deleted" alerts whose presets are all back.
    async fn close_settled_alerts(&self, now: i64) -> Result<()> {
        for a in self.db.open_preset_alerts().await? {
            if a.kind != AlertKind::Deleted {
                continue;
            }
            let mut all_back = true;
            for id in &a.presets {
                if self
                    .db
                    .preset(*id)
                    .await?
                    .is_none_or(|p| p.deleted_at.is_some())
                {
                    all_back = false;
                    break;
                }
            }
            if all_back {
                self.db.close_preset_alert(a.id, now).await?;
            }
        }
        Ok(())
    }

    /// Thins the history of presets that just got a version, and removes
    /// blobs nothing points to any more.
    async fn thin_presets(&self, touched: &[PresetId]) -> Result<()> {
        let mut dropped = Vec::new();
        for id in touched {
            let versions = self.db.preset_versions(*id).await?;
            let pairs: Vec<(i64, PresetVersionId)> =
                versions.iter().map(|v| (v.seen_at, v.id)).collect();
            dropped.extend(thin(&pairs));
        }
        if dropped.is_empty() {
            return Ok(());
        }
        self.db.drop_preset_versions(&dropped).await?;
        let keep = self.db.preset_blob_hashes().await?;
        let store = self.blob_store();
        tokio::task::spawn_blocking(move || store.gc(&keep))
            .await
            .map_err(|e| CoreError::Io {
                path: PathBuf::new(),
                source: std::io::Error::other(e.to_string()),
            })?
            .map_err(io_err(&self.data_dir))?;
        Ok(())
    }

    /// Detected config folders of this computer that exist (have `user/`).
    fn detected_candidates(&self) -> Vec<crate::presets::DetectedRoot> {
        let env = self.preset_env();
        let Some(home) = env.home else {
            return Vec::new();
        };
        candidate_roots(&home, env.appdata.as_deref(), env.os)
            .into_iter()
            .filter(|d| d.path.join("user").is_dir())
            .collect()
    }

    /// Detected folders of `root`'s slicer that could take its history: no
    /// other folder with history sits there. Empty when `root` is a user
    /// folder or its own folder still exists.
    async fn free_candidates(
        &self,
        root: &RootRow,
        candidates: &[crate::presets::DetectedRoot],
        roots: &[RootRow],
    ) -> Result<Vec<PathBuf>> {
        if root.added_by != RootOrigin::Detected || root.path.exists() {
            return Ok(Vec::new());
        }
        let mut free = Vec::new();
        for c in candidates.iter().filter(|c| c.slicer == root.slicer) {
            let owner = roots.iter().find(|r| r.path == c.path && r.id != root.id);
            let taken = match owner {
                Some(r) => !self.db.presets_of(r.id).await?.is_empty(),
                None => false,
            };
            if !taken {
                free.push(c.path.clone());
            }
        }
        Ok(free)
    }

    /// On a new computer (a restored history whose folders don't exist
    /// here), moves each detected folder's history to the one folder of
    /// the same slicer found here. With several, Settings asks.
    async fn repoint_moved_roots(&self) -> Result<()> {
        let candidates = self.detected_candidates();
        let roots = self.db.preset_roots().await?;
        for root in &roots {
            let free = self.free_candidates(root, &candidates, &roots).await?;
            if let [only] = free.as_slice() {
                self.move_root(root.id, only).await?;
            }
        }
        Ok(())
    }

    /// Points `id` at `path`, dropping an empty folder row already there.
    async fn move_root(&self, id: PresetRootId, path: &Path) -> Result<()> {
        if let Some(other) = self
            .db
            .preset_roots()
            .await?
            .into_iter()
            .find(|r| r.path == path && r.id != id)
        {
            if !self.db.presets_of(other.id).await?.is_empty() {
                return Err(CoreError::PresetInvalid("that folder already has history"));
            }
            self.db.delete_preset_root(other.id).await?;
        }
        self.db.repoint_preset_root(id, path).await?;
        tracing::info!(path = %path.display(), "moved slicer preset history to this computer's folder");
        Ok(())
    }

    /// Moves a gone config folder's history to `new_path` (Settings asks
    /// when more than one folder of the slicer could take it).
    pub async fn choose_preset_root(&self, old: PresetRootId, new_path: PathBuf) -> Result<()> {
        {
            let _pass = self.presets.pass.lock().await;
            self.move_root(old, &new_path).await?;
        }
        self.presets.roots_changed.notify_one();
        let _ = self.events.send(EngineEvent::PresetsChanged);
        Ok(())
    }

    /// Adds a config folder by hand (Settings › Presets › Add folder).
    pub async fn add_preset_root(&self, path: PathBuf, slicer: Slicer) -> Result<()> {
        self.db
            .upsert_preset_root(slicer, &path, RootOrigin::User)
            .await?;
        self.presets.roots_changed.notify_one();
        let _ = self.events.send(EngineEvent::PresetsChanged);
        Ok(())
    }

    pub async fn set_preset_root_enabled(&self, id: PresetRootId, on: bool) -> Result<()> {
        self.db.set_preset_root_enabled(id, on).await?;
        self.presets.roots_changed.notify_one();
        let _ = self.events.send(EngineEvent::PresetsChanged);
        Ok(())
    }

    /// Every config folder, for Settings.
    pub async fn preset_roots(&self) -> Result<Vec<PresetRootView>> {
        let roots = self.db.preset_roots().await?;
        let candidates = self.detected_candidates();
        let mut out = Vec::with_capacity(roots.len());
        for r in &roots {
            let mut choices = self.free_candidates(r, &candidates, &roots).await?;
            if choices.len() < 2 {
                choices.clear();
            }
            let r = r.clone();
            let presets = self
                .db
                .presets_of(r.id)
                .await?
                .iter()
                .filter(|p| p.deleted_at.is_none())
                .count();
            out.push(PresetRootView {
                id: r.id,
                slicer: r.slicer,
                path: r.path,
                added_by: r.added_by,
                enabled: r.enabled,
                gone: r.gone_since.is_some(),
                presets,
                choices,
            });
        }
        Ok(out)
    }

    /// The presets the Presets page lists.
    pub async fn presets(&self, filter: &PresetFilter) -> Result<Vec<PresetListRow>> {
        self.db.list_presets(filter).await
    }

    /// Every version of a preset, oldest first, each with what changed
    /// against the one before.
    pub async fn preset_history(&self, preset: PresetId) -> Result<Vec<PresetVersionView>> {
        let versions = self.db.preset_versions(preset).await?;
        let store = self.blob_store();
        let mut out = Vec::with_capacity(versions.len());
        let mut prev: Vec<u8> = Vec::new();
        for v in versions {
            let bytes = store.get(&v.json_hash).unwrap_or_default();
            let (changes, total_changes) = change_list(&prev, &bytes, CHANGES_SHOWN);
            out.push(PresetVersionView {
                id: v.id,
                seen_at: v.seen_at,
                source: v.source,
                json_size: v.json_size,
                changes,
                total_changes,
            });
            prev = bytes;
        }
        Ok(out)
    }

    /// Open preset alerts, oldest first.
    pub async fn preset_alerts(&self) -> Result<Vec<AlertRow>> {
        self.db.open_preset_alerts().await
    }

    /// "Dismiss" on an alert.
    pub async fn dismiss_preset_alert(&self, id: crate::ids::PresetAlertId) -> Result<()> {
        self.db.close_preset_alert(id, now_ms()).await?;
        let _ = self.events.send(EngineEvent::PresetsChanged);
        Ok(())
    }

    /// Bytes the preset history takes on disk.
    pub async fn presets_history_bytes(&self) -> Result<u64> {
        let store = self.blob_store();
        Ok(tokio::task::spawn_blocking(move || store.size())
            .await
            .unwrap_or(0))
    }
}

/// Timings of the preset watcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresetWatchConfig {
    /// A full pass at least this often.
    pub interval: std::time::Duration,
    /// Quiet time after a change before the pass.
    pub debounce: std::time::Duration,
}

impl Default for PresetWatchConfig {
    fn default() -> Self {
        PresetWatchConfig {
            interval: std::time::Duration::from_secs(15 * 60),
            debounce: std::time::Duration::from_secs(2),
        }
    }
}

/// The running preset watcher; stops when dropped.
#[derive(Debug)]
pub struct PresetWatch {
    cancel: tokio_util::sync::CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl PresetWatch {
    /// Stops the watcher and waits for it to finish.
    pub async fn stop(mut self) {
        self.cancel.cancel();
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout(std::time::Duration::from_secs(2), &mut task)
                .await
                .is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for PresetWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Watches every enabled config folder's `user/` folder. Events of any
/// kind but reads are forwarded as a nudge.
fn watch_roots(
    dirs: &[PathBuf],
    tx: &tokio::sync::mpsc::UnboundedSender<()>,
) -> Vec<notify::RecommendedWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let mut watchers = Vec::new();
    for dir in dirs {
        let tx = tx.clone();
        let handler = move |res: notify::Result<notify::Event>| match res {
            Ok(ev) if matches!(ev.kind, EventKind::Access(_)) => {}
            _ => {
                let _ = tx.send(());
            }
        };
        let config = notify::Config::default().with_follow_symlinks(false);
        match notify::RecommendedWatcher::new(handler, config) {
            Ok(mut w) => match w.watch(dir, RecursiveMode::Recursive) {
                Ok(()) => watchers.push(w),
                Err(e) => {
                    tracing::info!(path = %dir.display(), error = %e, "can't watch slicer presets; the timer still checks")
                }
            },
            Err(e) => tracing::info!(error = %e, "can't start the slicer preset watcher"),
        }
    }
    watchers
}

/// The `user/` folders to watch now: every enabled config folder's, where
/// it exists.
async fn watch_dirs(engine: &Engine) -> Vec<PathBuf> {
    if !engine.presets_enabled() {
        return Vec::new();
    }
    engine
        .db
        .preset_roots()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.enabled)
        .map(|r| r.path.join("user"))
        .filter(|d| d.is_dir())
        .collect()
}

async fn watch_loop(
    engine: Engine,
    config: PresetWatchConfig,
    cancel: tokio_util::sync::CancellationToken,
) {
    loop {
        // Watch before reading: an edit made during or right after the pass
        // is then a nudge for the next one, not missed until the timer.
        let dirs = watch_dirs(&engine).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _watchers = watch_roots(&dirs, &tx);
        if let Err(e) = engine.capture_presets().await {
            tracing::warn!(error = %e, "slicer preset capture failed");
        }
        // The pass itself can find a new config folder (always the first
        // time) or notice one moved: go round again to watch it.
        if !cancel.is_cancelled() && watch_dirs(&engine).await != dirs {
            continue;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(config.interval) => {}
            () = engine.presets.roots_changed.notified() => {}
            Some(()) = rx.recv() => {
                // Wait for quiet: a slicer saving several files.
                loop {
                    tokio::select! {
                        () = cancel.cancelled() => return,
                        () = tokio::time::sleep(config.debounce) => break,
                        Some(()) = rx.recv() => {}
                    }
                }
            }
        }
    }
}

impl Engine {
    /// Starts the preset watcher with the product's timings: a pass now,
    /// on changes and every 15 minutes. Call inside a tokio runtime.
    pub fn start_preset_watch(&self) -> PresetWatch {
        self.start_preset_watch_with(PresetWatchConfig::default())
    }

    /// Starts the preset watcher with `config`.
    pub fn start_preset_watch_with(&self, config: PresetWatchConfig) -> PresetWatch {
        let cancel = tokio_util::sync::CancellationToken::new();
        let (engine, token) = (self.clone(), cancel.clone());
        let task = crate::supervise::spawn_supervised(
            crate::supervise::TaskName::PresetWatch,
            self.events.clone(),
            move || watch_loop(engine.clone(), config, token.clone()),
        );
        PresetWatch {
            cancel,
            task: Some(task),
        }
    }
}

/// Where a restore writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreTarget {
    /// Back where the preset was.
    Original,
    /// Into this account folder of the same config folder (its name).
    Account(String),
}

/// What a restore wrote, and how to take it back.
#[derive(Clone, Debug)]
pub struct RestoreOutcome {
    pub written: Vec<PathBuf>,
    pub undo: RestoreUndo,
}

/// Takes a restore back ([`Engine::undo_preset_restore`]).
#[derive(Clone, Debug, Default)]
pub struct RestoreUndo {
    entries: Vec<UndoEntry>,
}

#[derive(Clone, Debug)]
struct UndoEntry {
    preset: PresetId,
    json: PathBuf,
    /// What the file held before, if it existed.
    before: Option<PresetVersionId>,
    /// The JSON hash the restore wrote.
    written: String,
}

/// A path segment from the database or the user: one plain name.
fn plain_segment(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains(['/', '\\', '\0']) && !s.contains(':')
}

/// The JSON path of a preset at `key` in `root`, refusing anything that
/// could point outside the kind folder.
fn preset_path(root: &Path, account: &str, kind: PresetKind, rel: &str) -> Result<PathBuf> {
    if !plain_segment(account) {
        return Err(CoreError::PresetInvalid("account folder name"));
    }
    let mut path = root.join("user").join(account).join(kind.dir());
    for part in rel.split('/') {
        if !plain_segment(part) {
            return Err(CoreError::PresetInvalid("preset file name"));
        }
        path.push(part);
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".json");
    path.set_file_name(name);
    Ok(path)
}

/// The account folder the slicer uses now: the one changed most recently.
fn active_account(user_dir: &Path) -> Option<String> {
    let (_, newest) = walk_root(PresetRootId(uuid::Uuid::nil()), user_dir);
    let by_files = newest.into_iter().max_by_key(|(_, t)| *t).map(|(a, _)| a);
    by_files.or_else(|| {
        std::fs::read_dir(user_dir)
            .ok()?
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| {
                Some((
                    e.file_name().to_string_lossy().into_owned(),
                    e.metadata().ok().map(|m| mtime_ms(&m))?,
                ))
            })
            .max_by_key(|(_, t)| *t)
            .map(|(a, _)| a)
    })
}

fn file_state(json: &Path) -> (i64, i64) {
    let meta = std::fs::metadata(json).ok();
    let info = std::fs::metadata(json.with_extension("info")).ok();
    let size =
        meta.as_ref().map_or(0, |m| i64_of(m.len())) + info.as_ref().map_or(0, |m| i64_of(m.len()));
    let mtime = meta
        .as_ref()
        .map_or(0, mtime_ms)
        .max(info.as_ref().map_or(0, mtime_ms));
    (size, mtime)
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(io_err(dir))?;
    }
    crate::fsx::durable_write(path, bytes, crate::fsx::Durability::UserData).map_err(io_err(path))
}

impl Engine {
    /// Which slicers run now (tests set them with [`Engine::set_preset_env`]).
    pub fn running_slicers(&self) -> BTreeSet<Slicer> {
        if let Some(set) = self.preset_env().running {
            return set;
        }
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
        let Ok(mut sys) = System::new() else {
            return BTreeSet::new();
        };
        sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing(),
        );
        crate::presets::running_slicers(
            sys.processes()
                .values()
                .map(|p| p.name().to_string_lossy().into_owned()),
        )
    }

    /// Puts one version of a preset back into the slicer.
    pub async fn restore_preset_version(
        &self,
        version: PresetVersionId,
        target: RestoreTarget,
    ) -> Result<RestoreOutcome> {
        let v = self
            .db
            .preset_version(version)
            .await?
            .ok_or(CoreError::PresetNotFound)?;
        self.restore(vec![(v.preset, Some(version))], &target).await
    }

    /// Puts the newest version of each preset back into the slicer.
    pub async fn restore_deleted(
        &self,
        presets: Vec<PresetId>,
        target: RestoreTarget,
    ) -> Result<RestoreOutcome> {
        self.restore(presets.into_iter().map(|p| (p, None)).collect(), &target)
            .await
    }

    async fn restore(
        &self,
        items: Vec<(PresetId, Option<PresetVersionId>)>,
        target: &RestoreTarget,
    ) -> Result<RestoreOutcome> {
        let _pass = self.presets.pass.lock().await;
        // Work out everything first: nothing is written when any of it fails.
        let roots: HashMap<PresetRootId, RootRow> = self
            .db
            .preset_roots()
            .await?
            .into_iter()
            .map(|r| (r.id, r))
            .collect();
        let mut plan = Vec::new();
        for (preset, version) in items {
            let p = self
                .db
                .preset(preset)
                .await?
                .ok_or(CoreError::PresetNotFound)?;
            let root = roots.get(&p.key.root).ok_or(CoreError::PresetNotFound)?;
            // Writing into a vanished (uninstalled, unplugged) folder
            // would make a stray copy of it.
            if root.gone_since.is_some() || !root.path.join("user").is_dir() {
                return Err(CoreError::PresetFolderGone(root.path.clone()));
            }
            let versions = self.db.preset_versions(preset).await?;
            let v = match version {
                Some(id) => versions.into_iter().find(|v| v.id == id),
                None => versions.into_iter().next_back(),
            }
            .ok_or(CoreError::PresetNotFound)?;
            let account = match target {
                RestoreTarget::Original => {
                    let user = root.path.join("user");
                    if user.join(&p.key.account).is_dir() {
                        p.key.account.clone()
                    } else {
                        // Not here (another computer or account): the
                        // slicer's active account, if it has one.
                        active_account(&user).unwrap_or_else(|| p.key.account.clone())
                    }
                }
                RestoreTarget::Account(a) => a.clone(),
            };
            let json = preset_path(&root.path, &account, p.key.kind, &p.key.rel_path)?;
            plan.push((p, root.clone(), v, account, json));
        }
        let running = self.running_slicers();
        if let Some(s) = plan
            .iter()
            .map(|x| x.1.slicer)
            .find(|s| running.contains(s))
        {
            return Err(CoreError::SlicerRunning(s));
        }
        let store = self.blob_store();
        let now = now_ms();
        let mut written = Vec::new();
        let mut undo = RestoreUndo::default();
        let restored: HashSet<PresetId> = plan.iter().map(|x| x.0.id).collect();
        for (p, root, v, account, json) in plan {
            let bytes = store.get(&v.json_hash).map_err(io_err(store.dir()))?;
            let meta = parse_preset(&bytes).ok_or(CoreError::PresetInvalid("stored version"))?;
            let captured = v
                .info_hash
                .as_deref()
                .and_then(|h| store.get(h).ok())
                .map(|b| crate::presets::parse_info(&String::from_utf8_lossy(&b)));
            let key = PresetKey {
                root: root.id,
                account: account.clone(),
                kind: p.key.kind,
                rel_path: p.key.rel_path.clone(),
            };
            // What is there now goes into the history first.
            let before = self.capture_file(&key, &json, now).await?;
            let info = crate::presets::restored_info(captured.as_ref(), &account, now / 1000);
            write_file(&json, &bytes)?;
            write_file(&json.with_extension("info"), info.as_bytes())?;
            let json_hash = store.put(&bytes).map_err(io_err(store.dir()))?;
            let info_hash = store.put(info.as_bytes()).map_err(io_err(store.dir()))?;
            let (size, mtime) = file_state(&json);
            let (id, _) = self
                .db
                .record_preset_version(&NewVersion {
                    key: &key,
                    meta: &meta,
                    json_hash: &json_hash,
                    info_hash: Some(&info_hash),
                    json_size: i64_of(u64::try_from(bytes.len()).unwrap_or(u64::MAX)),
                    file_size: size,
                    file_mtime: mtime,
                    source: VersionSource::Restore,
                    now,
                })
                .await?;
            tracing::info!(path = %json.display(), "restored a slicer preset");
            undo.entries.push(UndoEntry {
                preset: id,
                json: json.clone(),
                before,
                written: json_hash,
            });
            written.push(json);
        }
        self.close_restored_alerts(&restored, now).await?;
        let _ = self.events.send(EngineEvent::PresetsChanged);
        Ok(RestoreOutcome { written, undo })
    }

    /// Records what a preset file holds now (if it exists and reads as a
    /// preset) and returns that version.
    async fn capture_file(
        &self,
        key: &PresetKey,
        json: &Path,
        now: i64,
    ) -> Result<Option<PresetVersionId>> {
        let Some((bytes, info)) = read_preset(json) else {
            return Ok(None);
        };
        let Some(meta) = parse_preset(&bytes) else {
            return Ok(None);
        };
        let store = self.blob_store();
        let json_hash = store.put(&bytes).map_err(io_err(store.dir()))?;
        let info_hash = match &info {
            Some(b) => Some(store.put(b).map_err(io_err(store.dir()))?),
            None => None,
        };
        let (size, mtime) = file_state(json);
        let (id, version) = self
            .db
            .record_preset_version(&NewVersion {
                key,
                meta: &meta,
                json_hash: &json_hash,
                info_hash: info_hash.as_deref(),
                json_size: i64_of(u64::try_from(bytes.len()).unwrap_or(u64::MAX)),
                file_size: size,
                file_mtime: mtime,
                source: VersionSource::Capture,
                now,
            })
            .await?;
        Ok(match version {
            Some(v) => Some(v),
            None => self.db.preset_versions(id).await?.last().map(|v| v.id),
        })
    }

    /// Closes alerts a restore settled: deleted presets all back, and
    /// left-behind presets all present in the new account.
    async fn close_restored_alerts(&self, restored: &HashSet<PresetId>, now: i64) -> Result<()> {
        self.close_settled_alerts(now).await?;
        for a in self.db.open_preset_alerts().await? {
            // Deleted presets put back, here or (on another computer) in
            // the slicer's active account: settled.
            if a.kind == AlertKind::Deleted {
                if a.presets.iter().all(|id| restored.contains(id)) {
                    self.db.close_preset_alert(a.id, now).await?;
                }
                continue;
            }
            let (AlertKind::LeftBehind, Some(to)) = (a.kind, a.to_account.as_deref()) else {
                continue;
            };
            let present: HashSet<(PresetKind, String)> = self
                .db
                .presets_of(a.root)
                .await?
                .into_iter()
                .filter(|p| p.deleted_at.is_none() && p.key.account == to)
                .map(|p| (p.key.kind, p.name))
                .collect();
            let mut done = true;
            for id in &a.presets {
                if let Some(p) = self.db.preset(*id).await?
                    && !present.contains(&(p.key.kind, p.name))
                {
                    done = false;
                    break;
                }
            }
            if done {
                self.db.close_preset_alert(a.id, now).await?;
            }
        }
        Ok(())
    }

    /// Takes a restore back: files changed since are left alone; others
    /// get what they held before, or go to the OS trash when the restore
    /// created them.
    pub async fn undo_preset_restore(&self, undo: RestoreUndo) -> Result<()> {
        let _pass = self.presets.pass.lock().await;
        // Like a restore, nothing is written while the slicer runs.
        let running = self.running_slicers();
        if !running.is_empty() {
            let roots = self.db.preset_roots().await?;
            for e in &undo.entries {
                let Some(p) = self.db.preset(e.preset).await? else {
                    continue;
                };
                if let Some(r) = roots.iter().find(|r| r.id == p.key.root)
                    && running.contains(&r.slicer)
                {
                    return Err(CoreError::SlicerRunning(r.slicer));
                }
            }
        }
        let store = self.blob_store();
        let now = now_ms();
        let mut trashed = Vec::new();
        for e in undo.entries {
            let current = std::fs::read(&e.json).ok();
            if current.as_deref().map(crate::presets::store::hash) != Some(e.written.clone()) {
                tracing::info!(path = %e.json.display(), "not undoing a preset restore: the file changed since");
                continue;
            }
            match e.before {
                Some(v) => {
                    let v = self
                        .db
                        .preset_version(v)
                        .await?
                        .ok_or(CoreError::UndoUnavailable)?;
                    let bytes = store.get(&v.json_hash).map_err(io_err(store.dir()))?;
                    write_file(&e.json, &bytes)?;
                    let info_path = e.json.with_extension("info");
                    match v.info_hash.as_deref().map(|h| store.get(h)) {
                        Some(Ok(info)) => write_file(&info_path, &info)?,
                        Some(Err(err)) => return Err(io_err(store.dir())(err)),
                        None => {
                            let _ = trash::delete(&info_path);
                        }
                    }
                    let p = self
                        .db
                        .preset(e.preset)
                        .await?
                        .ok_or(CoreError::PresetNotFound)?;
                    self.capture_file(&p.key, &e.json, now).await?;
                }
                None => {
                    let info_path = e.json.with_extension("info");
                    let mut paths = vec![e.json.clone()];
                    if info_path.exists() {
                        paths.push(info_path);
                    }
                    trash::delete_all(&paths).map_err(|_| CoreError::TrashUnavailable(None))?;
                    trashed.push(e.preset);
                }
            }
        }
        // Gone by our own hand: not a deletion to warn about.
        self.db.mark_presets_deleted(&trashed, now).await?;
        let _ = self.events.send(EngineEvent::PresetsChanged);
        Ok(())
    }
}
