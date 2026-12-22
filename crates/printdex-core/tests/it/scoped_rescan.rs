//! Watcher-triggered rescans read and write only the folder whose grouping
//! the change can affect, and end with the rows a full scan makes.

use std::fs;
use std::path::{Path, PathBuf};

use printdex_core::ids::Uuid;
use printdex_core::{Engine, Library, ModelId};
use sqlx::{Connection, SqliteConnection};
use tokio_util::sync::CancellationToken;

fn write(root: &Path, rel: &str, body: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

async fn open(dir: &Path, root: &Path) -> (Engine, Library) {
    open_with(dir, root, false).await
}

async fn open_with(dir: &Path, root: &Path, sidecars: bool) -> (Engine, Library) {
    let engine = Engine::open(&dir.join("data")).await.unwrap();
    let lib = engine.add_library(root, None).await.unwrap();
    let lib = engine.set_sidecars(lib.id, sidecars).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    (engine, lib)
}

async fn sql(dir: &Path) -> SqliteConnection {
    let db = dir.join("data/printdex.db");
    SqliteConnection::connect(&format!("sqlite://{}", db.display()))
        .await
        .unwrap()
}

#[tokio::test]
async fn subtree_rescan_is_scoped_to_the_model_folder() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    for t in 0..10 {
        for m in 0..200 {
            for file in ["stl/a.stl", "stl/b.stl", "cover.jpg"] {
                let rel = format!("Top{t}/Model{m:03}/{file}");
                write(&root, &rel, rel.as_bytes());
            }
        }
    }
    let (engine, lib) = open(dir.path(), &root).await;

    let touched = "Top3/Model042/stl/a.stl";
    write(&root, touched, b"new and longer contents of a");
    let before = engine.rows_loaded();
    let s = engine
        .rescan_paths(lib.id, vec![touched.to_owned()], CancellationToken::new())
        .await
        .unwrap();
    let loaded = engine.rows_loaded() - before;
    assert_eq!(s.fingerprinted, 1);
    assert!(
        loaded <= 50,
        "{loaded} rows loaded for one changed file in a 3-file model"
    );
    let hash: Option<i64> = sqlx::query_scalar("SELECT fp_hash FROM parts WHERE rel_path = ?")
        .bind(touched)
        .fetch_one(&mut sql(dir.path()).await)
        .await
        .unwrap();
    let fresh = tempfile::tempdir().unwrap();
    let (_e, _) = open(fresh.path(), &root).await;
    let want: Option<i64> = sqlx::query_scalar("SELECT fp_hash FROM parts WHERE rel_path = ?")
        .bind(touched)
        .fetch_one(&mut sql(fresh.path()).await)
        .await
        .unwrap();
    assert_eq!(hash, want);
}

/// Present models, parts and assets, without ids, times or numbers.
/// A batch touching more subfolders than `stays_container` probes (32)
/// before the one that would show the parent stays a container: the scope
/// widens instead of guessing, and the rows still match a full scan.
#[tokio::test]
async fn batch_past_the_subfolder_probe_cap_matches_full_rescan() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    for i in 0..40 {
        let rel = format!("Shelf/Cat/s{i:02}/a.stl");
        write(&root, &rel, rel.as_bytes());
    }
    // Sorts after every s.. folder: the 33rd probe would find it.
    write(&root, "Shelf/Cat/zz/keep.stl", b"keep");
    write(&root, "Shelf/Dog/d.stl", b"d");
    let (engine, lib) = open(dir.path(), &root).await;
    let mut paths = Vec::new();
    for i in 0..40 {
        let rel = format!("Shelf/Cat/s{i:02}/a.stl");
        write(&root, &rel, format!("{rel} changed").as_bytes());
        paths.push(rel);
    }
    // A part folder appears in one of them, and another loses its model.
    write(&root, "Shelf/Cat/s05/stl/p.stl", b"p");
    paths.push("Shelf/Cat/s05/stl".into());
    remove(&root, "Shelf/Cat/s07/a.stl");
    let s = engine
        .rescan_paths(lib.id, paths, CancellationToken::new())
        .await
        .unwrap();
    assert!(s.partial);
    assert_eq!(s.fingerprinted, 40, "39 changed and p.stl");
    let got = dump(dir.path()).await;
    let applies = engine.scan_applies();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        engine.scan_applies(),
        applies,
        "a full rescan changes nothing"
    );
    let fresh = tempfile::tempdir().unwrap();
    let (_e, _) = open(fresh.path(), &root).await;
    assert_eq!(got, dump(fresh.path()).await);
}

/// [`RealFs`](printdex_core::fs::RealFs), except that listing the folders
/// in `locked` fails, as a folder without read permission does (its own
/// metadata still reads).
#[derive(Debug, Default)]
struct LockedFs {
    locked: std::sync::Mutex<Vec<PathBuf>>,
}

impl printdex_core::fs::Fs for LockedFs {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<printdex_core::fs::DirEntry>> {
        if self.locked.lock().unwrap().iter().any(|l| l == path) {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        printdex_core::fs::RealFs.read_dir(path)
    }
    fn metadata(&self, path: &Path) -> std::io::Result<printdex_core::fs::Meta> {
        printdex_core::fs::RealFs.metadata(path)
    }
    fn open(&self, path: &Path) -> std::io::Result<Box<dyn printdex_core::fs::ReadSeek>> {
        printdex_core::fs::RealFs.open(path)
    }
}

/// A batch that meets a folder it can't list widens to the top-level
/// folder, keeps what was stored under the unreadable one, and still takes
/// the other changes; once the folder reads again a full rescan catches up
/// and ends where a fresh scan does.
#[tokio::test]
async fn unreadable_folder_widens_the_scope_and_keeps_its_rows() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    for rel in [
        "Shelf/Cat/Locked/l.stl",
        "Shelf/Cat/Other/o.stl",
        "Shelf/Dog/d.stl",
    ] {
        write(&root, rel, rel.as_bytes());
    }
    let fs = std::sync::Arc::new(LockedFs::default());
    let data = dir.path().join("data");
    let engine = Engine::open_with_fs(&data, &data.join("cache"), fs.clone())
        .await
        .unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    let lib = engine.set_sidecars(lib.id, false).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    // The folder stops reading; a file appears in it and one beside it.
    // The path the engine walks (macOS resolves /var to /private/var).
    let locked = lib.path.join("Shelf/Cat/Locked");
    fs.locked.lock().unwrap().push(locked.clone());
    write(&root, "Shelf/Cat/Locked/new.stl", b"new");
    write(&root, "Shelf/Cat/Other/o2.stl", b"o2");
    engine
        .rescan_paths(
            lib.id,
            vec![
                "Shelf/Cat/Locked/new.stl".into(),
                "Shelf/Cat/Other/o2.stl".into(),
            ],
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let rows = dump(dir.path()).await;
    let has = |p: &str| rows.iter().any(|r| r.starts_with(&format!("P|{p}|")));
    assert!(has("Shelf/Cat/Locked/l.stl"), "kept: {rows:#?}");
    assert!(has("Shelf/Cat/Other/o2.stl"), "the other change: {rows:#?}");
    assert!(has("Shelf/Dog/d.stl"), "{rows:#?}");
    assert!(!has("Shelf/Cat/Locked/new.stl"), "{rows:#?}");
    let (_, skipped) = engine.skipped_files(lib.id, 10).await.unwrap();
    let skipped: Vec<&str> = skipped.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(skipped, ["Shelf/Cat/Locked"]);

    fs.locked.lock().unwrap().clear();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let got = dump(dir.path()).await;
    let fresh = tempfile::tempdir().unwrap();
    let (_e, _) = open(fresh.path(), &root).await;
    assert_eq!(got, dump(fresh.path()).await);
    assert_eq!(engine.skipped_files(lib.id, 10).await.unwrap().0, 0);
}

async fn dump(dir: &Path) -> Vec<String> {
    let mut c = sql(dir).await;
    let mut out: Vec<String> = sqlx::query_scalar(
        "SELECT 'M|' || kind || '|' || rel_path || '|' || name
         FROM models WHERE missing_since IS NULL ORDER BY rel_path",
    )
    .fetch_all(&mut c)
    .await
    .unwrap();
    out.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT 'P|' || p.rel_path || '|' || m.rel_path || '|' || (m.missing_since IS NULL)
                    || '|' || p.format || '|' || p.size || '|' || p.mtime_ns
                    || '|' || ifnull(p.fp_hash, '-') || '|' || ifnull(p.material_fp, '-')
                    || '|' || ifnull(p.path_material, '-')
             FROM parts p JOIN models m ON m.id = p.model_id
             WHERE p.missing_since IS NULL ORDER BY p.rel_path",
        )
        .fetch_all(&mut c)
        .await
        .unwrap(),
    );
    out.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT 'A|' || a.rel_path || '|' || m.rel_path || '|' || (m.missing_since IS NULL)
                    || '|' || a.size || '|' || a.mtime_ns || '|' || a.kind
             FROM assets a JOIN models m ON m.id = a.model_id
             WHERE a.missing_since IS NULL ORDER BY a.rel_path",
        )
        .fetch_all(&mut c)
        .await
        .unwrap(),
    );
    out
}

/// [`dump`] plus each present model's tags, which only identity carries
/// across a move or a change (a fresh install can't have them).
async fn dump_with_tags(dir: &Path) -> Vec<String> {
    let mut out = dump(dir).await;
    let mut c = sql(dir).await;
    out.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT 'T|' || m.rel_path || '|' || t.name
             FROM model_tags mt JOIN models m ON m.id = mt.model_id
             JOIN tags t ON t.id = mt.tag_id
             WHERE m.missing_since IS NULL ORDER BY m.rel_path, t.name",
        )
        .fetch_all(&mut c)
        .await
        .unwrap(),
    );
    out
}

const DIR_NAMES: &[&str] = &["Orc", "Elf", "stl", "Parts", "box b", "PLA"];
const FILE_NAMES: &[&str] = &[
    "x.stl",
    "x.3mf",
    "X.obj",
    "y.stl",
    "z.3mf",
    "w.obj",
    "cover.jpg",
    "notes.txt",
    "x.gcode.3mf",
    "X_PLA.gcode",
    "plate_1.gcode",
];

fn pick<'a>(rng: &mut fastrand::Rng, from: &[&'a str]) -> &'a str {
    from[rng.usize(..from.len())]
}

/// A random folder path, `""` (the root) now and then.
fn random_dir(rng: &mut fastrand::Rng) -> String {
    if rng.u8(..8) == 0 {
        return String::new();
    }
    let depth = rng.usize(1..=3);
    (0..depth)
        .map(|_| pick(rng, DIR_NAMES))
        .collect::<Vec<_>>()
        .join("/")
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

fn is_printable(rel: &str) -> bool {
    let l = rel.to_ascii_lowercase();
    l.ends_with(".stl") || l.ends_with(".3mf") || l.ends_with(".obj")
}

/// Every file under `root`, relative, `/`-joined.
fn files_under(root: &Path) -> Vec<String> {
    fn rec(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let p = e.path();
            if e.file_type().unwrap().is_dir() {
                rec(root, &p, out);
            } else {
                let rel = p.strip_prefix(root).unwrap();
                let parts: Vec<_> = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push(parts.join("/"));
            }
        }
    }
    let mut out = Vec::new();
    rec(root, root, &mut out);
    out.sort();
    out
}

/// Folders holding files, relative.
fn dirs_of(files: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = files
        .iter()
        .filter_map(|f| f.rsplit_once('/').map(|(d, _)| d.to_owned()))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

fn remove(root: &Path, rel: &str) {
    let p = root.join(rel);
    if p.is_dir() {
        fs::remove_dir_all(p).unwrap();
    } else {
        fs::remove_file(p).unwrap();
    }
}

/// Applies a random change to `root` (through `engine` for file actions)
/// and returns the paths a watcher would report, with a description.
async fn random_change(
    rng: &mut fastrand::Rng,
    root: &Path,
    engine: &Engine,
    lib: &Library,
    data: &Path,
) -> Option<(Vec<String>, String)> {
    let files = files_under(root);
    let dirs = dirs_of(&files);
    let printables: Vec<&String> = files.iter().filter(|f| is_printable(f)).collect();
    let any_dir = |rng: &mut fastrand::Rng| -> String {
        if !dirs.is_empty() && rng.bool() {
            dirs[rng.usize(..dirs.len())].clone()
        } else {
            random_dir(rng)
        }
    };
    let nonce = rng.u32(..);
    let body = |rel: &str| format!("{rel} {nonce}").into_bytes();
    match rng.u8(..11) {
        // Add a file (printable or not).
        0 => {
            let rel = join(&any_dir(rng), pick(rng, FILE_NAMES));
            write(root, &rel, &body(&rel));
            Some((vec![rel.clone()], format!("add {rel}")))
        }
        // Delete a file.
        1 if !files.is_empty() => {
            let rel = files[rng.usize(..files.len())].clone();
            remove(root, &rel);
            Some((vec![rel.clone()], format!("delete {rel}")))
        }
        // Delete a printable (often a folder's last one).
        2 if !printables.is_empty() => {
            let rel = printables[rng.usize(..printables.len())].clone();
            remove(root, &rel);
            Some((vec![rel.clone()], format!("delete printable {rel}")))
        }
        // Rename a printable, in its folder or into another. (Same format:
        // a rename that changes it keeps a 3MF's material fingerprint, as
        // any rescan does.)
        3 if !printables.is_empty() => {
            let from = printables[rng.usize(..printables.len())].clone();
            let dir = if rng.bool() {
                from.rsplit_once('/').map_or("", |(d, _)| d).to_owned()
            } else {
                any_dir(rng)
            };
            let ext = from.rsplit_once('.').map_or("", |(_, e)| e);
            let to = join(&dir, &format!("{}.{ext}", pick(rng, &["x", "y", "Z", "w"])));
            if to == from || root.join(&to).exists() {
                return None;
            }
            fs::create_dir_all(root.join(&to).parent().unwrap()).unwrap();
            fs::rename(root.join(&from), root.join(&to)).unwrap();
            Some((
                vec![from.clone(), to.clone()],
                format!("rename {from} -> {to}"),
            ))
        }
        // Add a part folder with a file in it.
        4 => {
            let dir = join(&any_dir(rng), pick(rng, &["stl", "STLs", "parts"]));
            let rel = join(&dir, pick(rng, &["p.stl", "q.obj"]));
            write(root, &rel, &body(&rel));
            Some((vec![dir.clone()], format!("add part folder {rel}")))
        }
        // Remove a folder (a part folder or any).
        5 if !dirs.is_empty() => {
            let dir = dirs[rng.usize(..dirs.len())].clone();
            remove(root, &dir);
            Some((vec![dir.clone()], format!("remove folder {dir}")))
        }
        // Drop a 3MF into a folder (a folder model, often).
        6 if !dirs.is_empty() => {
            let dir = dirs[rng.usize(..dirs.len())].clone();
            let rel = join(&dir, "drop.3mf");
            write(root, &rel, &body(&rel));
            Some((vec![rel.clone()], format!("drop 3mf {rel}")))
        }
        // Change a file's contents.
        7 if !files.is_empty() => {
            let rel = files[rng.usize(..files.len())].clone();
            write(root, &rel, &body(&format!("{rel} changed")));
            Some((vec![rel.clone()], format!("change {rel}")))
        }
        // Move a model with a file action.
        8 => {
            let mut c = SqliteConnection::connect(&format!(
                "sqlite://{}",
                data.join("printdex.db").display()
            ))
            .await
            .unwrap();
            let models: Vec<(Vec<u8>, String)> = sqlx::query_as(
                "SELECT id, rel_path FROM models WHERE missing_since IS NULL ORDER BY rel_path",
            )
            .fetch_all(&mut c)
            .await
            .unwrap();
            if models.is_empty() {
                return None;
            }
            let (id, from) = models[rng.usize(..models.len())].clone();
            let id = ModelId(Uuid::from_slice(&id).unwrap());
            let folder = any_dir(rng);
            let name = from.rsplit('/').next().unwrap();
            let to = join(&folder, name);
            engine.move_models(&[id], lib.id, &folder).await.ok()?;
            Some((
                vec![from.clone(), to.clone()],
                format!("move {from} -> {to}"),
            ))
        }
        // Nothing changed; the watcher saw something anyway.
        9 => {
            let rel = if files.is_empty() || rng.bool() {
                any_dir(rng)
            } else {
                files[rng.usize(..files.len())].clone()
            };
            (!rel.is_empty()).then(|| (vec![rel.clone()], format!("no change at {rel}")))
        }
        // A new folder with files in it.
        _ => {
            let dir = join(&any_dir(rng), pick(rng, DIR_NAMES));
            for _ in 0..rng.usize(1..=3) {
                let rel = join(&dir, pick(rng, FILE_NAMES));
                write(root, &rel, &body(&rel));
            }
            Some((vec![dir.clone()], format!("add folder {dir}")))
        }
    }
}

/// One random case of [`scoped_rescan_matches_full_rescan`], built from
/// `seed`, in a fresh temporary folder: a library, a batch of changes and
/// one rescan of the paths they touched (`scoped`) or of everything.
struct Case {
    dir: tempfile::TempDir,
    root: PathBuf,
    engine: Engine,
    lib: Library,
    sidecars: bool,
    before: Vec<String>,
    paths: Vec<String>,
    what: Vec<String>,
    /// [`Engine::scan_applies`] just before the rescan.
    applies: u64,
}

async fn run_case(seed: u64, scoped: bool) -> Option<Case> {
    let mut rng = fastrand::Rng::with_seed(seed);
    let dir = tempfile::tempdir().unwrap();
    let root: PathBuf = dir.path().join("lib");
    fs::create_dir_all(&root).unwrap();
    for _ in 0..rng.usize(3..=12) {
        let rel = join(&random_dir(&mut rng), pick(&mut rng, FILE_NAMES));
        write(&root, &rel, rel.as_bytes());
    }
    // Every other case keeps sidecars, with a tag or two on its models:
    // moves and changes must carry them (and their files) along.
    let sidecars = rng.bool();
    let (engine, lib) = open_with(dir.path(), &root, sidecars).await;
    let data = dir.path().join("data");
    if sidecars {
        let mut c = sql(dir.path()).await;
        let ids: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT id FROM models WHERE missing_since IS NULL ORDER BY rel_path",
        )
        .fetch_all(&mut c)
        .await
        .unwrap();
        for n in 0..rng.usize(1..=2).min(ids.len()) {
            let id = ModelId(Uuid::from_slice(&ids[rng.usize(..ids.len())]).unwrap());
            engine.add_tag(id, &format!("t{n}")).await.unwrap();
        }
        engine.flush_sidecars().await;
    }
    let before = files_under(&root);
    // One change most of the time; now and then a batch, as a watcher
    // reports a burst (a sync client, an unzip) in one rescan.
    let batch = if rng.u8(..3) == 0 {
        rng.usize(2..=4)
    } else {
        1
    };
    let (mut paths, mut what) = (Vec::new(), Vec::new());
    for _ in 0..batch {
        if let Some((p, w)) = random_change(&mut rng, &root, &engine, &lib, &data).await {
            paths.extend(p);
            what.push(w);
        }
    }
    // An emptied library is refused as offline by a full scan (an
    // unmounted share looks the same); not what this test is about.
    if what.is_empty() || files_under(&root).is_empty() {
        return None;
    }
    let token = CancellationToken::new();
    let applies = engine.scan_applies();
    if scoped {
        engine
            .rescan_paths(lib.id, paths.clone(), token)
            .await
            .unwrap();
    } else {
        engine.rescan(lib.id, token).await.unwrap();
    }
    engine.flush_sidecars().await;
    Some(Case {
        dir,
        root,
        engine,
        lib,
        sidecars,
        before,
        paths,
        what,
        applies,
    })
}

#[tokio::test]
async fn scoped_rescan_matches_full_rescan() {
    let cases: u64 = std::env::var("PRINTDEX_SCOPED_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(240);
    // Seeds to start after (to run more cases in another process).
    let mut seed: u64 = std::env::var("PRINTDEX_SCOPED_FROM")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut ran = 0;
    let mut kinds = std::collections::BTreeMap::<String, u64>::new();
    let (mut batches, mut with_sidecars) = (0, 0);
    while ran < cases {
        seed += 1;
        let Some(case) = run_case(seed, true).await else {
            continue;
        };
        ran += 1;
        let Case {
            ref dir,
            ref root,
            ref engine,
            ref lib,
            sidecars,
            ref before,
            ref paths,
            ref what,
            applies,
        } = case;
        let what = what.join("; ");
        if what.split("; ").all(|w| w.starts_with("no change")) {
            assert_eq!(engine.scan_applies(), applies, "seed {seed}: {what}");
        }
        let after = files_under(root);
        let ctx = format!(
            "seed {seed}: {what} (rescanned {paths:?}, sidecars {sidecars})\nbefore: {before:#?}\nafter: {after:#?}"
        );
        let got = dump_with_tags(dir.path()).await;

        // The rows are ones a full rescan finds unchanged.
        let applies = engine.scan_applies();
        engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            engine.scan_applies(),
            applies,
            "{ctx}\na full rescan still changed rows"
        );

        // A fresh install scanning the result finds the same models.
        let fresh = tempfile::tempdir().unwrap();
        let (_fresh_engine, _) = open(fresh.path(), root).await;
        let want = dump(fresh.path()).await;
        let got_rows: Vec<&String> = got.iter().filter(|r| !r.starts_with("T|")).collect();
        assert_eq!(got_rows, want.iter().collect::<Vec<_>>(), "{ctx}");

        // The same history with a full rescan in place of the scoped one
        // ends with the same rows and tags: identity is kept the same way.
        if sidecars {
            let twin = run_case(seed, false).await.expect("the same case");
            assert_eq!(twin.what, case.what, "seed {seed}: replays the same");
            let full = dump_with_tags(twin.dir.path()).await;
            // Sizes and times are the twin's own files: compare the rest.
            let strip = |rows: &[String]| -> Vec<String> {
                rows.iter()
                    .map(|r| match r.split('|').next() {
                        Some("P") => {
                            let f: Vec<&str> = r.split('|').collect();
                            format!("{}|{}|{}|{}", f[0], f[1], f[2], f[4])
                        }
                        Some("A") => {
                            let f: Vec<&str> = r.split('|').collect();
                            format!("{}|{}|{}", f[0], f[1], f[2])
                        }
                        _ => r.clone(),
                    })
                    .collect()
            };
            assert_eq!(strip(&got), strip(&full), "{ctx}\nscoped vs full rescan");
            with_sidecars += 1;
        }
        if case.what.len() > 1 {
            batches += 1;
        }
        for w in &case.what {
            let kind = w.split(' ').next().unwrap_or_default().to_owned();
            *kinds.entry(kind).or_insert(0) += 1;
        }
    }
    if cases >= 200 {
        // File actions and unchanged folders (the fast path) were covered.
        for kind in ["move", "no", "delete", "rename", "drop"] {
            assert!(kinds.get(kind).copied().unwrap_or(0) >= 5, "{kinds:?}");
        }
        assert!(
            batches >= 20 && with_sidecars >= 50,
            "{batches} {with_sidecars}"
        );
    }
}
