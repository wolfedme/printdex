//! Photos are bounded at import (pixel count) and at display (a cached,
//! scaled copy).

use std::fs;
use std::path::Path;

use printdex_core::photos::DISPLAY_EDGE;
use printdex_core::{AttemptResult, CoreError, Engine, NewAttempt, PrintSettings};
use tokio_util::sync::CancellationToken;

async fn fx() -> (tempfile::TempDir, Engine, printdex_core::AttemptId) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib/Bin");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.stl"), b"x").unwrap();
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = engine
        .add_library(&dir.path().join("lib"), None)
        .await
        .unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let m = engine.search("bin", 1).await.unwrap()[0].id;
    let a = engine
        .log_attempt(
            m,
            &NewAttempt {
                printed_at: 1_763_000_000_000,
                result: AttemptResult::Success,
                settings: PrintSettings::default(),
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
    (dir, engine, a)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// A PNG whose header declares `w`×`h` RGB pixels, with almost no data.
fn bomb_png(w: u32, h: u32) -> Vec<u8> {
    bomb_png_as(w, h, 8, 2)
}

/// [`bomb_png`] with a PNG bit depth and color type (2 RGB, 6 RGBA).
fn bomb_png_as(w: u32, h: u32, depth: u8, color: u8) -> Vec<u8> {
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[depth, color, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(
        &mut out,
        b"IDAT",
        &[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01],
    );
    chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png(path: &Path, w: u32, h: u32) {
    image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, 90])
    })
    .save_with_format(path, image::ImageFormat::Png)
    .unwrap();
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(files_under(&p));
        } else {
            out.push(p);
        }
    }
    out
}

#[tokio::test]
async fn add_photo_refuses_pixel_bomb() {
    let (d, engine, a) = fx().await;
    let src = d.path().join("bomb.png");
    fs::write(&src, bomb_png(30_000, 30_000)).unwrap();
    match engine.add_photo(a, &src).await {
        Err(CoreError::PhotoTooLarge { width, height }) => {
            assert_eq!((width, height), (30_000, 30_000));
        }
        other => panic!("expected PhotoTooLarge, got {other:?}"),
    }
    assert!(files_under(&d.path().join("data/photos")).is_empty());
    // The same answer from the header check a form runs on pick (#208).
    assert!(matches!(
        printdex_core::photos::check_photo(&src),
        Err(CoreError::PhotoTooLarge { .. })
    ));
    let small = d.path().join("small.png");
    write_png(&small, 8, 8);
    printdex_core::photos::check_photo(&small).unwrap();
}

#[tokio::test]
async fn add_photo_refuses_what_the_display_copy_cannot_decode() {
    let (d, engine, a) = fx().await;
    // 72 MP is within the pixel limit, but at 16-bit RGBA (8 bytes a
    // pixel, 576 MB) over what a display-copy decode may allocate: the
    // tile would stay empty for good, so it is refused at import.
    let src = d.path().join("deep.png");
    fs::write(&src, bomb_png_as(9000, 8000, 16, 6)).unwrap();
    match engine.add_photo(a, &src).await {
        Err(CoreError::PhotoTooLarge { width, height }) => {
            assert_eq!((width, height), (9000, 8000));
        }
        other => panic!("expected PhotoTooLarge, got {other:?}"),
    }
    assert!(files_under(&d.path().join("data/photos")).is_empty());
    // The same picture at 8-bit RGB (216 MB) is stored.
    let src = d.path().join("plain.png");
    fs::write(&src, bomb_png_as(9000, 8000, 8, 2)).unwrap();
    engine.add_photo(a, &src).await.unwrap();
}

#[tokio::test]
async fn photo_display_is_bounded() {
    let (d, engine, a) = fx().await;
    let src = d.path().join("big.png");
    write_png(&src, 4000, 3000);
    let photo = engine.add_photo(a, &src).await.unwrap();
    let shown = engine.photo_display(&photo.path).await.unwrap();
    assert_ne!(shown, photo.path);
    assert!(shown.starts_with(d.path().join("data/photos/display")));
    let (w, h) = image::image_dimensions(&shown).unwrap();
    assert_eq!(w.max(h), DISPLAY_EDGE);
    assert_eq!((w, h), (2048, 1536));
    // Cached: a second call returns the same file.
    assert_eq!(engine.photo_display(&photo.path).await.unwrap(), shown);
    // Removing the photo removes its display copy.
    engine.remove_photo(photo.id).await.unwrap();
    assert!(!shown.exists());
}

/// A display copy made for a pick never saved (the form was closed) is
/// swept once no photo row claims it; a saved photo's copy stays (#208).
#[tokio::test]
async fn sweep_removes_copies_of_unsaved_picks_only() {
    let (d, engine, a) = fx().await;
    let saved_src = d.path().join("saved.png");
    write_png(&saved_src, 3000, 2000);
    let photo = engine.add_photo(a, &saved_src).await.unwrap();
    let saved = engine.photo_display(&photo.path).await.unwrap();
    // The form shows a picked file before saving it.
    let picked = d.path().join("picked.png");
    write_png(&picked, 3000, 2000);
    let orphan = engine.photo_display(&picked).await.unwrap();
    assert_ne!(orphan, picked);
    // Within the grace an open form's copy stays.
    let day = std::time::Duration::from_secs(24 * 3600);
    assert_eq!(engine.sweep_display_copies_now(day).await.unwrap(), 0);
    assert_eq!(
        engine
            .sweep_display_copies_now(std::time::Duration::ZERO)
            .await
            .unwrap(),
        1
    );
    assert!(!orphan.exists());
    assert!(saved.exists());
}

#[tokio::test]
async fn photo_display_of_small_photo_is_original() {
    let (d, engine, a) = fx().await;
    let src = d.path().join("small.png");
    write_png(&src, 800, 600);
    let photo = engine.add_photo(a, &src).await.unwrap();
    assert_eq!(engine.photo_display(&photo.path).await.unwrap(), photo.path);
    assert!(files_under(&d.path().join("data/photos/display")).is_empty());
}

#[tokio::test]
async fn photo_display_waits_for_the_decode_gate() {
    let (d, engine, a) = fx().await;
    let src = d.path().join("wide.png");
    write_png(&src, 2100, 100);
    let photo = engine.add_photo(a, &src).await.unwrap();
    let gate = engine.hold_photo_decodes().await.unwrap();
    let e2 = engine.clone();
    let path = photo.path.clone();
    let mut call = tokio::spawn(async move { e2.photo_display(&path).await });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(500), &mut call)
            .await
            .is_err(),
        "the decode ran while the gate was held"
    );
    assert!(files_under(&d.path().join("data/photos/display")).is_empty());
    drop(gate);
    let shown = tokio::time::timeout(std::time::Duration::from_secs(30), call)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (w, h) = image::image_dimensions(&shown).unwrap();
    assert_eq!(w, 2048);
    assert!((97..=98).contains(&h), "{h}");
    // A cached copy is returned without the gate.
    let _gate = engine.hold_photo_decodes().await.unwrap();
    let again = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        engine.photo_display(&photo.path),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(again, shown);
}

#[tokio::test]
async fn photo_display_on_a_full_disk_is_disk_full() {
    use printdex_core::fsx::faults::{self, Action, Op};
    let (d, engine, a) = fx().await;
    let src = d.path().join("wide.png");
    write_png(&src, 2100, 100);
    let photo = engine.add_photo(a, &src).await.unwrap();
    let display = d.path().join("data/photos/display");
    fs::create_dir_all(&display).unwrap();
    let g = faults::arm(
        &display,
        Op::Write,
        0,
        Action::Fail(std::io::ErrorKind::StorageFull),
    );
    let r = engine.photo_display(&photo.path).await;
    assert_eq!(g.fired(), 1);
    assert!(matches!(r, Err(CoreError::DiskFull(_))), "{r:?}");
    assert!(files_under(&display).is_empty());
    drop(g);
    // Retried later, it works.
    let shown = engine.photo_display(&photo.path).await.unwrap();
    assert!(shown.starts_with(&display));
}

#[tokio::test]
async fn dropped_photo_display_keeps_its_decode_slot_until_the_copy_ends() {
    use printdex_core::fsx::faults::{self, Action, Op};
    use std::sync::{Mutex, mpsc};
    let (d, engine, a) = fx().await;
    let src = d.path().join("wide.png");
    write_png(&src, 2100, 100);
    let photo = engine.add_photo(a, &src).await.unwrap();
    let display = d.path().join("data/photos/display");
    fs::create_dir_all(&display).unwrap();
    // The copy stops just before it writes, until told to go on.
    let (started_tx, started) = mpsc::channel::<()>();
    let (go, go_rx) = mpsc::channel::<()>();
    let (started_tx, go_rx) = (Mutex::new(started_tx), Mutex::new(go_rx));
    let _g = faults::arm(
        &display,
        Op::Write,
        0,
        Action::Before(Box::new(move |_| {
            let _ = started_tx.lock().unwrap().send(());
            let _ = go_rx.lock().unwrap().recv();
        })),
    );
    let e2 = engine.clone();
    let path = photo.path.clone();
    let call = tokio::spawn(async move { e2.photo_display(&path).await });
    tokio::task::spawn_blocking(move || started.recv().unwrap())
        .await
        .unwrap();
    // The app drops the call (the tile scrolled away); the copy goes on.
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(300),
            engine.hold_photo_decodes()
        )
        .await
        .is_err(),
        "the slot was given back while the copy still ran"
    );
    go.send(()).unwrap();
    let all = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        engine.hold_photo_decodes(),
    )
    .await
    .unwrap();
    assert!(all.is_some());
}

#[tokio::test]
async fn photo_display_decodes_as_recovering() {
    use printdex_core::fsx::faults::{self, Action, Op};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let (d, engine, a) = fx().await;
    let src = d.path().join("wide.png");
    write_png(&src, 2100, 100);
    let photo = engine.add_photo(a, &src).await.unwrap();
    let display = d.path().join("data/photos/display");
    fs::create_dir_all(&display).unwrap();
    // A panic in the decoder is recorded as recovered, not as a crash.
    let seen = Arc::new(AtomicBool::new(false));
    let s2 = seen.clone();
    let g = faults::arm(
        &display,
        Op::Write,
        0,
        Action::Before(Box::new(move |_| {
            s2.store(
                printdex_core::diagnostics::is_recovering(),
                Ordering::SeqCst,
            );
        })),
    );
    engine.photo_display(&photo.path).await.unwrap();
    assert_eq!(g.fired(), 1);
    assert!(seen.load(Ordering::SeqCst));
}
