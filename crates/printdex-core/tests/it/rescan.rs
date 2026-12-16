//! Rescans of a library that did not change: one load of the stored rows
//! and no regrouping or row writes. Each kind of change still falls through
//! to the full path.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use printdex_core::fs::ChaosFs;
use printdex_core::ids::Uuid;
use printdex_core::{CoreError, Engine, Library, ModelId, ScanSummary};
use sqlx::{Connection, SqliteConnection};
use tokio_util::sync::CancellationToken;

/// Folder models (one with a part folder and an asset), a 3MF single-file
/// model, a container with a loose part and a file no model holds.
const TREE: &[&str] = &[
    "Dragon/STLs/a.stl",
    "Dragon/STLs/b.stl",
    "Dragon/cover.jpg",
    "Orc/orc.3mf",
    "Props/sword.stl",
    "Props/notes.txt",
    "Props/Shield/shield.stl",
];

struct Fx {
    dir: tempfile::TempDir,
    root: PathBuf,
    engine: Engine,
    fs: Arc<ChaosFs>,
    lib: Library,
}

impl Fx {
    /// [`TREE`] scanned once.
    async fn new() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        for rel in TREE {
            write(&root, rel, rel.as_bytes());
        }
        let data = dir.path().join("data");
        let fs = Arc::new(ChaosFs::new());
        let engine = Engine::open_with_fs(&data, &data.join("cache"), fs.clone())
            .await
            .unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        let f = Fx {
            dir,
            root,
            engine,
            fs,
            lib,
        };
        f.scan().await;
        f
    }

    async fn try_scan(&self) -> printdex_core::Result<ScanSummary> {
        self.engine
            .rescan(self.lib.id, CancellationToken::new())
            .await
    }

    async fn scan(&self) -> ScanSummary {
        self.try_scan().await.unwrap()
    }

    /// Rescans and returns whether the rescan regrouped and wrote rows
    /// (entered `apply_scan`).
    async fn scan_applied(&self) -> bool {
        let before = self.engine.scan_applies();
        self.scan().await;
        self.engine.scan_applies() > before
    }

    async fn sql(&self) -> SqliteConnection {
        let db = self.dir.path().join("data/printdex.db");
        SqliteConnection::connect(&format!("sqlite://{}", db.display()))
            .await
            .unwrap()
    }

    /// Every model, part and asset row without ids and times.
    async fn dump(&self) -> Vec<String> {
        let mut c = self.sql().await;
        let mut out: Vec<String> = sqlx::query_scalar(
            "SELECT 'M|' || rel_path || '|' || name || '|' || kind || '|' || ifnull(number, '-')
                    || '|' || (missing_since IS NULL)
             FROM models ORDER BY rel_path",
        )
        .fetch_all(&mut c)
        .await
        .unwrap();
        out.extend(
            sqlx::query_scalar::<_, String>(
                "SELECT 'P|' || p.rel_path || '|' || m.rel_path || '|' || p.format || '|' || p.size
                        || '|' || p.mtime_ns || '|' || ifnull(p.fp_hash, '-')
                        || '|' || ifnull(p.material_fp, '-') || '|' || (p.missing_since IS NULL)
                 FROM parts p JOIN models m ON m.id = p.model_id ORDER BY p.rel_path",
            )
            .fetch_all(&mut c)
            .await
            .unwrap(),
        );
        out.extend(
            sqlx::query_scalar::<_, String>(
                "SELECT 'A|' || a.rel_path || '|' || m.rel_path || '|' || a.size
                        || '|' || a.mtime_ns || '|' || (a.missing_since IS NULL)
                 FROM assets a JOIN models m ON m.id = a.model_id ORDER BY a.rel_path",
            )
            .fetch_all(&mut c)
            .await
            .unwrap(),
        );
        out
    }

    /// `(present, fp_hash, material_fp, mtime_ns)` of the part at `rel`.
    async fn part(&self, rel: &str) -> (bool, Option<i64>, Option<i64>, i64) {
        sqlx::query_as(
            "SELECT missing_since IS NULL, fp_hash, material_fp, mtime_ns
             FROM parts WHERE rel_path = ?",
        )
        .bind(rel)
        .fetch_one(&mut self.sql().await)
        .await
        .unwrap()
    }

    /// Whether the model at `rel` is present; `None` when there is no row.
    async fn model_present(&self, rel: &str) -> Option<bool> {
        sqlx::query_scalar("SELECT missing_since IS NULL FROM models WHERE rel_path = ?")
            .bind(rel)
            .fetch_optional(&mut self.sql().await)
            .await
            .unwrap()
    }

    async fn asset_present(&self, rel: &str) -> Option<bool> {
        sqlx::query_scalar("SELECT missing_since IS NULL FROM assets WHERE rel_path = ?")
            .bind(rel)
            .fetch_optional(&mut self.sql().await)
            .await
            .unwrap()
    }
}

fn write(root: &Path, rel: &str, body: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn set_mtime(path: &Path, at: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

#[tokio::test]
async fn unchanged_rescan_loads_rows_once_and_skips_apply() {
    let f = Fx::new().await;
    let rows = f.dump().await;
    let last_scan = f.engine.libraries().await.unwrap()[0].last_full_scan_at;

    let (loaded, applies) = (f.engine.rows_loaded(), f.engine.scan_applies());
    let s = f.scan().await;
    let loaded = f.engine.rows_loaded() - loaded;
    let files = TREE.len() as u64;
    let models = 4;
    assert!(
        loaded <= files + models,
        "{loaded} rows loaded for {files} files and {models} models"
    );
    assert_eq!(f.engine.scan_applies(), applies, "apply_scan was entered");
    assert_eq!((s.files_seen, s.fingerprinted), (files, 0));
    assert_eq!(f.dump().await, rows);
    // It is still a full scan.
    tokio::time::sleep(Duration::from_millis(5)).await;
    let again = f.engine.libraries().await.unwrap()[0].last_full_scan_at;
    assert!(again >= last_scan);
}

#[tokio::test]
async fn unchanged_fast_path_ignores_files_no_model_holds() {
    let f = Fx::new().await;
    let rows = f.dump().await;
    // Next to a loose part: no model takes it.
    write(&f.root, "Props/more notes.txt", b"notes");
    assert!(!f.scan_applied().await);
    assert_eq!(f.dump().await, rows);
}

#[tokio::test]
async fn same_size_new_mtime_falls_through() {
    let f = Fx::new().await;
    let rel = "Dragon/STLs/a.stl";
    let (_, hash, _, mtime) = f.part(rel).await;
    // Same length, other bytes, a later mtime.
    let body = rel.as_bytes().iter().rev().copied().collect::<Vec<u8>>();
    write(&f.root, rel, &body);
    set_mtime(
        &f.root.join(rel),
        SystemTime::now() + Duration::from_secs(10),
    );
    let s = f.scan().await;
    assert_eq!(s.fingerprinted, 1);
    let (present, new_hash, _, new_mtime) = f.part(rel).await;
    assert!(present);
    assert_ne!(new_mtime, mtime);
    assert_ne!(new_hash, hash);
}

#[tokio::test]
async fn added_file_falls_through() {
    let f = Fx::new().await;
    // An asset added to a folder model, in a subfolder of it.
    write(&f.root, "Dragon/docs/README.md", b"readme");
    f.scan().await;
    assert_eq!(f.asset_present("Dragon/docs/README.md").await, Some(true));
    write(&f.root, "Goblin/goblin.stl", b"goblin");
    let s = f.scan().await;
    assert_eq!(s.models_added, 1);
    assert_eq!(f.model_present("Goblin").await, Some(true));
}

#[tokio::test]
async fn removed_file_goes_missing_and_comes_back() {
    let f = Fx::new().await;
    let rel = "Props/sword.stl";
    fs::remove_file(f.root.join(rel)).unwrap();
    let s = f.scan().await;
    assert_eq!(s.models_missing, 1);
    assert_eq!(f.model_present(rel).await, Some(false));
    assert!(!f.part(rel).await.0);
    // A removed asset goes missing too.
    fs::remove_file(f.root.join("Dragon/cover.jpg")).unwrap();
    f.scan().await;
    assert_eq!(f.asset_present("Dragon/cover.jpg").await, Some(false));

    // Back, unchanged: the rows come back too.
    write(&f.root, rel, rel.as_bytes());
    write(&f.root, "Dragon/cover.jpg", b"Dragon/cover.jpg");
    let s = f.scan().await;
    assert_eq!(s.models_returned, 1);
    assert_eq!(f.model_present(rel).await, Some(true));
    assert!(f.part(rel).await.0);
    assert_eq!(f.asset_present("Dragon/cover.jpg").await, Some(true));

    // One back and another gone in the same scan: as many files as present
    // rows, but not the same ones.
    let mtime = f.part(rel).await.3;
    fs::remove_file(f.root.join(rel)).unwrap();
    f.scan().await;
    // The very file again, mtime and all (restored from a backup).
    write(&f.root, rel, rel.as_bytes());
    set_mtime(
        &f.root.join(rel),
        SystemTime::UNIX_EPOCH + Duration::from_nanos(u64::try_from(mtime).unwrap()),
    );
    fs::remove_file(f.root.join("Orc/orc.3mf")).unwrap();
    let s = f.scan().await;
    assert_eq!((s.models_returned, s.models_missing), (1, 1));
    assert_eq!(f.model_present(rel).await, Some(true));
    assert_eq!(f.model_present("Orc/orc.3mf").await, Some(false));
}

#[tokio::test]
async fn pending_3mf_material_falls_through() {
    let f = Fx::new().await;
    let rel = "Orc/orc.3mf";
    let (_, hash, material_fp, _) = f.part(rel).await;
    assert_eq!(material_fp, hash);
    // A database from before 3MF materials were read.
    sqlx::query("UPDATE parts SET material_fp = NULL WHERE rel_path = ?")
        .bind(rel)
        .execute(&mut f.sql().await)
        .await
        .unwrap();
    let s = f.scan().await;
    assert_eq!(s.fingerprinted, 1);
    assert_eq!(f.part(rel).await.2, hash);
}

#[tokio::test]
async fn unreadable_folder_is_kept_and_listed() {
    let f = Fx::new().await;
    let rows = f.dump().await;
    let shield = f.root.join("Props/Shield");
    f.fs.unmount(&shield);
    let s = f.scan().await;
    assert_eq!(s.skipped, 1);
    // Its rows stay as they were, and the folder is listed as skipped.
    assert_eq!(f.dump().await, rows);
    let (total, list) = f.engine.skipped_files(f.lib.id, 10).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(list[0].path, "Props/Shield");

    // Readable again and unchanged: the list empties.
    f.fs.remount(&shield);
    f.scan().await;
    assert_eq!(f.engine.skipped_files(f.lib.id, 10).await.unwrap().0, 0);
    assert_eq!(f.dump().await, rows);
}

// APFS refuses names that aren't UTF-8, as in walk.rs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn skipped_file_change_is_recorded() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = Fx::new().await;
    let rows = f.dump().await;
    let bad = f.root.join("Props").join(OsStr::from_bytes(b"x\xff.stl"));
    fs::write(&bad, b"x").unwrap();
    // Deliberately the fast path: the file is skipped either way, and the
    // skip list is replaced after it.
    assert!(!f.scan_applied().await);
    assert_eq!(f.engine.skipped_files(f.lib.id, 10).await.unwrap().0, 1);
    assert_eq!(f.dump().await, rows);
    fs::remove_file(&bad).unwrap();
    f.scan().await;
    assert_eq!(f.engine.skipped_files(f.lib.id, 10).await.unwrap().0, 0);
}

#[tokio::test]
async fn missing_root_is_offline_not_missing() {
    let f = Fx::new().await;
    let rows = f.dump().await;
    let away = f.dir.path().join("away");
    fs::rename(&f.root, &away).unwrap();
    assert!(matches!(
        f.try_scan().await,
        Err(CoreError::LibraryOffline(_))
    ));
    // An empty mount point: the share is not there.
    fs::create_dir(&f.root).unwrap();
    assert!(matches!(
        f.try_scan().await,
        Err(CoreError::LibraryOffline(_))
    ));
    assert_eq!(f.dump().await, rows);
    fs::remove_dir(&f.root).unwrap();
    fs::rename(&away, &f.root).unwrap();
    f.scan().await;
    assert_eq!(f.dump().await, rows);
}

/// Every model as `kind|rel_path|name|present`, sorted.
async fn models(c: &mut SqliteConnection) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT kind || '|' || rel_path || '|' || name || '|' || (missing_since IS NULL)
         FROM models ORDER BY rel_path",
    )
    .fetch_all(c)
    .await
    .unwrap()
}

/// The models a fresh database gets from scanning `root` as it is now.
async fn fresh_models(root: &Path) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let engine = Engine::open(&data).await.unwrap();
    let lib = engine.add_library(root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let db = data.join("printdex.db");
    let mut c = SqliteConnection::connect(&format!("sqlite://{}", db.display()))
        .await
        .unwrap();
    models(&mut c).await
}

#[tokio::test]
async fn rescan_after_a_move_matches_a_fresh_scan() {
    let f = Fx::new().await;
    let id: Vec<u8> =
        sqlx::query_scalar("SELECT id FROM models WHERE rel_path = 'Props/sword.stl'")
            .fetch_one(&mut f.sql().await)
            .await
            .unwrap();
    let id = ModelId(Uuid::from_slice(&id).unwrap());
    // Alone in a new folder: the files make it a folder model.
    f.engine.move_models(&[id], f.lib.id, "Box").await.unwrap();
    f.scan().await;
    let got = models(&mut f.sql().await).await;
    let want = fresh_models(&f.root).await;
    assert!(want.contains(&"folder|Box|Box|1".to_owned()), "{want:?}");
    // Rows the move left missing stay; the present ones match.
    let present = |v: Vec<String>| {
        v.into_iter()
            .filter(|m| m.ends_with("|1"))
            .collect::<Vec<_>>()
    };
    assert_eq!(present(got), present(want));
}

#[tokio::test]
async fn unchanged_rescan_repairs_models_unlike_the_grouping() {
    let f = Fx::new().await;
    let want = models(&mut f.sql().await).await;
    for edit in [
        "UPDATE models SET kind = 'file' WHERE rel_path = 'Dragon'",
        "UPDATE models SET name = 'Wyrm' WHERE rel_path = 'Dragon'",
        "UPDATE models SET rel_path = 'Dragon/STLs' WHERE rel_path = 'Dragon'",
        "UPDATE parts SET model_id = (SELECT id FROM models WHERE rel_path = 'Orc/orc.3mf')
         WHERE rel_path = 'Dragon/STLs/b.stl'",
        "UPDATE models SET missing_since = 1 WHERE rel_path = 'Orc/orc.3mf'",
        "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at)
         SELECT randomblob(16), library_id, 'Ghost', 'Ghost', 'folder', 1, 1 FROM models LIMIT 1",
    ] {
        sqlx::query(edit).execute(&mut f.sql().await).await.unwrap();
        assert!(f.scan_applied().await, "{edit}");
        let got = models(&mut f.sql().await).await;
        let got: Vec<String> = got.into_iter().filter(|m| !m.contains("|Ghost|")).collect();
        assert_eq!(got, want, "{edit}");
        assert!(!f.scan_applied().await, "{edit}: settled");
    }

    // An asset row for a file no model holds (here: the note next to a
    // loose part, as of its size and mtime on disk).
    let note = f.root.join("Props/notes.txt");
    let mtime = fs::metadata(&note)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    sqlx::query(
        "INSERT INTO assets (id, model_id, library_id, rel_path, size, mtime_ns, created_at, updated_at)
         SELECT randomblob(16), id, library_id, 'Props/notes.txt', ?, ?, 1, 1
         FROM models WHERE rel_path = 'Props/sword.stl'",
    )
    .bind(i64::try_from(fs::metadata(&note).unwrap().len()).unwrap())
    .bind(i64::try_from(mtime).unwrap())
    .execute(&mut f.sql().await)
    .await
    .unwrap();
    assert!(f.scan_applied().await);
    assert_eq!(f.asset_present("Props/notes.txt").await, Some(false));
    assert!(!f.scan_applied().await);
}

#[tokio::test]
async fn subtree_rescan_of_unchanged_folder_skips_apply() {
    let f = Fx::new().await;
    let rows = f.dump().await;
    let before = f.engine.scan_applies();
    f.engine
        .rescan_paths(
            f.lib.id,
            vec!["Dragon".to_owned()],
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(f.engine.scan_applies(), before);
    assert_eq!(f.dump().await, rows);
}

#[tokio::test]
async fn sliced_file_change_keeps_model_identity() {
    let f = Fx::new().await;
    let rel = "Props/sword.stl";
    let gcode = "Props/sword_PLA_0.2mm.gcode";
    // `(model id, part fingerprints)` of the sword.
    let identity = || async {
        let mut c = f.sql().await;
        let id: Vec<u8> = sqlx::query_scalar("SELECT id FROM models WHERE rel_path = ?")
            .bind(rel)
            .fetch_one(&mut c)
            .await
            .unwrap();
        let fps: Vec<Option<i64>> = sqlx::query_scalar(
            "SELECT fp_hash FROM parts WHERE model_id = ? AND missing_since IS NULL ORDER BY rel_path",
        )
        .bind(&id)
        .fetch_all(&mut c)
        .await
        .unwrap();
        (id, fps)
    };
    let asset = || async {
        sqlx::query_as::<_, (String, String, bool)>(
            "SELECT a.kind, m.rel_path, a.missing_since IS NULL
             FROM assets a JOIN models m ON m.id = a.model_id WHERE a.rel_path = ?",
        )
        .bind(gcode)
        .fetch_optional(&mut f.sql().await)
        .await
        .unwrap()
    };
    let before = identity().await;

    write(&f.root, gcode, b"; generated by OrcaSlicer");
    assert!(f.scan_applied().await);
    assert_eq!(identity().await, before);
    assert_eq!(asset().await, Some(("sliced".into(), rel.into(), true)));
    assert!(!f.scan_applied().await, "settled");

    // Touched: same model, same fingerprints.
    write(&f.root, gcode, b"; generated by OrcaSlicer, sliced again");
    set_mtime(
        &f.root.join(gcode),
        SystemTime::now() + Duration::from_secs(10),
    );
    let s = f.scan().await;
    assert_eq!(s.fingerprinted, 0);
    assert_eq!(identity().await, before);
    assert_eq!(asset().await, Some(("sliced".into(), rel.into(), true)));

    // An older database's plain asset row for it is set right.
    sqlx::query("UPDATE assets SET kind = 'file' WHERE rel_path = ?")
        .bind(gcode)
        .execute(&mut f.sql().await)
        .await
        .unwrap();
    assert!(f.scan_applied().await);
    assert_eq!(asset().await, Some(("sliced".into(), rel.into(), true)));
    assert!(!f.scan_applied().await, "settled");

    fs::remove_file(f.root.join(gcode)).unwrap();
    let s = f.scan().await;
    assert_eq!(s.models_missing, 0);
    assert_eq!(identity().await, before);
    assert_eq!(asset().await, Some(("sliced".into(), rel.into(), false)));
}

#[tokio::test]
async fn former_sliced_model_without_data_goes_and_rescans_stay_fast() {
    let f = Fx::new().await;
    // A database from before sliced files: a model of its own, with a
    // part row as of the file on disk.
    let rel = "plate.gcode.3mf";
    write(&f.root, rel, b"sliced");
    let meta = fs::metadata(f.root.join(rel)).unwrap();
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let mut c = f.sql().await;
    sqlx::query(
        "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at)
         SELECT randomblob(16), library_id, ?1, 'plate.gcode', 'file', 1, 1 FROM models LIMIT 1",
    )
    .bind(rel)
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, fp_hash,
                            created_at, updated_at)
         SELECT randomblob(16), id, library_id, rel_path, '3mf', ?, ?, 1, 1, 1
         FROM models WHERE rel_path = ?",
    )
    .bind(i64::try_from(meta.len()).unwrap())
    .bind(i64::try_from(mtime).unwrap())
    .bind(rel)
    .execute(&mut c)
    .await
    .unwrap();
    // The upgrade's one-time merge has yet to run.
    sqlx::query("UPDATE libraries SET sliced_merge_done = 0")
        .execute(&mut c)
        .await
        .unwrap();

    assert!(f.scan_applied().await);
    // Nothing at the root takes it and it holds no user data: the merge
    // removes it (slicer prefill spec §5.1, ruling R2), and its rows with it.
    assert_eq!(f.model_present(rel).await, None);
    assert_eq!(f.asset_present(rel).await, None);
    // A sliced file without rows keeps the fast path.
    assert!(!f.scan_applied().await);
}
