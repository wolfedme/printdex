//! Restoring: Printdex's data (staged, swapped in on the next start),
//! whole libraries, and single models.

use std::path::{Path, PathBuf};

use tokio_util::sync::CancellationToken;

use super::repo::{Repo, RepoOptions, SnapshotFilter, SnapshotInfo, Target, TargetSecrets};
use super::run::{DATA_TAG, models_tag};
use crate::db::{Db, Library};
use crate::engine::Engine;
use crate::error::{BackupError, CoreError, Result};
use crate::grouping::ModelKind;
use crate::ids::{LibraryId, ModelId, Uuid};
use crate::paths::path_key;
use crate::scan::ScanSummary;
use crate::time::now_ms;

/// Libraries that ask where they live now, after a data restore.
pub const RELINK: &str = "restore_relink";
/// Libraries whose next full scan rewrites sidecars from the database
/// instead of importing them (the restored point in time wins).
pub const SIDECARS_FROM_DB: &str = "restore_sidecars_from_db";

const STAGING: &str = "restore-staging";
const READY: &str = ".ready";
const SWAP: &str = "SWAP";
const DB_FILE: &str = "printdex.db";
const PHOTOS: &str = "photos";

/// What a data restore left for the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredData {
    /// Settings files from the snapshot (`settings.toml`, `apps.toml`) for
    /// the app to put back before it restarts.
    pub settings_files: Vec<PathBuf>,
}

/// Where a single model is restored to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ModelRestoreDest {
    /// Its own folder: files that differ go to the trash first.
    Original,
    /// Into this folder (a model folder is created inside it).
    Folder(PathBuf),
}

/// How a backed-up file compares with the one on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileChange {
    Same,
    Changed,
    Missing,
}

/// One file of a model in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDiff {
    /// Relative to the model folder (the file name for a single file).
    pub rel: String,
    pub change: FileChange,
}

/// A model's place in its library, as backups see it.
struct ModelPlace {
    library: LibraryId,
    root: PathBuf,
    /// Paths inside the library to restore (the folder, or the file and
    /// its sidecar).
    subpaths: Vec<String>,
    /// The folder the subpaths' files go into, relative to the library.
    base: String,
}

/// Where `rel` (as a snapshot spells it) is under `base` on this computer.
/// A snapshot from another system may spell a name decomposed (NFD) where
/// the file here is composed (NFC), or the reverse; the existing spelling
/// wins so the file is replaced rather than duplicated. A path that isn't
/// there stays as the snapshot spells it.
fn local_spelling(base: &Path, rel: &str) -> PathBuf {
    let direct = base.join(rel);
    if direct.exists() {
        return direct;
    }
    let mut at = base.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        let key = path_key(part);
        let found = std::fs::read_dir(&at).ok().and_then(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name())
                .find(|n| n.to_str().is_some_and(|n| path_key(n) == key))
        });
        at.push(found.as_deref().unwrap_or_else(|| part.as_ref()));
    }
    at
}

fn io_err(path: &Path, source: std::io::Error) -> CoreError {
    CoreError::Io {
        path: path.to_path_buf(),
        source,
    }
}

fn join_err(e: tokio::task::JoinError) -> CoreError {
    BackupError::Repository(e.to_string()).into()
}

/// Puts the restored file `from` at `to`. The restored contents first go
/// to a temporary file next to `to` (renamed, or copied and fsynced from
/// another drive); only then does a changed `to` (`replace`) go to the
/// trash and the temporary file take its name, never replacing anything.
/// A failure before the trash leaves `to` untouched. A failure after it
/// keeps the restored copy as `.<name>.restored-<uuid>` (which the temp
/// sweep leaves alone), and the error names it.
fn put_restored(from: &Path, to: &Path, replace: bool) -> std::io::Result<()> {
    use crate::fsx::{self, faults, faults::Op};
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = fsx::temp_path(to)?;
    match fsx::rename_no_replace(from, &tmp) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            fsx::copy_file_durable(from, &tmp)?;
        }
        other => other?,
    }
    if replace {
        // Safe because the restored copy is ready beside it, and the trash keeps the old file.
        let trashed = faults::perform(Op::Trash, to, || {
            trash::delete(to).map_err(|e| std::io::Error::other(e.to_string()))
        });
        if let Err(e) = trashed {
            // Safe because it is our own temporary copy; the backup has it.
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    let Err(e) = fsx::rename_no_replace(&tmp, to) else {
        return Ok(());
    };
    if !replace {
        // Safe because it is our own temporary copy, `to` was never there
        // to lose, and the backup has it.
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // The old file is in the trash: the restored copy is now the only one
    // here. Keep it, under a name the temp sweep leaves alone.
    let kept = fsx::restored_path(to)
        .and_then(|k| fsx::rename_no_replace(&tmp, &k).map(|()| k))
        .unwrap_or(tmp);
    tracing::warn!(
        path = %to.display(),
        kept = %kept.display(),
        error = %e,
        "the old file is in the trash but the restored copy couldn't take its name"
    );
    Err(std::io::Error::new(
        e.kind(),
        format!(
            "{e}; the old file is in the trash and the restored copy is at {}",
            kept.display()
        ),
    ))
}

/// Moves a file or folder to `to`, which must not exist. On another drive
/// it copies (verified) and removes the source only after that succeeded.
/// [`move_any`], waiting up to [`BUSY_WAIT`] while another process still
/// has the file open. After a restore the app starts its successor and
/// quits, and on Windows the old process can hold the database for a
/// moment after the new one starts.
fn move_when_free(from: &Path, to: &Path) -> std::io::Result<()> {
    let deadline = std::time::Instant::now() + BUSY_WAIT;
    loop {
        match move_any(from, to) {
            Err(e) if is_busy(&e) && std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// How long [`move_when_free`] waits for a file in use.
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// A Windows sharing or lock violation (the file is open elsewhere).
fn is_busy(e: &std::io::Error) -> bool {
    // ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33).
    cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33))
}

/// Moves `from` to `to`, finishing a move a crash interrupted: with both
/// there, `to` partly copied from `from` (a cross-device copy cut short)
/// is removed and the move redone, and `from` left over from a cut-short
/// removal after a whole copy is removed. Anything else with both there
/// is `AlreadyExists`, and nothing is touched (#154).
fn resume_move(from: &Path, to: &Path) -> std::io::Result<()> {
    use crate::fsx::CopyState::{Complete, NotACopy, Partial};
    if !from.exists() {
        return Ok(());
    }
    if !to.exists() {
        return move_when_free(from, to);
    }
    match crate::fsx::copy_state(from, to)? {
        Complete => remove_any(from),
        Partial => {
            // Safe because `to` is provably an unfinished copy of `from`, which is whole.
            remove_any(to)?;
            move_when_free(from, to)
        }
        NotACopy => match crate::fsx::copy_state(to, from)? {
            // Safe because `from` is what a removal after a whole copy left.
            Complete | Partial => remove_any(from),
            NotACopy => Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("{} is in the way", to.display()),
            )),
        },
    }
}

/// Whether `to` is a whole or unfinished copy of `from` (both present).
fn is_copy_of(from: &Path, to: &Path) -> bool {
    matches!(
        crate::fsx::copy_state(from, to),
        Ok(crate::fsx::CopyState::Complete | crate::fsx::CopyState::Partial)
    )
}

fn remove_any(p: &Path) -> std::io::Result<()> {
    if p.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

fn move_any(from: &Path, to: &Path) -> std::io::Result<()> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match crate::fsx::rename_no_replace(from, to) {
        Err(e) if e.kind() == std::io::ErrorKind::CrossesDevices => {
            crate::fsx::copy_tree_verified(from, to)?;
            // Safe because the source goes only after its verified copy is complete.
            remove_any(from)
        }
        other => other,
    }
}

fn walk_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    for entry in std::fs::read_dir(dir)? {
        let p = entry?.path();
        if p.is_dir() {
            out.extend(walk_files(&p)?);
        } else {
            out.push(p);
        }
    }
    Ok(out)
}

#[expect(
    clippy::indexing_slicing,
    reason = "n is the byte count read into ba (n <= ba.len()), and bb has the same length as ba"
)]
fn same_content(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read;
    let (ma, mb) = (std::fs::metadata(a)?, std::fs::metadata(b)?);
    if ma.len() != mb.len() {
        return Ok(false);
    }
    let (mut fa, mut fb) = (
        std::io::BufReader::new(std::fs::File::open(a)?),
        std::io::BufReader::new(std::fs::File::open(b)?),
    );
    let (mut ba, mut bb) = (vec![0u8; 64 * 1024], vec![0u8; 64 * 1024]);
    loop {
        let n = fa.read(&mut ba)?;
        if n == 0 {
            return Ok(true);
        }
        fb.read_exact(&mut bb[..n])?;
        if ba[..n] != bb[..n] {
            return Ok(false);
        }
    }
}

/// Swaps a staged data restore in, before the database is opened. The
/// previous database and photos move to `pre-restore-<time>/`. An
/// unfinished staging folder is removed. Returns whether a restore was
/// applied.
///
/// Every step can be repeated: the name of the `pre-restore-` folder is
/// written to `SWAP` first, a live item moves aside only if it is still
/// there and isn't aside yet, and an item already moved in is no longer in
/// staging. So a swap that was interrupted finishes on the next run.
pub(crate) fn apply_staged(data_dir: &Path) -> Result<bool> {
    let staging = data_dir.join(STAGING);
    if !staging.exists() {
        return Ok(false);
    }
    if !staging.join(READY).exists() {
        tracing::warn!("removing an unfinished restore");
        // Safe because without READY the staging folder is a half-done download; the backup has it all.
        std::fs::remove_dir_all(&staging).map_err(|e| io_err(&staging, e))?;
        return Ok(false);
    }
    let swap_file = staging.join(SWAP);
    let existing = std::fs::read_to_string(&swap_file)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| s.starts_with("pre-restore-") && !s.contains(['/', '\\']));
    let folder = match existing {
        Some(name) => name,
        None => {
            let name = format!("pre-restore-{}", now_ms());
            crate::fsx::durable_write(
                &swap_file,
                name.as_bytes(),
                crate::fsx::Durability::UserData,
            )
            .map_err(|e| io_err(&swap_file, e))?;
            name
        }
    };
    let old = data_dir.join(folder);
    std::fs::create_dir_all(&old).map_err(|e| io_err(&old, e))?;
    // The live photos belong to the database being replaced: when the
    // snapshot has none, they still move aside rather than linger as
    // orphans next to the restored database (#154). Aside already means
    // the database was swapped by an interrupted run.
    let db_restored = staging.join(DB_FILE).exists() || old.join(DB_FILE).exists();
    for name in [DB_FILE, PHOTOS] {
        let staged = staging.join(name);
        if !staged.exists() {
            let (from, aside) = (data_dir.join(name), old.join(name));
            if name == PHOTOS
                && db_restored
                && from.exists()
                && (!aside.exists() || is_copy_of(&from, &aside) || is_copy_of(&aside, &from))
            {
                resume_move(&from, &aside).map_err(|e| io_err(&from, e))?;
            }
            continue;
        }
        let mut live = vec![name.to_owned()];
        if name == DB_FILE {
            live.push(format!("{DB_FILE}-wal"));
            live.push(format!("{DB_FILE}-shm"));
        }
        for item in live {
            let (from, aside) = (data_dir.join(&item), old.join(&item));
            // Both there: either this move was cut short (`aside` a copy
            // of `from`, or `from` what its removal left), or `from` is a
            // cut-short move in from staging, which the step below
            // finishes.
            if from.exists()
                && (!aside.exists() || is_copy_of(&from, &aside) || is_copy_of(&aside, &from))
            {
                resume_move(&from, &aside).map_err(|e| io_err(&from, e))?;
            }
        }
        let to = data_dir.join(name);
        resume_move(&staged, &to).map_err(|e| io_err(&staged, e))?;
    }
    merge_preset_blobs(&staging, data_dir)?;
    // Safe because everything staged has moved in: what is left is SWAP,
    // READY and the snapshot's settings.toml/apps.toml, which the app
    // copies into its config folder right after the restore, before the
    // restart.
    std::fs::remove_dir_all(&staging).map_err(|e| io_err(&staging, e))?;
    tracing::info!(previous = %old.display(), "applied a restored backup");
    Ok(true)
}

/// Adds the snapshot's slicer preset history to this data folder's. Blobs
/// are named by their content, so the live ones are kept and only missing
/// ones move in (repeatable after an interruption).
fn merge_preset_blobs(staging: &Path, data_dir: &Path) -> Result<()> {
    let from = staging.join(super::data::PRESET_BLOBS);
    let Ok(entries) = std::fs::read_dir(&from) else {
        return Ok(());
    };
    let to = data_dir.join(super::data::PRESET_BLOBS);
    std::fs::create_dir_all(&to).map_err(|e| io_err(&to, e))?;
    for e in entries.flatten() {
        let dest = to.join(e.file_name());
        if !dest.exists() {
            resume_move(&e.path(), &dest).map_err(|err| io_err(&dest, err))?;
        }
    }
    Ok(())
}

/// How long the data a restore replaced is kept before it is removed
/// automatically. A backup made after the restore holds the restored
/// state, not the replaced one, so the replaced data is the only copy of
/// changes made since its last backup (#153).
pub const PRE_RESTORE_KEEP_DAYS: i64 = 30;
const DAY_MS: i64 = 24 * 3600 * 1000;

/// The data a restore replaced, kept aside in the data folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplacedData {
    /// When the newest restore replaced it (ms since the epoch).
    pub replaced_at_ms: i64,
    /// When the newest of it is removed automatically.
    pub removed_at_ms: i64,
    /// Bytes on disk, all `pre-restore-*` folders together.
    pub bytes: u64,
}

/// The `pre-restore-*` folders in `data_dir` with the time each was made:
/// the time in its name, or its modified time when the name has none.
fn pre_restore_dirs(data_dir: &Path) -> Vec<(PathBuf, i64)> {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let stamp = name.strip_prefix("pre-restore-")?;
            let at = stamp.parse::<i64>().ok().or_else(|| {
                let modified = e.metadata().ok()?.modified().ok()?;
                let ms = modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()?
                    .as_millis();
                i64::try_from(ms).ok()
            })?;
            Some((e.path(), at))
        })
        .collect()
}

fn tree_bytes(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => tree_bytes(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map_or(0, |m| m.len()),
            _ => 0,
        })
        .sum()
}

/// What a restore replaced and still sits in `data_dir`, if anything.
pub(crate) fn replaced_data(data_dir: &Path) -> Option<ReplacedData> {
    let dirs = pre_restore_dirs(data_dir);
    let newest = dirs.iter().map(|(_, at)| *at).max()?;
    Some(ReplacedData {
        replaced_at_ms: newest,
        removed_at_ms: newest + PRE_RESTORE_KEEP_DAYS * DAY_MS,
        bytes: dirs.iter().map(|(p, _)| tree_bytes(p)).sum(),
    })
}

/// Removes the data restores replaced that is older than
/// [`PRE_RESTORE_KEEP_DAYS`] at `now_ms`, or all of it when `all`.
/// Returns how many folders it removed.
pub(crate) fn remove_pre_restore(data_dir: &Path, now_ms: i64, all: bool) -> usize {
    let mut removed = 0;
    for (path, at) in pre_restore_dirs(data_dir) {
        if !all && now_ms - at < PRE_RESTORE_KEEP_DAYS * DAY_MS {
            continue;
        }
        // Safe because the user confirmed the restore, or the replaced data
        // is past the 30 days the restore promised to keep it.
        match std::fs::remove_dir_all(&path) {
            Ok(()) => removed += 1,
            Err(err) => {
                tracing::warn!(error = %err, "could not remove data a restore replaced");
            }
        }
    }
    removed
}

impl Engine {
    /// The data a restore replaced, kept for [`PRE_RESTORE_KEEP_DAYS`]
    /// days in case the restored state is missing something; `None` when
    /// there is none.
    pub async fn replaced_data(&self) -> Result<Option<ReplacedData>> {
        let dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || replaced_data(&dir))
            .await
            .map_err(join_err)
    }

    /// Removes the data restores replaced now, once the user has checked
    /// that the restored data looks right. Returns whether anything was
    /// removed.
    pub async fn discard_replaced_data(&self) -> Result<bool> {
        let dir = self.data_dir.clone();
        tokio::task::spawn_blocking(move || remove_pre_restore(&dir, now_ms(), true) > 0)
            .await
            .map_err(join_err)
    }

    async fn open_repo(&self, target: &Target, secrets: &TargetSecrets) -> Result<Repo> {
        let (target, secrets) = (target.clone(), secrets.clone());
        let opts = RepoOptions {
            cache_dir: (!target.is_folder()).then(|| self.cache_dir.join("backup")),
            throttle: None,
        };
        tokio::task::spawn_blocking(move || Repo::open(&target, &secrets, &opts))
            .await
            .map_err(join_err)?
    }

    /// The configured target's repository (for restores inside the app).
    async fn current_repo(&self) -> Result<Repo> {
        let (t, s) = self.current_target().await?;
        self.open_repo(&t.target, &s).await
    }

    /// Data snapshots at `target`, newest first (for "Restore from
    /// backup").
    pub async fn data_snapshots(
        &self,
        target: &Target,
        secrets: &TargetSecrets,
    ) -> Result<Vec<SnapshotInfo>> {
        let repo = self.open_repo(target, secrets).await?;
        let mut snaps = tokio::task::spawn_blocking(move || {
            repo.snapshots(&SnapshotFilter {
                host: None,
                tag: Some(DATA_TAG.into()),
            })
        })
        .await
        .map_err(join_err)??;
        snaps.reverse();
        Ok(snaps)
    }

    /// Restores data snapshot `snapshot` from `target` into a staging
    /// folder; the next [`Engine::open`] swaps it in. The restored install
    /// gets a new id (the old one stays its predecessor), keeps backing up
    /// to `target`, and asks for each library where it lives now. With
    /// `remember`, the secrets are stored for the restored install.
    pub async fn restore_data(
        &self,
        target: &Target,
        secrets: &TargetSecrets,
        snapshot: &str,
        remember: bool,
    ) -> Result<RestoredData> {
        let _measuring = self.thumbnails().pause_measuring();
        let staging = self.data_dir.join(STAGING);
        // Safe because a staging folder is only a restore not yet applied; the backup still has it.
        if staging.exists() {
            std::fs::remove_dir_all(&staging).map_err(|e| io_err(&staging, e))?;
        }
        let mut repo = self.open_repo(target, secrets).await?;
        let (snap, dest) = (snapshot.to_owned(), staging.clone());
        tokio::task::spawn_blocking(move || {
            repo.restore(&snap, "", &dest, &CancellationToken::new(), None)
        })
        .await
        .map_err(join_err)??;
        let db_path = staging.join(DB_FILE);
        if !db_path.is_file() {
            return Err(BackupError::SnapshotNotFound.into());
        }

        // Prepare the restored database for this computer.
        let db = Db::open(&db_path).await?;
        let prepared = async {
            let old = db.install_id().await?;
            db.add_install_predecessor(&old.hyphenated().to_string())
                .await?;
            let install = Uuid::now_v7();
            db.set_install_id(&install.hyphenated().to_string()).await?;
            let settings = serde_json::to_string(target).map_err(|_| BackupError::TargetInvalid)?;
            let existing = db.backup_targets().await?.into_iter().find(|row| {
                serde_json::from_str::<Target>(&row.settings).is_ok_and(|t| &t == target)
            });
            let kind = super::config::kind(target).to_owned();
            let encrypted = !secrets.passphrase.is_empty();
            let id = match existing {
                Some(r) => r.id,
                None => db.insert_place(Some(&settings), None, encrypted).await?,
            };
            db.set_place_encrypted(id, encrypted).await?;
            let rows = db
                .set_backup_targets(&[(id, kind, settings, encrypted)])
                .await?;
            let libs: Vec<LibraryId> = db.libraries().await?.iter().map(|l| l.id).collect();
            db.set_library_list(RELINK, &libs).await?;
            db.set_library_list(SIDECARS_FROM_DB, &libs).await?;
            Ok::<_, CoreError>((install, rows.first().map_or(0, |r| r.id)))
        }
        .await;
        db.close().await;
        let (install, target_id) = prepared?;
        self.set_secrets_for(install, target_id, secrets, remember);

        crate::fsx::durable_write(&staging.join(READY), b"", crate::fsx::Durability::UserData)
            .map_err(|e| io_err(&staging, e))?;
        let settings_files = ["settings.toml", "apps.toml"]
            .iter()
            .map(|n| staging.join(n))
            .filter(|p| p.is_file())
            .collect();
        Ok(RestoredData { settings_files })
    }

    /// Earlier ids of this install (before restores), oldest first.
    pub async fn install_predecessors(&self) -> Result<Vec<String>> {
        self.db.install_predecessors().await
    }

    /// Libraries still waiting for "where does it live now?" after a
    /// restore.
    pub async fn pending_relinks(&self) -> Result<Vec<Library>> {
        let ids = self.db.library_list(RELINK).await?;
        Ok(self
            .db
            .libraries()
            .await?
            .into_iter()
            .filter(|l| ids.contains(&l.id))
            .collect())
    }

    /// "Skip for now": the library stays as it is (offline if its folder
    /// is gone).
    pub async fn skip_relink(&self, id: LibraryId) -> Result<()> {
        self.db.take_from_library_list(RELINK, id).await?;
        Ok(())
    }

    /// Points library `id` at `new_root` and rescans it. Models keep their
    /// data: paths are relative to the root, and content fingerprints
    /// reconnect models that moved.
    pub async fn relink_library(&self, id: LibraryId, new_root: &Path) -> Result<ScanSummary> {
        let path = dunce::canonicalize(new_root)
            .map_err(|_| CoreError::LibraryPathInvalid(new_root.to_path_buf()))?;
        let Some(text) = path.to_str().filter(|_| path.is_dir()) else {
            return Err(CoreError::LibraryPathInvalid(path));
        };
        for other in self.db.libraries().await? {
            if other.id != id && (path.starts_with(&other.path) || other.path.starts_with(&path)) {
                return Err(CoreError::LibraryOverlaps {
                    existing: other.path,
                });
            }
        }
        self.db.set_library_path(id, text).await?;
        self.db.take_from_library_list(RELINK, id).await?;
        if let Ok(lib) = self.db.library(id).await {
            let _ = self
                .events
                .send(crate::events::EngineEvent::LibraryChanged(lib));
        }
        self.rescan(id, CancellationToken::new()).await
    }

    /// Model snapshots of library `id` (from any install), newest first.
    pub async fn library_snapshots(&self, id: LibraryId) -> Result<Vec<SnapshotInfo>> {
        let repo = self.current_repo().await?;
        let tag = models_tag(id);
        let mut snaps = tokio::task::spawn_blocking(move || {
            repo.snapshots(&SnapshotFilter {
                host: None,
                tag: Some(tag),
            })
        })
        .await
        .map_err(join_err)??;
        snaps.reverse();
        Ok(snaps)
    }

    /// "Restore files from backup": restores library `id`'s model files
    /// from `snapshot` into `dest`, then points the library there.
    pub async fn restore_library_files(
        &self,
        id: LibraryId,
        snapshot: &str,
        dest: &Path,
    ) -> Result<ScanSummary> {
        let _measuring = self.thumbnails().pause_measuring();
        let mut repo = self.current_repo().await?;
        let (snap, out) = (snapshot.to_owned(), dest.to_path_buf());
        tokio::task::spawn_blocking(move || {
            repo.restore(&snap, "", &out, &CancellationToken::new(), None)
        })
        .await
        .map_err(join_err)??;
        self.relink_library(id, dest).await
    }

    async fn model_place(&self, model: ModelId) -> Result<ModelPlace> {
        let t = self
            .db
            .sidecar_target(model)
            .await?
            .ok_or(CoreError::ModelNotFound)?;
        Ok(match t.kind {
            ModelKind::Folder => ModelPlace {
                library: t.library,
                root: t.root,
                subpaths: vec![t.rel_path.clone()],
                base: t.rel_path,
            },
            ModelKind::SingleFile => {
                let base = t
                    .rel_path
                    .rsplit_once('/')
                    .map_or("", |(p, _)| p)
                    .to_owned();
                let sidecar = crate::sidecar::path_for(Path::new(""), &t.rel_path, t.kind)
                    .to_string_lossy()
                    .replace('\\', "/");
                // The part's other formats (`a.stl` beside `a.3mf`).
                let others: Vec<String> = self
                    .model(model)
                    .await?
                    .map(|d| d.parts)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|p| p.rel_path)
                    .filter(|r| r != &t.rel_path)
                    .collect();
                let mut subpaths = vec![t.rel_path, sidecar];
                subpaths.extend(others);
                ModelPlace {
                    library: t.library,
                    root: t.root,
                    subpaths,
                    base,
                }
            }
        })
    }

    /// Snapshots that hold model `model`, newest first.
    pub async fn model_snapshots(&self, model: ModelId) -> Result<Vec<SnapshotInfo>> {
        let place = self.model_place(model).await?;
        let mut repo = self.current_repo().await?;
        let tag = models_tag(place.library);
        #[expect(
            clippy::indexing_slicing,
            reason = "model_place always builds subpaths with at least one entry"
        )]
        let sub = place.subpaths[0].clone();
        let found = tokio::task::spawn_blocking(move || {
            repo.find(
                &SnapshotFilter {
                    host: None,
                    tag: Some(tag),
                },
                &sub,
            )
        })
        .await
        .map_err(join_err)??;
        Ok(found
            .into_iter()
            .rev()
            .filter(|(_, files)| !files.is_empty())
            .map(|(s, _)| s)
            .collect())
    }

    /// Restores model `model`'s files from `snapshot` into a fresh
    /// temporary folder. Returns it with the files relative to the model's
    /// base folder.
    async fn stage_model(
        &self,
        place: &ModelPlace,
        snapshot: &str,
    ) -> Result<(PathBuf, Vec<String>)> {
        let tmp = self
            .data_dir
            .join("restore-tmp")
            .join(Uuid::now_v7().to_string());
        let mut repo = self.current_repo().await?;
        let (snap, subs, out) = (snapshot.to_owned(), place.subpaths.clone(), tmp.clone());
        let files = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
            let mut files = Vec::new();
            for (i, sub) in subs.iter().enumerate() {
                // A folder's contents, or a file, land directly in `out`
                // (the model's base folder). The sidecar of a single file
                // may not exist.
                let r = repo.restore(&snap, sub, &out, &CancellationToken::new(), None);
                match r {
                    Ok(()) => {}
                    Err(_) if i > 0 => continue,
                    Err(e) => return Err(e),
                }
            }
            for f in walk_files(&out).map_err(|e| io_err(&out, e))? {
                files.push(
                    f.strip_prefix(&out)
                        .unwrap_or(&f)
                        .to_string_lossy()
                        .replace('\\', "/"),
                );
            }
            files.sort();
            Ok(files)
        })
        .await
        .map_err(join_err)?;
        match files {
            Ok(f) => Ok((tmp, f)),
            // Safe because `tmp` holds only files just restored from the backup.
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp);
                Err(e)
            }
        }
    }

    /// Which of model `model`'s files differ from `snapshot`.
    pub async fn model_restore_preview(
        &self,
        model: ModelId,
        snapshot: &str,
    ) -> Result<Vec<FileDiff>> {
        let place = self.model_place(model).await?;
        let (tmp, files) = self.stage_model(&place, snapshot).await?;
        let here = place.root.join(&place.base);
        let diffs = tokio::task::spawn_blocking(move || {
            let out = files
                .into_iter()
                .map(|rel| {
                    let local = local_spelling(&here, &rel);
                    let change = if !local.exists() {
                        FileChange::Missing
                    } else if same_content(&tmp.join(&rel), &local).unwrap_or(false) {
                        FileChange::Same
                    } else {
                        FileChange::Changed
                    };
                    FileDiff { rel, change }
                })
                .collect::<Vec<_>>();
            // Safe because `tmp` holds only files just restored from the backup.
            let _ = std::fs::remove_dir_all(&tmp);
            out
        })
        .await
        .map_err(join_err)?;
        Ok(diffs)
    }

    /// Restores model `model` from `snapshot`. Into its own folder, files
    /// that differ go to the trash first and identical ones are left
    /// alone; then the library is rescanned and the model's sidecar from
    /// the snapshot is imported, so its tags, recipe and log return to that
    /// point in time. Returns the files written.
    pub async fn restore_model(
        &self,
        model: ModelId,
        snapshot: &str,
        dest: ModelRestoreDest,
    ) -> Result<Vec<FileDiff>> {
        let _measuring = self.thumbnails().pause_measuring();
        let place = self.model_place(model).await?;
        let (tmp, files) = self.stage_model(&place, snapshot).await?;
        let into = match &dest {
            ModelRestoreDest::Original => place.root.join(&place.base),
            ModelRestoreDest::Folder(dir) => {
                #[expect(
                    clippy::indexing_slicing,
                    reason = "model_place always builds subpaths with at least one entry"
                )]
                let name = Path::new(&place.subpaths[0])
                    .file_name()
                    .map(PathBuf::from)
                    .unwrap_or_default();
                if place.subpaths.len() == 1 {
                    dir.join(name)
                } else {
                    dir.clone()
                }
            }
        };
        let (stage, target) = (tmp.clone(), into.clone());
        let written = tokio::task::spawn_blocking(move || -> Result<Vec<FileDiff>> {
            let mut out = Vec::new();
            for rel in files {
                let (from, to) = (stage.join(&rel), local_spelling(&target, &rel));
                let change = if !to.exists() {
                    FileChange::Missing
                } else if same_content(&from, &to).map_err(|e| io_err(&to, e))? {
                    FileChange::Same
                } else {
                    FileChange::Changed
                };
                if change == FileChange::Same {
                    continue;
                }
                put_restored(&from, &to, change == FileChange::Changed)
                    .map_err(|e| io_err(&to, e))?;
                out.push(FileDiff { rel, change });
            }
            Ok(out)
        })
        .await
        .map_err(join_err);
        // Safe because `tmp` holds only files just restored from the backup.
        let _ = std::fs::remove_dir_all(&tmp);
        let written = written??;
        if dest == ModelRestoreDest::Original {
            self.rescan(place.library, CancellationToken::new()).await?;
            self.import_restored_sidecar(model).await?;
        }
        Ok(written)
    }

    /// Makes model `model`'s data match its sidecar on disk (just restored),
    /// whatever is newer.
    async fn import_restored_sidecar(&self, model: ModelId) -> Result<()> {
        let Some(t) = self.db.sidecar_target(model).await? else {
            return Ok(());
        };
        let path = crate::sidecar::path_for(&t.root, &t.rel_path, t.kind);
        // Capped like every other sidecar read, so a restored file of
        // gigabytes is skipped, not read into memory (#208).
        let read = tokio::task::spawn_blocking(move || crate::sidecar::read_capped(&path)).await;
        let Ok(Ok((text, _))) = read else {
            return Ok(());
        };
        let Ok(file) = crate::sidecar::SidecarFile::parse(&text) else {
            return Ok(());
        };
        let mut file =
            crate::sidecar::sanitize(file, &crate::sidecar::model_key(&t.rel_path, t.kind));
        // Stamped now, so the restored point in time wins over what the
        // database had.
        let now = now_ms();
        file.updated_at = now;
        if let Some(r) = &mut file.recipe {
            r.updated_at = now;
        }
        let predecessors = self.db.install_predecessors().await?;
        crate::sidecar::import(&self.db, model, &file, self.install, &predecessors).await?;
        self.sidecars.queue(model);
        Ok(())
    }

    /// Stores secrets for target `id` of install `install`.
    fn set_secrets_for(&self, install: Uuid, id: i64, secrets: &TargetSecrets, remember: bool) {
        let key = |what: &str| format!("{install}/target-{id}/{what}");
        if let Some(s) = &secrets.secret {
            self.secrets.set(&key("secret"), s, remember);
        }
        self.secrets
            .set(&key("passphrase"), &secrets.passphrase, remember);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn staged(data: &Path, photos: bool) {
        let staging = data.join(STAGING);
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join(DB_FILE), b"restored").unwrap();
        if photos {
            std::fs::create_dir_all(staging.join(PHOTOS)).unwrap();
            std::fs::write(staging.join(PHOTOS).join("b.jpg"), b"b").unwrap();
        }
        std::fs::write(staging.join(READY), b"").unwrap();
    }

    /// A snapshot without photos: the old photos move aside with the old
    /// database instead of staying as orphans (#154).
    #[test]
    fn photos_move_aside_when_the_snapshot_has_none() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        std::fs::write(data.join(DB_FILE), b"live").unwrap();
        std::fs::create_dir_all(data.join(PHOTOS)).unwrap();
        std::fs::write(data.join(PHOTOS).join("a.jpg"), b"a").unwrap();
        staged(data, false);
        assert!(apply_staged(data).unwrap());
        assert_eq!(std::fs::read(data.join(DB_FILE)).unwrap(), b"restored");
        assert!(!data.join(PHOTOS).exists(), "orphan photos left behind");
        let aside = std::fs::read_dir(data)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("pre-restore-"))
            .unwrap()
            .path();
        assert!(aside.join(PHOTOS).join("a.jpg").exists());
        assert!(aside.join(DB_FILE).exists());
    }

    /// A cross-device move cut short (photos on another disk) leaves a
    /// partial copy: the next run redoes it instead of failing with
    /// "already exists" (#154).
    #[test]
    fn a_cut_short_move_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("a.jpg"), b"aaaa").unwrap();
        std::fs::write(from.join("b.jpg"), b"bbbb").unwrap();
        // Copy cut short: one file, half written.
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("a.jpg"), b"aa").unwrap();
        resume_move(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(to.join("b.jpg")).unwrap(), b"bbbb");
        // Removal cut short after a whole copy: the leftover goes.
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("a.jpg"), b"aaaa").unwrap();
        resume_move(&from, &to).unwrap();
        assert!(!from.exists());
        assert_eq!(std::fs::read(to.join("a.jpg")).unwrap(), b"aaaa");
        // Something unrelated in the way: left alone.
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join("c.jpg"), b"c").unwrap();
        let err = resume_move(&from, &to).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(from.join("c.jpg").exists() && to.join("a.jpg").exists());
    }

    #[test]
    fn staged_photos_replace_the_live_ones() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        std::fs::write(data.join(DB_FILE), b"live").unwrap();
        std::fs::create_dir_all(data.join(PHOTOS)).unwrap();
        std::fs::write(data.join(PHOTOS).join("a.jpg"), b"a").unwrap();
        staged(data, true);
        assert!(apply_staged(data).unwrap());
        assert!(data.join(PHOTOS).join("b.jpg").exists());
        assert!(!data.join(PHOTOS).join("a.jpg").exists());
    }
}
