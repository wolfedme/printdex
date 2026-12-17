//! The one-time merge of "fake" sliced models (slicer prefill spec §5.1):
//! older versions made a single-file model of every `.gcode.3mf`. On the
//! first scan after the upgrade, its prints, photos, tags and the rest move
//! to the model the file now belongs to.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use printdex_core::db::Db;
use printdex_core::fs::ChaosFs;
use printdex_core::fsx::faults::{self, Action, FaultGuard, Op};
use printdex_core::grouping::group_models;
use printdex_core::walk::{FileEntry, FileKind, PrintableFormat};
use printdex_core::{
    AttemptResult, Engine, Library, ModelId, NewAttempt, PrintSettings, QueueOptions, Recipe,
};
use sqlx::{Connection, SqliteConnection};
use tokio_util::sync::CancellationToken;

const SLICED: &str = "Benchy.gcode.3mf";
const TARGET: &str = "Benchy.stl";

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

struct Fx {
    dir: tempfile::TempDir,
    root: PathBuf,
    /// Scans read through it: transparent until a test unmounts a path.
    fs: Arc<ChaosFs>,
    engine: Engine,
    lib: Library,
}

impl Fx {
    /// `files` scanned once by this version (so the merge already ran for
    /// the library and found nothing).
    async fn new(files: &[&str]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(&root).unwrap();
        for rel in files {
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
            fs,
            engine,
            lib,
        };
        f.scan().await;
        f
    }

    async fn sql(&self) -> SqliteConnection {
        let db = self.dir.path().join("data/printdex.db");
        SqliteConnection::connect(&format!("sqlite://{}", db.display()))
            .await
            .unwrap()
    }

    async fn scan(&self) {
        self.engine
            .rescan(self.lib.id, CancellationToken::new())
            .await
            .unwrap();
    }

    /// What an older version left for `rel`: a single-file model of its
    /// own with one part row as of the file on disk.
    async fn fake(&self, rel: &str) -> ModelId {
        legacy_model(&mut self.sql().await, &self.root, rel).await
    }

    /// Back to before the upgrade: the merge has not run.
    async fn upgrade(&self) {
        sqlx::query("UPDATE libraries SET sliced_merge_done = 0")
            .execute(&mut self.sql().await)
            .await
            .unwrap();
    }

    async fn merge_done(&self) -> bool {
        sqlx::query_scalar::<_, bool>("SELECT sliced_merge_done != 0 FROM libraries")
            .fetch_one(&mut self.sql().await)
            .await
            .unwrap()
    }

    async fn id_at(&self, rel: &str) -> Option<ModelId> {
        model_at(&mut self.sql().await, rel).await
    }

    async fn target(&self) -> ModelId {
        self.id_at(TARGET).await.expect("the target model")
    }
}

/// Inserts the model and part rows an older version made for the sliced
/// file `rel` under `root` (it must exist).
pub(crate) async fn legacy_model(c: &mut SqliteConnection, root: &Path, rel: &str) -> ModelId {
    legacy_model_with_id(c, root, rel, ModelId::new()).await
}

/// [`legacy_model`] with the model id given.
async fn legacy_model_with_id(
    c: &mut SqliteConnection,
    root: &Path,
    rel: &str,
    id: ModelId,
) -> ModelId {
    let meta = fs::metadata(root.join(rel)).unwrap();
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let name = rel.rsplit('/').next().unwrap().trim_end_matches(".3mf");
    sqlx::query(
        "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at)
         SELECT ?, id, ?, ?, 'file', 1, 1 FROM libraries",
    )
    .bind(id.0.as_bytes().to_vec())
    .bind(rel)
    .bind(name)
    .execute(&mut *c)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, fp_hash,
                            created_at, updated_at)
         SELECT randomblob(16), id, library_id, rel_path, '3mf', ?, ?, 7, 1, 1
         FROM models WHERE id = ?",
    )
    .bind(i64::try_from(meta.len()).unwrap())
    .bind(i64::try_from(mtime).unwrap())
    .bind(id.0.as_bytes().to_vec())
    .execute(&mut *c)
    .await
    .unwrap();
    id
}

/// Inserts the single-file model an older version made of the printable
/// file `rel` under `root` (it must exist), numbered `number`, with its
/// part row fingerprinted as a scan does.
async fn legacy_file_model(
    c: &mut SqliteConnection,
    root: &Path,
    rel: &str,
    number: i64,
) -> ModelId {
    let id = ModelId::new();
    let path = root.join(rel);
    let meta = fs::metadata(&path).unwrap();
    let mtime = meta
        .modified()
        .unwrap()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let fp = printdex_core::fingerprint::fingerprint_file(&path).unwrap();
    let file = rel.rsplit('/').next().unwrap();
    let name = file.rsplit_once('.').unwrap().0;
    sqlx::query(
        "INSERT INTO models (id, library_id, rel_path, name, kind, number, created_at, updated_at)
         SELECT ?, id, ?, ?, 'file', ?, 1, 1 FROM libraries",
    )
    .bind(id.0.as_bytes().to_vec())
    .bind(rel)
    .bind(name)
    .bind(number)
    .execute(&mut *c)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, fp_hash,
                            created_at, updated_at)
         SELECT randomblob(16), id, library_id, rel_path, 'stl', ?, ?, ?, 1, 1
         FROM models WHERE id = ?",
    )
    .bind(i64::try_from(meta.len()).unwrap())
    .bind(i64::try_from(mtime).unwrap())
    .bind(fp.hash.cast_signed())
    .bind(id.0.as_bytes().to_vec())
    .execute(&mut *c)
    .await
    .unwrap();
    sqlx::query("UPDATE libraries SET next_number = max(next_number, ? + 1)")
        .bind(number)
        .execute(&mut *c)
        .await
        .unwrap();
    id
}

pub(crate) async fn model_at(c: &mut SqliteConnection, rel: &str) -> Option<ModelId> {
    let id: Option<Vec<u8>> = sqlx::query_scalar("SELECT id FROM models WHERE rel_path = ?")
        .bind(rel)
        .fetch_optional(&mut *c)
        .await
        .unwrap();
    id.map(|b| ModelId(printdex_core::ids::Uuid::from_slice(&b).unwrap()))
}

pub(crate) fn printed(at: i64, notes: &str) -> NewAttempt {
    NewAttempt {
        printed_at: at,
        result: AttemptResult::Success,
        settings: PrintSettings::default(),
        duration_min: Some(30),
        notes: notes.into(),
        parts: vec![],
        spools: vec![],
        queue_count: false,
        sliced_from: None,
    }
}

fn png(path: &Path) {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(4, 4)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    fs::write(path, out.into_inner()).unwrap();
}

fn recipe(layer: f32, note: &str) -> Recipe {
    Recipe {
        settings: PrintSettings {
            layer_mm: Some(layer),
            ..PrintSettings::default()
        },
        notes: vec![printdex_core::RecipeNote {
            material: None,
            text: note.into(),
        }],
        ..Recipe::default()
    }
}

/// Sends what the merge trashes to `<dir>/.test-trash` instead of the
/// system trash.
fn test_trash(f: &Fx) -> Vec<FaultGuard> {
    let bin = f.dir.path().join(".test-trash");
    (0..8)
        .map(|k| {
            let bin = bin.clone();
            faults::arm(
                &f.root,
                Op::Trash,
                k,
                Action::Instead(Box::new(move |p| {
                    fs::create_dir_all(&bin)?;
                    fs::rename(p, bin.join(p.file_name().unwrap()))
                })),
            )
        })
        .collect()
}

#[tokio::test]
async fn merge_moves_prints_photos_tags() {
    let f = Fx::new(&[TARGET, SLICED]).await;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    let e = &f.engine;
    let first = e.log_attempt(fake, &printed(1_000, "first")).await.unwrap();
    e.log_attempt(fake, &printed(3_000, "third")).await.unwrap();
    e.log_attempt(target, &printed(2_000, "second"))
        .await
        .unwrap();
    let src = f.dir.path().join("photo.png");
    png(&src);
    let photo = e.add_photo(first, &src).await.unwrap();
    e.add_tag(fake, "a").await.unwrap();
    e.add_tag(fake, "b").await.unwrap();
    e.add_tag(target, "b").await.unwrap();
    let c = e.create_collection("C").await.unwrap();
    e.add_to_collection(c.id, fake).await.unwrap();
    // It has a catalogue number, and a build from before the merge
    // already marked it missing (R1).
    f.scan().await;
    sqlx::query("UPDATE models SET missing_since = 5 WHERE rel_path = ?")
        .bind(SLICED)
        .execute(&mut f.sql().await)
        .await
        .unwrap();
    let fake_detail = e.model(fake).await.unwrap().unwrap();
    assert!(fake_detail.missing_since.is_some());
    let fake_number = fake_detail.number.unwrap();

    f.upgrade().await;
    f.scan().await;

    assert_eq!(
        e.model(fake).await.unwrap(),
        None,
        "the fake model row is gone"
    );
    let d = e.model_data(target).await.unwrap().unwrap();
    let by_date: Vec<(u32, &str)> = d
        .attempts
        .iter()
        .rev()
        .map(|a| (a.number, a.notes.as_str()))
        .collect();
    assert_eq!(by_date, vec![(1, "first"), (2, "second"), (3, "third")]);
    let moved = d.attempts.iter().find(|a| a.id == first).unwrap();
    assert_eq!(moved.photos.len(), 1);
    assert_eq!(moved.photos[0].id, photo.id);
    assert!(
        moved.photos[0].path.is_file(),
        "the photo file is reachable"
    );
    assert_eq!(d.tags, vec!["a".to_string(), "b".to_string()]);
    assert_eq!(
        d.collections
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        vec!["C"]
    );
    let members: Vec<Vec<u8>> =
        sqlx::query_scalar("SELECT model_id FROM collection_models WHERE collection_id = ?")
            .bind(c.id.0.as_bytes().to_vec())
            .fetch_all(&mut f.sql().await)
            .await
            .unwrap();
    assert_eq!(members, vec![target.0.as_bytes().to_vec()]);

    // The fake model's catalogue number is retired, not handed out again.
    write(&f.root, "Other.stl", b"other");
    f.scan().await;
    let other = f.id_at("Other.stl").await.unwrap();
    let n = e.model(other).await.unwrap().unwrap().number.unwrap();
    assert!(n > fake_number, "{n} reuses retired {fake_number}");
}

#[tokio::test]
async fn merge_keeps_target_recipe_and_notes_the_other() {
    let f = Fx::new(&[TARGET, SLICED, "Boat/boat.stl", "Boat/Boat.gcode.3mf"]).await;
    let e = &f.engine;
    // Both have a recipe: the target's stays, the other becomes a note.
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    e.set_recipe(target, Some(&recipe(0.2, "mine")))
        .await
        .unwrap();
    e.set_recipe(fake, Some(&recipe(0.12, "slow outer walls")))
        .await
        .unwrap();
    e.set_notes(target, "Target notes.").await.unwrap();
    // Only the fake model has one: it moves.
    let boat = f.id_at("Boat").await.unwrap();
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    e.set_recipe(boat_fake, Some(&recipe(0.28, "fast")))
        .await
        .unwrap();
    // The fake's recipe names a drawer filament: the note names it.
    let mut petg = printdex_core::filament::Filament::new(printdex_core::Material::Petg);
    petg.brand = "Prusament".into();
    petg.name = "Galaxy Black".into();
    let filament = e.save_filament(&petg).await.unwrap();
    e.set_recipe(
        fake,
        Some(&Recipe {
            filament: Some(filament),
            ..recipe(0.12, "slow outer walls")
        }),
    )
    .await
    .unwrap();

    f.upgrade().await;
    f.scan().await;

    let d = e.model_data(target).await.unwrap().unwrap();
    assert!(
        d.notes
            .contains("drawer filament: Prusament PETG Galaxy Black"),
        "{}",
        d.notes
    );
    let kept = d.recipe.unwrap();
    assert_eq!(kept.settings.layer_mm, Some(0.2));
    assert_eq!(kept.notes[0].text, "mine");
    assert!(d.notes.starts_with("Target notes."), "{}", d.notes);
    let (_, tail) = d
        .notes
        .split_once("From Benchy.gcode.3mf\n")
        .unwrap_or_else(|| panic!("no From line in {:?}", d.notes));
    assert!(tail.contains("layer_mm: 0.12"), "{tail}");
    assert!(tail.contains("slow outer walls"), "{tail}");
    assert!(d.notes.ends_with("slow outer walls"), "{}", d.notes);

    let b = e.model_data(boat).await.unwrap().unwrap();
    let moved = b.recipe.unwrap();
    assert_eq!(moved.settings.layer_mm, Some(0.28));
    assert_eq!(moved.notes[0].text, "fast");
    assert_eq!(b.notes, "", "nothing to note");
    assert_eq!(e.model(fake).await.unwrap(), None);
    assert_eq!(e.model(boat_fake).await.unwrap(), None);
}

#[tokio::test]
async fn merge_notes_join_under_a_from_line() {
    let f = Fx::new(&[TARGET, SLICED, "Boat/boat.stl", "Boat/Boat.gcode.3mf"]).await;
    let e = &f.engine;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    e.set_notes(target, "Glue the mast.").await.unwrap();
    e.set_notes(fake, "Brim helps.").await.unwrap();
    // A target without notes takes the other's as they are.
    let boat = f.id_at("Boat").await.unwrap();
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    e.set_notes(boat_fake, "Sails thin.").await.unwrap();

    f.upgrade().await;
    f.scan().await;

    let d = e.model_data(target).await.unwrap().unwrap();
    assert_eq!(
        d.notes,
        "Glue the mast.\n\nFrom Benchy.gcode.3mf\nBrim helps."
    );
    let b = e.model_data(boat).await.unwrap().unwrap();
    assert_eq!(b.notes, "Sails thin.");
}

#[tokio::test]
async fn merge_queue_counts_add_up() {
    let f = Fx::new(&[TARGET, SLICED, "Boat/boat.stl", "Boat/Boat.gcode.3mf"]).await;
    let e = &f.engine;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    let opts = |wanted| QueueOptions {
        wanted,
        ..QueueOptions::default()
    };
    e.queue_add(target, &opts(2)).await.unwrap();
    e.queue_add(fake, &opts(3)).await.unwrap();
    let counted = NewAttempt {
        queue_count: true,
        ..printed(1_000, "took one off")
    };
    e.log_attempt(fake, &counted).await.unwrap();
    // Only the fake model is queued: its entry moves, done as it was.
    let boat = f.id_at("Boat").await.unwrap();
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    e.queue_add(boat_fake, &opts(1)).await.unwrap();
    e.log_attempt(boat_fake, &counted).await.unwrap();

    f.upgrade().await;
    f.scan().await;

    let q = e.queue().await.unwrap();
    let item = q
        .iter()
        .find(|i| i.hit.id == target)
        .expect("target queued");
    assert_eq!((item.entry.wanted, item.counted, item.left), (5, 1, 4));
    assert!(item.entry.done_at.is_none());
    assert!(q.iter().all(|i| i.hit.id != fake));
    let done = e.queue_done(10).await.unwrap();
    let b = done.iter().find(|i| i.hit.id == boat).expect("boat done");
    assert_eq!((b.entry.wanted, b.counted), (1, 1));
    let d = e.model_data(target).await.unwrap().unwrap();
    assert!(d.attempts[0].queue_count, "the attempt still counts");
}

#[tokio::test]
async fn merge_queue_keeps_both_notes() {
    let f = Fx::new(&[
        TARGET,
        SLICED,
        "Boat/boat.stl",
        "Boat/Boat.gcode.3mf",
        "Cube/cube.stl",
        "Cube/Cube.gcode.3mf",
    ])
    .await;
    let e = &f.engine;
    let q = |wanted, note: &str, parts: &[&str]| QueueOptions {
        wanted,
        note: note.into(),
        parts: parts.iter().map(|p| (*p).to_owned()).collect(),
        ..QueueOptions::default()
    };
    // Both queued with notes, and the fake picked other parts.
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    e.queue_add(target, &q(1, "black PETG", &[])).await.unwrap();
    e.queue_add(fake, &q(2, "for the club", &["Benchy.gcode.3mf"]))
        .await
        .unwrap();
    // Only the fake's entry has a note.
    let boat = f.id_at("Boat").await.unwrap();
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    e.queue_add(boat, &q(1, "", &[])).await.unwrap();
    e.queue_add(boat_fake, &q(1, "gift", &[])).await.unwrap();
    // The same parts and no note: nothing to add.
    let cube = f.id_at("Cube").await.unwrap();
    let cube_fake = f.fake("Cube/Cube.gcode.3mf").await;
    e.queue_add(cube, &q(1, "keep", &[])).await.unwrap();
    e.queue_add(cube_fake, &q(1, "", &[])).await.unwrap();

    f.upgrade().await;
    f.scan().await;

    let items = e.queue().await.unwrap();
    let entry = |id| {
        items
            .iter()
            .find(|i| i.hit.id == id)
            .expect("queued")
            .entry
            .clone()
    };
    let t = entry(target);
    assert_eq!(t.wanted, 3);
    assert_eq!(t.parts, Vec::<String>::new(), "the target's parts stay");
    assert_eq!(
        t.note,
        "black PETG\n\nFrom Benchy.gcode.3mf\nfor the club\n\nParts: Benchy.gcode.3mf"
    );
    assert_eq!(entry(boat).note, "gift", "taken as it is");
    assert_eq!(entry(cube).note, "keep");
}

#[tokio::test]
async fn merge_favourite_is_or() {
    let f = Fx::new(&[TARGET, SLICED, "Boat/boat.stl", "Boat/Boat.gcode.3mf"]).await;
    let e = &f.engine;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    e.set_favourite(fake, true).await.unwrap();
    let boat = f.id_at("Boat").await.unwrap();
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    e.set_favourite(boat, true).await.unwrap();
    e.add_tag(boat_fake, "x").await.unwrap();

    f.upgrade().await;
    f.scan().await;

    assert!(e.model_data(target).await.unwrap().unwrap().favourite);
    assert!(e.model_data(boat).await.unwrap().unwrap().favourite);
}

#[tokio::test]
async fn merge_source_url_kept_if_target_empty() {
    let f = Fx::new(&[TARGET, SLICED, "Boat/boat.stl", "Boat/Boat.gcode.3mf"]).await;
    let e = &f.engine;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    e.set_source(fake, Some("https://example.com/fake"))
        .await
        .unwrap();
    let boat = f.id_at("Boat").await.unwrap();
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    e.set_source(boat, Some("https://example.com/boat"))
        .await
        .unwrap();
    e.set_source(boat_fake, Some("https://example.com/other"))
        .await
        .unwrap();

    f.upgrade().await;
    f.scan().await;

    let d = e.model_data(target).await.unwrap().unwrap();
    assert_eq!(d.source.as_deref(), Some("https://example.com/fake"));
    let b = e.model_data(boat).await.unwrap().unwrap();
    assert_eq!(b.source.as_deref(), Some("https://example.com/boat"));
}

#[tokio::test]
async fn no_target_keeps_fake_model() {
    // Two single-file models and no stem rule: nothing takes either file.
    let f = Fx::new(&["a.stl", "b.stl", SLICED, "Plain.gcode.3mf"]).await;
    let e = &f.engine;
    let fake = f.fake(SLICED).await;
    e.log_attempt(fake, &printed(1_000, "kept")).await.unwrap();
    // Without user data there is nothing to keep it for.
    let empty = f.fake("Plain.gcode.3mf").await;
    // A build from before the merge already marked it missing (R1).
    sqlx::query("UPDATE models SET missing_since = 5")
        .execute(&mut f.sql().await)
        .await
        .unwrap();
    sqlx::query("UPDATE models SET missing_since = NULL WHERE rel_path NOT LIKE '%.gcode.3mf'")
        .execute(&mut f.sql().await)
        .await
        .unwrap();

    f.upgrade().await;
    f.scan().await;

    let d = e.model(fake).await.unwrap().expect("kept");
    assert_eq!(
        d.missing_since, None,
        "kept present while its file is there"
    );
    assert_eq!(
        e.model_data(fake).await.unwrap().unwrap().attempts[0].notes,
        "kept"
    );
    assert_eq!(e.model(empty).await.unwrap(), None, "nothing to keep");

    // Later scans leave it present and take the unchanged fast path.
    let applies = e.scan_applies();
    f.scan().await;
    assert_eq!(e.scan_applies(), applies, "settled");
    assert_eq!(e.model(fake).await.unwrap().unwrap().missing_since, None);

    // Its file gone: the normal missing rules.
    fs::remove_file(f.root.join(SLICED)).unwrap();
    f.scan().await;
    assert!(
        e.model(fake)
            .await
            .unwrap()
            .unwrap()
            .missing_since
            .is_some()
    );

    // The report counts it as kept.
    write(&f.root, SLICED, b"back");
    let db = Db::open(&f.dir.path().join("data/printdex.db"))
        .await
        .unwrap();
    let files = vec![
        FileEntry {
            rel_path: "a.stl".into(),
            size: 1,
            mtime_ns: 1,
            kind: FileKind::Printable(PrintableFormat::Stl),
        },
        FileEntry {
            rel_path: "b.stl".into(),
            size: 1,
            mtime_ns: 1,
            kind: FileKind::Printable(PrintableFormat::Stl),
        },
        FileEntry {
            rel_path: SLICED.into(),
            size: 1,
            mtime_ns: 1,
            kind: FileKind::Sliced,
        },
    ];
    let groups = group_models(&files);
    let report = db
        .merge_fake_sliced_models(f.lib.id, &groups, &files, true)
        .await
        .unwrap();
    assert_eq!((report.merged, report.kept), (0, 1));
    assert!(e.model(fake).await.unwrap().is_some());
}

#[tokio::test]
async fn merge_runs_once() {
    let f = Fx::new(&[TARGET, SLICED]).await;
    let e = &f.engine;
    let done = || async {
        sqlx::query_scalar::<_, i64>("SELECT sliced_merge_done FROM libraries")
            .fetch_one(&mut f.sql().await)
            .await
            .unwrap()
    };
    assert_eq!(done().await, 1, "a new library's first scan settles it");
    // A fake model left after the merge ran is not merged by later scans.
    let fake = f.fake(SLICED).await;
    e.add_tag(fake, "late").await.unwrap();
    f.scan().await;
    f.scan().await;
    assert!(e.model(fake).await.unwrap().is_some());
    let target = f.target().await;
    assert!(e.model_data(target).await.unwrap().unwrap().tags.is_empty());

    f.upgrade().await;
    f.scan().await;
    assert_eq!(done().await, 1);
    assert_eq!(e.model(fake).await.unwrap(), None);
    assert_eq!(
        e.model_data(target).await.unwrap().unwrap().tags,
        vec!["late".to_string()]
    );
}

#[tokio::test]
async fn merge_trashes_fake_sidecar_and_rewrites_target() {
    let f = Fx::new(&[TARGET, SLICED]).await;
    let e = &f.engine;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    e.log_attempt(fake, &printed(1_000, "from the fake"))
        .await
        .unwrap();
    e.log_attempt(target, &printed(2_000, "own")).await.unwrap();
    e.flush_sidecars().await;
    let fake_side = f.root.join(".Benchy.gcode.3mf.printdex.toml");
    assert!(fake_side.is_file(), "the fake model wrote its sidecar");
    let _trash = test_trash(&f);

    f.upgrade().await;
    f.scan().await;
    e.flush_sidecars().await;

    assert!(!fake_side.exists());
    assert!(
        f.dir
            .path()
            .join(".test-trash/.Benchy.gcode.3mf.printdex.toml")
            .is_file(),
        "it went to the trash"
    );
    let (kind, state, from): (String, String, String) = sqlx::query_as(
        "SELECT o.kind, o.state, s.from_rel FROM file_ops o JOIN file_op_steps s ON s.op_id = o.id
         ORDER BY o.id DESC LIMIT 1",
    )
    .fetch_one(&mut f.sql().await)
    .await
    .unwrap();
    assert_eq!(
        (kind.as_str(), state.as_str(), from.as_str()),
        ("trash", "done", ".Benchy.gcode.3mf.printdex.toml"),
        "journaled"
    );
    let side = fs::read_to_string(f.root.join(".Benchy.stl.printdex.toml")).unwrap();
    assert!(side.contains("from the fake"), "{side}");
    assert!(side.contains("own"), "{side}");
    let pending: i64 = sqlx::query_scalar("SELECT sidecar_pending FROM models WHERE rel_path = ?")
        .bind(TARGET)
        .fetch_one(&mut f.sql().await)
        .await
        .unwrap();
    assert_eq!(pending, 0, "written, no longer owed");
    let d = e.model_data(target).await.unwrap().unwrap();
    assert_eq!(d.attempts.len(), 2);
}

/// The fake model's sync id is newer than the target's: other installs
/// keep the target's id.
#[tokio::test]
async fn merge_syncs_as_edit_plus_removal() {
    merge_syncs(ModelId::new, false).await;
}

/// The fake model's sync id is older than every other: other installs move
/// the target to the fake model's id (the smaller id wins), and its old
/// fields must not beat the target's.
#[tokio::test]
async fn merge_syncs_when_the_fake_id_is_older() {
    merge_syncs(|| ModelId(printdex_core::ids::Uuid::from_u128(1)), true).await;
}

/// `fake_wins`: the fake model's id is the smallest, so B keeps the target
/// under it.
async fn merge_syncs(fake_id: fn() -> ModelId, fake_wins: bool) {
    use crate::sync::OwnCopies;
    let fx = OwnCopies::new("").await;
    for who in ["a", "b"] {
        let root = fx.dir.path().join(who).join("lib");
        write(&root, TARGET, b"benchy");
        write(&root, SLICED, b"sliced benchy");
    }
    fx.a.rescan().await;
    fx.b.rescan().await;
    fx.round().await;
    let a_target = fx.a.model("Benchy").await;
    fx.a.engine
        .set_recipe(a_target, Some(&recipe(0.2, "mine")))
        .await
        .unwrap();
    fx.round().await;
    // A still has the model an older version made, with prints, a tag and
    // a recipe of its own (edited after the target's).
    let a_root = fx.dir.path().join("a/lib");
    let db_a = fx.dir.path().join("a/data/printdex.db");
    let mut c = SqliteConnection::connect(&format!("sqlite://{}", db_a.display()))
        .await
        .unwrap();
    let fake = legacy_model_with_id(&mut c, &a_root, SLICED, fake_id()).await;
    fx.a.engine
        .log_attempt(fake, &printed(1_000, "printed on A"))
        .await
        .unwrap();
    fx.a.engine
        .log_attempt(fake, &printed(2_000, "again on A"))
        .await
        .unwrap();
    fx.a.engine.add_tag(fake, "benchy").await.unwrap();
    fx.a.engine
        .set_recipe(fake, Some(&recipe(0.12, "slow")))
        .await
        .unwrap();
    fx.round().await;
    for s in fx.b.engine.sync_status().await.unwrap() {
        let parked = fx.b.engine.parked_models(s.id).await.unwrap();
        assert_eq!(
            parked.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            vec![SLICED],
            "before the merge B sees A's fake model as on another computer"
        );
    }

    sqlx::query("UPDATE libraries SET sliced_merge_done = 0")
        .execute(&mut c)
        .await
        .unwrap();
    fx.a.rescan().await;
    fx.round().await;
    fx.round().await;

    for i in [&fx.a, &fx.b] {
        let target = i.model("Benchy").await;
        let d = i.engine.model_data(target).await.unwrap().unwrap();
        let mut notes: Vec<&str> = d.attempts.iter().map(|a| a.notes.as_str()).collect();
        notes.sort_unstable();
        assert_eq!(notes, vec!["again on A", "printed on A"], "once each");
        assert_eq!(d.tags, vec!["benchy".to_string()]);
        let r = d.recipe.expect("the target's recipe");
        assert_eq!(r.settings.layer_mm, Some(0.2), "the target's recipe stays");
        assert!(d.notes.contains("From Benchy.gcode.3mf"), "{}", d.notes);
        let hits = i.engine.search("Benchy", 10).await.unwrap();
        assert!(
            hits.iter().all(|h| h.name != "Benchy.gcode"),
            "no fake model: {hits:?}"
        );
        // Neither install lists the fake model as "on another computer".
        for s in i.engine.sync_status().await.unwrap() {
            assert_eq!(s.last_error, None);
            let parked = i.engine.parked_models(s.id).await.unwrap();
            assert!(parked.is_empty(), "{parked:?}");
        }
    }
    // Neither lists the fake model's id as parked: it is an alias of the
    // target's id, or (on B, when it is the smaller id) the id B now keeps
    // the target under. An alias keeps no fields, so A stops publishing it.
    for who in ["a", "b"] {
        let db = fx.dir.path().join(who).join("data/printdex.db");
        let mut c = SqliteConnection::connect(&format!("sqlite://{}", db.display()))
            .await
            .unwrap();
        let (model, alias): (Option<Vec<u8>>, Option<Vec<u8>>) =
            sqlx::query_as("SELECT model_id, alias_of FROM sync_models WHERE sync_id = ?")
                .bind(fake.0.as_bytes().to_vec())
                .fetch_one(&mut c)
                .await
                .unwrap();
        if who == "a" || !fake_wins {
            assert!(alias.is_some(), "{who} points the fake's id at the target");
        } else {
            assert!(
                alias.is_none() && model.is_some(),
                "B keeps the target under the fake's id"
            );
        }
        if alias.is_some() {
            let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_fields WHERE model = ?")
                .bind(fake.0.as_bytes().to_vec())
                .fetch_one(&mut c)
                .await
                .unwrap();
            assert_eq!(left, 0, "{who} keeps no fields under the alias");
        }
    }
}

/// B edits the target after A last read B's log; then A merges the fake
/// model and both sync. Republishing the target under the fake's id must
/// not bring A's older values back over B's edit, on either install.
#[tokio::test]
async fn merge_keeps_another_installs_newer_target_edits() {
    for fake_id in [ModelId::new as fn() -> ModelId, || {
        ModelId(printdex_core::ids::Uuid::from_u128(1))
    }] {
        merge_after_remote_edit(fake_id).await;
    }
}

async fn merge_after_remote_edit(fake_id: fn() -> ModelId) {
    use crate::sync::OwnCopies;
    let fx = OwnCopies::new("").await;
    for who in ["a", "b"] {
        let root = fx.dir.path().join(who).join("lib");
        write(&root, TARGET, b"benchy");
        write(&root, SLICED, b"sliced benchy");
    }
    fx.a.rescan().await;
    fx.b.rescan().await;
    fx.round().await;
    let a_target = fx.a.model("Benchy").await;
    fx.a.engine
        .set_recipe(a_target, Some(&recipe(0.2, "mine")))
        .await
        .unwrap();
    fx.a.engine.add_tag(a_target, "old").await.unwrap();
    fx.round().await;
    let a_root = fx.dir.path().join("a/lib");
    let db_a = fx.dir.path().join("a/data/printdex.db");
    let mut c = SqliteConnection::connect(&format!("sqlite://{}", db_a.display()))
        .await
        .unwrap();
    let fake = legacy_model_with_id(&mut c, &a_root, SLICED, fake_id()).await;
    fx.a.engine
        .log_attempt(fake, &printed(1_000, "printed on A"))
        .await
        .unwrap();
    fx.a.engine
        .set_recipe(fake, Some(&recipe(0.12, "slow")))
        .await
        .unwrap();
    fx.round().await;

    // B edits the target; A hasn't read it when it merges.
    let b_target = fx.b.model("Benchy").await;
    fx.b.engine
        .set_recipe(b_target, Some(&recipe(0.28, "from B")))
        .await
        .unwrap();
    fx.b.engine.remove_tag(b_target, "old").await.unwrap();
    fx.b.sync().await;

    sqlx::query("UPDATE libraries SET sliced_merge_done = 0")
        .execute(&mut c)
        .await
        .unwrap();
    fx.a.rescan().await;
    fx.round().await;
    fx.round().await;

    for (who, i) in [("a", &fx.a), ("b", &fx.b)] {
        let target = i.model("Benchy").await;
        let d = i.engine.model_data(target).await.unwrap().unwrap();
        let r = d.recipe.expect("the target's recipe");
        assert_eq!(
            r.settings.layer_mm,
            Some(0.28),
            "{who}: B's recipe edit stays"
        );
        assert!(
            d.tags.is_empty(),
            "{who}: B's tag removal stays: {:?}",
            d.tags
        );
        let notes: Vec<&str> = d.attempts.iter().map(|a| a.notes.as_str()).collect();
        assert_eq!(notes, vec!["printed on A"], "{who}");
        for s in i.engine.sync_status().await.unwrap() {
            assert_eq!(s.last_error, None);
            let parked = i.engine.parked_models(s.id).await.unwrap();
            assert!(parked.is_empty(), "{who}: {parked:?}");
        }
    }
}

/// An ordinary alias that still holds fields (a run cut off between
/// aliasing two ids and folding them) is not taken for a merged fake: sync
/// doesn't republish the model under it or fold it.
#[tokio::test]
async fn ordinary_alias_with_fields_is_not_republished() {
    use crate::sync::OwnCopies;
    use printdex_core::ids::Uuid;
    let fx = OwnCopies::new("").await;
    for who in ["a", "b"] {
        write(&fx.dir.path().join(who).join("lib"), TARGET, b"benchy");
    }
    fx.a.rescan().await;
    fx.b.rescan().await;
    fx.round().await;
    let target = fx.a.model("Benchy").await;
    fx.a.engine.add_tag(target, "shared").await.unwrap();
    fx.round().await;
    let db_a = fx.dir.path().join("a/data/printdex.db");
    let mut c = SqliteConnection::connect(&format!("sqlite://{}", db_a.display()))
        .await
        .unwrap();
    let (space, lib, sid): (i64, Vec<u8>, Vec<u8>) = sqlx::query_as(
        "SELECT space, lib_sync_id, sync_id FROM sync_models
         WHERE model_id = ? AND alias_of IS NULL",
    )
    .bind(target.0.as_bytes().to_vec())
    .fetch_one(&mut c)
    .await
    .unwrap();
    let sid = Uuid::from_slice(&sid).unwrap();
    let lose = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO sync_models (space, lib_sync_id, sync_id, alias_of) VALUES (?, ?, ?, ?)",
    )
    .bind(space)
    .bind(&lib)
    .bind(lose.as_bytes().to_vec())
    .bind(sid.as_bytes().to_vec())
    .execute(&mut c)
    .await
    .unwrap();
    let copied = sqlx::query(
        "INSERT INTO sync_fields (space, key, model, stamp, seq, hash, value)
         SELECT space, replace(key, ?, ?), ?, stamp, seq, hash, value
         FROM sync_fields WHERE space = ? AND model = ?",
    )
    .bind(sid.to_string())
    .bind(lose.to_string())
    .bind(lose.as_bytes().to_vec())
    .bind(space)
    .bind(sid.as_bytes().to_vec())
    .execute(&mut c)
    .await
    .unwrap()
    .rows_affected();
    assert!(copied > 0);

    fx.a.sync().await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM sync_fields WHERE model = ?")
        .bind(lose.as_bytes().to_vec())
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(
        u64::try_from(left).unwrap(),
        copied,
        "not republished and folded as a merged fake"
    );
}

/// The models and data an older version left for the split layout of
/// [`upgrade_from_split_folders_keeps_real_models`]: the STLs and the fakes
/// as single-file models, numbered 1 to 5.
struct Split {
    boat: ModelId,
    body: ModelId,
    head: ModelId,
    boat_fake: ModelId,
    dragon_fake: ModelId,
}

async fn old_split_layout(f: &Fx) -> Split {
    let e = &f.engine;
    for rel in [
        "Boat/boat.stl",
        "Boat/Boat.gcode.3mf",
        "Dragon/body.stl",
        "Dragon/head.stl",
        "Dragon/gcode/Dragon.gcode.3mf",
    ] {
        write(&f.root, rel, rel.as_bytes());
    }
    // What the older version left: the STLs and the fakes as single-file
    // models, numbered in order.
    let mut c = f.sql().await;
    let boat = legacy_file_model(&mut c, &f.root, "Boat/boat.stl", 1).await;
    let body = legacy_file_model(&mut c, &f.root, "Dragon/body.stl", 3).await;
    let head = legacy_file_model(&mut c, &f.root, "Dragon/head.stl", 4).await;
    drop(c);
    let boat_fake = f.fake("Boat/Boat.gcode.3mf").await;
    let dragon_fake = f.fake("Dragon/gcode/Dragon.gcode.3mf").await;
    for (id, n) in [(boat_fake, 2), (dragon_fake, 5)] {
        sqlx::query("UPDATE models SET number = ? WHERE id = ?")
            .bind(n)
            .bind(id.0.as_bytes().to_vec())
            .execute(&mut f.sql().await)
            .await
            .unwrap();
    }
    sqlx::query("UPDATE libraries SET next_number = 6")
        .execute(&mut f.sql().await)
        .await
        .unwrap();

    // User data on the real models and on the fakes.
    e.set_notes(boat, "Mast glued.").await.unwrap();
    e.log_attempt(boat, &printed(1_000, "boat print"))
        .await
        .unwrap();
    e.add_tag(boat, "ship").await.unwrap();
    e.set_recipe(boat, Some(&recipe(0.2, "boat recipe")))
        .await
        .unwrap();
    e.set_notes(boat_fake, "Sliced at 0.2.").await.unwrap();
    e.log_attempt(boat_fake, &printed(2_000, "fake print"))
        .await
        .unwrap();
    e.set_notes(body, "Body notes.").await.unwrap();
    e.log_attempt(body, &printed(1_000, "body print"))
        .await
        .unwrap();
    e.add_tag(body, "dragon").await.unwrap();
    e.queue_add(
        body,
        &QueueOptions {
            wanted: 2,
            ..QueueOptions::default()
        },
    )
    .await
    .unwrap();
    e.set_notes(head, "Head notes.").await.unwrap();
    e.log_attempt(head, &printed(2_000, "head print"))
        .await
        .unwrap();
    e.set_recipe(head, Some(&recipe(0.16, "head recipe")))
        .await
        .unwrap();
    e.log_attempt(dragon_fake, &printed(3_000, "dragon slice"))
        .await
        .unwrap();
    e.flush_sidecars().await;
    Split {
        boat,
        body,
        head,
        boat_fake,
        dragon_fake,
    }
}

/// The layout an older version split: a model folder holding a sliced
/// export (`Boat/`), or a `gcode/` folder of them (`Dragon/`), counted the
/// `.gcode.3mf` as a 3MF, so each STL became a single-file model. Now each
/// folder is one model: the real models' data, numbers and ids must land
/// on it, never under Missing.
#[tokio::test]
async fn upgrade_from_split_folders_keeps_real_models() {
    let f = Fx::new(&[]).await;
    let e = &f.engine;
    let Split {
        boat,
        body,
        head,
        boat_fake,
        dragon_fake,
    } = old_split_layout(&f).await;
    let boat_side = f.root.join("Boat/.boat.stl.printdex.toml");
    let body_side = f.root.join("Dragon/.body.stl.printdex.toml");
    assert!(boat_side.is_file() && body_side.is_file());
    let _trash = test_trash(&f);

    f.upgrade().await;
    f.scan().await;
    e.flush_sidecars().await;

    let missing: Vec<String> =
        sqlx::query_scalar("SELECT rel_path FROM models WHERE missing_since IS NOT NULL")
            .fetch_all(&mut f.sql().await)
            .await
            .unwrap();
    assert_eq!(missing, Vec::<String>::new(), "nothing goes missing");
    let paths: Vec<String> = sqlx::query_scalar("SELECT rel_path FROM models ORDER BY rel_path")
        .fetch_all(&mut f.sql().await)
        .await
        .unwrap();
    assert_eq!(paths, vec!["Boat".to_string(), "Dragon".to_string()]);

    // Boat/ is the old boat.stl model: same id, number and data, plus the
    // fake's.
    assert_eq!(
        f.id_at("Boat").await,
        Some(boat),
        "the real model carried over"
    );
    let m = e.model(boat).await.unwrap().unwrap();
    assert_eq!(m.number, Some(1));
    let d = e.model_data(boat).await.unwrap().unwrap();
    assert_eq!(
        d.notes,
        "Mast glued.\n\nFrom Boat.gcode.3mf\nSliced at 0.2."
    );
    let mut prints: Vec<&str> = d.attempts.iter().map(|a| a.notes.as_str()).collect();
    prints.sort_unstable();
    assert_eq!(prints, vec!["boat print", "fake print"]);
    assert_eq!(d.tags, vec!["ship".to_string()]);
    assert_eq!(d.recipe.unwrap().settings.layer_mm, Some(0.2));

    // Dragon/ is the old body.stl model (the first with user data, #219's
    // carry-over), with head.stl's data too.
    let dragon = f.id_at("Dragon").await.unwrap();
    assert_eq!(dragon, body, "the real model carried over");
    let m = e.model(dragon).await.unwrap().unwrap();
    assert_eq!(m.number, Some(3), "keeps the number the user knows");
    let d = e.model_data(dragon).await.unwrap().unwrap();
    assert_eq!(d.notes, "Body notes.\n\nFrom head.stl\nHead notes.");
    let mut prints: Vec<&str> = d.attempts.iter().map(|a| a.notes.as_str()).collect();
    prints.sort_unstable();
    assert_eq!(prints, vec!["body print", "dragon slice", "head print"]);
    assert_eq!(d.tags, vec!["dragon".to_string()]);
    assert_eq!(d.recipe.unwrap().settings.layer_mm, Some(0.16));
    let q = e.queue().await.unwrap();
    let item = q.iter().find(|i| i.hit.id == dragon).expect("queued");
    assert_eq!(item.entry.wanted, 2);
    for gone in [head, boat_fake, dragon_fake] {
        assert_eq!(e.model(gone).await.unwrap(), None);
    }

    // The single-file sidecars are gone: each carried-over model's became
    // its folder's, which is written again from the database.
    assert!(!boat_side.exists() && !body_side.exists());
    assert!(!f.root.join("Dragon/.head.stl.printdex.toml").exists());
    let side = fs::read_to_string(f.root.join("Boat/.printdex.toml")).unwrap();
    assert!(
        side.contains("fake print") && side.contains("boat print"),
        "{side}"
    );
    let side = fs::read_to_string(f.root.join("Dragon/.printdex.toml")).unwrap();
    assert!(
        side.contains("head print") && side.contains("body print"),
        "{side}"
    );

    // Settled: a later scan changes nothing, and the retired numbers stay
    // retired.
    f.scan().await;
    assert_eq!(f.id_at("Boat").await, Some(boat));
    assert_eq!(f.id_at("Dragon").await, Some(dragon));
    write(&f.root, "Other.stl", b"other");
    f.scan().await;
    let other = f.id_at("Other.stl").await.unwrap();
    let n = e.model(other).await.unwrap().unwrap().number.unwrap();
    assert!(n >= 6, "{n} reuses a retired number");
}

/// A folder the upgrade scan could not read had no groups, so its split
/// models were not folded: the merge stays pending (and a single-file
/// model may still carry over as a folder model) until a full scan reads
/// every folder that held a model's file, which then folds them; what the
/// first pass merged is not merged again.
#[tokio::test]
async fn upgrade_with_unreadable_folder_finishes_when_readable() {
    let f = Fx::new(&[]).await;
    let e = &f.engine;
    let Split {
        boat,
        body,
        head,
        boat_fake,
        dragon_fake,
    } = old_split_layout(&f).await;
    let _trash = test_trash(&f);
    let dragon_dir = f.root.join("Dragon");
    f.fs.unmount(&dragon_dir);
    // Never readable, but it never held a model: it doesn't hold the
    // merge up.
    write(&f.root, "Locked/readme.txt", b"no models here");
    f.fs.unmount(&f.root.join("Locked"));

    f.upgrade().await;
    f.scan().await;
    e.flush_sidecars().await;

    assert!(!f.merge_done().await, "still pending");
    let missing: Vec<String> =
        sqlx::query_scalar("SELECT rel_path FROM models WHERE missing_since IS NOT NULL")
            .fetch_all(&mut f.sql().await)
            .await
            .unwrap();
    assert_eq!(missing, Vec::<String>::new(), "nothing goes missing");
    // The readable folder is done.
    assert_eq!(f.id_at("Boat").await, Some(boat));
    assert_eq!(e.model(boat_fake).await.unwrap(), None);
    let boat_notes = "Mast glued.\n\nFrom Boat.gcode.3mf\nSliced at 0.2.";
    assert_eq!(e.model_data(boat).await.unwrap().unwrap().notes, boat_notes);
    // The unreadable one is as it was.
    for kept in [body, head, dragon_fake] {
        assert!(e.model(kept).await.unwrap().is_some());
    }

    // A scan while it is still unreadable changes nothing more.
    f.scan().await;
    assert!(!f.merge_done().await);
    assert_eq!(e.model_data(boat).await.unwrap().unwrap().notes, boat_notes);

    f.fs.remount(&dragon_dir);
    f.scan().await;
    e.flush_sidecars().await;

    assert!(f.merge_done().await, "done now");
    let paths: Vec<String> = sqlx::query_scalar("SELECT rel_path FROM models ORDER BY rel_path")
        .fetch_all(&mut f.sql().await)
        .await
        .unwrap();
    assert_eq!(paths, vec!["Boat".to_string(), "Dragon".to_string()]);
    let dragon = f.id_at("Dragon").await.unwrap();
    assert_eq!(dragon, body, "the real model carried over");
    assert_eq!(e.model(dragon).await.unwrap().unwrap().number, Some(3));
    let d = e.model_data(dragon).await.unwrap().unwrap();
    assert_eq!(d.notes, "Body notes.\n\nFrom head.stl\nHead notes.");
    let mut prints: Vec<&str> = d.attempts.iter().map(|a| a.notes.as_str()).collect();
    prints.sort_unstable();
    assert_eq!(prints, vec!["body print", "dragon slice", "head print"]);
    assert_eq!(d.tags, vec!["dragon".to_string()]);
    assert_eq!(d.recipe.unwrap().settings.layer_mm, Some(0.16));
    for gone in [head, dragon_fake] {
        assert_eq!(e.model(gone).await.unwrap(), None);
    }
    // Boat was not merged twice.
    let d = e.model_data(boat).await.unwrap().unwrap();
    assert_eq!(d.notes, boat_notes);
    assert_eq!(d.attempts.len(), 2);
}

/// Merged notes over the limit would be cut: the fake model is kept, with
/// all its data, and stays present holding its own file.
#[tokio::test]
async fn merge_keeps_fake_whose_notes_do_not_fit() {
    let f = Fx::new(&[TARGET, SLICED]).await;
    let e = &f.engine;
    let target = f.target().await;
    let fake = f.fake(SLICED).await;
    let mine = "m".repeat(40 * 1024);
    let theirs = "t".repeat(40 * 1024);
    e.set_notes(target, &mine).await.unwrap();
    e.set_notes(fake, &theirs).await.unwrap();
    e.log_attempt(fake, &printed(1_000, "fake print"))
        .await
        .unwrap();

    f.upgrade().await;
    f.scan().await;

    let d = e.model_data(target).await.unwrap().unwrap();
    assert_eq!(d.notes, mine, "nothing added, nothing cut");
    assert!(d.attempts.is_empty(), "rolled back as a whole");
    let kept = e.model(fake).await.unwrap().expect("kept");
    assert_eq!(kept.missing_since, None, "kept present");
    let k = e.model_data(fake).await.unwrap().unwrap();
    assert_eq!(k.notes, theirs);
    assert_eq!(k.attempts.len(), 1);

    // Later scans keep it present, holding its own file, and settle.
    f.scan().await;
    assert_eq!(e.model(fake).await.unwrap().unwrap().missing_since, None);
    let owner: Vec<u8> = sqlx::query_scalar("SELECT model_id FROM assets WHERE rel_path = ?")
        .bind(SLICED)
        .fetch_one(&mut f.sql().await)
        .await
        .unwrap();
    assert_eq!(owner, fake.0.as_bytes().to_vec());
    let applies = e.scan_applies();
    f.scan().await;
    assert_eq!(e.scan_applies(), applies, "settled");
    assert_eq!(e.model(fake).await.unwrap().unwrap().missing_since, None);
}
