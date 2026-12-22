//! `models.part_count` and `models.formats`: stored so the filter chips
//! need no subquery on `parts`, and true after every kind of write.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use printdex_core::walk::PrintableFormat;
use printdex_core::{Engine, Library, Scope, SearchFilter, SortOrder};
use sqlx::Row;
use sqlx::sqlite::SqliteConnectOptions;
use tokio_util::sync::CancellationToken;

fn write(root: &Path, rel: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, rel).unwrap();
}

/// Every model's stored `part_count` and `formats` against values counted
/// here from its present parts. Returns `(rel_path, part_count, formats)`
/// by model, sorted.
pub async fn assert_part_columns(db_file: &Path) -> Vec<(String, i64, i64)> {
    let opts = SqliteConnectOptions::new()
        .filename(db_file)
        .read_only(true);
    let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
    let mut want: HashMap<Vec<u8>, (i64, i64)> = HashMap::new();
    for row in sqlx::query("SELECT model_id, format FROM parts WHERE missing_since IS NULL")
        .fetch_all(&pool)
        .await
        .unwrap()
    {
        let format: String = row.get("format");
        let bit = PrintableFormat::from_db(&format).map_or(0, |f| i64::from(f.bit()));
        let e = want.entry(row.get("model_id")).or_default();
        e.0 += 1;
        e.1 |= bit;
    }
    let mut out = Vec::new();
    for row in sqlx::query("SELECT id, rel_path, part_count, formats FROM models")
        .fetch_all(&pool)
        .await
        .unwrap()
    {
        let id: Vec<u8> = row.get("id");
        let rel: String = row.get("rel_path");
        let got: (i64, i64) = (row.get("part_count"), row.get("formats"));
        let expected = want.get(&id).copied().unwrap_or_default();
        assert_eq!(got, expected, "model {rel}: stored (part_count, formats)");
        out.push((rel, got.0, got.1));
    }
    pool.close().await;
    out.sort();
    out
}

struct Fx {
    dir: tempfile::TempDir,
    engine: Engine,
    lib: Library,
}

impl Fx {
    async fn new(files: &[&str]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(&root).unwrap();
        for f in files {
            write(&root, f);
        }
        let engine = Engine::open(&dir.path().join("data")).await.unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        let fx = Fx { dir, engine, lib };
        fx.rescan().await;
        fx
    }

    fn root(&self) -> &Path {
        &self.lib.path
    }

    async fn rescan(&self) {
        self.engine
            .rescan(self.lib.id, CancellationToken::new())
            .await
            .unwrap();
    }

    async fn check(&self) -> Vec<(String, i64, i64)> {
        assert_part_columns(&self.dir.path().join("data/printdex.db")).await
    }

    async fn row(&self, rel: &str) -> (i64, i64) {
        let rows = self.check().await;
        let r = rows
            .iter()
            .find(|r| r.0 == rel)
            .unwrap_or_else(|| panic!("no model {rel} in {rows:?}"));
        (r.1, r.2)
    }

    async fn find(&self, name: &str) -> printdex_core::ModelId {
        self.engine
            .search(name, 50)
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.name == name)
            .unwrap_or_else(|| panic!("no model {name}"))
            .id
    }

    async fn names(&self, filter: &SearchFilter) -> Vec<String> {
        let mut names: Vec<String> = self
            .engine
            .search_in(&Scope::All, "", filter, SortOrder::Name, 100)
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.name)
            .collect();
        names.sort();
        names
    }
}

const STL: i64 = 1;
const THREE_MF: i64 = 2;
const OBJ: i64 = 4;

#[tokio::test]
async fn filter_chips_use_model_columns() {
    let f = Fx::new(&[
        "Bin/a.stl",
        "Bin/b.obj",
        "Hook/hook.stl",
        "clip.stl",
        "t.3mf",
    ])
    .await;
    assert_eq!(f.row("Bin").await, (2, STL | OBJ));
    assert_eq!(f.row("Hook").await, (1, STL));
    assert_eq!(f.row("t.3mf").await, (1, THREE_MF));

    write(f.root(), "Bin/c.stl");
    f.rescan().await;
    assert_eq!(f.row("Bin").await, (3, STL | OBJ));

    fs::remove_file(f.root().join("Bin/b.obj")).unwrap();
    f.rescan().await;
    assert_eq!(f.row("Bin").await, (2, STL));

    let only = |formats: Vec<PrintableFormat>, multi_part: Option<bool>| SearchFilter {
        formats,
        multi_part,
        materials: vec![],
        fits_on: vec![],
    };
    assert_eq!(
        f.names(&only(vec![PrintableFormat::ThreeMf], None)).await,
        ["t"]
    );
    assert_eq!(
        f.names(&only(vec![PrintableFormat::Obj], None)).await,
        Vec::<String>::new()
    );
    assert_eq!(f.names(&only(vec![], Some(true))).await, ["Bin"]);
    assert_eq!(
        f.names(&only(
            vec![PrintableFormat::Stl, PrintableFormat::ThreeMf],
            Some(false)
        ))
        .await,
        ["Hook", "clip", "t"]
    );
    let hits = f.engine.search("Bin", 10).await.unwrap();
    assert_eq!(hits[0].part_count, 2);
}

/// Scans, renames, moves (companions too, and to another library), trash
/// and undo, a part going missing and coming back: the stored columns
/// always match the parts.
#[tokio::test]
async fn part_columns_stay_true_through_mixed_actions() {
    let f = Fx::new(&[
        "Bin/a.stl",
        "Bin/b.obj",
        "Hook/hook.stl",
        "clip.stl",
        "clip.obj",
        "Plain/plain.stl",
        "Storage/Box/box.stl",
    ])
    .await;
    assert_eq!(f.row("clip.stl").await, (2, STL | OBJ));

    let hook = f.find("Hook").await;
    let op = f.engine.rename_model(hook, "Wall hook").await.unwrap();
    assert_eq!(f.row("Wall hook").await, (1, STL));
    f.engine.undo(op.id).await.unwrap();
    f.check().await;

    // A single file with its other format beside it moves as one.
    let clip = f.find("clip").await;
    f.engine
        .move_models(&[clip], f.lib.id, "Storage")
        .await
        .unwrap();
    assert_eq!(f.row("Storage/clip.stl").await, (2, STL | OBJ));

    // A part leaves and comes back.
    let a = fs::read(f.root().join("Bin/a.stl")).unwrap();
    fs::remove_file(f.root().join("Bin/a.stl")).unwrap();
    f.rescan().await;
    assert_eq!(f.row("Bin").await, (1, OBJ));
    fs::write(f.root().join("Bin/a.stl"), a).unwrap();
    f.rescan().await;
    assert_eq!(f.row("Bin").await, (2, STL | OBJ));

    // Another library: copied there, then trashed here.
    let other_root = f.dir.path().join("lib2");
    write(&other_root, "Shelf/s.obj");
    let other = f.engine.add_library(&other_root, None).await.unwrap();
    f.engine
        .rescan(other.id, CancellationToken::new())
        .await
        .unwrap();
    let bin = f.find("Bin").await;
    f.engine.add_tag(bin, "keeper").await.unwrap();
    f.engine.move_models(&[bin], other.id, "").await.unwrap();
    f.check().await;
    f.engine
        .rescan(other.id, CancellationToken::new())
        .await
        .unwrap();
    f.check().await;

    // Trash (a tagged model is kept as missing, an untagged one
    // forgotten), then undo where the platform can.
    let plain = f.find("Plain").await;
    let hook = f.find("Hook").await;
    f.engine.add_tag(hook, "keeper").await.unwrap();
    let op = f.engine.trash_models(&[plain, hook]).await.unwrap();
    assert_eq!(f.row("Hook").await, (0, 0), "missing: no present parts");
    if printdex_core::file_ops::CAN_RESTORE {
        f.engine.undo(op.id).await.unwrap();
        assert_eq!(f.row("Hook").await, (1, STL));
        assert_eq!(f.row("Plain").await, (1, STL));
    }
    f.rescan().await;
    f.check().await;
}
