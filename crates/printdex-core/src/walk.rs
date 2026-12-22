//! Parallel library walk: lists files with size and mtime, reads no contents.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rayon::prelude::*;
use tokio_util::sync::CancellationToken;

use crate::db::LibraryKind;
use crate::error::{CoreError, Result};
use crate::fs::{EntryKind, Fs};

/// A printable mesh format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintableFormat {
    Stl,
    ThreeMf,
    Obj,
}

impl PrintableFormat {
    /// Stable lower-case name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            PrintableFormat::Stl => "stl",
            PrintableFormat::ThreeMf => "3mf",
            PrintableFormat::Obj => "obj",
        }
    }

    /// Its bit in `models.formats`: one per format, set when the model has
    /// a present part in it.
    pub fn bit(self) -> u8 {
        match self {
            PrintableFormat::Stl => 1,
            PrintableFormat::ThreeMf => 2,
            PrintableFormat::Obj => 4,
        }
    }

    /// Parses the stored name.
    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "stl" => Some(PrintableFormat::Stl),
            "3mf" => Some(PrintableFormat::ThreeMf),
            "obj" => Some(PrintableFormat::Obj),
            _ => None,
        }
    }
}

/// What a file is, by its extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Printable(PrintableFormat),
    /// A Printdex sidecar (`.printdex.toml` or `.<file>.printdex.toml`).
    Sidecar,
    /// A slicer's output (`.gcode`, `.gcode.3mf`): never a part, never
    /// thumbnailed, never a model. Grouping attaches it to a model.
    Sliced,
    Other,
}

/// Whether `file_name` is a Printdex sidecar.
pub fn is_sidecar_name(file_name: &str) -> bool {
    file_name == crate::sidecar::FOLDER_SIDECAR
        || (file_name.starts_with('.')
            && file_name.len() > crate::sidecar::FOLDER_SIDECAR.len() + 1
            && file_name.ends_with(crate::sidecar::FOLDER_SIDECAR))
}

/// One file found in a library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// Relative to the library root, `/`-separated, no leading `/`.
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub kind: FileKind,
}

/// Why a path was left out of a walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// A file or folder name that is not valid UTF-8.
    NonUtf8,
    /// A folder or file Printdex was not allowed to read, or that failed.
    Unreadable,
}

impl SkipReason {
    /// Stable name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::NonUtf8 => "non_utf8",
            SkipReason::Unreadable => "unreadable",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "non_utf8" => SkipReason::NonUtf8,
            _ => SkipReason::Unreadable,
        }
    }
}

/// A path the walk could not index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedPath {
    pub path: PathBuf,
    pub reason: SkipReason,
}

/// Result of a walk. `files` is sorted by `rel_path`.
#[derive(Debug, Default)]
pub struct WalkOutput {
    pub files: Vec<FileEntry>,
    pub skipped: Vec<SkippedPath>,
    /// Folders listed (the walk's starting folders included).
    pub dirs: u64,
    /// Leftover temporary files of [`crate::fsx::durable_write`] (hidden, so
    /// not in `files`) in the folders listed, relative to the root. The scan
    /// sweeps stale ones from them without listing folders again (#154).
    pub temps: Vec<String>,
    /// Folders the walk didn't list (hidden and NAS/OS junk folders, and
    /// everything below them), counted only with
    /// [`WalkOptions::count_unlisted`]. A recursive watch takes one watch
    /// for each of these too (#222).
    pub unlisted_dirs: u64,
}

/// What a walk does besides listing.
#[derive(Clone, Copy, Debug, Default)]
pub struct WalkOptions {
    /// Count the folders the walk skips ([`WalkOutput::unlisted_dirs`]),
    /// for a library that will be watched: it lists every hidden and junk
    /// folder's subtree once more.
    pub count_unlisted: bool,
}

/// Folders that NAS systems, operating systems and archivers create and that
/// never hold a user's models. Matched ignoring ASCII case.
pub const IGNORED_DIR_NAMES: &[&str] = &[
    "@eaDir",
    "@Recycle",
    "@Recently-Snapshot",
    "#recycle",
    "#snapshot",
    "$RECYCLE.BIN",
    "System Volume Information",
    ".Trashes",
    "__MACOSX",
    "lost+found",
];

/// Which entries a walk looks at. Shared by full and subtree walks.
pub struct Rules;

impl Rules {
    /// Hidden folders and NAS/OS junk folders are skipped.
    pub fn keep_dir(name: &str) -> bool {
        !name.starts_with('.')
            && !IGNORED_DIR_NAMES
                .iter()
                .any(|j| j.eq_ignore_ascii_case(name))
    }

    /// Hidden files are skipped, except Printdex sidecars.
    pub fn keep_file(name: &str) -> bool {
        !name.starts_with('.') || is_sidecar_name(name)
    }
}

impl Rules {
    /// These rules as a backup filter, so a backup holds exactly the files
    /// a scan sees: hidden entries and NAS/OS junk folders are skipped,
    /// sidecars kept.
    pub fn backup_globs() -> crate::backup::Globs {
        let sidecar = crate::sidecar::FOLDER_SIDECAR;
        crate::backup::Globs {
            globs: vec![
                // Everything, then the exceptions (the last match wins).
                "**".to_owned(),
                "!.*".to_owned(),
                sidecar.to_owned(),
                format!(".?*{sidecar}"),
            ],
            iglobs: IGNORED_DIR_NAMES.iter().map(|n| format!("!{n}/")).collect(),
        }
    }
}

/// Classifies a file by its extension, ignoring ASCII case.
pub fn classify(file_name: &str) -> FileKind {
    if is_sidecar_name(file_name) {
        return FileKind::Sidecar;
    }
    let Some((stem, ext)) = file_name.rsplit_once('.') else {
        return FileKind::Other;
    };
    if stem.is_empty() {
        return FileKind::Other;
    }
    if printdex_mesh::sliced_kind(file_name).is_some() {
        return FileKind::Sliced;
    }
    if ext.eq_ignore_ascii_case("stl") {
        FileKind::Printable(PrintableFormat::Stl)
    } else if ext.eq_ignore_ascii_case("3mf") {
        FileKind::Printable(PrintableFormat::ThreeMf)
    } else if ext.eq_ignore_ascii_case("obj") {
        FileKind::Printable(PrintableFormat::Obj)
    } else {
        FileKind::Other
    }
}

/// Whether the library root can be listed. An unmounted share or unplugged
/// drive must not look like an empty library, or every model would be
/// marked missing.
pub fn root_readable(fs: &dyn Fs, root: &Path) -> bool {
    fs.metadata(root).is_ok_and(|m| m.is_dir) && fs.read_dir(root).is_ok()
}

/// Walks `root` in parallel. Blocking; run it with `spawn_blocking`.
pub fn walk_library(fs: &dyn Fs, root: &Path, cancel: &CancellationToken) -> Result<WalkOutput> {
    walk_from(fs, root, &[String::new()], LibraryKind::Local, cancel)
}

/// Walks only `subtrees` (folders or files, relative to `root`, `""` for
/// all of it), on the walk pool for a library of `kind`. A subtree that no
/// longer exists yields no files, and one a full walk would skip (hidden,
/// NAS junk) yields none either.
pub fn walk_from(
    fs: &dyn Fs,
    root: &Path,
    subtrees: &[String],
    kind: LibraryKind,
    cancel: &CancellationToken,
) -> Result<WalkOutput> {
    walk_from_with(fs, root, subtrees, kind, WalkOptions::default(), cancel)
}

/// [`walk_from`] with `opts`.
pub fn walk_from_with(
    fs: &dyn Fs,
    root: &Path,
    subtrees: &[String],
    kind: LibraryKind,
    opts: WalkOptions,
    cancel: &CancellationToken,
) -> Result<WalkOutput> {
    match walk_pool(kind) {
        Some(pool) => pool.install(|| walk_on_pool(fs, root, subtrees, opts, cancel)),
        None => walk_on_pool(fs, root, subtrees, opts, cancel),
    }
}

/// Threads a walk of a network share keeps busy: each call waits on a
/// round trip, so many in flight hide the latency (SMB and NFS servers
/// answer them in parallel).
pub const NETWORK_WALK_THREADS: usize = 16;
/// Threads for a walk of a local or removable disk: one per core, and at
/// least 4 (a USB disk or a slow laptop drive still overlaps its calls).
pub fn local_walk_threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().max(4))
}

/// The pool a walk of a library of `kind` runs on, built on first use and
/// kept. `None` when its threads could not be started: the walk then runs
/// on the global pool.
fn walk_pool(kind: LibraryKind) -> Option<&'static rayon::ThreadPool> {
    static NETWORK: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    static LOCAL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    let (cell, threads, name) = match kind {
        LibraryKind::Network => (&NETWORK, NETWORK_WALK_THREADS, "walk-net"),
        LibraryKind::Local | LibraryKind::Removable => (&LOCAL, local_walk_threads(), "walk"),
    };
    cell.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(move |i| format!("{name}-{i}"))
            .build()
            .inspect_err(|e| tracing::warn!(error = %e, "walking on the shared pool"))
            .ok()
    })
    .as_ref()
}

fn walk_on_pool(
    fs: &dyn Fs,
    root: &Path,
    subtrees: &[String],
    opts: WalkOptions,
    cancel: &CancellationToken,
) -> Result<WalkOutput> {
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    if !root_readable(fs, root) {
        return Err(CoreError::LibraryOffline(root.to_path_buf()));
    }
    let output = Mutex::new(WalkOutput::default());
    subtrees.par_iter().for_each(|rel| {
        let dir = if rel.is_empty() {
            root.to_path_buf()
        } else {
            root.join(rel)
        };
        if rel.is_empty() {
            visit(fs, &dir, rel, opts, &output, cancel);
            return;
        }
        // Every folder on the way must be one a full walk would enter.
        let mut names = rel.split('/');
        let name = names.next_back().unwrap_or_default();
        if !names.all(Rules::keep_dir) {
            return;
        }
        match fs.metadata(&dir) {
            // Gone (deleted or moved away): nothing to list.
            Err(_) => {}
            Ok(meta) if meta.is_dir => {
                if Rules::keep_dir(name) {
                    visit(fs, &dir, rel, opts, &output, cancel);
                }
            }
            // A single file (a watcher reports files too).
            Ok(meta) => {
                if Rules::keep_file(name) {
                    lock(&output).files.push(FileEntry {
                        rel_path: rel.clone(),
                        size: meta.len,
                        mtime_ns: meta.mtime_ns,
                        kind: classify(name),
                    });
                }
            }
        }
    });
    if cancel.is_cancelled() {
        return Err(CoreError::Cancelled);
    }
    let mut output = output.into_inner().unwrap_or_else(|p| p.into_inner());
    output
        .files
        .sort_unstable_by(|a, b| a.rel_path.cmp(&b.rel_path));
    output.files.dedup_by(|a, b| a.rel_path == b.rel_path);
    output.skipped.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    output.temps.sort_unstable();
    Ok(output)
}

/// Lists `dir` (at `rel` inside the library), then its subfolders in
/// parallel. Symlinks are never followed, so loops cannot happen.
fn visit(
    fs: &dyn Fs,
    dir: &Path,
    rel: &str,
    opts: WalkOptions,
    out: &Mutex<WalkOutput>,
    cancel: &CancellationToken,
) {
    if cancel.is_cancelled() {
        return;
    }
    let entries = match fs.read_dir(dir) {
        Ok(e) => e,
        Err(err) => {
            tracing::warn!(path = %dir.display(), error = %err, "skipping unreadable path");
            lock(out).skipped.push(SkippedPath {
                path: dir.to_path_buf(),
                reason: SkipReason::Unreadable,
            });
            return;
        }
    };
    lock(out).dirs += 1;
    let join = |name: &str| {
        if rel.is_empty() {
            name.to_owned()
        } else {
            format!("{rel}/{name}")
        }
    };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let mut temps = Vec::new();
    let mut unlisted = Vec::new();
    for e in &entries {
        let Some(name) = e.name.to_str() else {
            lock(out).skipped.push(SkippedPath {
                path: dir.join(&e.name),
                reason: SkipReason::NonUtf8,
            });
            continue;
        };
        match e.kind {
            EntryKind::Dir if Rules::keep_dir(name) => dirs.push((dir.join(name), join(name))),
            EntryKind::Dir if opts.count_unlisted => unlisted.push(dir.join(name)),
            EntryKind::File if Rules::keep_file(name) => {
                files.push((dir.join(name), join(name), classify(name), e.meta));
            }
            EntryKind::File if crate::fsx::is_temp_name(name) => temps.push(join(name)),
            _ => {}
        }
    }
    if !temps.is_empty() {
        lock(out).temps.append(&mut temps);
    }
    files.par_iter().for_each(|(path, rel_path, kind, listed)| {
        if cancel.is_cancelled() {
            return;
        }
        match listed.map_or_else(|| fs.metadata(path), Ok) {
            Ok(meta) => lock(out).files.push(FileEntry {
                rel_path: rel_path.clone(),
                size: meta.len,
                mtime_ns: meta.mtime_ns,
                kind: *kind,
            }),
            Err(err) => {
                tracing::warn!(path = %path.display(), error = %err, "cannot stat file");
                lock(out).skipped.push(SkippedPath {
                    path: path.clone(),
                    reason: SkipReason::Unreadable,
                });
            }
        }
    });
    unlisted.par_iter().for_each(|path| {
        let n = count_dirs(fs, path, cancel);
        lock(out).unlisted_dirs += n;
    });
    dirs.par_iter()
        .for_each(|(path, rel)| visit(fs, path, rel, opts, out, cancel));
}

/// `dir` and every folder below it, symlinks not followed (as the
/// monitor's watcher sees them). A folder that can't be listed counts
/// alone.
fn count_dirs(fs: &dyn Fs, dir: &Path, cancel: &CancellationToken) -> u64 {
    if cancel.is_cancelled() {
        return 1;
    }
    let Ok(entries) = fs.read_dir(dir) else {
        return 1;
    };
    let subdirs: Vec<PathBuf> = entries
        .iter()
        .filter(|e| e.kind == EntryKind::Dir)
        .map(|e| dir.join(&e.name))
        .collect();
    1 + subdirs
        .par_iter()
        .map(|d| count_dirs(fs, d, cancel))
        .sum::<u64>()
}

fn lock(m: &Mutex<WalkOutput>) -> std::sync::MutexGuard<'_, WalkOutput> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::RealFs;
    use std::fs;

    fn touch(root: &Path, rel: &str, bytes: &[u8]) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    fn walk(root: &Path) -> WalkOutput {
        walk_library(&RealFs, root, &CancellationToken::new()).unwrap()
    }

    fn paths(out: &WalkOutput) -> Vec<&str> {
        out.files.iter().map(|f| f.rel_path.as_str()).collect()
    }

    #[test]
    fn classifies_uppercase_extensions() {
        assert_eq!(classify("A.STL"), FileKind::Printable(PrintableFormat::Stl));
        assert_eq!(
            classify("b.3MF"),
            FileKind::Printable(PrintableFormat::ThreeMf)
        );
        assert_eq!(classify("c.Obj"), FileKind::Printable(PrintableFormat::Obj));
        assert_eq!(classify("readme.md"), FileKind::Other);
        assert_eq!(classify("stl"), FileKind::Other);
    }

    #[test]
    fn classifies_sliced_files() {
        assert_eq!(classify("Benchy.gcode.3mf"), FileKind::Sliced);
        assert_eq!(classify("Benchy.GCODE.3MF"), FileKind::Sliced);
        assert_eq!(classify("a.GCODE"), FileKind::Sliced);
        assert_eq!(classify("a.gcode"), FileKind::Sliced);
        assert_eq!(
            classify("a.3mf"),
            FileKind::Printable(PrintableFormat::ThreeMf)
        );
        assert_eq!(
            classify("a.gcode.stl"),
            FileKind::Printable(PrintableFormat::Stl)
        );
        assert_eq!(classify(".gcode"), FileKind::Other);
    }

    #[test]
    fn walks_nested_files_with_forward_slashes() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a/b/c.stl", b"12345");
        touch(d.path(), "a/x.png", b"12");
        let out = walk(d.path());
        assert_eq!(paths(&out), ["a/b/c.stl", "a/x.png"]);
        assert_eq!(out.files[0].size, 5);
        assert_eq!(out.files[0].kind, FileKind::Printable(PrintableFormat::Stl));
        assert_eq!(out.files[1].size, 2);
        assert_eq!(out.files[1].kind, FileKind::Other);
        assert!(out.files.iter().all(|f| f.mtime_ns > 0));
        assert_eq!(out.dirs, 3, "the root, a and a/b");
    }

    #[test]
    fn skips_hidden_entries_but_not_sidecars() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), ".hidden/a.stl", b"x");
        touch(d.path(), ".hidden/.printdex.toml", b"x");
        touch(d.path(), "m/.printdex.toml", b"x");
        touch(d.path(), "m/.hook.stl.printdex.toml", b"x");
        touch(d.path(), "m/.DS_Store", b"x");
        touch(d.path(), "m/.printdex.toml.tmp", b"x");
        let out = walk(d.path());
        assert_eq!(
            paths(&out),
            ["m/.hook.stl.printdex.toml", "m/.printdex.toml"]
        );
        assert!(out.files.iter().all(|f| f.kind == FileKind::Sidecar));
    }

    #[test]
    fn counts_unlisted_folders_only_when_asked() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "m/a.stl", b"x");
        touch(d.path(), "m/@eaDir/a.stl/SYNOPHOTO_THUMB_S.jpg", b"x");
        touch(d.path(), ".git/objects/ab/x", b"x");
        fs::create_dir_all(d.path().join(".git/refs")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(d.path().join("m"), d.path().join("link")).unwrap();
        let out = walk(d.path());
        assert_eq!((out.dirs, out.unlisted_dirs), (2, 0), "the root and m");
        let out = walk_from_with(
            &RealFs,
            d.path(),
            &[String::new()],
            LibraryKind::Local,
            WalkOptions {
                count_unlisted: true,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        // @eaDir, @eaDir/a.stl, .git, .git/objects, .git/objects/ab,
        // .git/refs; the symlink is not followed.
        assert_eq!((out.dirs, out.unlisted_dirs), (2, 6));
        assert_eq!(paths(&out), ["m/a.stl"]);
    }

    #[test]
    fn reports_temp_files_apart_from_files() {
        const U: &str = "0190aaaabbbbccccddddeeeeffff0000";
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "m/a.stl", b"x");
        touch(d.path(), &format!("m/.printdex.toml.tmp-{U}"), b"x");
        touch(d.path(), &format!(".printdex-{}.tmp", &U[..16]), b"x");
        // A hidden folder isn't listed, so neither is its temp file.
        touch(d.path(), &format!(".hidden/.x.tmp-{U}"), b"x");
        // Not a temp name.
        touch(d.path(), "m/.printdex.toml.tmp", b"x");
        let out = walk(d.path());
        assert_eq!(paths(&out), ["m/a.stl"]);
        assert_eq!(
            out.temps,
            [
                format!(".printdex-{}.tmp", &U[..16]),
                format!("m/.printdex.toml.tmp-{U}")
            ]
        );
    }

    #[test]
    fn junk_folders_match_case_insensitively() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "$recycle.bin/x.stl", b"x");
        touch(d.path(), "@Recycle/x.stl", b"x");
        touch(d.path(), "@recently-snapshot/x.stl", b"x");
        touch(d.path(), "EADIR/keep.stl", b"x");
        assert_eq!(paths(&walk(d.path())), ["EADIR/keep.stl"]);
    }

    #[test]
    fn subtree_walk_lists_only_those_folders() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a/x.stl", b"x");
        touch(d.path(), "b/y.stl", b"x");
        touch(d.path(), "b/c/z.stl", b"x");
        let out = walk_from(
            &RealFs,
            d.path(),
            &["b".into(), "gone".into()],
            LibraryKind::Local,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(paths(&out), ["b/c/z.stl", "b/y.stl"]);
    }

    #[test]
    fn subtree_walk_takes_single_files_and_skips_hidden() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a/x.stl", b"x");
        touch(d.path(), "loose.stl", b"x");
        touch(d.path(), ".hidden/y.stl", b"x");
        touch(d.path(), "a/@eaDir/t.stl", b"x");
        let out = walk_from(
            &RealFs,
            d.path(),
            &[
                "a/x.stl".into(),
                "loose.stl".into(),
                ".hidden/y.stl".into(),
                "a/@eaDir".into(),
            ],
            LibraryKind::Local,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(paths(&out), ["a/x.stl", "loose.stl"]);
    }

    #[test]
    fn chaos_failures_skip_folders_not_the_walk() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..20 {
            touch(d.path(), &format!("m{i}/a.stl"), b"x");
        }
        let fs = crate::fs::ChaosFs::new().failing_every(7);
        let out = walk_library(&fs, d.path(), &CancellationToken::new());
        // Either the root failed (offline) or some entries were skipped.
        if let Ok(out) = out {
            assert!(out.files.len() + out.skipped.len() >= 20);
        }
    }

    /// Lists like Windows does: size and mtime come with each name, and
    /// counts the stats made on top.
    #[derive(Debug, Default)]
    struct ListedMetaFs {
        stats: std::sync::atomic::AtomicU64,
    }

    impl Fs for ListedMetaFs {
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<crate::fs::DirEntry>> {
            let mut entries = RealFs.read_dir(path)?;
            for e in &mut entries {
                if e.kind == EntryKind::File {
                    e.meta = Some(RealFs.metadata(&path.join(&e.name))?);
                }
            }
            Ok(entries)
        }
        fn metadata(&self, path: &Path) -> std::io::Result<crate::fs::Meta> {
            self.stats
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            RealFs.metadata(path)
        }
        fn open(&self, path: &Path) -> std::io::Result<Box<dyn crate::fs::ReadSeek>> {
            RealFs.open(path)
        }
    }

    #[test]
    fn listed_metadata_saves_a_stat_per_file() {
        let d = tempfile::tempdir().unwrap();
        for i in 0..10 {
            touch(d.path(), &format!("m{}/p{i}.stl", i % 3), b"12345");
        }
        let fs = ListedMetaFs::default();
        let out = walk_library(&fs, d.path(), &CancellationToken::new()).unwrap();
        assert_eq!(out.files, walk(d.path()).files);
        // The root's own check only.
        assert_eq!(fs.stats.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn ignores_nas_junk_dirs() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "@eaDir/x.stl", b"x");
        touch(d.path(), "m/__MACOSX/y.stl", b"x");
        touch(d.path(), "#recycle/z.stl", b"x");
        assert!(walk(d.path()).files.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_symlink_loops() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "m/a.stl", b"x");
        std::os::unix::fs::symlink("..", d.path().join("m/loop")).unwrap();
        assert_eq!(paths(&walk(d.path())), ["m/a.stl"]);
    }

    #[cfg(unix)]
    #[test]
    fn skips_unreadable_dirs() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "locked/x.stl", b"x");
        touch(d.path(), "ok/a.stl", b"x");
        let locked = d.path().join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&locked).is_ok() {
            // Running as root: permissions are not enforced, nothing to test.
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        let out = walk(d.path());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(paths(&out), ["ok/a.stl"]);
        assert!(
            out.skipped
                .iter()
                .any(|s| s.path.ends_with("locked") && s.reason == SkipReason::Unreadable),
            "{:?}",
            out.skipped
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn skips_non_utf8_names() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join(OsStr::from_bytes(b"bad\xffname.stl")), b"x").unwrap();
        touch(d.path(), "good.stl", b"x");
        let out = walk(d.path());
        assert_eq!(paths(&out), ["good.stl"]);
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].reason, SkipReason::NonUtf8);
    }

    #[test]
    fn missing_root_is_library_offline() {
        let d = tempfile::tempdir().unwrap();
        let r = walk_library(&RealFs, &d.path().join("gone"), &CancellationToken::new());
        assert!(matches!(r, Err(CoreError::LibraryOffline(_))));
    }

    #[test]
    fn cancelled_walk_returns_cancelled() {
        let d = tempfile::tempdir().unwrap();
        touch(d.path(), "a.stl", b"x");
        let c = CancellationToken::new();
        c.cancel();
        assert!(matches!(
            walk_library(&RealFs, d.path(), &c),
            Err(CoreError::Cancelled)
        ));
    }
}
