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
