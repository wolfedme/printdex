//! The first scan of a large library: rows written in bulk, path materials
//! set as parts are inserted, catalogue numbers handed out in one go.

use std::fs;
use std::path::Path;

use printdex_core::fs::RealFs;
use printdex_core::grouping::group_models;
use printdex_core::sidecar::{SCHEMA, SidecarFile};
use printdex_core::walk::{FileKind, walk_library};
use printdex_core::{Engine, Library, Material};
use sqlx::{Connection, SqliteConnection};
use tokio_util::sync::CancellationToken;

struct Fx {
    dir: tempfile::TempDir,
    engine: Engine,
    lib: Library,
}

impl Fx {
    /// A library at `lib/` filled by `fill`, added but not scanned yet.
    async fn new(fill: impl FnOnce(&Path)) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(&root).unwrap();
        fill(&root);
        let engine = Engine::open(&dir.path().join("data")).await.unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        Fx { dir, engine, lib }
    }

    async fn scan(&self) {
        self.engine
            .rescan(self.lib.id, CancellationToken::new())
            .await
            .unwrap();
    }

    /// A connection of its own to the database.
    async fn sql(&self) -> SqliteConnection {
        let db = self.dir.path().join("data/printdex.db");
        SqliteConnection::connect(&format!("sqlite://{}", db.display()))
            .await
            .unwrap()
    }
}

fn write(root: &Path, rel: &str, body: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

/// 1,600 folder models of 1-5 parts (some in a `PLA/` part folder, some
/// with a cover image) and 200 loose files: 5,000 parts. Deterministic.
fn generate(root: &Path) -> usize {
    const CATS: [&str; 4] = ["Minis/Fantasy", "Terrain/PETG", "Tools", "Props ABS"];
    let mut parts = 0;
    for i in 0..1_600_usize {
        let model = format!("{}/Model {i:04}", CATS[i % 4]);
        for j in 0..1 + (i * 7) % 5 {
            let ext = if j % 3 == 2 { "obj" } else { "stl" };
            let sub = if j == 3 { "PLA/" } else { "" };
            let body = format!("solid {i} {j}\n").repeat(i % 13 + 1);
            write(
                root,
                &format!("{model}/{sub}part{j}.{ext}"),
                body.as_bytes(),
            );
            parts += 1;
        }
        if i % 3 == 0 {
            write(root, &format!("{model}/cover.jpg"), b"jpg");
        }
    }
    for i in 0..200_usize {
        let body = format!("loose {i}\n");
        write(
            root,
            &format!("{}/loose {i:03}.stl", CATS[i % 4]),
            body.as_bytes(),
        );
        parts += 1;
    }
    parts
}

/// Every model, part and asset row, without ids and times, one per line.
async fn dump(c: &mut SqliteConnection) -> Vec<String> {
    let mut out: Vec<String> = sqlx::query_scalar(
        "SELECT 'M|' || rel_path || '|' || name || '|' || kind || '|' || ifnull(number, '-')
                || '|' || (missing_since IS NULL)
         FROM models ORDER BY rel_path",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    out.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT 'P|' || p.rel_path || '|' || m.rel_path || '|' || p.format || '|' || p.size
                    || '|' || ifnull(p.fp_hash, '-') || '|' || ifnull(p.file_material, '-')
                    || '|' || ifnull(p.material_fp, '-') || '|' || ifnull(p.path_material, '-')
                    || '|' || (p.missing_since IS NULL)
             FROM parts p JOIN models m ON m.id = p.model_id ORDER BY p.rel_path",
        )
        .fetch_all(&mut *c)
        .await
        .unwrap(),
    );
    out.extend(
        sqlx::query_scalar::<_, String>(
            "SELECT 'A|' || a.rel_path || '|' || m.rel_path || '|' || a.size
                    || '|' || (a.missing_since IS NULL)
             FROM assets a JOIN models m ON m.id = a.model_id ORDER BY a.rel_path",
        )
        .fetch_all(&mut *c)
        .await
        .unwrap(),
    );
    out
}

/// Checks the rows of a first scan against the engine's own walk and
/// grouping of `root`, so a change to grouping needs no new expectations.
async fn check_rows(c: &mut SqliteConnection, root: &Path) {
    let walked = walk_library(&RealFs, root, &CancellationToken::new()).unwrap();
    let groups = group_models(&walked.files);

    // Models: one per group, same name and kind.
    let models: Vec<(String, String, String, i64)> =
        sqlx::query_as("SELECT rel_path, name, kind, number FROM models ORDER BY rel_path")
            .fetch_all(&mut *c)
            .await
            .unwrap();
    let mut want: Vec<(String, String, String)> = groups
        .iter()
        .map(|g| {
            (
                g.rel_path.to_string(),
                g.name().to_owned(),
                g.kind.as_str().to_owned(),
            )
        })
        .collect();
    want.sort();
    let got: Vec<(String, String, String)> = models
        .iter()
        .map(|(p, n, k, _)| (p.clone(), n.clone(), k.clone()))
        .collect();
    assert_eq!(got.len(), groups.len(), "one model per group");
    assert_eq!(got, want);

    // Numbers: 1..=N in today's order (created_at, then rel_path; one
    // scan gives every row the same created_at), and the counter after them.
    let numbers: Vec<i64> = models.iter().map(|m| m.3).collect();
    let n = i64::try_from(models.len()).unwrap();
    assert_eq!(numbers, (1..=n).collect::<Vec<_>>());
    let next: i64 = sqlx::query_scalar("SELECT next_number FROM libraries")
        .fetch_one(&mut *c)
        .await
        .unwrap();
    assert_eq!(next, n + 1);

    // One FTS row per model, with its name and path.
    let fts_mismatch: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM models m LEFT JOIN models_fts f ON f.rowid = m.rowid
         WHERE f.rowid IS NULL OR f.name IS NOT m.name OR f.rel_path IS NOT m.rel_path",
    )
    .fetch_one(&mut *c)
    .await
    .unwrap();
    let fts_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM models_fts")
        .fetch_one(&mut *c)
        .await
        .unwrap();
    assert_eq!((fts_mismatch, fts_rows), (0, n));

    // Parts: every walked printable once, with its size, mtime, format,
    // model and path material.
    let mut want_parts = Vec::new();
    let mut want_assets = Vec::new();
    for g in &groups {
        for &i in &g.parts {
            let f = &walked.files[i];
            let FileKind::Printable(format) = f.kind else {
                continue;
            };
            let material = Material::infer_from_path(&f.rel_path)
                .map(|m| m.key())
                .unwrap_or_default();
            want_parts.push((
                f.rel_path.clone(),
                g.rel_path.to_string(),
                format.as_str().to_owned(),
                i64::try_from(f.size).unwrap(),
                f.mtime_ns,
                Some(material),
            ));
        }
        for &i in &g.assets {
            let f = &walked.files[i];
            want_assets.push((
                f.rel_path.clone(),
                g.rel_path.to_string(),
                i64::try_from(f.size).unwrap(),
                f.mtime_ns,
            ));
        }
    }
    want_parts.sort();
    want_assets.sort();
    let printables = walked
        .files
        .iter()
        .filter(|f| matches!(f.kind, FileKind::Printable(_)))
        .count();
    assert_eq!(
        want_parts.len(),
        printables,
        "every printable is in a group"
    );
    let parts: Vec<(String, String, String, i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT p.rel_path, m.rel_path, p.format, p.size, p.mtime_ns, p.path_material
         FROM parts p JOIN models m ON m.id = p.model_id ORDER BY p.rel_path",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    assert_eq!(parts, want_parts);
    let assets: Vec<(String, String, i64, i64)> = sqlx::query_as(
        "SELECT a.rel_path, m.rel_path, a.size, a.mtime_ns
         FROM assets a JOIN models m ON m.id = a.model_id ORDER BY a.rel_path",
    )
    .fetch_all(&mut *c)
    .await
    .unwrap();
    assert_eq!(assets, want_assets);
}

#[tokio::test]
async fn first_scan_statement_count_is_bounded() {
    let mut parts = 0;
    let f = Fx::new(|root| parts = generate(root)).await;
    let before = f.engine.write_statements();
    f.scan().await;
    let statements = f.engine.write_statements() - before;

    let mut c = f.sql().await;
    let models: i64 = sqlx::query_scalar("SELECT count(*) FROM models")
        .fetch_one(&mut c)
        .await
        .unwrap();
    let part_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM parts")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(usize::try_from(part_rows).unwrap(), parts);
    let models = usize::try_from(models).unwrap();
    let bound = parts / 50 + models / 50 + 100;
    assert!(
        usize::try_from(statements).unwrap() <= bound,
        "{statements} statements for {parts} parts and {models} models (bound {bound})"
    );

    check_rows(&mut c, &f.dir.path().join("lib")).await;
    let rows = dump(&mut c).await;

    // Unchanged: a second scan writes no rows.
    let before = f.engine.write_statements();
    f.scan().await;
    assert!(f.engine.write_statements() - before <= 5);
    assert_eq!(dump(&mut c).await, rows);
}

#[tokio::test]
async fn path_material_is_set_on_insert() {
    let f = Fx::new(|root| {
        write(root, "PETG/Clip/clip.stl", b"clip");
        write(root, "Plain/Box/box.stl", b"box");
        write(root, "Plain/Box/PLA/lid.stl", b"lid");
    })
    .await;
    // Records every later write of `path_material` (a fill after insert).
    let mut c = f.sql().await;
    sqlx::query("CREATE TABLE path_material_writes (rel_path TEXT)")
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER path_material_written AFTER UPDATE OF path_material ON parts BEGIN
           INSERT INTO path_material_writes VALUES (new.rel_path); END",
    )
    .execute(&mut c)
    .await
    .unwrap();

    f.scan().await;

    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT rel_path, path_material FROM parts ORDER BY rel_path")
            .fetch_all(&mut c)
            .await
            .unwrap();
    assert_eq!(
        rows,
        [
            ("PETG/Clip/clip.stl".to_owned(), Some("petg".to_owned())),
            ("Plain/Box/PLA/lid.stl".to_owned(), Some("pla".to_owned())),
            ("Plain/Box/box.stl".to_owned(), Some(String::new())),
        ]
    );
    let filled: Vec<String> = sqlx::query_scalar("SELECT rel_path FROM path_material_writes")
        .fetch_all(&mut c)
        .await
        .unwrap();
    assert_eq!(filled, Vec::<String>::new(), "filled after insert");
}

/// Catalogue numbers of the models, by name.
async fn numbers(c: &mut SqliteConnection) -> Vec<(String, Option<i64>)> {
    sqlx::query_as("SELECT name, number FROM models ORDER BY name")
        .fetch_all(c)
        .await
        .unwrap()
}

#[tokio::test]
async fn numbers_assigned_in_bulk_skip_sidecar_claims() {
    let f = Fx::new(|root| {
        for (name, n) in [("Claim 5", 5), ("Claim 7", 7)] {
            write(root, &format!("{name}/a.stl"), b"a");
            let side = SidecarFile {
                schema: SCHEMA,
                number: Some(n),
                ..SidecarFile::default()
            };
            write(
                root,
                &format!("{name}/.printdex.toml"),
                side.to_toml().unwrap().as_bytes(),
            );
        }
        for i in 0..20 {
            write(root, &format!("New {i:02}/a.stl"), b"a");
        }
    })
    .await;
    f.scan().await;
    let mut c = f.sql().await;
    let got = numbers(&mut c).await;
    assert_eq!(got[0], ("Claim 5".to_owned(), Some(5)));
    assert_eq!(got[1], ("Claim 7".to_owned(), Some(7)));
    let new: Vec<i64> = got[2..].iter().map(|(_, n)| n.unwrap()).collect();
    assert_eq!(new, (8..28).collect::<Vec<_>>(), "after the claimed ones");

    // A counter behind the claimed numbers (as a restore can leave it):
    // the new models skip 5 and 7, in the same order as before.
    sqlx::query("UPDATE models SET number = NULL WHERE number NOT IN (5, 7)")
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::query("UPDATE libraries SET next_number = 1")
        .execute(&mut c)
        .await
        .unwrap();
    f.scan().await;
    let got = numbers(&mut c).await;
    let new: Vec<i64> = got[2..].iter().map(|(_, n)| n.unwrap()).collect();
    let want: Vec<i64> = (1..=22).filter(|n| *n != 5 && *n != 7).collect();
    assert_eq!(new, want);
    let next: i64 = sqlx::query_scalar("SELECT next_number FROM libraries")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(next, 23);
}

/// Every part's id, path and path material.
async fn part_rows(c: &mut SqliteConnection) -> Vec<(Vec<u8>, String, Option<String>)> {
    sqlx::query_as("SELECT id, rel_path, path_material FROM parts")
        .fetch_all(c)
        .await
        .unwrap()
}

#[tokio::test]
async fn moved_part_gets_the_material_of_its_new_path() {
    let f = Fx::new(|root| write(root, "PLA Box/box.stl", b"box")).await;
    f.scan().await;
    let mut c = f.sql().await;
    let before = part_rows(&mut c).await;
    assert_eq!(before[0].2.as_deref(), Some("pla"));

    // Moved outside Printdex: the scan keeps the part's row and moves it.
    let root = f.dir.path().join("lib");
    fs::rename(root.join("PLA Box"), root.join("PETG Box")).unwrap();
    f.scan().await;
    let after = part_rows(&mut c).await;
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].0, before[0].0, "same part row");
    assert_eq!(after[0].1, "PETG Box/box.stl");
    assert_eq!(after[0].2.as_deref(), Some("petg"));
}
