//! Odd and changing model files: empty, mislabelled, growing under a copy.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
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

    async fn thumb(&mut self, id: ModelId) -> Result<PathBuf, ThumbFailure> {
        let target = ThumbTarget::Model(id);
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

fn fail_markers(dir: &std::path::Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.extension().is_some_and(|x| x == "fail") {
                n += 1;
            }
        }
    }
    n
}

const ASCII_STL: &[u8] = b"solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid t\n";

#[tokio::test]
async fn zero_byte_stl_is_invalid_not_a_crash() {
    let mut f = Fx::new().await;
    f.write("Empty/e.stl", b"");
    f.scan().await;
    let id = f.model("Empty").await;
    assert_eq!(f.thumb(id).await, Err(ThumbFailure::Invalid));
}

#[tokio::test]
async fn wrong_extension_is_invalid() {
    let mut f = Fx::new().await;
    f.write("Text/t.3mf", ASCII_STL);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend([0u8; 64]);
    f.write("Image/i.stl", &png);
    f.scan().await;
    for name in ["Text", "Image"] {
        let id = f.model(name).await;
        assert_eq!(f.thumb(id).await, Err(ThumbFailure::Invalid), "{name}");
    }
}

#[tokio::test]
async fn file_growing_during_render_is_not_remembered() {
    let mut f = Fx::new().await;
    // A truncated copy in progress: the DB sees these bytes.
    f.write("Grow/g.stl", b"solid g\nfacet normal 0 0 1\nouter loop\n");
    f.scan().await;
    let id = f.model("Grow").await;
    let path = f.root().join("Grow/g.stl");
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(b"vertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid g\n")
        .unwrap();
    drop(file);
    assert_eq!(f.thumb(id).await, Err(ThumbFailure::Unreadable));
    assert_eq!(fail_markers(f.engine.thumbnails().cache_dir()), 0);
    f.scan().await;
    assert!(f.thumb(id).await.is_ok());
}

#[tokio::test]
async fn threemf_changing_before_extraction_is_not_remembered() {
    let mut f = Fx::new().await;
    // A 3MF still being copied: not yet a zip when scanned.
    f.write("Copy/c.3mf", b"PK\x03\x04 partial");
    f.scan().await;
    let id = f.model("Copy").await;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(f.root().join("Copy/c.3mf"))
        .unwrap();
    file.write_all(b" more bytes arrived").unwrap();
    drop(file);
    assert_eq!(f.thumb(id).await, Err(ThumbFailure::Unreadable));
    assert_eq!(fail_markers(f.engine.thumbnails().cache_dir()), 0);
}
