//! The engine on a slow, flaky or vanishing filesystem.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use printdex_core::fs::ChaosFs;
use printdex_core::{CoreError, Engine};
use tokio_util::sync::CancellationToken;

fn touch(root: &Path, rel: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, rel.as_bytes()).unwrap();
}

fn many(root: &Path, n: usize) {
    for i in 0..n {
        touch(root, &format!("M{}/p{i}.stl", i % (n / 4).max(1)));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn scan_lock_file_blocks_second_process() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 40);
    let data = dir.path().join("data");
    let a = Engine::open(&data).await.unwrap();
    let lib = a.add_library(&root, None).await.unwrap();
    // Stand in for another process holding this library's scan lock file.
    let lock_path = data.join("locks").join(format!("scan-{}.lock", lib.id));
    let other = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .unwrap();
    other.try_lock().unwrap();
    assert!(matches!(
        a.rescan(lib.id, CancellationToken::new()).await,
        Err(CoreError::AlreadyScanning(_))
    ));
    drop(other);
    a.rescan(lib.id, CancellationToken::new()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_rescan_future_stops_walk() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 2_000);
    let data = dir.path().join("data");
    let fs = Arc::new(ChaosFs::new().with_latency(Duration::from_millis(3)));
    let engine = Engine::open_with_fs(&data, &data.join("cache"), fs.clone())
        .await
        .unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    let r = tokio::time::timeout(
        Duration::from_millis(60),
        engine.rescan(lib.id, CancellationToken::new()),
    )
    .await;
    assert!(r.is_err(), "the scan should still be walking");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let after_drop = fs.calls();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fs.calls(), after_drop, "the walk kept going");
    // And the library can be scanned again right away.
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_share_scans_completely() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 200);
    let data = dir.path().join("data");
    let fs = Arc::new(ChaosFs::new().with_latency(Duration::from_millis(1)));
    let engine = Engine::open_with_fs(&data, &data.join("cache"), fs)
        .await
        .unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    let s = engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(s.files_seen, 200);
    assert_eq!(s.models_added, 50);
}

#[cfg(unix)]
#[tokio::test]
async fn symlink_to_offline_target_reports_offline() {
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("nas");
    std::os::unix::fs::symlink(dir.path().join("unmounted"), &link).unwrap();
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    assert!(matches!(
        engine.add_library(&link, None).await,
        Err(CoreError::LibraryOffline(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn vanishing_mount_mid_walk_marks_nothing_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 800);
    let data = dir.path().join("data");
    let fs = Arc::new(ChaosFs::new().with_latency(Duration::from_millis(1)));
    let engine = Engine::open_with_fs(&data, &data.join("cache"), fs.clone())
        .await
        .unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let before = engine.stats().await.unwrap();

    // The share drops while the second scan walks.
    let scan = tokio::spawn({
        let engine = engine.clone();
        async move { engine.rescan(lib.id, CancellationToken::new()).await }
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    fs.unmount(&root);
    let r = scan.await.unwrap();
    assert!(
        matches!(r, Err(CoreError::LibraryOffline(_))),
        "expected offline, got {r:?}"
    );
    let after = engine.stats().await.unwrap();
    assert_eq!(after.models, before.models);
    assert_eq!(after.missing_models, 0);

    // Back online: everything is still there.
    fs.remount(&root);
    let s = engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((s.models_missing, s.models_added), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn flaky_reads_mark_nothing_missing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 400);
    let data = dir.path().join("data");
    let engine = Engine::open(&data).await.unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let before = engine.stats().await.unwrap();
    drop(engine);

    // The same data, now through a share that drops one call in 13.
    let flaky = Arc::new(ChaosFs::new().failing_every(13));
    let engine = Engine::open_with_fs(&data, &data.join("cache"), flaky)
        .await
        .unwrap();
    for _ in 0..3 {
        match engine.rescan(lib.id, CancellationToken::new()).await {
            Ok(s) => assert_eq!(s.models_missing, 0, "{s:?}"),
            Err(CoreError::LibraryOffline(_)) => {}
            Err(e) => panic!("{e}"),
        }
        let now = engine.stats().await.unwrap();
        assert_eq!(now.missing_models, 0);
        assert_eq!(now.models, before.models);
    }
}

#[tokio::test]
async fn offline_library_does_not_age() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 40);
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    // Unplugged: every scan fails as offline and changes nothing.
    fs::rename(&root, dir.path().join("unplugged")).unwrap();
    for _ in 0..3 {
        assert!(matches!(
            engine.rescan(lib.id, CancellationToken::new()).await,
            Err(CoreError::LibraryOffline(_))
        ));
    }
    let s = engine.stats().await.unwrap();
    assert_eq!((s.models, s.missing_models), (10, 0));
}

// A share that drops mid-operation. `faults::arm_unmount_at` drops the
// share at the n-th operation of a kind: from then on every operation under
// the root (reads through `RealFs` included) fails with `NotConnected`,
// until its guard is dropped and the share is back.

use printdex_core::backup::secrets::Store;
use printdex_core::backup::{
    BackupConfig, BackupScope, ModelRestoreDest, Repo, RepoOptions, SnapshotFilter, Target,
    TargetConfig, TargetSecrets, models_tag,
};
use printdex_core::fsx::faults::{self, Action, Op};
use printdex_core::{EngineEvent, ModelId, ThumbTarget};

async fn find(engine: &Engine, name: &str) -> ModelId {
    engine
        .search(name, 50)
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.name == name)
        .unwrap_or_else(|| panic!("no model {name}"))
        .id
}

/// Five single-file models with sidecars move from `Box` to `Shelf`; the
/// share drops after the 2nd rename (the first model and its sidecar).
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_move_leaves_models_whole() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("lib");
    let names = ["m0", "m1", "m2", "m3", "m4"];
    for n in names {
        touch(&src, &format!("Box/{n}.stl"));
        touch(&src, &format!("Box/.{n}.stl.printdex.toml"));
    }
    // A subfolder makes Box (and Shelf) a folder of models, not one model.
    touch(&src, "Box/Keep/keep.stl");
    touch(&src, "Shelf/Other/other.stl");
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = engine.add_library(&src, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    engine.set_sidecars(lib.id, false).await.unwrap();
    let root = lib.path.clone();
    let mut ids = Vec::new();
    for n in names {
        ids.push(find(&engine, n).await);
    }

    let share = faults::arm_unmount_at(&root, Op::Rename, 2);
    let r = engine.move_models(&ids, lib.id, "Shelf").await;
    assert!(r.is_err(), "the move should fail: {r:?}");
    assert!(share.fired() > 0, "the share never dropped");
    drop(share); // The share is back.

    // Each model is wholly at its old or its new place, sidecar beside it.
    let place = |n: &str| -> &'static str {
        let at = |dir: &str| {
            (
                root.join(format!("{dir}/{n}.stl")).exists(),
                root.join(format!("{dir}/.{n}.stl.printdex.toml")).exists(),
            )
        };
        match (at("Box"), at("Shelf")) {
            ((true, true), (false, false)) => "Box",
            ((false, false), (true, true)) => "Shelf",
            other => panic!("{n} is split: (Box, Shelf) = {other:?}"),
        }
    };
    let mut moved = 0;
    for (n, id) in names.iter().zip(&ids) {
        let dir = place(n);
        moved += usize::from(dir == "Shelf");
        let d = engine.model(*id).await.unwrap().unwrap();
        assert_eq!(d.rel_path, format!("{dir}/{n}.stl"), "database disagrees");
    }
    assert_eq!(moved, 1, "m0 moved and could not be put back");
    let s = engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((s.models_added, s.models_missing), (0, 0), "{s:?}");

    // Undo puts the moved ones back.
    let op = engine
        .last_op()
        .await
        .unwrap()
        .expect("the half-done move can be undone");
    engine.undo(op.id).await.unwrap();
    for (n, id) in names.iter().zip(&ids) {
        assert_eq!(place(n), "Box", "{n}");
        let d = engine.model(*id).await.unwrap().unwrap();
        assert_eq!(d.rel_path, format!("Box/{n}.stl"));
    }
    let s = engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((s.models_added, s.models_missing), (0, 0), "{s:?}");
}

const TRIANGLE_STL: &str = "solid t\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 10 0 0\nvertex 0 10 5\nendloop\nendfacet\nendsolid t\n";

#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_thumbnail_does_not_spin() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("lib");
    fs::create_dir_all(src.join("Cube")).unwrap();
    fs::write(src.join("Cube/cube.stl"), TRIANGLE_STL).unwrap();
    let engine = Engine::open_with_cache(&dir.path().join("data"), &dir.path().join("cache"))
        .await
        .unwrap();
    let lib = engine.add_library(&src, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let id = find(&engine, "Cube").await;
    let target = ThumbTarget::Model(id);
    let mut events = engine.subscribe();

    // The share drops at the render's first read.
    let share = faults::arm_unmount_at(&lib.path, Op::Read, 0);
    engine.thumbnails().request_visible([target]);
    let (mut failed, mut ready) = (0, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    while let Ok(Ok(e)) = tokio::time::timeout_at(deadline, events.recv()).await {
        match e {
            EngineEvent::ThumbnailFailed { target: t, .. } if t == target => failed += 1,
            EngineEvent::ThumbnailReady { target: t, .. } if t == target => ready += 1,
            _ => {}
        }
    }
    assert!(share.fired() > 0, "the render never read under the share");
    assert_eq!((failed, ready), (1, 0), "one failure, no retry loop");
    drop(share);

    // Back online: it renders.
    engine.thumbnails().request_visible([target]);
    let ok = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            match events.recv().await.unwrap() {
                EngineEvent::ThumbnailReady { target: t, .. } if t == target => return true,
                EngineEvent::ThumbnailFailed { target: t, reason } if t == target => {
                    panic!("still failing after remount: {reason:?}")
                }
                _ => {}
            }
        }
    })
    .await
    .expect("thumbnail after remount");
    assert!(ok);
}

/// A model backup engine on a folder target, with library `lib`.
async fn backup_fixture(dir: &Path, files: &[&str]) -> (Engine, printdex_core::Library, Target) {
    let src = dir.join("lib");
    for f in files {
        touch(&src, f);
    }
    let engine = Engine::open_with_cache(&dir.join("data"), &dir.join("cache"))
        .await
        .unwrap()
        .with_secret_store(Arc::new(Store::with_backend(None)));
    let lib = engine.add_library(&src, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let target = Target::Folder {
        path: dir.join("backups"),
    };
    engine
        .configure_backup(BackupConfig {
            targets: vec![TargetConfig {
                id: 0,
                target: target.clone(),
                encrypted: false,
            }],
            libraries: vec![(lib.id, true)],
            ..BackupConfig::default()
        })
        .await
        .unwrap();
    (engine, lib, target)
}

#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_backup_reports_offline() {
    let dir = tempfile::tempdir().unwrap();
    let files = ["A/a.stl", "A/b.stl", "B/c.stl", "d.stl"];
    let (engine, lib, target) = backup_fixture(dir.path(), &files).await;
    let root = lib.path.clone();
    let away = dir.path().join("unplugged");

    // The share drops after the offline check (read 0) passed, just as the
    // backup starts walking it (read 1).
    let drop_share = {
        let (root, away) = (root.clone(), away.clone());
        faults::arm(
            &root.clone(),
            Op::Read,
            1,
            Action::Before(Box::new(move |_| fs::rename(&root, &away).unwrap())),
        )
    };
    let runs = engine
        .backup_now(BackupScope::Models(lib.id))
        .await
        .expect("a dropped share is not a failed backup");
    assert_eq!(drop_share.fired(), 1, "the share never dropped");
    drop(drop_share);
    assert!(runs[0].snapshot.is_none(), "{runs:?}");
    let history = engine.backup_runs(5).await.unwrap();
    assert_eq!(history[0].result, "skipped", "{history:?}");

    let mut repo = Repo::open(&target, &TargetSecrets::default(), &RepoOptions::default()).unwrap();
    repo.check(100.0).unwrap();
    let filter = SnapshotFilter {
        host: None,
        tag: Some(models_tag(lib.id)),
    };
    assert!(
        repo.snapshots(&filter).unwrap().is_empty(),
        "no incomplete snapshot is kept"
    );

    // The share is back: the next run completes.
    fs::rename(&away, &root).unwrap();
    let runs = engine
        .backup_now(BackupScope::Models(lib.id))
        .await
        .unwrap();
    let snap = runs[0].snapshot.as_ref().expect("a snapshot");
    assert_eq!(snap.files, files.len() as u64);
    assert_eq!(engine.backup_runs(1).await.unwrap()[0].result, "ok");
    let mut repo = Repo::open(&target, &TargetSecrets::default(), &RepoOptions::default()).unwrap();
    repo.check(100.0).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_restore_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let parts = ["Bin/a.stl", "Bin/b.stl", "Bin/c.stl"];
    let (engine, lib, _) = backup_fixture(dir.path(), &parts).await;
    let root = lib.path.clone();
    let bin = find(&engine, "Bin").await;
    engine.set_sidecars(lib.id, false).await.unwrap();
    engine
        .backup_now(BackupScope::Models(lib.id))
        .await
        .unwrap();
    let snap = engine.model_snapshots(bin).await.unwrap()[0].id.clone();
    for p in parts {
        fs::remove_file(root.join(p)).unwrap();
    }

    // Restored files are copied (another drive), and the share drops at
    // the second copy. Each file takes three renames: into place beside
    // its target (refused: another drive), the copy's own, and the last.
    let cross: Vec<_> = [0, 3, 6]
        .into_iter()
        .map(|k| {
            faults::arm(
                &root,
                Op::Rename,
                k,
                Action::Fail(std::io::ErrorKind::CrossesDevices),
            )
        })
        .collect();
    let share = faults::arm_unmount_at(&root, Op::Copy, 1);
    let r = engine
        .restore_model(bin, &snap, ModelRestoreDest::Original)
        .await;
    assert!(share.fired() > 0, "the share never dropped: {r:?}");
    assert!(r.is_err(), "{r:?}");
    drop(share);
    drop(cross);

    // No half-restored file: each is missing or whole, nothing temporary.
    let mut restored = 0;
    for e in fs::read_dir(root.join("Bin")).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        assert!(
            parts.iter().any(|p| p.ends_with(&format!("/{name}"))),
            "stray file {name}"
        );
        assert_eq!(
            fs::read_to_string(e.path()).unwrap(),
            format!("Bin/{name}"),
            "{name} is half-restored"
        );
        restored += 1;
    }
    assert!(restored < parts.len());

    // The share is back: a retry completes.
    engine
        .restore_model(bin, &snap, ModelRestoreDest::Original)
        .await
        .unwrap();
    for p in parts {
        assert_eq!(fs::read_to_string(root.join(p)).unwrap(), p);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stall_does_not_block_ui_queries() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("lib");
    many(&src, 40);
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = engine.add_library(&src, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();

    // A read under the library hangs for 3 s while a scan runs.
    let stall = faults::arm(
        &lib.path,
        Op::Read,
        3,
        Action::Stall(Duration::from_secs(3)),
    );
    let scan = tokio::spawn({
        let engine = engine.clone();
        async move { engine.rescan(lib.id, CancellationToken::new()).await }
    });
    while stall.fired() == 0 {
        assert!(!scan.is_finished(), "the scan never reached the stall");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let started = std::time::Instant::now();
    let hits = tokio::time::timeout(Duration::from_millis(500), engine.search("M", 50))
        .await
        .expect("search waited for the stalled share")
        .unwrap();
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(!hits.is_empty());
    assert!(!scan.is_finished(), "the stall was over too soon to tell");
    scan.await.unwrap().unwrap();
}
