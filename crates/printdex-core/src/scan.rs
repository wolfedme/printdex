//! Scan pipeline: walk → diff against the database → fingerprint changed
//! parts on the CPU pool → group into models → write.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use rayon::prelude::*;
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

use crate::cpu::run_cpu;
use crate::db::{ChangeMode, Db, KnownFile, KnownModel, Library, LibraryKind, SkippedFile};
use crate::error::{CoreError, Result};
use crate::events::{EngineEvent, ScanPhase};
use crate::fingerprint::{Fingerprint, fingerprint_with};
use crate::fs::Fs;
use crate::grouping::{ModelGroup, Opaque, group_models_with, grouping_root, is_part_folder, stem};
use crate::model_data::Material;
use crate::paths::fold_key;
use crate::time::now_ms;
use crate::walk::PrintableFormat;
use crate::walk::{
    FileEntry, FileKind, SkipReason, WalkOptions, WalkOutput, root_readable, walk_from_with,
};

/// Files fingerprinted per CPU-pool job (one progress event each).
const FINGERPRINT_CHUNK: usize = 256;

/// Everything a scan writes to the database.
pub struct ScanWrite<'a> {
    pub files: &'a [FileEntry],
    /// Index into `files`; only new or changed parts.
    pub fingerprints: HashMap<usize, Fingerprint>,
    /// Index into `files`: the material key read from each fingerprinted
    /// 3MF (`None` when it names none).
    pub materials: HashMap<usize, Option<String>>,
    pub groups: Vec<ModelGroup<'a>>,
    /// Relative paths (folders or files) the scan could not read this round.
    /// Existing rows at, under or containing them are not marked missing.
    pub keep: Vec<String>,
    /// The folders (or root files) a subtree scan covers; rows outside are
    /// left alone.
    /// `None` for a full scan.
    pub scope: Option<Vec<String>>,
    /// Whether a single-file model may move into a folder model holding
    /// its files: only until the library's one-time sliced merge is done,
    /// which takes a full scan that read every folder holding a model
    /// (see [`crate::identity::match_moves_with`]).
    pub file_to_folder: bool,
}

/// Model counts from applying a scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyStats {
    pub models_added: u64,
    pub models_missing: u64,
    pub models_returned: u64,
    /// Models found at a new path, keeping their identity.
    pub moved: Vec<Moved>,
}

/// A model that moved or was renamed since the last scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Moved {
    pub model: crate::ids::ModelId,
    /// What the model is now.
    pub kind: crate::grouping::ModelKind,
    /// What it was: differs when a folder model became a project file or
    /// single files became a folder model.
    pub from_kind: crate::grouping::ModelKind,
    pub from: String,
    pub to: String,
}

/// Result of a finished scan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub files_seen: u64,
    pub fingerprinted: u64,
    pub skipped: u64,
    pub models_added: u64,
    pub models_missing: u64,
    pub models_returned: u64,
    /// Models that moved or were renamed and kept their identity.
    pub models_moved: u64,
    /// Sidecars read back into the database.
    pub sidecars_imported: u64,
    pub duration_ms: u64,
    /// Only some folders were walked (a watcher-triggered rescan).
    pub partial: bool,
}

/// Removes stale temporary files (left by a crashed write) from each folder
/// holding a sidecar the scan walked. `temps` are the temporary files the
/// walk listed, so no folder is listed a second time (#154). Runs on the
/// blocking pool.
async fn sweep_sidecar_folders(root: &Path, sidecars: &[(String, i64)], temps: Vec<String>) {
    if sidecars.is_empty() || temps.is_empty() {
        return;
    }
    let folder = |rel: &str| rel.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
    let folders: std::collections::HashSet<String> =
        sidecars.iter().map(|(rel, _)| folder(rel)).collect();
    let paths: Vec<std::path::PathBuf> = temps
        .iter()
        .filter(|rel| folders.contains(&folder(rel)))
        .map(|rel| {
            rel.split('/')
                .filter(|s| !s.is_empty())
                .fold(root.to_path_buf(), |p, s| p.join(s))
        })
        .collect();
    if paths.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        crate::fsx::sweep_listed_temp_files(&paths, std::time::Duration::from_secs(3600));
    })
    .await;
}

/// What a scan needs to read sidecars back: the writer (to rewrite merged
/// files) and this install's id.
#[derive(Clone, Copy, Debug)]
pub struct SidecarCtx<'a> {
    pub writer: &'a crate::sidecar::SidecarWriter,
    pub install: crate::ids::Uuid,
}

/// Stored rows by path. A path can have a part row and an asset row (one
/// of them missing, until the purge): the present one is kept, so an
/// unchanged library still reads as unchanged (#222).
fn known_by_path(rows: &[KnownFile]) -> HashMap<&str, &KnownFile> {
    let mut known: HashMap<&str, &KnownFile> = HashMap::with_capacity(rows.len());
    for k in rows {
        known
            .entry(k.rel_path.as_str())
            .and_modify(|had| {
                if k.present && !had.present {
                    *had = k;
                }
            })
            .or_insert(k);
    }
    known
}

/// Whether `entry` must be read: a printable file that is new, changed in
/// size or mtime, or has no stored fingerprint.
pub fn needs_fingerprint(known: &HashMap<&str, &KnownFile>, entry: &FileEntry) -> bool {
    if !matches!(entry.kind, FileKind::Printable(_)) {
        return false;
    }
    match known.get(entry.rel_path.as_str()) {
        None => true,
        Some(k) => {
            k.size != entry.size
                || k.mtime_ns != entry.mtime_ns
                || k.fp_hash.is_none()
                // A 3MF whose slicer material was never read (older database).
                || (entry.kind == FileKind::Printable(PrintableFormat::ThreeMf)
                    && k.material_fp != k.fp_hash)
        }
    }
}

/// Whether every walked printable, and every other walked file with a
/// present row, matches a present row of the same kind (part, sliced
/// asset or plain asset) with the size and mtime stored for it, and no
/// present row is left over. A non-printable file without a present row
/// may be one no model holds; [`models_match`] decides.
fn unchanged_files(files: &[FileEntry], known: &HashMap<&str, &KnownFile>) -> bool {
    let mut matched = 0;
    for f in files {
        let is_part = match f.kind {
            FileKind::Sidecar => continue,
            FileKind::Printable(_) => true,
            FileKind::Sliced | FileKind::Other => false,
        };
        let sliced = f.kind == FileKind::Sliced;
        match known.get(f.rel_path.as_str()) {
            Some(k)
                if k.present
                    && k.is_part == is_part
                    && k.sliced == sliced
                    && k.size == f.size
                    && k.mtime_ns == f.mtime_ns =>
            {
                matched += 1;
            }
            // A missing asset row stays missing while no model holds the
            // file again; [`models_match`] checks that. So does the missing
            // part row of a file that is no longer a part (a sliced file
            // that was a model of its own before).
            None if !is_part => {}
            Some(k) if !is_part && !k.present => {}
            _ => return false,
        }
    }
    matched == known.values().filter(|k| k.present).count()
}

/// Whether the present `models` and the rows' model ids are exactly what
/// `groups` makes of `files`: one present model per group, at its path,
/// with its kind and name, holding each of its files' rows and nothing
/// else. Checked after [`unchanged_files`], so every present row is one
/// walked file.
fn models_match(
    groups: &[ModelGroup<'_>],
    files: &[FileEntry],
    known: &HashMap<&str, &KnownFile>,
    models: &[KnownModel],
) -> bool {
    let present: HashMap<crate::ids::ModelId, &KnownModel> = models
        .iter()
        .filter(|m| m.missing_since.is_none())
        .map(|m| (m.id, m))
        .collect();
    if present.len() != groups.len() {
        return false;
    }
    let mut seen = std::collections::HashSet::with_capacity(groups.len());
    let mut rows = 0;
    for g in groups {
        let mut owners = g.parts.iter().chain(&g.assets).chain(&g.sliced).map(|&i| {
            files
                .get(i)
                .and_then(|f| known.get(f.rel_path.as_str()))
                .filter(|k| k.present)
                .map(|k| k.model_id)
        });
        let Some(Some(id)) = owners.next() else {
            return false;
        };
        if !owners.all(|o| o == Some(id)) {
            return false;
        }
        let Some(m) = present.get(&id) else {
            return false;
        };
        if m.rel_path != g.rel_path
            || m.kind != g.kind.as_str()
            || m.name != g.name()
            || !seen.insert(id)
        {
            return false;
        }
        rows += g.parts.len() + g.assets.len() + g.sliced.len();
    }
    // A row no group holds any more (an asset outside every folder model,
    // a sliced file no model takes).
    rows == known.values().filter(|k| k.present).count()
}

/// Fingerprints `files[i]` for each `i` in `which` on the rayon pool, and
/// reads the slicer's filament from each 3MF among them. Returns the
/// fingerprints, the 3MF materials (key, `None` when the file names none)
/// and the indices that failed (vanished, truncated, unreadable).
pub(crate) async fn fingerprint_entries(
    fs: Arc<dyn Fs>,
    root: &Path,
    files: &[FileEntry],
    which: &[usize],
) -> (
    HashMap<usize, Fingerprint>,
    HashMap<usize, Option<String>>,
    Vec<usize>,
) {
    let jobs: Vec<(usize, PathBuf, u64, bool)> = which
        .iter()
        .filter_map(|&i| {
            let f = files.get(i)?;
            let is_3mf = f.kind == FileKind::Printable(PrintableFormat::ThreeMf);
            Some((i, root.join(&f.rel_path), f.size, is_3mf))
        })
        .collect();
    let results = run_cpu(move || {
        jobs.into_par_iter()
            .map(|(i, path, walked_size, is_3mf)| {
                // A file rewritten between the walk and now would store the
                // walk's size next to the new content's hash: count it as
                // failed, the next scan picks it up.
                let r = fingerprint_with(&*fs, &path).and_then(|fp| {
                    if fp.size == walked_size {
                        Ok(fp)
                    } else {
                        Err(std::io::Error::other("file changed during the scan"))
                    }
                });
                if let Err(e) = &r {
                    tracing::warn!(path = %path.display(), error = %e, "cannot fingerprint file, skipping");
                }
                let material = (is_3mf && r.is_ok()).then(|| threemf_material(&*fs, &path));
                (i, r.ok(), material)
            })
            .collect::<Vec<_>>()
    })
    .await;
    let mut ok = HashMap::with_capacity(results.len());
    let mut materials = HashMap::new();
    let mut failed = Vec::new();
    for (i, r, material) in results {
        match r {
            Some(fp) => {
                ok.insert(i, fp);
                if let Some(m) = material {
                    materials.insert(i, m);
                }
            }
            None => failed.push(i),
        }
    }
    failed.sort_unstable();
    (ok, materials, failed)
}

/// The material key the 3MF at `path` names in its slicer settings, when it
/// is one Printdex knows. A package that cannot be read names none.
fn threemf_material(fs: &dyn Fs, path: &Path) -> Option<String> {
    let raw = fs
        .open(path)
        .map_err(printdex_mesh::MeshError::from)
        .and_then(|f| printdex_mesh::threemf_filament(f, printdex_mesh::Limits::default()));
    match raw {
        Ok(name) => name
            .as_deref()
            .and_then(Material::parse)
            .filter(|m| !matches!(m, Material::Other(_)))
            .map(|m| m.key()),
        Err(e) => {
            tracing::debug!(path = %path.display(), error = %e, "cannot read 3MF filament");
            None
        }
    }
}

/// Whether a file can be created in `root`: writes a tiny hidden file and
/// removes it again. Nothing stays behind either way. `None` when the probe
/// failed for a reason that says nothing about permissions (full disk, a
/// flaky share): the flag then keeps what it was.
fn probe_writable(root: &Path) -> Option<bool> {
    use std::io::ErrorKind;
    let probe = root.join(format!(
        "{}{}",
        crate::fsx::PROBE_PREFIX,
        std::process::id()
    ));
    // A probe an earlier scan could not remove goes now (#198). Only the
    // scan holding this library's lock probes it, so none is in use.
    if let Ok(entries) = std::fs::read_dir(root) {
        for e in entries.flatten() {
            if e.file_name()
                .to_str()
                .is_some_and(crate::fsx::is_probe_name)
            {
                // Safe because it is our own probe file, named by PROBE_PREFIX.
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    match crate::fsx::durable_write(&probe, b"probe", crate::fsx::Durability::Cache) {
        Ok(()) => {
            if let Err(e) = std::fs::remove_file(&probe) {
                tracing::warn!(path = %probe.display(), error = %e, "could not remove the write probe; the next scan tries again");
            }
            Some(true)
        }
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            Some(false)
        }
        Err(e) => {
            tracing::debug!(error = %e, "write probe failed for another reason; read-only flag kept");
            None
        }
    }
}

/// Scans `lib` and writes the result. Emits `ScanStarted`, `ScanProgress`
/// and `ScanFinished`, or `ScanFailed` on error. Nothing is written when the
/// scan is cancelled or the library is offline.
pub async fn scan_library(
    fs: Arc<dyn Fs>,
    db: &Db,
    lib: &Library,
    events: &broadcast::Sender<EngineEvent>,
    cancel: CancellationToken,
    sidecars: Option<SidecarCtx<'_>>,
) -> Result<ScanSummary> {
    scan_with_events(fs, db, lib, events, cancel, sidecars, None).await
}

/// Like [`scan_library`], walking only `subtrees` (folders or files,
/// relative to the library root). Everything else keeps what the database
/// knows, so nothing outside them is marked missing or re-read.
pub async fn scan_subtrees(
    fs: Arc<dyn Fs>,
    db: &Db,
    lib: &Library,
    events: &broadcast::Sender<EngineEvent>,
    cancel: CancellationToken,
    sidecars: Option<SidecarCtx<'_>>,
    subtrees: &[String],
) -> Result<ScanSummary> {
    scan_with_events(fs, db, lib, events, cancel, sidecars, Some(subtrees)).await
}

async fn scan_with_events(
    fs: Arc<dyn Fs>,
    db: &Db,
    lib: &Library,
    events: &broadcast::Sender<EngineEvent>,
    cancel: CancellationToken,
    sidecars: Option<SidecarCtx<'_>>,
    subtrees: Option<&[String]>,
) -> Result<ScanSummary> {
    let _ = events.send(EngineEvent::ScanStarted { library: lib.id });
    match run_scan_with(fs, db, lib, events, cancel, sidecars, subtrees, |_| {}).await {
        Ok(summary) => {
            let _ = events.send(EngineEvent::ScanFinished {
                library: lib.id,
                summary: summary.clone(),
            });
            Ok(summary)
        }
        Err(e) => {
            let _ = events.send(EngineEvent::ScanFailed {
                library: lib.id,
                error: std::sync::Arc::new(clone_error(&e)),
            });
            Err(e)
        }
    }
}

/// Copy of an error for event subscribers. `CoreError` is not `Clone`
/// because the I/O and database errors inside it are not; those are copied
/// by kind and message.
pub(crate) fn clone_error(e: &CoreError) -> CoreError {
    match e {
        CoreError::LibraryNotFound(id) => CoreError::LibraryNotFound(*id),
        CoreError::LibraryPathInvalid(p) => CoreError::LibraryPathInvalid(p.clone()),
        CoreError::LibraryOverlaps { existing } => CoreError::LibraryOverlaps {
            existing: existing.clone(),
        },
        CoreError::LibraryOffline(p) => CoreError::LibraryOffline(p.clone()),
        CoreError::LibraryReadOnly(id) => CoreError::LibraryReadOnly(*id),
        CoreError::AlreadyScanning(id) => CoreError::AlreadyScanning(*id),
        CoreError::Cancelled => CoreError::Cancelled,
        CoreError::Backup(b) => CoreError::Backup(b.clone()),
        CoreError::Sync(s) => CoreError::Sync(s.clone()),
        CoreError::Place(p) => CoreError::Place(*p),
        CoreError::NameInvalid => CoreError::NameInvalid,
        CoreError::NameTaken(n) => CoreError::NameTaken(n.clone()),
        CoreError::HasLinks(p) => CoreError::HasLinks(p.clone()),
        CoreError::TargetOffline => CoreError::TargetOffline,
        CoreError::TrashUnavailable(lib) => CoreError::TrashUnavailable(*lib),
        CoreError::UndoUnavailable => CoreError::UndoUnavailable,
        CoreError::SlicerRunning(s) => CoreError::SlicerRunning(*s),
        CoreError::PresetNotFound => CoreError::PresetNotFound,
        CoreError::PresetInvalid(w) => CoreError::PresetInvalid(w),
        CoreError::PresetFolderGone(p) => CoreError::PresetFolderGone(p.clone()),
        CoreError::LibraryNameInvalid => CoreError::LibraryNameInvalid,
        CoreError::TagInvalid => CoreError::TagInvalid,
        CoreError::CollectionNameInvalid => CoreError::CollectionNameInvalid,
        CoreError::CollectionExists => CoreError::CollectionExists,
        CoreError::CollectionNotFound => CoreError::CollectionNotFound,
        CoreError::ModelNotFound => CoreError::ModelNotFound,
        CoreError::AttemptNotFound => CoreError::AttemptNotFound,
        CoreError::FilamentNotFound => CoreError::FilamentNotFound,
        CoreError::SpoolNotFound => CoreError::SpoolNotFound,
        CoreError::SpoolInUse => CoreError::SpoolInUse,
        CoreError::FilamentValueInvalid(w) => CoreError::FilamentValueInvalid(w),
        CoreError::PrinterNotFound => CoreError::PrinterNotFound,
        CoreError::JobNotFound => CoreError::JobNotFound,
        CoreError::PrinterValueInvalid(w) => CoreError::PrinterValueInvalid(w),
        CoreError::SourceInvalid => CoreError::SourceInvalid,
        CoreError::TextTooLong => CoreError::TextTooLong,
        CoreError::SettingOutOfRange { field, min, max } => CoreError::SettingOutOfRange {
            field,
            min: *min,
            max: *max,
        },
        CoreError::PhotoInvalid => CoreError::PhotoInvalid,
        CoreError::PhotoTooLarge { width, height } => CoreError::PhotoTooLarge {
            width: *width,
            height: *height,
        },
        CoreError::DataTooNew(p) => CoreError::DataTooNew(p.clone()),
        CoreError::DataCorrupt(p) => CoreError::DataCorrupt(p.clone()),
        CoreError::DataReadOnly(p) => CoreError::DataReadOnly(p.clone()),
        CoreError::AlreadyRunning(p) => CoreError::AlreadyRunning(p.clone()),
        CoreError::DiskFull(p) => CoreError::DiskFull(p.clone()),
        CoreError::Io { path, source } => CoreError::Io {
            path: path.clone(),
            source: std::io::Error::new(source.kind(), source.to_string()),
        },
        CoreError::Db(e) => CoreError::Db(sqlx::Error::Protocol(e.to_string())),
        CoreError::Migrate(e) => CoreError::Db(sqlx::Error::Protocol(e.to_string())),
    }
}

/// The scan (of `subtrees` only when given), with `after_walk` called between the walk and fingerprinting so
/// tests can change the tree mid-scan.
#[allow(clippy::too_many_arguments)] // private; the test hook is the eighth
async fn run_scan_with(
    fs: Arc<dyn Fs>,
    db: &Db,
    lib: &Library,
    events: &broadcast::Sender<EngineEvent>,
    cancel: CancellationToken,
    sidecar_ctx: Option<SidecarCtx<'_>>,
    subtrees: Option<&[String]>,
    after_walk: impl FnOnce(&[FileEntry]),
) -> Result<ScanSummary> {
    let started = Instant::now();
    let progress = |phase: ScanPhase, done: usize, total: usize| {
        let _ = events.send(EngineEvent::ScanProgress {
            library: lib.id,
            phase,
            done: done as u64,
            total: total as u64,
        });
    };

    progress(ScanPhase::Walking, 0, 0);
    let root = lib.path.clone();
    // Dropping this scan (instead of cancelling it) must stop the walk too.
    let walk_cancel = cancel.child_token();
    let _stop_walk = walk_cancel.clone().drop_guard();
    // A subtree scan walks, reads and writes only the folders whose
    // grouping the changes can affect (see [`scoped_walk`]); the rest of the
    // library keeps what the database says and stays out of memory.
    let (scope, walked, known) = match subtrees {
        Some(paths) if !paths.iter().any(String::is_empty) => {
            let (scope, walked, known) = scoped_walk(&fs, db, lib, paths, &walk_cancel).await?;
            (Some(scope), walked, known)
        }
        _ => {
            // A watched library's count must cover every folder the
            // watcher takes, also those the walk skips (#222).
            let opts = WalkOptions {
                count_unlisted: lib.change_mode.resolve(lib.kind) == ChangeMode::Watch,
            };
            let walked = walk(
                &fs,
                &root,
                vec![String::new()],
                lib.kind,
                opts,
                &walk_cancel,
            )
            .await?;
            (None, walked, db.known_files(lib.id, None).await?)
        }
    };
    // Folders a watch of the whole library takes: one per folder, the
    // root included (only counted in full for a watched library).
    let folders = walked.dirs + walked.unlisted_dirs;
    let temps = walked.temps;
    let mut files = walked.files;
    let files_seen = files.len();
    after_walk(&files);
    progress(ScanPhase::Walking, files_seen, files_seen);

    let walked_sidecars: Vec<(String, i64)> = files
        .iter()
        .filter(|f| f.kind == FileKind::Sidecar)
        .map(|f| (f.rel_path.clone(), f.mtime_ns))
        .collect();
    // A library that had files and now yields none is far more likely an
    // unmounted share (empty mount point) or a share failing mid-walk than a
    // deliberately emptied folder. Refuse instead of marking it all missing.
    // (A subtree scan may rightly find its folders gone; the root check in
    // the walk and before writing guards it.)
    if subtrees.is_none() && files.is_empty() && !known.is_empty() {
        return Err(CoreError::LibraryOffline(lib.path.clone()));
    }
    let mut keep = Vec::new();
    let mut skip_rows = Vec::with_capacity(walked.skipped.len());
    for skipped in &walked.skipped {
        let rel = skipped.path.strip_prefix(&lib.path).ok();
        if let Some(display) = rel.map(rel_lossy) {
            skip_rows.push(SkippedFile {
                path: display,
                reason: skipped.reason,
            });
        }
        if skipped.reason != SkipReason::Unreadable {
            continue;
        }
        match rel.and_then(rel_string) {
            Some(rel) if !rel.is_empty() => keep.push(rel),
            // The root itself (or something outside it) failed.
            _ => return Err(CoreError::LibraryOffline(lib.path.clone())),
        }
    }
    let known_rows = known;
    let known = known_by_path(&known_rows);
    let which: Vec<usize> = files
        .iter()
        .enumerate()
        .filter(|(_, f)| needs_fingerprint(&known, f))
        .map(|(i, _)| i)
        .collect();
    // Nothing to read, nothing unreadable and every file as stored: if the
    // stored models are also what grouping makes of the files, nothing is
    // written (checked below, once grouped).
    let files_unchanged = which.is_empty() && keep.is_empty() && unchanged_files(&files, &known);

    let mut fingerprints = HashMap::with_capacity(which.len());
    let mut materials = HashMap::new();
    let mut failed = Vec::new();
    progress(ScanPhase::Fingerprinting, 0, which.len());
    for (n, chunk) in which.chunks(FINGERPRINT_CHUNK).enumerate() {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let (ok, mats, bad) = fingerprint_entries(fs.clone(), &lib.path, &files, chunk).await;
        fingerprints.extend(ok);
        materials.extend(mats);
        failed.extend(bad);
        let done = (n * FINGERPRINT_CHUNK + chunk.len()).min(which.len());
        progress(ScanPhase::Fingerprinting, done, which.len());
    }
    let fingerprinted = fingerprints.len();

    // Drop files that vanished or changed mid-scan; re-key fingerprints to
    // the new indices.
    if !failed.is_empty() {
        skip_rows.extend(
            failed
                .iter()
                .filter_map(|&i| files.get(i))
                .map(|f| SkippedFile {
                    path: f.rel_path.clone(),
                    reason: SkipReason::Unreadable,
                }),
        );
        keep.extend(
            failed
                .iter()
                .filter_map(|&i| files.get(i))
                .map(|f| f.rel_path.clone()),
        );
        let failed: std::collections::HashSet<usize> = failed.iter().copied().collect();
        let mut remap = HashMap::with_capacity(fingerprints.len());
        let mut remap_materials = HashMap::with_capacity(materials.len());
        let mut kept = Vec::with_capacity(files.len() - failed.len());
        for (i, f) in files.into_iter().enumerate() {
            if failed.contains(&i) {
                continue;
            }
            if let Some(fp) = fingerprints.remove(&i) {
                remap.insert(kept.len(), fp);
            }
            if let Some(m) = materials.remove(&i) {
                remap_materials.insert(kept.len(), m);
            }
            kept.push(f);
        }
        files = kept;
        fingerprints = remap;
        materials = remap_materials;
    }

    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    // The share may have dropped while we were reading; check again right
    // before writing so a vanished library is never marked missing.
    if !root_readable(&*fs, &lib.path) {
        return Err(CoreError::LibraryOffline(lib.path.clone()));
    }
    let mut sidecar_files = walked_sidecars;
    sweep_sidecar_folders(&lib.path, &sidecar_files, temps).await;
    // Paths that could not be read this time keep their old shape in the
    // grouping, so a flaky share never re-roots a model.
    let opaque: Vec<Opaque> = keep
        .iter()
        .map(|rel| {
            let prefix = format!("{rel}/");
            Opaque {
                rel_path: rel.clone(),
                is_file: known.get(rel.as_str()).is_some_and(|k| k.is_part),
                had_printables: known
                    .iter()
                    .any(|(p, k)| k.is_part && (*p == rel.as_str() || p.starts_with(&prefix))),
            }
        })
        .collect();
    let mut groups = group_models_with(&files, &opaque);
    let models = db.known_models(lib.id, scope.as_deref()).await?;
    let merge_pending = !db.sliced_merge_done(lib.id).await?;
    keep_fake_models(&mut groups, &files, &models, merge_pending);
    // The one-time merge of fake sliced models needs the whole library's
    // grouping, so only a full scan runs it. It is done only once a full
    // scan read every folder that held a model's file: one that held none
    // (say a share's locked system folder) hides nothing to merge, and
    // must not keep it pending forever.
    let merge_groups = if subtrees.is_none() && merge_pending {
        let whole = opaque.iter().all(|o| !o.had_printables);
        Some((groups.clone(), whole))
    } else {
        None
    };
    let unchanged = files_unchanged && models_match(&groups, &files, &known, &models);
    tracing::debug!(unchanged, files = files.len(), "scan compared");
    // Skips are replaced under the folders walked.
    let walked_scope = scope.clone().or_else(|| subtrees.map(<[String]>::to_vec));
    let stats = if unchanged {
        // No part was added or moved: no path material to look up.
        progress(ScanPhase::Writing, 0, 0);
        ApplyStats::default()
    } else {
        progress(ScanPhase::Writing, 0, groups.len());
        db.apply_scan(
            lib.id,
            ScanWrite {
                files: &files,
                fingerprints,
                materials,
                groups,
                keep,
                scope,
                file_to_folder: merge_pending,
            },
            &known_rows,
            &models,
        )
        .await?
    };
    let skipped_count = skip_rows
        .iter()
        .map(|s| s.path.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len() as u64;
    // The scan itself is done; a failed list update must not undo that.
    if let Err(e) = db
        .replace_skips(lib.id, walked_scope.as_deref(), &skip_rows)
        .await
    {
        tracing::warn!(error = %e, "could not record the skipped files");
    }
    if subtrees.is_none() {
        db.set_last_full_scan(lib.id, now_ms(), folders).await?;
        // Only a library that was just read is probed; an offline one never
        // gets here, so its flag keeps what the last scan found.
        let root = lib.path.clone();
        let writable = tokio::task::spawn_blocking(move || probe_writable(&root))
            .await
            .ok()
            .flatten();
        if let Some(writable) = writable
            && let Err(e) = db.set_library_read_only(lib.id, !writable).await
        {
            tracing::warn!(error = %e, "could not record whether the library is writable");
        }
        // The scan reached the folder: rows missing longer than the grace
        // period can go. (An offline library never gets here, so its rows
        // never age out.)
        let purged = db.purge_missing(lib.id, now_ms()).await?;
        if purged != crate::db::Purged::default() {
            tracing::info!(?purged, "forgot rows missing for over 30 days");
        }
    }
    for m in &stats.moved {
        tracing::info!(from = %m.from, to = %m.to, "model moved; keeping its data");
    }
    // A moved single-file model's sidecar is named after its file, and one
    // that changed kind needs the other kind's name: write it again under
    // the new name.
    if let Some(ctx) = sidecar_ctx
        && lib.sidecar_enabled
    {
        for m in &stats.moved {
            ctx.writer.queue(m.model);
            if m.kind == crate::grouping::ModelKind::SingleFile || m.from_kind != m.kind {
                // The sidecar under the old name follows the file (never
                // replacing one already there), so an edit made to it
                // outside Printdex is still imported below; the writer
                // then rewrites it.
                let old = crate::sidecar::path_for(&lib.path, &m.from, m.from_kind);
                let new = crate::sidecar::path_for(&lib.path, &m.to, m.kind);
                let (o, n) = (old.clone(), new.clone());
                let moved =
                    tokio::task::spawn_blocking(move || crate::fsx::rename_no_replace(&o, &n))
                        .await
                        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
                match moved {
                    Ok(()) => {
                        let rel = |p: &Path| p.strip_prefix(&lib.path).ok().and_then(rel_string);
                        if let (Some(from), Some(to)) = (rel(&old), rel(&new)) {
                            for entry in sidecar_files.iter_mut().filter(|e| e.0 == from) {
                                entry.0.clone_from(&to);
                            }
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        tracing::warn!(path = %old.display(), error = %e, "left a moved file's old sidecar in place");
                    }
                }
            }
        }
        // A single-file model now a folder model (#219, the sliced upgrade):
        // its file's sidecar became the folder's above; one still there (the
        // folder had a sidecar already) goes to the trash, so it never comes
        // back onto a model at that file.
        let became_folders = stats
            .moved
            .iter()
            .filter(|m| {
                m.from_kind == crate::grouping::ModelKind::SingleFile
                    && m.kind == crate::grouping::ModelKind::Folder
            })
            .map(|m| {
                let name = m.from.rsplit('/').next().unwrap_or(&m.from).to_owned();
                (m.model, name, m.from.clone())
            })
            .collect();
        trash_file_sidecars(db, lib, became_folders).await;
    }

    let mut sidecars_imported = 0;
    if let Some(ctx) = sidecar_ctx
        && lib.sidecar_enabled
    {
        if subtrees.is_none()
            && db
                .take_from_library_list(crate::backup::SIDECARS_FROM_DB, lib.id)
                .await?
        {
            // Restored from a backup: the restored point in time wins over
            // newer sidecars, which are rewritten from the database.
            for s in db.sidecar_states(lib.id).await? {
                ctx.writer.queue(s.id);
            }
        } else {
            let imported =
                crate::sidecar::import_library(db, &lib.path, lib.id, &sidecar_files, ctx.install)
                    .await?;
            sidecars_imported = imported.imported;
            for id in imported.rewrite {
                ctx.writer.queue(id);
            }
            if imported.foreign {
                let _ = events.send(EngineEvent::SidecarForeign { library: lib.id });
            }
        }
    }

    // After the sidecars were read back, so edits made to them outside
    // Printdex move along.
    if let Some((groups, whole)) = merge_groups {
        merge_fake_models(db, lib, &groups, &files, whole, sidecar_ctx).await;
    }

    // New models get catalogue numbers after sidecars had a chance to
    // bring back their old ones.
    db.assign_numbers(lib.id).await?;

    Ok(ScanSummary {
        files_seen: files_seen as u64,
        fingerprinted: fingerprinted as u64,
        // As many as the skipped list holds: two entries with one display
        // path are one row there (#198).
        skipped: skipped_count,
        models_added: stats.models_added,
        models_missing: stats.models_missing,
        models_returned: stats.models_returned,
        models_moved: stats.moved.len() as u64,
        sidecars_imported,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        partial: subtrees.is_some(),
    })
}

/// Adds a group for each fake sliced model in `models` (a single-file
/// model an older version made of a `.gcode.3mf`) whose file is walked and
/// taken by no model: it stays present, holding its file as a sliced asset,
/// for as long as the file is there (slicer prefill spec §5.1 step 4).
/// Before the one-time merge (`merge_pending`), one with a model to join
/// gets no group: it goes missing, and the merge hands its data to that
/// model. After it, a fake model still here was kept for its data (no model
/// to join then, or its notes would not fit the target's), and it keeps
/// its file even when another model would take it.
fn keep_fake_models<'a>(
    groups: &mut Vec<ModelGroup<'a>>,
    files: &'a [FileEntry],
    models: &[KnownModel],
    merge_pending: bool,
) {
    let fakes: std::collections::HashSet<&str> = models
        .iter()
        .filter(|m| {
            m.kind == crate::grouping::ModelKind::SingleFile.as_str()
                && crate::db::is_fake_sliced_path(&m.rel_path)
        })
        .map(|m| m.rel_path.as_str())
        .collect();
    if fakes.is_empty() {
        return;
    }
    let taken: std::collections::HashSet<usize> = groups
        .iter()
        .flat_map(|g| g.sliced.iter().copied())
        .collect();
    let mut kept = Vec::new();
    for (i, f) in files.iter().enumerate() {
        if f.kind == FileKind::Sliced
            && fakes.contains(f.rel_path.as_str())
            && (!merge_pending || !taken.contains(&i))
        {
            kept.push(i);
        }
    }
    if !merge_pending {
        let own: std::collections::HashSet<usize> =
            kept.iter().copied().filter(|i| taken.contains(i)).collect();
        if !own.is_empty() {
            for g in groups.iter_mut() {
                g.sliced.retain(|i| !own.contains(i));
            }
        }
    }
    for i in kept {
        if let Some(f) = files.get(i) {
            groups.push(ModelGroup {
                rel_path: std::borrow::Cow::Borrowed(f.rel_path.as_str()),
                kind: crate::grouping::ModelKind::SingleFile,
                parts: Vec::new(),
                assets: Vec::new(),
                sliced: vec![i],
            });
        }
    }
}

/// Runs the one-time merge of fake sliced models of `lib` (see
/// [`Db::merge_fake_sliced_models`]), then sends the removed models'
/// sidecars to the trash (journaled) and queues the targets' sidecar
/// rewrites. A failure is logged and leaves the merge for the next scan,
/// and so does a scan that could not read the `whole` library.
async fn merge_fake_models(
    db: &Db,
    lib: &Library,
    groups: &[ModelGroup<'_>],
    files: &[FileEntry],
    whole: bool,
    sidecar_ctx: Option<SidecarCtx<'_>>,
) {
    let report = match db
        .merge_fake_sliced_models(lib.id, groups, files, whole)
        .await
    {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(error = %e, "could not merge models made of sliced files; trying again next scan");
            return;
        }
    };
    if report.merged > 0 || report.kept > 0 || !report.removed.is_empty() {
        tracing::info!(
            merged = report.merged,
            kept = report.kept,
            folded = report.folded,
            removed = report.removed.len(),
            "moved data off models made of sliced files"
        );
    }
    let Some(ctx) = sidecar_ctx else {
        return;
    };
    // Written from the database, as owed (set by the merge), so a write a
    // crash cuts short is done at the next open.
    if !report.targets.is_empty() {
        ctx.writer.queue_owed(db).await;
    }
    let removed = report
        .removed
        .into_iter()
        .map(|f| (f.id, f.name, f.rel_path))
        .collect();
    trash_file_sidecars(db, lib, removed).await;
}

/// Sends the single-file sidecars of `models` (id, name, the model's old
/// file path) to the trash as one journaled action: models removed by the
/// sliced merge, or single-file models now part of a folder model. A
/// library Printdex keeps no sidecars in, or can't write to, is left as it
/// is.
async fn trash_file_sidecars(
    db: &Db,
    lib: &Library,
    models: Vec<(crate::ids::ModelId, String, String)>,
) {
    if models.is_empty() || !lib.sidecar_enabled {
        return;
    }
    let read_only = db.library(lib.id).await.map_or(true, |l| l.read_only);
    if read_only {
        return;
    }
    let left: Vec<crate::file_ops::LeftSidecar> = models
        .into_iter()
        .filter_map(|(id, name, rel_path)| {
            let side = crate::sidecar::path_for(
                &lib.path,
                &rel_path,
                crate::grouping::ModelKind::SingleFile,
            );
            let rel = side.strip_prefix(&lib.path).ok().and_then(rel_string)?;
            Some(crate::file_ops::LeftSidecar {
                model: id,
                name,
                rel_path: rel,
            })
        })
        .collect();
    if let Err(e) = crate::file_ops::trash_sidecars(db, lib.id, &lib.path, left).await {
        tracing::warn!(error = %e, "could not move a removed model's sidecar to the trash");
    }
}

/// Walks `subtrees` of `root` on the blocking pool.
async fn walk(
    fs: &Arc<dyn Fs>,
    root: &Path,
    subtrees: Vec<String>,
    kind: LibraryKind,
    opts: WalkOptions,
    cancel: &CancellationToken,
) -> Result<WalkOutput> {
    let (walk_fs, walk_root, cancel) = (fs.clone(), root.to_path_buf(), cancel.clone());
    tokio::task::spawn_blocking(move || {
        walk_from_with(&*walk_fs, &walk_root, &subtrees, kind, opts, &cancel)
    })
    .await
    .map_err(|e| CoreError::Io {
        path: root.to_path_buf(),
        source: std::io::Error::other(e.to_string()),
    })?
}

/// The folder `path` is in (`""` for the root).
fn parent_dir(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Whether `path` lies strictly inside folder `dir`.
fn is_under(path: &str, dir: &str) -> bool {
    path.len() > dir.len() && path.starts_with(dir) && path.as_bytes().get(dir.len()) == Some(&b'/')
}

/// `paths` without the ones inside (or equal to) another, sorted.
fn outermost(mut paths: Vec<String>) -> Vec<String> {
    paths.sort_unstable();
    paths.dedup();
    let mut out: Vec<String> = Vec::with_capacity(paths.len());
    for p in paths {
        if !out.iter().any(|o| is_under(&p, o)) {
            out.push(p);
        }
    }
    out
}

/// Stored parts looked at per folder by [`stays_container`] before it
/// gives up.
const CONTAINER_PROBES: usize = 32;

/// Whether folder `dir` is a container both before and after the changes
/// at `changed`: a subfolder of it other than `except`, not a part folder
/// and with no change in or around it, holds a stored printable. Such a
/// folder keeps its grouping and its printables whatever happens in its
/// other subfolders. Looks at the first stored part of each subfolder
/// only.
async fn stays_container(
    db: &Db,
    lib: crate::ids::LibraryId,
    dir: &str,
    except: &str,
    changed: &[String],
) -> Result<bool> {
    let to = format!("{dir}0"); // '0' sorts right after '/'
    let (mut from, mut inclusive) = (format!("{dir}/"), true);
    for _ in 0..CONTAINER_PROBES {
        let Some(path) = db.next_present_part(lib, &from, inclusive, &to).await? else {
            return Ok(false);
        };
        let rest = path.get(dir.len() + 1..).unwrap_or_default();
        let Some((child, _)) = rest.split_once('/') else {
            // A file right in `dir`.
            (from, inclusive) = (path, false);
            continue;
        };
        let sub = format!("{dir}/{child}");
        let touched = changed
            .iter()
            .any(|p| *p == sub || is_under(p, &sub) || is_under(&sub, p));
        if child != except && !is_part_folder(child) && !touched {
            return Ok(true);
        }
        (from, inclusive) = (format!("{sub}0"), true);
    }
    Ok(false)
}

/// The folders a rescan of the changed `paths` walks, reads and writes,
/// with that walk and the stored rows under them.
///
/// Each change starts at its folder (a changed folder itself), raised
/// above any part folder below the top level, so no folder above it is a
/// folder model (see [`grouping_root`]). It then rises one folder at a
/// time until its parent is sure to stay a container (see
/// [`stays_container`]): then the change cannot turn the parent's
/// grouping around (a folder gaining or losing its only printables, a
/// part folder, a 3MF under a folder model), and the files under the
/// folder group alone as they do in the whole library. The worst case is
/// the top-level folder, which never affects its siblings. A file at the
/// root takes in its other formats beside it. A folder that cannot be
/// read widens every change to its top-level folder, whose grouping keeps
/// unreadable paths as they were.
async fn scoped_walk(
    fs: &Arc<dyn Fs>,
    db: &Db,
    lib: &Library,
    paths: &[String],
    cancel: &CancellationToken,
) -> Result<(Vec<String>, WalkOutput, Vec<KnownFile>)> {
    let (stat_fs, root, changed) = (fs.clone(), lib.path.clone(), paths.to_vec());
    let (starts, tops, paths) = tokio::task::spawn_blocking(move || {
        let mut starts = Vec::new();
        let mut tops = Vec::new();
        let mut root_list = None;
        let mut listings = HashMap::new();
        let changed: Vec<String> = changed
            .into_iter()
            .map(|p| on_disk_spelling(&*stat_fs, &root, p, &mut listings))
            .collect();
        for p in changed.iter().cloned() {
            let is_dir = stat_fs.metadata(&root.join(&p)).is_ok_and(|m| m.is_dir);
            let dir = if is_dir { p.as_str() } else { parent_dir(&p) };
            if dir.is_empty() {
                // At the root: a single-file model with its other formats.
                let want = stem(&p).to_lowercase();
                let list: &Vec<crate::fs::DirEntry> =
                    root_list.get_or_insert_with(|| stat_fs.read_dir(&root).unwrap_or_default());
                let names: Vec<&str> = list
                    .iter()
                    .filter(|e| e.kind == crate::fs::EntryKind::File)
                    .filter_map(|e| e.name.to_str())
                    .collect();
                tops.extend(
                    names
                        .iter()
                        .filter(|name| stem(name).to_lowercase() == want)
                        .map(|&name| name.to_owned()),
                );
                tops.extend(sliced_at_root(&p, &names));
                tops.push(p);
            } else {
                starts.push(grouping_root(dir).to_owned());
            }
        }
        (starts, tops, changed)
    })
    .await
    .map_err(|e| CoreError::Io {
        path: lib.path.clone(),
        source: std::io::Error::other(e.to_string()),
    })?;

    let mut dirs = Vec::with_capacity(starts.len());
    for mut dir in outermost(starts) {
        while dir.contains('/') {
            let (parent, name) = dir.rsplit_once('/').unwrap_or_default();
            if stays_container(db, lib.id, parent, name, &paths).await? {
                break;
            }
            dir.truncate(parent.len());
        }
        dirs.push(dir);
    }
    let mut scope = outermost(dirs.iter().cloned().chain(tops.iter().cloned()).collect());
    let mut walked = walk(
        fs,
        &lib.path,
        scope.clone(),
        lib.kind,
        WalkOptions::default(),
        cancel,
    )
    .await?;
    if walked
        .skipped
        .iter()
        .any(|s| s.reason == SkipReason::Unreadable)
        && dirs.iter().any(|d| d.contains('/'))
    {
        let top = |d: &String| d.split('/').next().unwrap_or_default().to_owned();
        scope = outermost(dirs.iter().map(top).chain(tops).collect());
        walked = walk(
            fs,
            &lib.path,
            scope.clone(),
            lib.kind,
            WalkOptions::default(),
            cancel,
        )
        .await?;
    }
    let known = db.known_files(lib.id, Some(&scope)).await?;
    Ok((scope, walked, known))
}

/// The files at the library root, of `names`, that a rescan of root file
/// `changed` takes in besides it and its other formats, so that sliced
/// files at the root attach as in a whole-library grouping: the sliced
/// files whose model the change can change, and the parts of the models
/// they attach to. A sliced file no model takes goes with two models, so
/// it is not the only one. Nothing when `changed` is neither a printable
/// nor a sliced file, or no sliced file is at the root.
fn sliced_at_root(changed: &str, names: &[&str]) -> Vec<String> {
    use crate::grouping::{sliced_stem, sliced_target, stem_prefix_of};
    use crate::walk::classify;
    let changed_kind = classify(changed);
    let is_sliced = changed_kind == FileKind::Sliced;
    if !is_sliced && !matches!(changed_kind, FileKind::Printable(_)) {
        return Vec::new();
    }
    let slices: Vec<&str> = names
        .iter()
        .copied()
        .filter(|n| classify(n) == FileKind::Sliced)
        .collect();
    if slices.is_empty() && !is_sliced {
        return Vec::new();
    }
    // The root's single-file models by lower-case stem, as grouping makes
    // them.
    let mut models: std::collections::BTreeMap<String, Vec<&str>> = Default::default();
    for &n in names {
        if matches!(classify(n), FileKind::Printable(_)) {
            models.entry(stem(n).to_lowercase()).or_default().push(n);
        }
    }
    let stems: Vec<&str> = models.keys().map(String::as_str).collect();
    let own = stem(changed).to_lowercase();
    let affected: Vec<&str> = if is_sliced {
        vec![changed]
    } else {
        // Same stem or a longer one starting with it; any while the count
        // of models may pass through one.
        slices
            .into_iter()
            .filter(|n| {
                let theirs = sliced_stem(n).to_lowercase();
                models.len() <= 2 || theirs == own || stem_prefix_of(&theirs, &own)
            })
            .collect()
    };
    // The models the rescan groups: the changed file's own, and each
    // affected sliced file's.
    let mut taken = std::collections::BTreeSet::new();
    if models.contains_key(&own) {
        taken.insert(own.as_str());
    }
    let mut out = Vec::new();
    let mut loose = false;
    for f in affected {
        if f != changed {
            out.push(f.to_owned());
        }
        match sliced_target(f, &stems).and_then(|k| stems.get(k)) {
            Some(&s) => {
                taken.insert(s);
            }
            None => loose = true,
        }
    }
    if loose
        && taken.len() == 1
        && let Some(&other) = stems.iter().find(|s| !taken.contains(*s))
    {
        taken.insert(other);
    }
    for s in taken {
        out.extend(models.get(s).into_iter().flatten().map(|&n| n.to_owned()));
    }
    out
}

/// `rel` spelled the way the folders on disk spell it.
///
/// A case-insensitive file system (APFS, NTFS; APFS also ignores
/// normalization) opens `parts/q.obj` when the folder is `Parts`, but a
/// walk from `parts` would name everything under it `parts/...`: rows
/// stored as `Parts/...` would be left as they are and the same files
/// added again under the other spelling. Each component the folder lists
/// exactly is kept; one it does not list but that opens anyway takes the
/// listed name with the same [`fold_key`]. Past a component that does not
/// open (a deleted path) the rest stays as given. On a case-sensitive file
/// system a name that is not listed does not open, so nothing changes.
fn on_disk_spelling(
    fs: &dyn Fs,
    root: &Path,
    rel: String,
    listings: &mut HashMap<String, Vec<String>>,
) -> String {
    let mut spelled = String::with_capacity(rel.len());
    let mut parts = rel.split('/').filter(|c| !c.is_empty()).peekable();
    while let Some(name) = parts.next() {
        let listing = listings.entry(spelled.clone()).or_insert_with(|| {
            fs.read_dir(&root.join(&spelled))
                .unwrap_or_default()
                .into_iter()
                .filter_map(|e| e.name.into_string().ok())
                .collect()
        });
        let found = if listing.iter().any(|n| n == name) {
            None
        } else if fs.metadata(&root.join(&spelled).join(name)).is_ok() {
            let key = fold_key(name);
            listing.iter().find(|n| fold_key(n) == key).cloned()
        } else {
            // Gone (or never there): keep what was asked for.
            let mut out = spelled;
            for rest in std::iter::once(name).chain(parts) {
                if !out.is_empty() {
                    out.push('/');
                }
                out.push_str(rest);
            }
            return out;
        };
        if !spelled.is_empty() {
            spelled.push('/');
        }
        spelled.push_str(found.as_deref().unwrap_or(name));
    }
    spelled
}

/// `/`-joined relative path for display; a name that is not UTF-8 shows
/// with replacement characters.
fn rel_lossy(rel: &Path) -> String {
    let parts: Vec<_> = rel
        .components()
        .map(|c| display_name(c.as_os_str()))
        .collect();
    parts.join("/")
}

/// A file or folder name for display. Bytes that aren't valid UTF-8 are
/// shown as `\xFF` escapes (unpaired UTF-16 surrogates on Windows as
/// `\u{D800}`) instead of all as U+FFFD, so two names differing only in
/// those bytes stay two entries in the skipped list (#198).
fn display_name(name: &std::ffi::OsStr) -> std::borrow::Cow<'_, str> {
    use std::fmt::Write as _;
    if let Some(s) = name.to_str() {
        return s.into();
    }
    let mut out = String::new();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        for chunk in name.as_bytes().utf8_chunks() {
            out.push_str(chunk.valid());
            for b in chunk.invalid() {
                let _ = write!(out, "\\x{b:02X}");
            }
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt as _;
        for c in char::decode_utf16(name.encode_wide()) {
            match c {
                Ok(c) => out.push(c),
                Err(e) => {
                    let _ = write!(out, "\\u{{{:04X}}}", e.unpaired_surrogate());
                }
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    out.push_str(&name.to_string_lossy());
    out.into()
}

/// `/`-joined UTF-8 relative path, or `None` if not representable.
fn rel_string(rel: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    parts.map(|p| p.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::walk_library;

    fn real() -> Arc<dyn Fs> {
        Arc::new(crate::fs::RealFs)
    }
    use crate::db::LibraryKind;
    use crate::ids::LibraryId;
    use std::fs;

    /// The real file system opened the way APFS and NTFS open it: a name
    /// matches whatever spelling of it the folder holds.
    #[derive(Debug)]
    struct FoldingFs;

    impl FoldingFs {
        fn resolve(path: &Path) -> PathBuf {
            let mut out = PathBuf::new();
            for c in path.components() {
                let name = c.as_os_str().to_string_lossy();
                let listed = fs::read_dir(&out).ok().and_then(|it| {
                    it.filter_map(|e| e.ok()?.file_name().into_string().ok())
                        .find(|n| fold_key(n) == fold_key(&name))
                });
                out.push(listed.unwrap_or_else(|| name.into_owned()));
            }
            out
        }
    }

    impl Fs for FoldingFs {
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<crate::fs::DirEntry>> {
            crate::fs::RealFs.read_dir(&Self::resolve(path))
        }
        fn metadata(&self, path: &Path) -> std::io::Result<crate::fs::Meta> {
            crate::fs::RealFs.metadata(&Self::resolve(path))
        }
        fn open(&self, path: &Path) -> std::io::Result<Box<dyn crate::fs::ReadSeek>> {
            crate::fs::RealFs.open(&Self::resolve(path))
        }
    }

    #[test]
    fn changed_paths_take_the_spelling_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("Parts/box b")).unwrap();
        fs::write(root.join("Parts/q.obj"), b"q").unwrap();
        fs::create_dir_all(root.join("B\u{fc}cher")).unwrap();
        let spell = |fs: &dyn Fs, rel: &str| {
            on_disk_spelling(fs, root, rel.to_owned(), &mut HashMap::new())
        };
        // Case- and normalization-insensitive: the listed names win.
        assert_eq!(spell(&FoldingFs, "parts/Q.OBJ"), "Parts/q.obj");
        assert_eq!(spell(&FoldingFs, "PARTS/BOX B"), "Parts/box b");
        assert_eq!(spell(&FoldingFs, "bu\u{308}cher"), "B\u{fc}cher");
        // A deleted path keeps the spelling it was given past what opens.
        assert_eq!(spell(&FoldingFs, "parts/gone/x.stl"), "Parts/gone/x.stl");
        // Case-sensitive: `parts` is another (missing) folder; untouched.
        assert_eq!(spell(&crate::fs::RealFs, "Parts/q.obj"), "Parts/q.obj");
        if !root.join("parts").exists() {
            assert_eq!(spell(&crate::fs::RealFs, "parts/q.obj"), "parts/q.obj");
        }
    }

    struct Fixture {
        _dirs: tempfile::TempDir,
        root: PathBuf,
        db: Db,
        lib: Library,
        tx: broadcast::Sender<EngineEvent>,
    }

    impl Fixture {
        async fn new(files: &[&str]) -> Fixture {
            let dirs = tempfile::tempdir().unwrap();
            let root = dirs.path().join("lib");
            fs::create_dir_all(&root).unwrap();
            for f in files {
                write(&root, f, f.as_bytes());
            }
            let db = Db::open(&dirs.path().join("t.db")).await.unwrap();
            let lib = Library {
                id: LibraryId::new(),
                path: root.clone(),
                display_name: "lib".into(),
                kind: LibraryKind::Local,
                change_mode: crate::db::ChangeMode::Auto,
                sidecar_enabled: true,
                last_full_scan_at: None,
                read_only: false,
                folder_count: None,
            };
            db.insert_library(&lib).await.unwrap();
            let (tx, _) = broadcast::channel(256);
            Fixture {
                _dirs: dirs,
                root,
                db,
                lib,
                tx,
            }
        }

        async fn scan(&self) -> ScanSummary {
            scan_library(
                real(),
                &self.db,
                &self.lib,
                &self.tx,
                CancellationToken::new(),
                None,
            )
            .await
            .unwrap()
        }

        async fn count(&self, sql: &'static str) -> i64 {
            sqlx::query_scalar(sql)
                .fetch_one(self.db.reader())
                .await
                .unwrap()
        }

        async fn model(&self, rel_path: &str) -> (Vec<u8>, Option<i64>) {
            sqlx::query_as("SELECT id, missing_since FROM models WHERE rel_path = ?")
                .bind(rel_path)
                .fetch_one(self.db.reader())
                .await
                .unwrap()
        }
    }

    fn write(root: &Path, rel: &str, bytes: &[u8]) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    const TREE: &[&str] = &["Dragon/STLs/a.stl", "Dragon/cover.jpg", "Orc/orc.3mf"];

    #[tokio::test]
    async fn first_scan_indexes_models_parts_assets() {
        let f = Fixture::new(TREE).await;
        let s = f.scan().await;
        assert_eq!((s.files_seen, s.fingerprinted, s.models_added), (3, 2, 2));
        assert_eq!(f.count("SELECT count(*) FROM models").await, 2);
        assert_eq!(
            f.count("SELECT count(*) FROM parts WHERE fp_hash IS NOT NULL")
                .await,
            2
        );
        assert_eq!(f.count("SELECT count(*) FROM assets").await, 1);
        assert!(
            f.db.library(f.lib.id)
                .await
                .unwrap()
                .last_full_scan_at
                .is_some()
        );
    }

    #[tokio::test]
    async fn known_files_pages_lose_no_rows() {
        let f = Fixture::new(&[
            "A/a.stl",
            "A/b.stl",
            "A/cover.jpg",
            "B/c.stl",
            "B/d.stl",
            "B/notes.txt",
            "Busts-old/e.stl",
            "Busts/f.stl",
            "g.stl",
        ])
        .await;
        f.scan().await;
        let rows = |k: Vec<KnownFile>| {
            k.into_iter()
                .map(|k| (k.rel_path, k.is_part, k.present))
                .collect::<Vec<_>>()
        };
        let busts = ["Busts".to_owned(), "g.stl".to_owned()];
        for scope in [None, Some(&busts[..])] {
            let all = rows(f.db.known_files(f.lib.id, scope).await.unwrap());
            assert_eq!(all.len(), if scope.is_none() { 9 } else { 2 });
            for page in [1, 2, 3] {
                let paged = f.db.known_files_paged(f.lib.id, scope, page).await.unwrap();
                assert_eq!(rows(paged), all, "page {page}");
            }
        }
    }

    #[tokio::test]
    async fn unchanged_rescan_reads_no_contents() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        let s = f.scan().await;
        assert_eq!(
            (s.fingerprinted, s.models_added, s.models_missing),
            (0, 0, 0)
        );
    }

    #[tokio::test]
    async fn touched_file_is_refingerprinted() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        let q = "SELECT fp_hash FROM parts WHERE rel_path = 'Dragon/STLs/a.stl'";
        let before = f.count(q).await;
        write(
            &f.root,
            "Dragon/STLs/a.stl",
            b"different and longer content",
        );
        let s = f.scan().await;
        assert_eq!(s.fingerprinted, 1);
        assert_ne!(f.count(q).await, before);
    }

    async fn scan_paths(f: &Fixture, paths: &[&str]) -> ScanSummary {
        let paths: Vec<String> = paths.iter().map(|p| (*p).to_owned()).collect();
        scan_subtrees(
            real(),
            &f.db,
            &f.lib,
            &f.tx,
            CancellationToken::new(),
            None,
            &paths,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn subtree_scan_leaves_other_top_level_folders_alone() {
        let f = Fixture::new(&[
            "Minis/Orc/orc.stl",
            "Busts/Bust/bust.stl",
            "Busts-old/Bust/bust.stl",
        ])
        .await;
        f.scan().await;
        // Gone on disk, but outside the scanned scope: not touched.
        fs::remove_dir_all(f.root.join("Busts")).unwrap();
        write(&f.root, "Minis/Elf/elf.stl", b"elf");
        let s = scan_paths(&f, &["Minis/Elf"]).await;
        assert_eq!((s.models_added, s.models_missing), (1, 0));
        assert!(f.model("Busts/Bust").await.1.is_none());
        assert!(f.model("Busts-old/Bust").await.1.is_none());
        assert!(f.model("Minis/Orc").await.1.is_none());
    }

    #[tokio::test]
    async fn subtree_scan_of_a_deleted_top_level_folder_marks_it_missing() {
        let f = Fixture::new(&["Minis/Orc/orc.stl", "Busts/Bust/bust.stl"]).await;
        f.scan().await;
        fs::remove_dir_all(f.root.join("Busts")).unwrap();
        let s = scan_paths(&f, &["Busts"]).await;
        assert_eq!(s.models_missing, 1);
        assert!(f.model("Busts/Bust").await.1.is_some());
        assert!(f.model("Minis/Orc").await.1.is_none());
    }

    #[tokio::test]
    async fn model_ids_are_stable_across_rescans() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        let before = f.model("Dragon").await.0;
        f.scan().await;
        assert_eq!(f.model("Dragon").await.0, before);
    }

    #[tokio::test]
    async fn deleted_folder_marks_model_missing_not_deleted() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        fs::remove_dir_all(f.root.join("Orc")).unwrap();
        let s = f.scan().await;
        assert_eq!(s.models_missing, 1);
        assert!(f.model("Orc/orc.3mf").await.1.is_some());
        assert_eq!(
            f.count("SELECT count(*) FROM parts WHERE rel_path = 'Orc/orc.3mf' AND missing_since IS NOT NULL")
                .await,
            1
        );
        // A second scan does not count it again.
        assert_eq!(f.scan().await.models_missing, 0);
    }

    #[tokio::test]
    async fn restored_folder_returns() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        let id = f.model("Orc/orc.3mf").await.0;
        fs::rename(
            f.root.join("Orc"),
            f.root.parent().unwrap().join("Orc-away"),
        )
        .unwrap();
        f.scan().await;
        fs::rename(
            f.root.parent().unwrap().join("Orc-away"),
            f.root.join("Orc"),
        )
        .unwrap();
        let s = f.scan().await;
        assert_eq!(s.models_returned, 1);
        assert_eq!(f.model("Orc/orc.3mf").await, (id, None));
        assert_eq!(
            f.count("SELECT count(*) FROM parts WHERE missing_since IS NOT NULL")
                .await,
            0
        );
    }

    #[tokio::test]
    async fn scan_survives_file_deleted_before_fingerprint() {
        let f = Fixture::new(TREE).await;
        let walked = walk_library(&crate::fs::RealFs, &f.root, &CancellationToken::new()).unwrap();
        let gone = walked
            .files
            .iter()
            .position(|e| e.rel_path == "Orc/orc.3mf")
            .unwrap();
        fs::remove_file(f.root.join("Orc/orc.3mf")).unwrap();
        let all: Vec<usize> = (0..walked.files.len()).collect();
        let (ok, _, failed) = fingerprint_entries(real(), &f.root, &walked.files, &all).await;
        assert_eq!(failed, [gone]);
        assert_eq!(ok.len(), 2);
        let s = f.scan().await;
        assert_eq!(s.models_added, 1);
    }

    #[tokio::test]
    async fn fingerprint_size_mismatch_is_failure() {
        let f = Fixture::new(TREE).await;
        let walked = walk_library(&crate::fs::RealFs, &f.root, &CancellationToken::new()).unwrap();
        let grown = walked
            .files
            .iter()
            .position(|e| e.rel_path == "Orc/orc.3mf")
            .unwrap();
        // The file grows after the walk listed it.
        fs::write(
            f.root.join("Orc/orc.3mf"),
            b"a much longer body than before",
        )
        .unwrap();
        let all: Vec<usize> = (0..walked.files.len()).collect();
        let (ok, _, failed) = fingerprint_entries(real(), &f.root, &walked.files, &all).await;
        assert_eq!(failed, [grown]);
        assert!(!ok.contains_key(&grown));
    }

    #[tokio::test]
    async fn emits_started_progress_finished() {
        let f = Fixture::new(TREE).await;
        let mut rx = f.tx.subscribe();
        let summary = f.scan().await;
        let mut events = Vec::new();
        while let Ok(e) = rx.try_recv() {
            events.push(e);
        }
        assert!(matches!(
            events.first(),
            Some(EngineEvent::ScanStarted { .. })
        ));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, EngineEvent::ScanProgress { .. }))
        );
        match events.last() {
            Some(EngineEvent::ScanFinished { summary: s, .. }) => assert_eq!(*s, summary),
            other => panic!("unexpected last event {other:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_before_write_changes_nothing() {
        let f = Fixture::new(TREE).await;
        let c = CancellationToken::new();
        c.cancel();
        let r = scan_library(real(), &f.db, &f.lib, &f.tx, c, None).await;
        assert!(matches!(r, Err(CoreError::Cancelled)));
        assert_eq!(f.count("SELECT count(*) FROM models").await, 0);
    }

    #[tokio::test]
    async fn empty_root_with_known_files_is_offline() {
        // An unmounted NAS share often leaves an empty mount-point folder.
        let f = Fixture::new(TREE).await;
        f.scan().await;
        for e in fs::read_dir(&f.root).unwrap() {
            fs::remove_dir_all(e.unwrap().path()).unwrap();
        }
        let r = scan_library(real(), &f.db, &f.lib, &f.tx, CancellationToken::new(), None).await;
        assert!(matches!(r, Err(CoreError::LibraryOffline(_))), "{r:?}");
        assert_eq!(
            f.count("SELECT count(*) FROM models WHERE missing_since IS NOT NULL")
                .await,
            0
        );
    }

    /// Runs a scan with `after_walk` called between the walk and fingerprinting.
    async fn scan_with_hook(
        f: &Fixture,
        after_walk: impl FnOnce(&[FileEntry]),
    ) -> Result<ScanSummary> {
        run_scan_with(
            real(),
            &f.db,
            &f.lib,
            &f.tx,
            CancellationToken::new(),
            None,
            None,
            after_walk,
        )
        .await
    }

    #[tokio::test]
    async fn file_vanishing_mid_scan_is_skipped_and_others_keep_their_fingerprints() {
        let f = Fixture::new(TREE).await;
        let s = scan_with_hook(&f, |_| fs::remove_file(f.root.join("Orc/orc.3mf")).unwrap())
            .await
            .unwrap();
        assert_eq!(
            (s.files_seen, s.fingerprinted, s.skipped, s.models_added),
            (3, 1, 1, 1)
        );
        let stored: i64 =
            sqlx::query_scalar("SELECT fp_hash FROM parts WHERE rel_path = 'Dragon/STLs/a.stl'")
                .fetch_one(f.db.reader())
                .await
                .unwrap();
        let real = crate::fingerprint::fingerprint_file(&f.root.join("Dragon/STLs/a.stl"))
            .unwrap()
            .hash;
        assert_eq!(stored as u64, real);
        assert_eq!(
            f.count("SELECT count(*) FROM parts WHERE rel_path = 'Orc/orc.3mf'")
                .await,
            0
        );
    }

    #[tokio::test]
    async fn known_part_failing_fingerprint_is_not_marked_missing() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        write(
            &f.root,
            "Orc/orc.3mf",
            b"a newer, longer version of the orc",
        );
        let s = scan_with_hook(&f, |_| fs::remove_file(f.root.join("Orc/orc.3mf")).unwrap())
            .await
            .unwrap();
        assert_eq!((s.skipped, s.models_missing), (1, 0));
        assert_eq!(
            f.count("SELECT count(*) FROM parts WHERE missing_since IS NOT NULL")
                .await,
            0
        );
        assert_eq!(f.model("Orc").await.1, None);
    }

    #[tokio::test]
    async fn library_vanishing_mid_scan_is_offline() {
        let f = Fixture::new(TREE).await;
        f.scan().await;
        let away = f.root.parent().unwrap().join("away");
        let r = scan_with_hook(&f, |_| fs::rename(&f.root, &away).unwrap()).await;
        assert!(matches!(r, Err(CoreError::LibraryOffline(_))), "{r:?}");
        assert_eq!(
            f.count("SELECT count(*) FROM models WHERE missing_since IS NOT NULL")
                .await,
            0
        );
    }

    /// A probe an earlier scan left behind is removed by the next one.
    #[tokio::test]
    async fn leftover_write_probe_is_removed() {
        let f = Fixture::new(TREE).await;
        let left = f.root.join(format!("{}1", crate::fsx::PROBE_PREFIX));
        fs::write(&left, b"probe").unwrap();
        assert_eq!(probe_writable(&f.root), Some(true));
        let probes: Vec<_> = fs::read_dir(&f.root)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(crate::fsx::is_probe_name)
            })
            .collect();
        assert!(probes.is_empty(), "{probes:?}");
    }

    /// Whether this process can ignore file permissions (root on unix).
    #[cfg(unix)]
    fn permissions_enforced(dir: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        let probe = dir.join("probe");
        fs::create_dir_all(&probe).unwrap();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o000)).unwrap();
        let enforced = fs::read_dir(&probe).is_err();
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir(&probe).unwrap();
        enforced
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_library_contents_are_offline() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new(TREE).await;
        if !permissions_enforced(f.root.parent().unwrap()) {
            return;
        }
        f.scan().await;
        // Root still listable, but nothing below it can be entered.
        for d in ["Dragon", "Orc"] {
            fs::set_permissions(f.root.join(d), fs::Permissions::from_mode(0o000)).unwrap();
        }
        let r = scan_library(real(), &f.db, &f.lib, &f.tx, CancellationToken::new(), None).await;
        for d in ["Dragon", "Orc"] {
            fs::set_permissions(f.root.join(d), fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(matches!(r, Err(CoreError::LibraryOffline(_))), "{r:?}");
        assert_eq!(
            f.count("SELECT count(*) FROM models WHERE missing_since IS NOT NULL")
                .await,
            0
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unreadable_subfolder_keeps_its_models() {
        use std::os::unix::fs::PermissionsExt;
        let f = Fixture::new(TREE).await;
        if !permissions_enforced(f.root.parent().unwrap()) {
            return;
        }
        f.scan().await;
        fs::set_permissions(f.root.join("Orc"), fs::Permissions::from_mode(0o000)).unwrap();
        let r = scan_library(real(), &f.db, &f.lib, &f.tx, CancellationToken::new(), None).await;
        fs::set_permissions(f.root.join("Orc"), fs::Permissions::from_mode(0o755)).unwrap();
        let s = r.unwrap();
        assert_eq!((s.skipped, s.models_missing), (1, 0));
        assert_eq!(
            f.count("SELECT count(*) FROM parts WHERE missing_since IS NOT NULL")
                .await,
            0
        );
    }

    #[test]
    fn root_rescan_takes_in_the_sliced_files_it_can_move() {
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        // Nothing sliced at the root: as before.
        assert!(sliced_at_root("a.stl", &["a.stl", "b.stl", "notes.txt"]).is_empty());
        assert!(sliced_at_root("notes.txt", &["a.stl", "a.gcode"]).is_empty());
        let names = [
            "Ben.stl",
            "Benchy.stl",
            "Benchy.obj",
            "Benchy_PLA.gcode",
            "Ben_x.gcode",
            "Cube.stl",
            "loose.gcode",
        ];
        // A sliced file brings its model's files.
        assert_eq!(
            sorted(sliced_at_root("Benchy_PLA.gcode", &names)),
            ["Benchy.obj", "Benchy.stl"]
        );
        // A part brings the sliced files that may join it, with theirs.
        assert_eq!(
            sorted(sliced_at_root("Benchy.stl", &names)),
            ["Benchy.obj", "Benchy.stl", "Benchy_PLA.gcode"]
        );
        // No model takes a loose sliced file, none comes with it.
        assert!(sliced_at_root("loose.gcode", &names).is_empty());
        // Two models: any change can make one the only one. A loose
        // sliced file goes with both, so neither takes it.
        let two = ["a.stl", "b.stl", "plate.gcode"];
        assert_eq!(
            sorted(sliced_at_root("a.stl", &two)),
            ["a.stl", "b.stl", "plate.gcode"]
        );
        let one = ["a.stl", "plate.gcode"];
        assert_eq!(
            sorted(sliced_at_root("b.stl", &one)),
            ["a.stl", "plate.gcode"]
        );
    }

    #[test]
    fn needs_fingerprint_rules() {
        let e = FileEntry {
            rel_path: "a.stl".into(),
            size: 1,
            mtime_ns: 1,
            kind: FileKind::Printable(crate::walk::PrintableFormat::Stl),
        };
        let k = KnownFile {
            rel_path: "a.stl".into(),
            size: 1,
            mtime_ns: 1,
            fp_hash: Some(7),
            material_fp: None,
            is_part: true,
            sliced: false,
            present: true,
            id: crate::ids::Uuid::nil(),
            model_id: crate::ids::ModelId::new(),
            format: Some(crate::walk::PrintableFormat::Stl),
        };
        // A missing asset row beside the present part row at one path:
        // the present one counts, whichever comes first.
        let gone = KnownFile {
            is_part: false,
            present: false,
            format: None,
            ..k.clone()
        };
        for rows in [vec![k.clone(), gone.clone()], vec![gone.clone(), k.clone()]] {
            let by_path = known_by_path(&rows);
            assert!(by_path["a.stl"].present && by_path["a.stl"].is_part);
            assert!(unchanged_files(std::slice::from_ref(&e), &by_path));
        }
        let mut known = HashMap::new();
        assert!(needs_fingerprint(&known, &e));
        known.insert("a.stl", &k);
        assert!(!needs_fingerprint(&known, &e));
        let touched = FileEntry {
            mtime_ns: 2,
            ..e.clone()
        };
        assert!(needs_fingerprint(&known, &touched));
        let asset = FileEntry {
            kind: FileKind::Other,
            rel_path: "x.jpg".into(),
            ..e
        };
        assert!(!needs_fingerprint(&known, &asset));
        // A 3MF is read once more until its slicer material has been read.
        let threemf = FileEntry {
            kind: FileKind::Printable(PrintableFormat::ThreeMf),
            ..e.clone()
        };
        assert!(needs_fingerprint(&known, &threemf));
        let read = KnownFile {
            material_fp: Some(7),
            ..k.clone()
        };
        known.insert("a.stl", &read);
        assert!(!needs_fingerprint(&known, &threemf));
    }

    /// A 3MF package whose Bambu/Orca project settings name `filament`.
    fn threemf_with(filament: &str) -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file(
            "Metadata/project_settings.config",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        write!(w, r#"{{"filament_type": ["{filament}"]}}"#).unwrap();
        w.finish().unwrap().into_inner()
    }

    async fn materials(f: &Fixture) -> Vec<(String, Option<String>, Option<String>)> {
        sqlx::query_as("SELECT rel_path, file_material, path_material FROM parts ORDER BY rel_path")
            .fetch_all(f.db.reader())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn scan_reads_3mf_slicer_material_and_path_words() {
        let f = Fixture::new(&["Clips/clip_PETG.stl", "Plain/plate.stl"]).await;
        write(&f.root, "Box/box.3mf", &threemf_with("ASA"));
        write(&f.root, "TPU/odd.3mf", b"not a zip");
        f.scan().await;
        assert_eq!(
            materials(&f).await,
            vec![
                (
                    "Box/box.3mf".into(),
                    Some("asa".into()),
                    Some(String::new())
                ),
                ("Clips/clip_PETG.stl".into(), None, Some("petg".into())),
                ("Plain/plate.stl".into(), None, Some(String::new())),
                ("TPU/odd.3mf".into(), None, Some("tpu".into())),
            ]
        );
        // Read once: an unchanged rescan reads nothing again.
        assert_eq!(f.scan().await.fingerprinted, 0);

        // A rewritten 3MF is read again.
        write(&f.root, "Box/box.3mf", &threemf_with("PLA+"));
        let file = fs::File::options()
            .write(true)
            .open(f.root.join("Box/box.3mf"))
            .unwrap();
        file.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        f.scan().await;
        assert_eq!(materials(&f).await[0].1.as_deref(), Some("pla"));
    }

    #[tokio::test]
    async fn older_3mf_rows_get_their_material_on_the_next_scan() {
        let f = Fixture::new(&[]).await;
        write(&f.root, "Box/box.3mf", &threemf_with("PETG"));
        f.scan().await;
        // As a database from before migration 0009 left it.
        sqlx::query(
            "UPDATE parts SET file_material = NULL, material_fp = NULL, path_material = NULL",
        )
        .execute(f.db.writer())
        .await
        .unwrap();
        f.db.fill_path_materials().await.unwrap();
        assert_eq!(f.scan().await.fingerprinted, 1);
        assert_eq!(
            materials(&f).await,
            vec![(
                "Box/box.3mf".into(),
                Some("petg".into()),
                Some(String::new())
            )]
        );
        assert_eq!(f.scan().await.fingerprinted, 0);
    }

    #[tokio::test]
    async fn fit_columns_drift() {
        let f = Fixture::new(&["A/a1.stl", "A/a2.stl", "B/b1.stl", "C/keep.stl"]).await;
        f.scan().await;
        assert_eq!(f.db.fit_columns_drift().await, 0);
        let maxima = |name: &'static str| {
            let db = f.db.clone();
            async move {
                sqlx::query_as::<_, (Option<f64>, Option<f64>, Option<f64>)>(
                    "SELECT fit_max_a, fit_max_b, fit_max_c FROM models WHERE name = ?",
                )
                .bind(name)
                .fetch_one(db.writer())
                .await
                .unwrap()
            }
        };
        // Nothing measured yet: NULL.
        assert_eq!(maxima("A").await, (None, None, None));
        let measure = |rel: &'static str, a: f64| {
            let db = f.db.clone();
            async move {
                sqlx::query(
                    "UPDATE parts SET fit_a = ?, fit_b = 2, fit_c = 1, measured_fp = fp_hash
                     WHERE rel_path = ?",
                )
                .bind(a)
                .bind(rel)
                .execute(db.writer())
                .await
                .unwrap();
            }
        };
        measure("A/a1.stl", 10.0).await;
        assert_eq!(maxima("A").await, (None, None, None));
        assert_eq!(f.db.fit_columns_drift().await, 0);
        measure("A/a2.stl", 30.0).await;
        assert_eq!(maxima("A").await, (Some(30.0), Some(2.0), Some(1.0)));
        assert_eq!(f.db.fit_columns_drift().await, 0);
        measure("B/b1.stl", 5.0).await;

        // A new part arrives unmeasured; a changed file is stale again.
        write(&f.root, "A/a3.stl", b"solid x\nendsolid x\n");
        f.scan().await;
        assert_eq!(maxima("A").await, (None, None, None));
        assert_eq!(f.db.fit_columns_drift().await, 0);
        measure("A/a3.stl", 20.0).await;
        assert_eq!(maxima("A").await.0, Some(30.0));
        write(&f.root, "A/a1.stl", b"solid y\nendsolid y\nmore");
        f.scan().await;
        assert_eq!(maxima("A").await, (None, None, None));
        assert_eq!(f.db.fit_columns_drift().await, 0);
        measure("A/a1.stl", 40.0).await;
        assert_eq!(maxima("A").await.0, Some(40.0));

        // The largest part leaving brings the maximum down; a part moved to
        // another model counts there.
        std::fs::remove_file(f.root.join("A/a1.stl")).unwrap();
        f.scan().await;
        assert_eq!(maxima("A").await.0, Some(30.0));
        assert_eq!(f.db.fit_columns_drift().await, 0);
        std::fs::rename(f.root.join("A/a2.stl"), f.root.join("B/b2.stl")).unwrap();
        f.scan().await;
        assert_eq!(f.db.fit_columns_drift().await, 0);
        // The moved part keeps its measurement only if the scan carries
        // it over; either way the columns match the parts.
        std::fs::remove_file(f.root.join("B/b1.stl")).unwrap();
        std::fs::remove_file(f.root.join("B/b2.stl")).unwrap();
        f.scan().await;
        assert_eq!(f.db.fit_columns_drift().await, 0);
        // An unmeasured part leaving a NULL model measures it through.
        std::fs::remove_file(f.root.join("A/a3.stl")).unwrap();
        f.scan().await;
        assert_eq!(f.db.fit_columns_drift().await, 0);
    }

    #[tokio::test]
    async fn material_filter_matches_inferred_material() {
        use crate::db::{Scope, SearchFilter, SortOrder};
        let f = Fixture::new(&["Clips/clip_PETG.stl", "Plain/plate.stl"]).await;
        write(&f.root, "Box/box.3mf", &threemf_with("ASA"));
        f.scan().await;
        let names = |m: Vec<Material>| {
            let db = f.db.clone();
            async move {
                let filter = SearchFilter {
                    materials: m,
                    ..SearchFilter::default()
                };
                let hits = db
                    .search_models_in(&Scope::All, "", &filter, SortOrder::Name, 50)
                    .await
                    .unwrap();
                let n = db.count_models(&Scope::All, "", &filter).await.unwrap();
                assert_eq!(n as usize, hits.len());
                hits.into_iter().map(|h| h.name).collect::<Vec<_>>()
            }
        };
        assert_eq!(names(vec![Material::Petg]).await, vec!["Clips"]);
        assert_eq!(names(vec![Material::Asa]).await, vec!["box"]);
        assert_eq!(
            names(vec![Material::Asa, Material::Petg]).await,
            vec!["box", "Clips"]
        );
        assert!(names(vec![Material::Pla]).await.is_empty());

        // A recipe's material decides over what the files say.
        let clips = f.model("Clips").await.0;
        sqlx::query("INSERT INTO recipes (model_id, material, created_at, updated_at) VALUES (?, 'pla', 1, 1)")
            .bind(clips.clone())
            .execute(f.db.writer())
            .await
            .unwrap();
        assert!(names(vec![Material::Petg]).await.is_empty());
        assert_eq!(names(vec![Material::Pla]).await, vec!["Clips"]);
        assert_eq!(f.db.material_columns_drift().await, 0);

        // The row's columns follow every change: a print, the recipe gone,
        // a second part of the same material leaving, one renamed.
        sqlx::query("INSERT INTO attempts (id, model_id, printed_at, result, material, created_at, updated_at) VALUES (randomblob(16), ?, 5, 'success', 'tpu', 5, 5)")
            .bind(clips.clone())
            .execute(f.db.writer())
            .await
            .unwrap();
        sqlx::query("DELETE FROM recipes WHERE model_id = ?")
            .bind(clips.clone())
            .execute(f.db.writer())
            .await
            .unwrap();
        assert_eq!(names(vec![Material::Tpu]).await, vec!["Clips"]);
        write(&f.root, "Clips/clip2_PETG.stl", b"solid x\nendsolid x\n");
        write(&f.root, "Plain/plate_ABS.stl", b"solid x\nendsolid x\n");
        f.scan().await;
        assert_eq!(f.db.material_columns_drift().await, 0);
        std::fs::remove_file(f.root.join("Clips/clip_PETG.stl")).unwrap();
        std::fs::rename(
            f.root.join("Plain/plate_ABS.stl"),
            f.root.join("Plain/plate2.stl"),
        )
        .unwrap();
        f.scan().await;
        assert_eq!(f.db.material_columns_drift().await, 0);
        assert!(names(vec![Material::Abs]).await.is_empty());
    }
}
