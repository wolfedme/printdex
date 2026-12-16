//! Sliced sources of a model, their cached reads, prefill from a chosen
//! sliced file, the slicer's printer and `Attempt.sliced_from` (slicer
//! prefill spec §7-§9).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use printdex_core::fs::ChaosFs;
use printdex_core::{
    AttemptResult, DurationSource, Engine, LastMaintained, Library, ModelId, NewAttempt,
    PrintSettings, SlicedChoice, SlicedRef, SourcePath,
};
use printdex_mesh::{SlicedKind, Slicer};
use tokio_util::sync::CancellationToken;

fn fixture(name: &str) -> Vec<u8> {
    let p = format!(
        "{}/../printdex-mesh/tests/fixtures/sliced/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
}

fn put(root: &Path, rel: &str, bytes: &[u8], age_s: u64) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, bytes).unwrap();
    set_mtime(&p, SystemTime::now() - Duration::from_secs(age_s));
}

fn set_mtime(path: &Path, at: SystemTime) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    engine: Engine,
    lib: Library,
    fs: Arc<ChaosFs>,
    model: ModelId,
}

const PROJECT: &str = "Benchy/benchy.3mf";
const GCODE: &str = "Benchy/benchy.gcode";
const PLATES: &str = "Benchy/benchy_plates.gcode.3mf";
const PRUSA: &str = "Benchy/benchy_prusa.gcode";

/// A single-file model `benchy.3mf` (a sliced project) with three sliced
/// files beside it: `benchy.gcode` (Bambu, newest), `benchy_plates.gcode.3mf`
/// (two plates) and `benchy_prusa.gcode` (PrusaSlicer, oldest).
async fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    put(&root, PROJECT, &fixture("project_sliced.3mf"), 300);
    put(&root, GCODE, &fixture("bambu.gcode"), 100);
    put(&root, PLATES, &fixture("two_plates.gcode.3mf"), 200);
    put(&root, PRUSA, &fixture("prusa.gcode"), 400);
    let fs = Arc::new(ChaosFs::new());
    let data = dir.path().join("data");
    let engine = Engine::open_with_fs(&data, &data.join("cache"), fs.clone())
        .await
        .unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let model = engine.search("benchy", 1).await.unwrap()[0].id;
    Fx {
        _dir: dir,
        root,
        engine,
        lib,
        fs,
        model,
    }
}

impl Fx {
    fn lib_path(&self, rel: &str) -> SourcePath {
        SourcePath::Library(self.lib.id, rel.to_owned())
    }

    fn choice(&self, rel: &str, plate: Option<u32>) -> SlicedChoice {
        SlicedChoice {
            source: self.lib_path(rel),
            plate,
        }
    }

    fn opens_of(&self, rel: &str) -> usize {
        let name = Path::new(rel).file_name().unwrap();
        self.fs
            .opened()
            .iter()
            .filter(|p| p.file_name() == Some(name))
            .count()
    }
}

#[tokio::test]
async fn sources_list_sliced_assets_and_sliced_3mf_parts_newest_first() {
    let f = fx().await;
    let got = f.engine.sliced_sources(f.model).await.unwrap();
    let names: Vec<&str> = got.iter().map(|s| s.file_name.as_str()).collect();
    assert_eq!(
        names,
        [
            "benchy.gcode",
            "benchy_plates.gcode.3mf",
            "benchy.3mf",
            "benchy_prusa.gcode"
        ]
    );
    let kinds: Vec<SlicedKind> = got.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [
            SlicedKind::Gcode,
            SlicedKind::GcodeThreeMf,
            SlicedKind::ProjectThreeMf,
            SlicedKind::Gcode
        ]
    );
    assert_eq!(got[0].path, f.lib_path(GCODE));
    assert!(got.windows(2).all(|w| w[0].mtime_ms >= w[1].mtime_ms));
    // The 3MF part had to be read to know it is sliced: its read is there.
    // Sliced assets are not opened to be listed.
    assert!(got[2].info.as_ref().is_some_and(|i| !i.plates.is_empty()));
    assert!(got[0].info.is_none());
    assert_eq!(f.opens_of(GCODE), 0);
    // Once read, an asset lists its read.
    f.engine.read_sliced(&f.choice(GCODE, None)).await.unwrap();
    let got = f.engine.sliced_sources(f.model).await.unwrap();
    let info = got[0].info.as_ref().unwrap();
    assert_eq!(info.slicer.as_ref().map(|s| s.0), Some(Slicer::BambuStudio));
}

#[tokio::test]
async fn unsliced_3mf_part_is_not_a_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    put(&root, "Box/box.3mf", &fixture("project_unsliced.3mf"), 10);
    let e = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = e.add_library(&root, None).await.unwrap();
    e.rescan(lib.id, CancellationToken::new()).await.unwrap();
    let m = e.search("box", 1).await.unwrap()[0].id;
    assert!(e.sliced_sources(m).await.unwrap().is_empty());
    // Asked again (now from the cache): still none.
    assert!(e.sliced_sources(m).await.unwrap().is_empty());
}

#[tokio::test]
async fn read_uses_cache_when_size_and_mtime_match() {
    let f = fx().await;
    let first = f.engine.read_sliced(&f.choice(GCODE, None)).await.unwrap();
    assert_eq!(first.printer.as_deref(), Some("Bambu Lab X1 Carbon"));
    assert_eq!(f.opens_of(GCODE), 1);
    let again = f.engine.read_sliced(&f.choice(GCODE, None)).await.unwrap();
    assert_eq!(again, first);
    assert_eq!(f.opens_of(GCODE), 1, "the second read opens nothing");

    // Each plate of a 3MF is read once, then served from the cache.
    let p2 = f
        .engine
        .read_sliced(&f.choice(PLATES, Some(2)))
        .await
        .unwrap();
    let p1 = f
        .engine
        .read_sliced(&f.choice(PLATES, Some(1)))
        .await
        .unwrap();
    let opens = f.opens_of(PLATES);
    assert_eq!(p2.plate, Some(2));
    assert_eq!(p1.plate, Some(1));
    assert_eq!(
        f.engine
            .read_sliced(&f.choice(PLATES, Some(2)))
            .await
            .unwrap(),
        p2
    );
    assert_eq!(
        f.engine
            .read_sliced(&f.choice(PLATES, Some(1)))
            .await
            .unwrap(),
        p1
    );
    assert_eq!(
        f.engine.read_sliced(&f.choice(PLATES, None)).await.unwrap(),
        p2,
        "the default plate is the newest"
    );
    assert_eq!(f.opens_of(PLATES), opens);
}

#[tokio::test]
async fn cache_misses_on_mtime_change() {
    let f = fx().await;
    let first = f.engine.read_sliced(&f.choice(GCODE, None)).await.unwrap();
    // Re-sliced to the very same size: only the mtime says it changed.
    let edited = String::from_utf8(fixture("bambu.gcode"))
        .unwrap()
        .replace("layer_height = 0.2", "layer_height = 0.3");
    assert_eq!(edited.len(), fixture("bambu.gcode").len());
    let path = f.root.join(GCODE);
    fs::write(&path, edited).unwrap();
    set_mtime(&path, SystemTime::now() + Duration::from_secs(30));
    let second = f.engine.read_sliced(&f.choice(GCODE, None)).await.unwrap();
    assert_eq!(f.opens_of(GCODE), 2);
    assert_eq!(first.layer_mm, Some(0.2));
    assert_eq!(second.layer_mm, Some(0.3));
}

async fn cached_paths(f: &Fx) -> Vec<String> {
    use sqlx::Connection;
    let db = f._dir.path().join("data/printdex.db");
    let mut c = sqlx::SqliteConnection::connect(&format!("sqlite://{}", db.display()))
        .await
        .unwrap();
    sqlx::query_scalar("SELECT rel_path FROM sliced_cache ORDER BY rel_path")
        .fetch_all(&mut c)
        .await
        .unwrap()
}

#[tokio::test]
async fn cache_rows_go_with_their_files() {
    let f = fx().await;
    f.engine.read_sliced(&f.choice(GCODE, None)).await.unwrap();
    f.engine.read_sliced(&f.choice(PRUSA, None)).await.unwrap();
    assert_eq!(cached_paths(&f).await, [GCODE, PRUSA]);
    // An unchanged rescan keeps them.
    f.engine
        .rescan(f.lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(cached_paths(&f).await, [GCODE, PRUSA]);
    fs::remove_file(f.root.join(PRUSA)).unwrap();
    f.engine
        .rescan(f.lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(cached_paths(&f).await, [GCODE]);
}

#[tokio::test]
async fn unknown_gcode_listed_without_settings() {
    let f = fx().await;
    let got = f.engine.sliced_sources(f.model).await.unwrap();
    assert!(got.iter().any(|s| s.path == f.lib_path(PRUSA)));
    let s = f.engine.read_sliced(&f.choice(PRUSA, None)).await.unwrap();
    assert!(s.is_empty(), "{s:?}");
    // Garbage reads as empty too, never an error.
    fs::write(f.root.join(PRUSA), b"\x00\xffnot gcode at all").unwrap();
    set_mtime(
        &f.root.join(PRUSA),
        SystemTime::now() + Duration::from_secs(30),
    );
    let s = f.engine.read_sliced(&f.choice(PRUSA, None)).await.unwrap();
    assert!(s.is_empty(), "{s:?}");
}

#[tokio::test]
async fn scan_opens_no_sliced_file() {
    let f = fx().await;
    // A rescan after the files changed, and one with nothing changed.
    for rel in [GCODE, PLATES, PRUSA] {
        set_mtime(
            &f.root.join(rel),
            SystemTime::now() + Duration::from_secs(60),
        );
    }
    f.engine
        .rescan(f.lib.id, CancellationToken::new())
        .await
        .unwrap();
    f.engine
        .rescan(f.lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert!(
        f.opens_of(PROJECT) > 0,
        "the open counter sees the scan's opens"
    );
    for rel in [GCODE, PLATES, PRUSA] {
        assert_eq!(f.opens_of(rel), 0, "{rel} was opened by a scan");
    }
}

#[tokio::test]
async fn external_file_reads_without_cache() {
    let f = fx().await;
    let outside = f._dir.path().join("Downloads/benchy.gcode");
    put(
        f._dir.path(),
        "Downloads/benchy.gcode",
        &fixture("bambu.gcode"),
        5,
    );
    let choice = SlicedChoice {
        source: SourcePath::External(outside.clone()),
        plate: None,
    };
    let a = f.engine.read_sliced(&choice).await.unwrap();
    let b = f.engine.read_sliced(&choice).await.unwrap();
    assert_eq!(a, b);
    assert_eq!(a.printer.as_deref(), Some("Bambu Lab X1 Carbon"));
    let opens = f.fs.opened().iter().filter(|p| **p == outside).count();
    assert_eq!(opens, 2, "an outside file is read every time");
    // A missing file is an error.
    let gone = SlicedChoice {
        source: SourcePath::External(f._dir.path().join("nope.gcode")),
        plate: None,
    };
    assert!(f.engine.read_sliced(&gone).await.is_err());
}

#[tokio::test]
async fn prefill_and_duration_follow_choice() {
    let f = fx().await;
    let plate2 = f.choice(PLATES, Some(2));
    let rows = f
        .engine
        .usage_prefill(f.model, &[], Some(&plate2))
        .await
        .unwrap();
    let grams: Vec<u32> = rows.iter().map(|r| r.grams).collect();
    assert_eq!(grams, [6, 6]);
    assert_eq!(rows[1].material, Some(printdex_core::Material::Petg));
    assert_eq!(
        f.engine
            .duration_estimate(f.model, &[], Some(&plate2))
            .await
            .unwrap(),
        Some((122, DurationSource::Slicer))
    );
    let plate1 = f.choice(PLATES, Some(1));
    assert_eq!(
        f.engine
            .duration_estimate(f.model, &[], Some(&plate1))
            .await
            .unwrap(),
        Some((66, DurationSource::Slicer))
    );
    // A G-code: its one plate.
    let g = f.choice(GCODE, None);
    let rows = f
        .engine
        .usage_prefill(f.model, &[], Some(&g))
        .await
        .unwrap();
    assert_eq!(rows.iter().map(|r| r.grams).collect::<Vec<_>>(), [4]);
    assert_eq!(
        f.engine
            .duration_estimate(f.model, &[], Some(&g))
            .await
            .unwrap(),
        Some((66, DurationSource::Slicer))
    );
    // None: as before, the model's sliced 3MF part (3903 s, 3.74 g).
    assert_eq!(
        f.engine
            .duration_estimate(f.model, &[], None)
            .await
            .unwrap(),
        Some((66, DurationSource::Slicer))
    );
    let rows = f.engine.usage_prefill(f.model, &[], None).await.unwrap();
    assert_eq!(rows.iter().map(|r| r.grams).collect::<Vec<_>>(), [4]);
    // A file that says nothing falls back the same way.
    let prusa = f.choice(PRUSA, None);
    assert_eq!(
        f.engine
            .duration_estimate(f.model, &[], Some(&prusa))
            .await
            .unwrap(),
        Some((66, DurationSource::Slicer))
    );
}

#[tokio::test]
async fn slicer_printer_matches_one_preset_printer() {
    let f = fx().await;
    let e = &f.engine;
    assert_eq!(e.slicer_printer("Bambu Lab X1 Carbon").await.unwrap(), None);
    e.add_printer("Workshop X1C", Some("bambu-x1"), LastMaintained::Today)
        .await
        .unwrap();
    e.add_printer("Mini", Some("bambu-a1-mini"), LastMaintained::Today)
        .await
        .unwrap();
    assert_eq!(
        e.slicer_printer("Bambu Lab X1 Carbon").await.unwrap(),
        Some("Workshop X1C".into())
    );
    assert_eq!(
        e.slicer_printer("Bambu Lab A1 mini").await.unwrap(),
        Some("Mini".into())
    );
    // No exact preset name or alias: no match.
    assert_eq!(e.slicer_printer("Voron 2.4 300").await.unwrap(), None);
    assert_eq!(e.slicer_printer("").await.unwrap(), None);
}

#[tokio::test]
async fn slicer_printer_none_when_two_match() {
    let f = fx().await;
    let e = &f.engine;
    e.add_printer("Left X1C", Some("bambu-x1"), LastMaintained::Today)
        .await
        .unwrap();
    let right = e
        .add_printer("Right X1C", Some("bambu-x1"), LastMaintained::Today)
        .await
        .unwrap();
    assert_eq!(e.slicer_printer("Bambu Lab X1 Carbon").await.unwrap(), None);
    // Archived printers don't count.
    let mut p = e
        .maintenance()
        .await
        .unwrap()
        .printers
        .into_iter()
        .find(|p| p.printer.id == right)
        .unwrap()
        .printer;
    p.archived = true;
    e.update_printer(&p).await.unwrap();
    assert_eq!(
        e.slicer_printer("Bambu Lab X1 Carbon").await.unwrap(),
        Some("Left X1C".into())
    );
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_under(&p));
        } else {
            out.push(p);
        }
    }
    out
}

fn logged(sliced_from: Option<SlicedRef>) -> NewAttempt {
    NewAttempt {
        printed_at: 1_763_000_000_000,
        result: AttemptResult::Success,
        settings: PrintSettings::default(),
        duration_min: Some(10),
        notes: String::new(),
        parts: vec![],
        spools: vec![],
        queue_count: false,
        sliced_from,
    }
}

#[tokio::test]
async fn attempt_sliced_from_round_trips_db_sidecar_sync() {
    let f = fx().await;
    let r = SlicedRef {
        file: "benchy_plates.gcode.3mf".into(),
        plate: Some(2),
        slicer: Some("Bambu Studio 01.09.05.52".into()),
    };
    let with = f
        .engine
        .log_attempt(f.model, &logged(Some(r.clone())))
        .await
        .unwrap();
    let without = f.engine.log_attempt(f.model, &logged(None)).await.unwrap();

    // DB.
    let data = f.engine.model_data(f.model).await.unwrap().unwrap();
    let get = |id| data.attempts.iter().find(|a| a.id == id).unwrap();
    assert_eq!(get(with).sliced_from.as_ref(), Some(&r));
    assert_eq!(get(without).sliced_from, None);

    // Sidecar: written when set, left out when not, and read back by a
    // fresh install.
    f.engine.flush_sidecars().await;
    let texts: Vec<String> = files_under(&f.root)
        .into_iter()
        .filter_map(|p| fs::read_to_string(p).ok())
        .filter(|t| t.contains("sliced_from"))
        .collect();
    assert_eq!(texts.len(), 1);
    assert_eq!(texts[0].matches("sliced_from").count(), 1, "{}", texts[0]);
    let fresh = tempfile::tempdir().unwrap();
    let engine = Engine::open(&fresh.path().join("data")).await.unwrap();
    let lib = engine.add_library(&f.root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let m = engine.search("benchy", 1).await.unwrap()[0].id;
    let back = engine.model_data(m).await.unwrap().unwrap();
    let get = |id| back.attempts.iter().find(|a| a.id == id).unwrap();
    assert_eq!(get(with).sliced_from.as_ref(), Some(&r));
    assert_eq!(get(without).sliced_from, None);

    // Sync: travels to the other install.
    let fx = crate::sync::OwnCopies::new("").await;
    let db = fx.b.model("dragon").await;
    fx.b.engine
        .log_attempt(db, &logged(Some(r.clone())))
        .await
        .unwrap();
    fx.round().await;
    let da = fx.a.model("dragon").await;
    let d = fx.a.engine.model_data(da).await.unwrap().unwrap();
    assert_eq!(d.attempts[0].sliced_from.as_ref(), Some(&r));
    // And so does an edit of it.
    let mut a = d.attempts[0].clone();
    a.sliced_from = None;
    fx.a.engine.update_attempt(&a).await.unwrap();
    fx.round().await;
    let d = fx.b.engine.model_data(db).await.unwrap().unwrap();
    assert_eq!(d.attempts[0].sliced_from, None);
}
