//! A full disk: each background writer reports it once and keeps its work,
//! foreground actions fail with `DiskFull`, and nothing is left half
//! written.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use printdex_core::fsx::faults::{self, Action, FaultGuard, Op};
use printdex_core::sidecar::SidecarFile;
use printdex_core::{
    AttemptResult, CoreError, Engine, EngineEvent, Library, ModelId, NewAttempt, ThumbSource,
    ThumbTarget,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

struct Fx {
    dir: tempfile::TempDir,
    engine: Engine,
    lib: Library,
    events: broadcast::Receiver<EngineEvent>,
}

fn write(root: &Path, rel: &str, bytes: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, bytes).unwrap();
}

impl Fx {
    async fn new(files: &[(&str, &[u8])]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(&root).unwrap();
        for (rel, bytes) in files {
            write(&root, rel, bytes);
        }
        let data = dir.path().join("data");
        let engine = Engine::open_with_cache(&data, &dir.path().join("cache"))
            .await
            .unwrap();
        let events = engine.subscribe();
        let lib = engine.add_library(&root, None).await.unwrap();
        engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
        Fx {
            dir,
            engine,
            lib,
            events,
        }
    }

    fn root(&self) -> &Path {
        &self.lib.path
    }

    async fn find(&self, name: &str) -> ModelId {
        self.engine
            .search("", 100)
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.name == name)
            .unwrap_or_else(|| panic!("no model {name}"))
            .id
    }

    /// The `DiskFull` events received so far.
    fn disk_full_events(&mut self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(EngineEvent::DiskFull { path }) => out.push(path),
                Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                Err(_) => return out,
            }
        }
    }
}

/// Every file (not folder) under `dir`, relative to it, with `/` separators, sorted.
fn files_under(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if e.file_type().unwrap().is_dir() {
                stack.push(p);
            } else {
                // `/`-separated on every OS, so callers can compare names.
                let rel = p.strip_prefix(dir).unwrap().to_string_lossy();
                out.push(rel.replace('\\', "/"));
            }
        }
    }
    out.sort();
    out
}

fn is_temp(name: &str) -> bool {
    name.contains(".tmp-")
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

#[tokio::test]
async fn sidecar_disk_full_keeps_queue_and_reports_once() {
    let mut f = Fx::new(&[("Bin/bin.stl", b"solid")]).await;
    let id = f.find("Bin").await;
    // Every sidecar write fails until the guards drop.
    let full: Vec<FaultGuard> = (0..8)
        .map(|k| faults::arm(f.root(), Op::Write, k, Action::Fail(ErrorKind::StorageFull)))
        .collect();
    f.engine.add_tag(id, "keeper").await.unwrap();
    // Each flush tries the queued write again.
    for _ in 0..3 {
        f.engine.flush_sidecars().await;
    }
    let fired: usize = full.iter().map(FaultGuard::fired).sum();
    assert!(fired >= 3, "the write was retried, not dropped ({fired})");
    assert_eq!(
        f.disk_full_events(),
        [f.root().to_path_buf()],
        "exactly one DiskFull"
    );
    assert!(!f.root().join("Bin/.printdex.toml").exists());
    drop(full);
    f.engine.flush_sidecars().await;
    let side =
        SidecarFile::parse(&fs::read_to_string(f.root().join("Bin/.printdex.toml")).unwrap())
            .unwrap();
    assert_eq!(side.tags, ["keeper"]);
    let temps: Vec<String> = files_under(f.root())
        .into_iter()
        .filter(|n| is_temp(n))
        .collect();
    assert!(temps.is_empty(), "{temps:?}");
    assert!(f.disk_full_events().is_empty());
}

/// A write a full disk deferred is still owed after the engine closes:
/// the next open writes it.
#[tokio::test]
async fn sidecar_owed_across_restart_is_written() {
    let f = Fx::new(&[("Bin/bin.stl", b"solid")]).await;
    let id = f.find("Bin").await;
    let full: Vec<FaultGuard> = (0..8)
        .map(|k| faults::arm(f.root(), Op::Write, k, Action::Fail(ErrorKind::StorageFull)))
        .collect();
    f.engine.add_tag(id, "keeper").await.unwrap();
    f.engine.flush_sidecars().await;
    f.engine.close().await;
    assert!(full.iter().map(FaultGuard::fired).sum::<usize>() >= 1);
    let Fx {
        dir, engine, lib, ..
    } = f;
    drop(engine);
    drop(full);
    let side = lib.path.join("Bin/.printdex.toml");
    assert!(!side.exists());
    let engine = Engine::open_with_cache(&dir.path().join("data"), &dir.path().join("cache"))
        .await
        .unwrap();
    engine.flush_sidecars().await;
    let file = SidecarFile::parse(&fs::read_to_string(&side).unwrap()).unwrap();
    assert_eq!(file.tags, ["keeper"]);
    // Written: no longer owed, so a third open has nothing to do.
    engine.close().await;
    drop(engine);
    fs::remove_file(&side).unwrap();
    let engine = Engine::open_with_cache(&dir.path().join("data"), &dir.path().join("cache"))
        .await
        .unwrap();
    engine.flush_sidecars().await;
    assert!(!side.exists(), "the owed flag was cleared");
}

/// Without a flush, the writer tries again on its own once the backoff has
/// passed. The clock is paused only to jump over the wait: SQLite runs on
/// its own threads, and paused time would also fire the pool's timeouts.
#[tokio::test]
async fn sidecar_disk_full_retries_after_backoff() {
    let mut f = Fx::new(&[("Bin/bin.stl", b"solid")]).await;
    let id = f.find("Bin").await;
    let full: Vec<FaultGuard> = (0..2)
        .map(|k| faults::arm(f.root(), Op::Write, k, Action::Fail(ErrorKind::StorageFull)))
        .collect();
    f.engine.add_tag(id, "keeper").await.unwrap();
    // Two failed tries: the next waits the second backoff step, 5 s.
    f.engine.flush_sidecars().await;
    f.engine.flush_sidecars().await;
    assert_eq!(full.iter().map(FaultGuard::fired).sum::<usize>(), 2);
    let side = f.root().join("Bin/.printdex.toml");
    assert!(!side.exists());
    let real = std::time::Instant::now();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5) + Duration::from_millis(10)).await;
    tokio::time::resume();
    while !side.exists() {
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(
            real.elapsed() < Duration::from_secs(5),
            "the write waited for real time, not for the backoff"
        );
    }
    let file = SidecarFile::parse(&fs::read_to_string(&side).unwrap()).unwrap();
    assert_eq!(file.tags, ["keeper"]);
    assert_eq!(f.disk_full_events().len(), 1);
}

#[tokio::test]
async fn thumb_cache_full_pauses_cache_not_rendering() {
    let names = ["a", "b", "c", "d", "e"];
    let stl = cuboid_stl(10.0, 20.0, 5.0);
    let files: Vec<(String, &[u8])> = names
        .iter()
        .map(|n| (format!("{n}/{n}.stl"), stl.as_slice()))
        .collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(p, b)| (p.as_str(), *b)).collect();
    let mut f = Fx::new(&files).await;
    let mut targets = Vec::new();
    for n in names {
        targets.push(ThumbTarget::Model(f.find(n).await));
    }
    let cache = f.dir.path().join("cache");
    // The disk is full for the first writes; the workers may each have
    // one write under way when the first fails (at most 4 workers), and any
    // write after that would be counted by the other guards.
    let full: Vec<FaultGuard> = (0..4)
        .map(|k| faults::arm(&cache, Op::Write, k, Action::Fail(ErrorKind::StorageFull)))
        .collect();
    let later: Vec<FaultGuard> = (4..16)
        .map(|k| faults::arm(&cache, Op::Write, k, Action::Before(Box::new(|_| {}))))
        .collect();
    f.engine.thumbnails().request_visible(targets.clone());
    let mut ready = Vec::new();
    let mut disk_full = Vec::new();
    tokio::time::timeout(Duration::from_secs(60), async {
        while ready.len() < targets.len() {
            match f.events.recv().await.unwrap() {
                EngineEvent::ThumbnailReady { target, source, .. } => ready.push((target, source)),
                EngineEvent::ThumbnailFailed { target, reason } => {
                    panic!("{target:?} failed: {reason:?}")
                }
                EngineEvent::DiskFull { path } => disk_full.push(path),
                _ => {}
            }
        }
    })
    .await
    .expect("five thumbnails");
    disk_full.extend(f.disk_full_events());
    assert_eq!(ready.len(), 5);
    for (target, source) in &ready {
        assert!(targets.contains(target));
        assert!(
            matches!(source, ThumbSource::Memory(png) if png.starts_with(b"\x89PNG")),
            "{source:?}"
        );
    }
    assert_eq!(disk_full.len(), 1, "{disk_full:?}");
    let attempts: usize = full.iter().chain(&later).map(FaultGuard::fired).sum();
    assert!(
        (1..=4).contains(&attempts),
        "at most one write per worker, then the cache pauses ({attempts})"
    );
    let left = files_under(&cache);
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn photo_import_disk_full_leaves_no_file() {
    let f = Fx::new(&[("Bin/bin.stl", b"solid")]).await;
    let id = f.find("Bin").await;
    let a = f
        .engine
        .log_attempt(
            id,
            &NewAttempt {
                printed_at: 1_763_000_000_000,
                result: AttemptResult::Success,
                settings: Default::default(),
                duration_min: None,
                notes: String::new(),
                parts: vec![],
                spools: vec![],
                queue_count: false,
                sliced_from: None,
            },
        )
        .await
        .unwrap();
    let src = f.dir.path().join("photo.png");
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(4, 4)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    fs::write(&src, png.into_inner()).unwrap();
    let photos = f.dir.path().join("data/photos");
    let before = files_under(&photos);
    let g = faults::arm(&photos, Op::Copy, 0, Action::Fail(ErrorKind::StorageFull));
    let r = f.engine.add_photo(a, &src).await;
    assert_eq!(g.fired(), 1);
    assert!(matches!(r, Err(CoreError::DiskFull(_))), "{r:?}");
    assert_eq!(files_under(&photos), before);
    let data = f.engine.model_data(id).await.unwrap().unwrap();
    assert!(data.attempts[0].photos.is_empty());
}

#[tokio::test]
async fn copy_disk_full_leaves_no_partial_target() {
    let f = Fx::new(&[("Hook/a.stl", b"a"), ("Hook/b.stl", b"b")]).await;
    let id = f.find("Hook").await;
    let root2 = f.dir.path().join("lib2");
    write(&root2, "Bins/bin.stl", b"bin");
    let other = f.engine.add_library(&root2, None).await.unwrap();
    f.engine
        .rescan(other.id, CancellationToken::new())
        .await
        .unwrap();
    // The other library is on another drive: renames into it cross
    // devices, so the move copies.
    let _cross: Vec<FaultGuard> = (0..16)
        .map(|k| {
            faults::arm(
                &other.path,
                Op::Rename,
                k,
                Action::Fail(ErrorKind::CrossesDevices),
            )
        })
        .collect();
    let full = faults::arm(
        &other.path,
        Op::Copy,
        1,
        Action::Fail(ErrorKind::StorageFull),
    );
    let r = f.engine.move_models(&[id], other.id, "").await;
    assert_eq!(full.fired(), 1);
    assert!(matches!(r, Err(CoreError::DiskFull(_))), "{r:?}");
    for (rel, body) in [("Hook/a.stl", "a"), ("Hook/b.stl", "b")] {
        assert_eq!(fs::read_to_string(f.root().join(rel)).unwrap(), body);
    }
    assert!(!other.path.join("Hook").exists());
    let temps: Vec<String> = files_under(&other.path)
        .into_iter()
        .filter(|n| n != "Bins/bin.stl")
        .collect();
    assert!(temps.is_empty(), "{temps:?}");
    let d = f.engine.model(id).await.unwrap().unwrap();
    assert_eq!((d.library_id, d.rel_path.as_str()), (f.lib.id, "Hook"));
}
