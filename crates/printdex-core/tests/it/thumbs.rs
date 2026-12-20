//! Thumbnail service end to end: scan a library of real files, request
//! thumbnails, wait for the events.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use printdex_core::{Engine, EngineEvent, ModelId, ThumbFailure, ThumbSource, ThumbTarget};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

struct Fx {
    dir: tempfile::TempDir,
    engine: Engine,
    events: broadcast::Receiver<EngineEvent>,
}

impl Fx {
    /// An engine as it opens: it measures nothing in the background until
    /// switched on, so what the thumbnail requests measure is all there is.
    async fn new() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open_with_cache(&dir.path().join("data"), &dir.path().join("cache"))
            .await
            .unwrap();
        let events = engine.subscribe();
        Fx {
            dir,
            engine,
            events,
        }
    }

    /// An engine measuring in the background, as the app switches it on.
    async fn measuring() -> Fx {
        let fx = Fx::new().await;
        fx.engine.set_background_measuring(true);
        fx
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("lib")
    }

    fn write(&self, rel: &str, bytes: &[u8]) {
        let p = self.root().join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// Scans the library and returns the model named `name`.
    async fn scan(&self) {
        let lib = match self.engine.library_by_path(&self.root()).await.unwrap() {
            Some(l) => l,
            None => self.engine.add_library(&self.root(), None).await.unwrap(),
        };
        self.engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
    }

    async fn model(&self, name: &str) -> ModelId {
        let hits = self.engine.search("", 100).await.unwrap();
        hits.iter()
            .find(|h| h.name == name)
            .unwrap_or_else(|| panic!("no model {name}"))
            .id
    }

    /// Requests `target` and waits for its event.
    async fn thumb(&mut self, target: ThumbTarget) -> Result<PathBuf, ThumbFailure> {
        self.engine.thumbnails().request_visible([target]);
        let wait = async {
            loop {
                let event = match self.events.recv().await {
                    Ok(event) => event,
                    // Events were dropped while the channel was full, maybe
                    // this one: ask again (a finished thumbnail is a cache
                    // hit) and keep waiting.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        self.engine.thumbnails().request_visible([target]);
                        continue;
                    }
                    Err(e) => panic!("event channel: {e}"),
                };
                match event {
                    EngineEvent::ThumbnailReady {
                        target: t, source, ..
                    } if t == target => {
                        return Ok(match source {
                            ThumbSource::File(path) => path,
                            ThumbSource::Memory(_) => panic!("not cached"),
                        });
                    }
                    EngineEvent::ThumbnailFailed { target: t, reason } if t == target => {
                        return Err(reason);
                    }
                    _ => {}
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), wait)
            .await
            .expect("thumbnail event")
    }
}

/// Binary STL of a `x` × `y` × `z` box.
fn cuboid_stl(x: f32, y: f32, z: f32) -> Vec<u8> {
    let c = |i: usize| {
        [
            if i & 1 == 0 { 0.0 } else { x },
            if i & 2 == 0 { 0.0 } else { y },
            if i & 4 == 0 { 0.0 } else { z },
        ]
    };
    let faces = [
        [0, 1, 3, 2],
        [4, 6, 7, 5],
        [0, 4, 5, 1],
        [2, 3, 7, 6],
        [0, 2, 6, 4],
        [1, 5, 7, 3],
    ];
    let mut out = vec![0u8; 80];
    out.extend(12u32.to_le_bytes());
    for f in faces {
        for tri in [[f[0], f[1], f[2]], [f[0], f[2], f[3]]] {
            out.extend([0u8; 12]);
            for v in tri {
                for k in c(v) {
                    out.extend(k.to_le_bytes());
                }
            }
            out.extend([0u8; 2]);
        }
    }
    out
}

fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn threemf_with_thumbnail() -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file("Metadata/plate_1.png", opts).unwrap();
    w.write_all(&png(512, 512, [10, 200, 30])).unwrap();
    w.finish().unwrap().into_inner()
}

fn decode(path: &Path) -> image::RgbaImage {
    image::open(path).unwrap().to_rgba8()
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap().to_string_lossy().into_owned()
}

#[tokio::test]
async fn ready_event_carries_path() {
    let mut f = Fx::new().await;
    f.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    f.scan().await;
    let id = f.model("Box").await;
    let path = f.thumb(ThumbTarget::Model(id)).await.unwrap();
    let img = decode(&path);
    assert_eq!(img.dimensions(), (384, 288));
    assert!(img.pixels().any(|p| p[3] == 255), "model drawn");
    assert_eq!(img.get_pixel(0, 0)[3], 0, "transparent background");
}

#[tokio::test]
async fn measurements_stored() {
    let mut f = Fx::new().await;
    f.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    f.scan().await;
    let id = f.model("Box").await;
    let part = f.engine.model(id).await.unwrap().unwrap().parts[0].clone();
    assert_eq!(part.dims, None);
    f.thumb(ThumbTarget::Part(part.id)).await.unwrap();
    let part = f.engine.model(id).await.unwrap().unwrap().parts[0].clone();
    assert_eq!(part.dims, Some([10.0, 20.0, 5.0]));
    assert_eq!(part.triangles, Some(12));

    // A changed file hides the old measurements until measured again.
    f.write("Box/box.stl", &cuboid_stl(30.0, 20.0, 5.0));
    f.scan().await;
    let part = f.engine.model(id).await.unwrap().unwrap().parts[0].clone();
    assert_eq!(part.dims, None);
}

#[tokio::test]
async fn cover_prefers_image_then_render_and_skips_3mf_pictures() {
    let mut f = Fx::new().await;
    f.write("A/a.stl", &cuboid_stl(1.0, 1.0, 1.0));
    f.write("A/a.3mf", &threemf_with_thumbnail());
    f.write("B/b.stl", &cuboid_stl(1.0, 1.0, 1.0));
    f.write("B/photo.png", &png(800, 600, [200, 0, 0]));
    f.write("C/c.stl", &cuboid_stl(1.0, 1.0, 1.0));
    f.scan().await;

    f.write("D/d.3mf", &threemf_with_thumbnail());
    f.scan().await;

    // A 3MF with an STL of the same part: the 3MF's own picture is never
    // used, the part is rendered (from the STL, as the 3MF has no mesh).
    let a = f
        .thumb(ThumbTarget::Model(f.model("a").await))
        .await
        .unwrap();
    assert!(file_name(&a).starts_with('p'), "{a:?}");

    let b = f
        .thumb(ThumbTarget::Model(f.model("B").await))
        .await
        .unwrap();
    assert!(file_name(&b).starts_with('i'), "{b:?}");
    assert_eq!(decode(&b).dimensions(), (384, 288));

    let c = f
        .thumb(ThumbTarget::Model(f.model("C").await))
        .await
        .unwrap();
    assert!(file_name(&c).starts_with('p'), "{c:?}");

    // A 3MF holding only a picture gets no thumbnail: its picture is not
    // used, and there is no mesh to render.
    let d = f.thumb(ThumbTarget::Model(f.model("d").await)).await;
    assert!(d.is_err(), "{d:?}");
}

#[tokio::test]
async fn cache_keyed_by_fingerprint() {
    let mut f = Fx::new().await;
    f.write("One/x.stl", &cuboid_stl(4.0, 4.0, 4.0));
    f.write("Two/y.stl", &cuboid_stl(4.0, 4.0, 4.0));
    f.write("Three/z.stl", &cuboid_stl(4.0, 9.0, 4.0));
    f.scan().await;
    let one = f
        .thumb(ThumbTarget::Model(f.model("One").await))
        .await
        .unwrap();
    let two = f
        .thumb(ThumbTarget::Model(f.model("Two").await))
        .await
        .unwrap();
    let three = f
        .thumb(ThumbTarget::Model(f.model("Three").await))
        .await
        .unwrap();
    assert_eq!(one, two, "same content, same thumbnail");
    assert_ne!(one, three);
}

#[tokio::test]
async fn failed_part_is_not_retried() {
    let mut f = Fx::new().await;
    f.write("Broken/b.stl", b"solid nope\n vertex 1 2\n");
    f.scan().await;
    let id = f.model("Broken").await;
    assert_eq!(
        f.thumb(ThumbTarget::Model(id)).await,
        Err(ThumbFailure::Invalid)
    );
    let markers: Vec<_> = walk(f.engine.thumbnails().cache_dir())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "fail"))
        .collect();
    assert_eq!(markers.len(), 1);
    assert_eq!(
        f.thumb(ThumbTarget::Model(id)).await,
        Err(ThumbFailure::Invalid)
    );
}

#[tokio::test]
async fn deleted_cache_rerenders() {
    let mut f = Fx::new().await;
    f.write("Box/box.stl", &cuboid_stl(3.0, 3.0, 3.0));
    f.scan().await;
    let id = f.model("Box").await;
    let first = f.thumb(ThumbTarget::Model(id)).await.unwrap();
    fs::remove_dir_all(f.engine.thumbnails().cache_dir()).unwrap();
    let again = f.thumb(ThumbTarget::Model(id)).await.unwrap();
    assert_eq!(first, again);
    assert!(again.is_file());
}

#[tokio::test]
async fn missing_file_is_unreadable_and_not_remembered() {
    let mut f = Fx::new().await;
    f.write("Gone/g.stl", &cuboid_stl(3.0, 3.0, 3.0));
    f.scan().await;
    let id = f.model("Gone").await;
    fs::remove_file(f.root().join("Gone/g.stl")).unwrap();
    assert_eq!(
        f.thumb(ThumbTarget::Model(id)).await,
        Err(ThumbFailure::Unreadable)
    );
    assert!(walk(f.engine.thumbnails().cache_dir()).is_empty());
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[tokio::test]
async fn preview_loads_mesh_with_measurements() {
    let fx = Fx::new().await;
    fx.write("box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    let id = fx.model("box").await;
    let part = fx.engine.model(id).await.unwrap().unwrap().parts[0].id;
    let p = fx
        .engine
        .thumbnails()
        .load_preview(part, printdex_core::Detail::Preview)
        .await
        .unwrap();
    assert_eq!(p.triangles, 12);
    assert_eq!(p.mesh.triangles(), 12);
    assert!(!p.decimated);
    assert_eq!(p.dims, [10.0, 20.0, 5.0]);
    // Unknown part.
    let gone = printdex_core::PartId(printdex_core::ids::Uuid::nil());
    assert_eq!(
        fx.engine
            .thumbnails()
            .load_preview(gone, printdex_core::Detail::Full)
            .await
            .unwrap_err(),
        ThumbFailure::NoSource
    );
}

#[tokio::test]
async fn cache_usage_limit_and_clear() {
    let mut fx = Fx::new().await;
    fx.write("a/a.stl", &cuboid_stl(10.0, 10.0, 10.0));
    fx.write("b/b.stl", &cuboid_stl(20.0, 5.0, 5.0));
    fx.scan().await;
    let (a, b) = (fx.model("a").await, fx.model("b").await);
    fx.thumb(ThumbTarget::Model(a)).await.unwrap();
    let pb = fx.thumb(ThumbTarget::Model(b)).await.unwrap();
    let thumbs = fx.engine.thumbnails().clone();
    let used = thumbs.cache_usage().await;
    assert!(used > 0);
    // A limit below one file trims the older ones first.
    let older = walk(&fx.dir.path().join("cache"))
        .into_iter()
        .find(|p| p != &pb)
        .unwrap();
    let past = std::time::SystemTime::now() - Duration::from_secs(86_400);
    fs::File::options()
        .append(true)
        .open(&older)
        .unwrap()
        .set_modified(past)
        .unwrap();
    // Just over the limit: trimming to 90% takes the older file only
    // (two similar thumbnails).
    thumbs.set_cache_limit(used - 1).await;
    assert!(!older.exists(), "least recently used goes first");
    assert!(pb.exists());
    assert_eq!(thumbs.cache_limit(), used - 1);
    // Clearing empties it; thumbnails come back on request.
    thumbs.clear_cache().await.unwrap();
    assert_eq!(thumbs.cache_usage().await, 0);
    thumbs
        .set_cache_limit(printdex_core::DEFAULT_CACHE_LIMIT)
        .await;
    assert!(fx.thumb(ThumbTarget::Model(b)).await.unwrap().exists());
}

#[tokio::test]
async fn fresh_renders_ask_for_print_in() {
    let mut fx = Fx::new().await;
    fx.write("box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    let target = ThumbTarget::Model(fx.model("box").await);
    let mut first_and_again = Vec::new();
    for _ in 0..2 {
        fx.engine.thumbnails().request_visible([target]);
        let print_in = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                if let EngineEvent::ThumbnailReady {
                    target: t,
                    print_in,
                    ..
                } = fx.events.recv().await.unwrap()
                    && t == target
                {
                    return print_in;
                }
            }
        })
        .await
        .unwrap();
        first_and_again.push(print_in);
    }
    let top = first_and_again[0].expect("just rendered");
    assert!(top > 0.0 && top < 0.5, "{top}");
    assert_eq!(first_and_again[1], None, "from the cache");
}

/// A 3MF of two 10 mm tetrahedra, the second placed 500 mm along X (as a
/// multi-plate project stacks its plates).
fn two_plate_3mf() -> Vec<u8> {
    let tetra = r#"<object id="1" type="model"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/><vertex x="0" y="0" z="10"/>
</vertices><triangles>
<triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="0" v2="3" v3="2"/>
</triangles></mesh></object>"#;
    let model = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
<resources>{tetra}</resources><build><item objectid="1"/><item objectid="1" transform="1 0 0 0 1 0 0 0 1 500 0 0"/></build></model>"#
    );
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>"#;
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file("_rels/.rels", opts).unwrap();
    w.write_all(rels.as_bytes()).unwrap();
    w.start_file("3D/3dmodel.model", opts).unwrap();
    w.write_all(model.as_bytes()).unwrap();
    w.finish().unwrap().into_inner()
}

/// How long a test waits for background measuring before failing.
const MEASURE_WAIT: Duration = Duration::from_secs(30);

impl Fx {
    /// Waits for the measuring lane to report nothing left.
    async fn measured_all(&mut self) {
        let wait = async {
            loop {
                match self.events.recv().await {
                    Ok(EngineEvent::Measured { left: 0, .. }) => return,
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if self.engine.measure_left().await.unwrap() == 0 {
                            return;
                        }
                    }
                    Err(e) => panic!("event channel: {e}"),
                }
            }
        };
        tokio::time::timeout(MEASURE_WAIT, wait)
            .await
            .expect("measuring finished");
    }

    /// Drops the events received so far.
    fn forget_events(&mut self) {
        while self.events.try_recv().is_ok() {}
    }

    /// Whether a `Measured` event arrives within `wait`.
    async fn any_measured(&mut self, wait: Duration) -> bool {
        tokio::time::timeout(wait, async {
            loop {
                if let Ok(EngineEvent::Measured { .. }) = self.events.recv().await {
                    return;
                }
            }
        })
        .await
        .is_ok()
    }

    /// The fit size of the first part of model `name`.
    async fn fit(&self, name: &str) -> Option<[f32; 3]> {
        let id = self.model(name).await;
        self.engine.model(id).await.unwrap().unwrap().parts[0].fit
    }

    /// The database, opened next to the engine's.
    async fn db(&self) -> printdex_core::db::Db {
        printdex_core::db::Db::open(&self.dir.path().join("data/printdex.db"))
            .await
            .unwrap()
    }

    /// Runs a query returning one integer.
    async fn count(&self, sql: &'static str) -> i64 {
        let db = self.dir.path().join("data/printdex.db");
        let pool =
            sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(db))
                .await
                .unwrap();
        let n = sqlx::query_scalar(sql).fetch_one(&pool).await.unwrap();
        pool.close().await;
        n
    }
}

#[tokio::test]
async fn library_fully_measured_with_nothing_on_screen() {
    let mut fx = Fx::measuring().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.write("Long/long.stl", &cuboid_stl(300.0, 4.0, 4.0));
    fx.write("Plates/plates.3mf", &two_plate_3mf());
    fx.scan().await;
    fx.measured_all().await;
    assert_eq!(
        fx.count("SELECT count(*) FROM parts WHERE fit_a IS NULL")
            .await,
        0
    );
    assert_eq!(fx.fit("Box").await, Some([20.0, 10.0, 5.0]));
    assert_eq!(fx.fit("Long").await, Some([300.0, 4.0, 4.0]));
    // Each plate's object on its own, not the 510 mm span.
    assert_eq!(fx.fit("plates").await, Some([10.0, 10.0, 10.0]));
    assert_eq!(fx.engine.measure_left().await.unwrap(), 0);
    assert!(
        walk(fx.engine.thumbnails().cache_dir()).is_empty(),
        "measuring renders no thumbnails"
    );
}

#[tokio::test]
async fn changed_file_is_measured_again() {
    let mut fx = Fx::measuring().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    fx.measured_all().await;
    assert_eq!(fx.fit("Box").await, Some([20.0, 10.0, 5.0]));

    // Same byte count; a later modified time so the scan sees it.
    fx.write("Box/box.stl", &cuboid_stl(30.0, 20.0, 5.0));
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(fx.root().join("Box/box.stl"))
        .unwrap()
        .set_modified(later)
        .unwrap();
    fx.forget_events();
    fx.scan().await;
    fx.measured_all().await;
    assert_eq!(fx.fit("Box").await, Some([30.0, 20.0, 5.0]));
}

#[tokio::test]
async fn broken_file_not_retried() {
    let mut fx = Fx::measuring().await;
    fx.write("Broken/b.stl", b"solid nope\n vertex 1 2\n");
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    fx.measured_all().await;
    assert_eq!(
        fx.count(
            "SELECT count(*) FROM parts WHERE rel_path = 'Broken/b.stl'
               AND measure_failed_fp = fp_hash AND fit_a IS NULL"
        )
        .await,
        1
    );
    assert!(fx.db().await.unmeasured_parts(10).await.unwrap().is_empty());
    // Waking the lane finds nothing to do.
    fx.forget_events();
    fx.engine.set_background_measuring(true);
    assert!(!fx.any_measured(Duration::from_secs(1)).await);
}

/// A file that fails to read while it is still the file the scan saw, in
/// a library that is online (a permission error, or a 3MF whose archive
/// can't be read), is marked failed for this version of it: not read
/// again every pass, and not counted as left.
#[tokio::test(flavor = "multi_thread")]
async fn unreadable_file_that_did_not_change_is_marked_failed() {
    use printdex_core::fsx::faults::{self, Action, Op};
    let mut fx = Fx::new().await;
    fx.write("Locked/locked.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    let locked = fx.root().join("Locked/locked.stl");
    let guard = faults::arm(
        &locked,
        Op::Read,
        0,
        Action::Fail(std::io::ErrorKind::PermissionDenied),
    );
    fx.engine.set_background_measuring(true);
    fx.measured_all().await;
    assert_eq!(guard.fired(), 1, "the read was refused");
    assert_eq!(
        fx.count(
            "SELECT count(*) FROM parts WHERE rel_path = 'Locked/locked.stl'
               AND measure_failed_fp = fp_hash AND fit_a IS NULL"
        )
        .await,
        1
    );
    assert_eq!(fx.engine.measure_left().await.unwrap(), 0);
    assert!(fx.db().await.unmeasured_parts(10).await.unwrap().is_empty());
    // Waking the lane reads nothing again.
    fx.forget_events();
    fx.engine.set_background_measuring(true);
    assert!(!fx.any_measured(Duration::from_secs(3)).await);
}

#[tokio::test]
async fn offline_library_parts_are_not_marked_failed() {
    let mut fx = Fx::new().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    // The share drops.
    let away = fx.dir.path().join("away");
    fs::rename(fx.root(), &away).unwrap();
    fx.engine.set_background_measuring(true);
    assert!(!fx.any_measured(Duration::from_secs(2)).await);
    assert_eq!(
        fx.count("SELECT count(*) FROM parts WHERE measure_failed_fp IS NOT NULL")
            .await,
        0
    );
    assert_eq!(fx.db().await.unmeasured_parts(10).await.unwrap().len(), 1);
    assert_eq!(
        fx.engine.measure_left().await.unwrap(),
        0,
        "offline parts wait"
    );

    // Back online: the rescan wakes the lane.
    fs::rename(&away, fx.root()).unwrap();
    fx.scan().await;
    fx.measured_all().await;
    assert_eq!(fx.fit("Box").await, Some([20.0, 10.0, 5.0]));
}

/// Longer than measuring waits after the user's last request (1.5 s) plus
/// a job and a `Measured` report (every 2 s): a window this long sees
/// measuring happen unless something holds it.
const HELD_WINDOW: Duration = Duration::from_secs(4);

#[tokio::test]
async fn measuring_pauses_during_scan() {
    let mut fx = Fx::measuring().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.write("Cube/cube.stl", &cuboid_stl(5.0, 5.0, 5.0));
    let pause = fx.engine.thumbnails().pause_measuring();
    fx.scan().await;
    assert!(!fx.any_measured(HELD_WINDOW).await);
    assert_eq!(
        fx.count("SELECT count(*) FROM parts WHERE fit_a IS NOT NULL")
            .await,
        0
    );
    // Guards nest: measuring resumes once the last one drops.
    let second = fx.engine.thumbnails().pause_measuring();
    drop(pause);
    assert!(!fx.any_measured(HELD_WINDOW).await);
    assert_eq!(
        fx.count("SELECT count(*) FROM parts WHERE fit_a IS NOT NULL")
            .await,
        0
    );
    drop(second);
    fx.measured_all().await;
    assert_eq!(fx.fit("Cube").await, Some([5.0, 5.0, 5.0]));
}

/// A scan holds measuring for as long as it runs: parts waiting from an
/// earlier scan are not measured while a scan reads the library.
#[tokio::test(flavor = "multi_thread")]
async fn scan_holds_measuring_while_it_runs() {
    use printdex_core::fsx::faults::{self, Action, Op};
    let mut fx = Fx::new().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.write("Cube/cube.stl", &cuboid_stl(5.0, 5.0, 5.0));
    fx.scan().await;
    // The next scan's first read hangs, longer than the window below.
    let stall = HELD_WINDOW + Duration::from_secs(2);
    let guard = faults::arm(&fx.root(), Op::Read, 0, Action::Stall(stall));
    let lib = fx
        .engine
        .library_by_path(&fx.root())
        .await
        .unwrap()
        .unwrap();
    let engine = fx.engine.clone();
    let scan = tokio::spawn(async move { engine.rescan(lib.id, CancellationToken::new()).await });
    while guard.fired() == 0 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    fx.forget_events();
    fx.engine.set_background_measuring(true);
    assert!(!fx.any_measured(HELD_WINDOW).await);
    assert_eq!(
        fx.count("SELECT count(*) FROM parts WHERE fit_a IS NOT NULL")
            .await,
        0,
        "nothing measured while the scan runs"
    );
    scan.await.unwrap().unwrap();
    drop(guard);
    fx.measured_all().await;
    assert_eq!(fx.fit("Cube").await, Some([5.0, 5.0, 5.0]));
}

#[tokio::test]
async fn measuring_off_does_nothing() {
    let mut fx = Fx::new().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    assert!(!fx.any_measured(HELD_WINDOW).await);
    assert_eq!(fx.fit("Box").await, None);
    assert_eq!(fx.engine.measure_left().await.unwrap(), 1);
    fx.engine.set_background_measuring(true);
    fx.measured_all().await;
    assert_eq!(fx.fit("Box").await, Some([20.0, 10.0, 5.0]));
}

/// A measuring job that panics is marked failed for this version of the
/// file, not retried in a loop.
#[tokio::test(flavor = "multi_thread")]
async fn crashed_measure_is_marked_failed() {
    use printdex_core::TaskName;
    use printdex_core::fsx::faults;
    let fx = Fx::new().await;
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.scan().await;
    let guard = faults::arm_panic_at(TaskName::Thumbnails, "measure", 1);
    fx.engine.set_background_measuring(true);
    let marked = tokio::time::timeout(MEASURE_WAIT, async {
        while fx
            .count("SELECT count(*) FROM parts WHERE measure_failed_fp = fp_hash")
            .await
            == 0
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(marked.is_ok(), "the crashed part is marked failed");
    assert_eq!(guard.fired(), 1);
    assert_eq!(fx.fit("Box").await, None);
    assert_eq!(fx.engine.measure_left().await.unwrap(), 0);
}

/// Panics while measuring are caught in the worker: three of them (as many
/// as would make the supervisor give up) leave the thumbnail workers
/// running and drawing what is on screen.
#[tokio::test(flavor = "multi_thread")]
async fn measure_panics_leave_thumbnails_working() {
    use printdex_core::TaskName;
    use printdex_core::fsx::faults;
    let mut fx = Fx::new().await;
    let mut tasks = fx.engine.subscribe();
    fx.write("Box/box.stl", &cuboid_stl(10.0, 20.0, 5.0));
    fx.write("Cube/cube.stl", &cuboid_stl(5.0, 5.0, 5.0));
    fx.write("Long/long.stl", &cuboid_stl(300.0, 4.0, 4.0));
    fx.scan().await;
    let guard = faults::arm_panic_at(TaskName::Thumbnails, "measure", 3);
    fx.engine.set_background_measuring(true);
    let marked = tokio::time::timeout(MEASURE_WAIT, async {
        while fx
            .count("SELECT count(*) FROM parts WHERE measure_failed_fp = fp_hash")
            .await
            < 3
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(marked.is_ok(), "every crashed part is marked failed");
    assert_eq!(guard.fired(), 3);

    let cube = fx.model("Cube").await;
    let path = fx.thumb(ThumbTarget::Model(cube)).await.unwrap();
    assert!(path.exists());
    while let Ok(event) = tasks.try_recv() {
        assert!(
            !matches!(event, EngineEvent::TaskStopped(_)),
            "a background task stopped: {event:?}"
        );
    }
}
