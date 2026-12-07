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

/// A lock held only for a moment (a child process between fork and exec,
/// #160) is waited out instead of failing as `AlreadyScanning`.
#[tokio::test(flavor = "multi_thread")]
async fn scan_lock_held_briefly_is_waited_out() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    many(&root, 8);
    let data = dir.path().join("data");
    let a = Engine::open(&data).await.unwrap();
    let lib = a.add_library(&root, None).await.unwrap();
    let lock_path = data.join("locks").join(format!("scan-{}.lock", lib.id));
    let other = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .unwrap();
    other.try_lock().unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        drop(other);
    });
    a.rescan(lib.id, CancellationToken::new()).await.unwrap();
    release.join().unwrap();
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

const MOVE_NAMES: [&str; 5] = ["m0", "m1", "m2", "m3", "m4"];

/// Five single-file models `Box/m0.stl`..`Box/m4.stl`, each with its
/// sidecar, sidecar writer off; `Shelf` is where they move.
struct MoveFx {
    dir: tempfile::TempDir,
    engine: Engine,
    lib: printdex_core::Library,
    root: std::path::PathBuf,
    ids: Vec<ModelId>,
}

impl MoveFx {
    async fn new() -> MoveFx {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("lib");
        for n in MOVE_NAMES {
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
        for n in MOVE_NAMES {
            ids.push(find(&engine, n).await);
        }
        MoveFx {
            dir,
            engine,
            lib,
            root,
            ids,
        }
    }

    /// Moves all five to `Shelf` while the share drops at rename `nth`
    /// (two renames per model: the file, then its sidecar). Returns with
    /// the share back.
    async fn move_with_drop(&self, nth: usize) {
        let share = faults::arm_unmount_at(&self.root, Op::Rename, nth);
        let r = self
            .engine
            .move_models(&self.ids, self.lib.id, "Shelf")
            .await;
        assert!(r.is_err(), "the move should fail: {r:?}");
        assert!(share.fired() > 0, "the share never dropped");
    }

    /// Where model `n` is with its sidecar ("Box" or "Shelf"), or `None`
    /// while the two are apart.
    fn place(&self, n: &str) -> Option<&'static str> {
        let at = |dir: &str| {
            (
                self.root.join(format!("{dir}/{n}.stl")).exists(),
                self.root
                    .join(format!("{dir}/.{n}.stl.printdex.toml"))
                    .exists(),
            )
        };
        match (at("Box"), at("Shelf")) {
            ((true, true), (false, false)) => Some("Box"),
            ((false, false), (true, true)) => Some("Shelf"),
            _ => None,
        }
    }

    /// Every model is whole at one place, the database agrees, and so
    /// does a rescan. Returns how many are at `Shelf`.
    async fn assert_whole(&self, engine: &Engine) -> usize {
        let mut moved = 0;
        for (n, id) in MOVE_NAMES.iter().zip(&self.ids) {
            let dir = self
                .place(n)
                .unwrap_or_else(|| panic!("{n} is apart from its sidecar"));
            moved += usize::from(dir == "Shelf");
            let d = engine.model(*id).await.unwrap().unwrap();
            assert_eq!(d.rel_path, format!("{dir}/{n}.stl"), "database disagrees");
        }
        // A monitor's own rescan (after the share came back) may still be
        // running: wait for it, then rescan.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let s = loop {
            match engine.rescan(self.lib.id, CancellationToken::new()).await {
                Err(CoreError::AlreadyScanning(_)) if tokio::time::Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                r => break r.unwrap(),
            }
        };
        assert_eq!((s.models_added, s.models_missing), (0, 0), "{s:?}");
        moved
    }
}

/// The share drops after the 2nd rename (the first model and its sidecar).
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_move_leaves_models_whole() {
    let f = MoveFx::new().await;
    f.move_with_drop(2).await;
    assert_eq!(
        f.assert_whole(&f.engine).await,
        1,
        "m0 moved and could not be put back"
    );

    // Undo puts the moved ones back.
    let op = f
        .engine
        .last_op()
        .await
        .unwrap()
        .expect("the half-done move can be undone");
    f.engine.undo(op.id).await.unwrap();
    assert_eq!(f.assert_whole(&f.engine).await, 0);
}

/// The share drops on the 4th rename, m1's sidecar: m1 is at Shelf and
/// can't come back, its sidecar is still in Box. When the monitor sees
/// the library back online, the sidecar joins its model, without an undo.
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_on_sidecar_rejoins_when_back_online() {
    let f = MoveFx::new().await;
    let mut events = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(printdex_core::MonitorConfig {
        probe_every: Duration::from_millis(50),
        redetect: false,
        ..printdex_core::MonitorConfig::default()
    });
    let share = faults::arm_unmount_at(&f.root, Op::Rename, 3);
    let r = f.engine.move_models(&f.ids, f.lib.id, "Shelf").await;
    assert!(r.is_err(), "{r:?}");
    wait_for(&mut events, |e| matches!(e, EngineEvent::LibraryOffline(_))).await;
    drop(share);
    wait_for(&mut events, |e| matches!(e, EngineEvent::LibraryOnline(_))).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while f.place("m1").is_none() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "m1's sidecar never rejoined it"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    monitor.stop().await;
    assert_eq!(f.assert_whole(&f.engine).await, 2, "m0 and m1 stay moved");
    // And the half-done move can still be undone.
    let op = f.engine.last_op().await.unwrap().expect("undoable");
    f.engine.undo(op.id).await.unwrap();
    assert_eq!(f.assert_whole(&f.engine).await, 0);
}

/// The same drop, then Printdex is closed before the share is back: the
/// next open rejoins them.
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_on_sidecar_rejoins_on_reopen() {
    let f = MoveFx::new().await;
    f.move_with_drop(3).await;
    f.engine.close().await;
    let engine = Engine::open(&f.dir.path().join("data")).await.unwrap();
    assert_eq!(f.assert_whole(&engine).await, 2);
}

/// The same drop, then (share back, no monitor) the user renames m1: the
/// split is settled first, so the sidecar goes along instead of staying
/// behind for good.
#[tokio::test(flavor = "multi_thread")]
async fn later_action_does_not_strand_a_split_sidecar() {
    let f = MoveFx::new().await;
    f.move_with_drop(3).await;
    f.engine.rename_model(f.ids[1], "m1b").await.unwrap();
    assert!(f.root.join("Shelf/m1b.stl").exists());
    assert!(
        f.root.join("Shelf/.m1b.stl.printdex.toml").exists(),
        "the sidecar was left behind"
    );
    assert!(!f.root.join("Box/.m1.stl.printdex.toml").exists());
}

/// The newest file action's state, read from the database directly.
async fn last_op_state(f: &MoveFx) -> printdex_core::OpState {
    let db = printdex_core::db::Db::open(&f.dir.path().join("data/printdex.db"))
        .await
        .unwrap();
    db.last_op().await.unwrap().unwrap().state
}

/// A split left Planned on a share that now hangs (not cleanly offline):
/// a file action in another library still completes, after at most the
/// reachability timeout, and the split stays for later.
#[tokio::test(flavor = "multi_thread")]
async fn hung_share_does_not_block_other_actions() {
    use printdex_core::engine::STATUS_TIMEOUT;
    let f = MoveFx::new().await;
    f.move_with_drop(3).await;
    assert_eq!(last_op_state(&f).await, printdex_core::OpState::Planned);
    let other = f.dir.path().join("other");
    touch(&other, "Hook/hook.stl");
    touch(&other, "Bin/bin.stl");
    let lib2 = f.engine.add_library(&other, None).await.unwrap();
    f.engine
        .rescan(lib2.id, CancellationToken::new())
        .await
        .unwrap();
    let hook = find(&f.engine, "Hook").await;

    // Every read under the first library hangs well past the timeout.
    let hang = STATUS_TIMEOUT + Duration::from_secs(2);
    let _stalls: Vec<_> = (0..8)
        .map(|k| faults::arm(&f.root, Op::Read, k, Action::Stall(hang)))
        .collect();
    let started = std::time::Instant::now();
    f.engine.rename_model(hook, "Wall hook").await.unwrap();
    let took = started.elapsed();
    assert!(
        took < STATUS_TIMEOUT + Duration::from_secs(1),
        "the action waited {took:?} for the hung share"
    );
    assert!(other.join("Wall hook/hook.stl").exists());
    assert!(f.place("m1").is_none(), "settled against a hung share");
    // The next action doesn't probe the hung share again so soon (#198).
    let bin = find(&f.engine, "Bin").await;
    let started = std::time::Instant::now();
    f.engine.rename_model(bin, "Big bin").await.unwrap();
    let took = started.elapsed();
    assert!(
        took < Duration::from_secs(1),
        "the second action waited {took:?} for the hung share"
    );
    assert_eq!(last_op_state(&f).await, printdex_core::OpState::Done);
}

/// A file action on a share that hangs gives up after the reachability
/// timeout, and while it waits it holds nothing another library's action
/// needs: a rename there completes at once.
#[tokio::test(flavor = "multi_thread")]
async fn hung_share_action_does_not_hold_the_gate() {
    use printdex_core::engine::STATUS_TIMEOUT;
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    touch(&a, "Hook/hook.stl");
    touch(&a, "Bin/bin.stl");
    touch(&b, "Wall/wall.stl");
    touch(&b, "Shelf/shelf.stl");
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    for root in [&a, &b] {
        let lib = engine.add_library(root, None).await.unwrap();
        engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
    }
    let hook = find(&engine, "Hook").await;
    let wall = find(&engine, "Wall").await;
    let a = dunce::canonicalize(&a).unwrap();

    // Every read under library a hangs well past the timeout.
    let hang = STATUS_TIMEOUT + Duration::from_secs(3);
    let stalls: Vec<_> = (0..4)
        .map(|k| faults::arm(&a, Op::Read, k, Action::Stall(hang)))
        .collect();
    let started = std::time::Instant::now();
    let stuck = tokio::spawn({
        let engine = engine.clone();
        async move { engine.rename_model(hook, "Big hook").await }
    });
    while stalls[0].fired() == 0 {
        assert!(!stuck.is_finished(), "the action never reached the share");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::timeout(
        Duration::from_secs(2),
        engine.rename_model(wall, "Wall art"),
    )
    .await
    .expect("the rename in library b waited for library a's hung share")
    .unwrap();
    assert!(b.join("Wall art/wall.stl").exists());
    let r = stuck.await.unwrap();
    let took = started.elapsed();
    assert!(matches!(r, Err(CoreError::LibraryOffline(_))), "{r:?}");
    assert!(
        took < STATUS_TIMEOUT + Duration::from_secs(1),
        "the action waited {took:?} for the hung share"
    );
    assert!(a.join("Hook/hook.stl").exists());
}

/// The share drops again between settling's reachability probe and the
/// settle itself: nothing can be seen, so nothing is decided. The split
/// stays Planned (not Failed, which would forget it) and settles once the
/// share is back.
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_after_the_probe_keeps_the_split() {
    let f = MoveFx::new().await;
    f.move_with_drop(3).await;
    assert_eq!(last_op_state(&f).await, printdex_core::OpState::Planned);
    // Read 0 is the probe; the share is gone from the next read on.
    let share = faults::arm_unmount_at(&f.root, Op::Read, 1);
    f.engine.reconcile_ops().await.unwrap();
    assert!(share.fired() > 0, "the share never dropped");
    assert_eq!(
        last_op_state(&f).await,
        printdex_core::OpState::Planned,
        "settled against a share that was down"
    );
    drop(share);
    f.engine.reconcile_ops().await.unwrap();
    assert_eq!(f.assert_whole(&f.engine).await, 2);
}

/// A Planned split whose library was then removed doesn't make settling
/// fail forever.
#[tokio::test(flavor = "multi_thread")]
async fn removed_library_does_not_wedge_settling() {
    let f = MoveFx::new().await;
    f.move_with_drop(3).await;
    f.engine.remove_library(f.lib.id).await.unwrap();
    f.engine.reconcile_ops().await.unwrap();
    assert_eq!(last_op_state(&f).await, printdex_core::OpState::Failed);
    f.engine.reconcile_ops().await.unwrap();
}

/// The share is still down when Printdex reopens and when another action
/// runs: the split is left Planned, untouched, and settles once the share
/// is back.
#[tokio::test(flavor = "multi_thread")]
async fn split_waits_while_the_share_is_down() {
    let f = MoveFx::new().await;
    let share = faults::arm_unmount_at(&f.root, Op::Rename, 3);
    let r = f.engine.move_models(&f.ids, f.lib.id, "Shelf").await;
    assert!(r.is_err(), "{r:?}");
    f.engine.close().await;
    let engine = Engine::open(&f.dir.path().join("data")).await.unwrap();
    assert_eq!(last_op_state(&f).await, printdex_core::OpState::Planned);
    // A later action (refused: its library is offline) settles nothing.
    assert!(engine.rename_model(f.ids[4], "m4b").await.is_err());
    assert_eq!(last_op_state(&f).await, printdex_core::OpState::Planned);
    drop(share);
    assert!(f.place("m1").is_none(), "nothing moved while it was down");
    engine.reconcile_ops().await.unwrap();
    assert_eq!(f.assert_whole(&engine).await, 2);
}

async fn wait_for(
    events: &mut tokio::sync::broadcast::Receiver<EngineEvent>,
    pick: impl Fn(&EngineEvent) -> bool,
) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Ok(e) if pick(&e) => return,
                Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(e) => panic!("{e}"),
            }
        }
    })
    .await
    .expect("event");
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

/// The share drops just as the backup starts reading it and rustic fails
/// outright (rather than saving what it could): still an offline library,
/// skipped, and the next run completes.
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_failing_backup_reports_offline() {
    let dir = tempfile::tempdir().unwrap();
    let files = ["A/a.stl", "B/b.stl"];
    let (engine, lib, _) = backup_fixture(dir.path(), &files).await;
    // Read 0 is the offline check; read 1 is the backup's own.
    let share = faults::arm_unmount_at(&lib.path, Op::Read, 1);
    let runs = engine
        .backup_now(BackupScope::Models(lib.id))
        .await
        .expect("a dropped share is not a failed backup");
    assert!(share.fired() > 0, "the share never dropped");
    drop(share);
    assert!(runs[0].snapshot.is_none(), "{runs:?}");
    assert_eq!(engine.backup_runs(1).await.unwrap()[0].result, "skipped");
    let runs = engine
        .backup_now(BackupScope::Models(lib.id))
        .await
        .unwrap();
    assert_eq!(runs[0].snapshot.as_ref().unwrap().files, files.len() as u64);
}

const RESTORE_PARTS: [&str; 3] = ["Bin/a.stl", "Bin/b.stl", "Bin/c.stl"];

/// Folder model `Bin` backed up, then its files deleted. Returns the
/// engine, the library root, the model and the snapshot to restore.
async fn restore_fixture(dir: &Path) -> (Engine, std::path::PathBuf, ModelId, String) {
    let (engine, lib, _) = backup_fixture(dir, &RESTORE_PARTS).await;
    let root = lib.path.clone();
    let bin = find(&engine, "Bin").await;
    engine.set_sidecars(lib.id, false).await.unwrap();
    engine
        .backup_now(BackupScope::Models(lib.id))
        .await
        .unwrap();
    let snap = engine.model_snapshots(bin).await.unwrap()[0].id.clone();
    for p in RESTORE_PARTS {
        fs::remove_file(root.join(p)).unwrap();
    }
    (engine, root, bin, snap)
}

/// Makes every restored file a copy (another drive). Each file takes
/// three renames in `put_restored`: into a temporary beside its target
/// (refused here: another drive), `copy_file_durable`'s own rename, and
/// the last one to its name; so renames 0, 3 and 6 are the first of each
/// file. This pins that sequence: if it changes, these indexes must too
/// (the tests' `fired()` checks catch it drifting).
fn restore_by_copy(root: &Path) -> Vec<faults::FaultGuard> {
    [0, 3, 6]
        .into_iter()
        .map(|k| {
            faults::arm(
                root,
                Op::Rename,
                k,
                Action::Fail(std::io::ErrorKind::CrossesDevices),
            )
        })
        .collect()
}

/// No half-restored file in `Bin`: each is missing or whole, nothing
/// temporary. Returns how many are there.
fn assert_no_partial_restore(root: &Path) -> usize {
    let mut restored = 0;
    for e in fs::read_dir(root.join("Bin")).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        assert!(
            RESTORE_PARTS
                .iter()
                .any(|p| p.ends_with(&format!("/{name}"))),
            "stray file {name}"
        );
        assert_eq!(
            fs::read_to_string(e.path()).unwrap(),
            format!("Bin/{name}"),
            "{name} is half-restored"
        );
        restored += 1;
    }
    restored
}

#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_restore_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let parts = RESTORE_PARTS;
    let (engine, root, bin, snap) = restore_fixture(dir.path()).await;

    // The share drops at the second copy.
    let cross = restore_by_copy(&root);
    let share = faults::arm_unmount_at(&root, Op::Copy, 1);
    let r = engine
        .restore_model(bin, &snap, ModelRestoreDest::Original)
        .await;
    assert!(share.fired() > 0, "the share never dropped: {r:?}");
    assert!(r.is_err(), "{r:?}");
    drop(share);
    drop(cross);

    assert!(assert_no_partial_restore(&root) < parts.len());

    // The share is back: a retry completes.
    engine
        .restore_model(bin, &snap, ModelRestoreDest::Original)
        .await
        .unwrap();
    for p in parts {
        assert_eq!(fs::read_to_string(root.join(p)).unwrap(), p);
    }
}

/// The share drops while the second file's bytes are being copied: its
/// temporary file exists and holds part of the file. Nothing partial or
/// temporary is left, and a retry completes.
#[tokio::test(flavor = "multi_thread")]
async fn share_drop_mid_bytes_leaves_no_partial_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (engine, root, bin, snap) = restore_fixture(dir.path()).await;
    let cross = restore_by_copy(&root);
    let half_written = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // `to` is the restore's own temporary; the copy writes into a
    // temporary of that, which already exists here.
    let half = {
        let half_written = half_written.clone();
        faults::arm(
            &root,
            Op::Copy,
            1,
            Action::Before(Box::new(move |to| {
                let prefix = format!(".{}.tmp-", to.file_name().unwrap().to_string_lossy());
                for e in fs::read_dir(to.parent().unwrap()).unwrap() {
                    let e = e.unwrap();
                    if e.file_name().to_string_lossy().starts_with(&prefix) {
                        fs::write(e.path(), "Bin/b.").unwrap();
                        half_written.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            })),
        )
    };
    let dropped = faults::arm(
        &root,
        Op::Copy,
        1,
        Action::Fail(std::io::ErrorKind::NotConnected),
    );
    let r = engine
        .restore_model(bin, &snap, ModelRestoreDest::Original)
        .await;
    assert_eq!(dropped.fired(), 1, "{r:?}");
    assert_eq!(
        half_written.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "no temporary file existed mid-copy"
    );
    assert!(r.is_err(), "{r:?}");
    drop((half, dropped, cross));
    assert_eq!(
        assert_no_partial_restore(&root),
        1,
        "only a.stl was restored"
    );

    engine
        .restore_model(bin, &snap, ModelRestoreDest::Original)
        .await
        .unwrap();
    for p in RESTORE_PARTS {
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
    let hits = tokio::time::timeout(Duration::from_millis(500), engine.search("M", 50))
        .await
        .expect("search waited for the stalled share")
        .unwrap();
    assert!(!hits.is_empty());
    assert!(!scan.is_finished(), "the stall was over too soon to tell");
    scan.await.unwrap().unwrap();
}

/// A share answers each call slowly but takes many at once: a Network
/// library's walk keeps its pool's threads waiting on calls together, and
/// lists exactly what a local walk lists.
#[test]
fn network_walk_runs_many_calls_in_flight() {
    use printdex_core::db::LibraryKind;
    use printdex_core::walk::{NETWORK_WALK_THREADS, walk_from};
    let dir = tempfile::tempdir().unwrap();
    // Many folders, not only many files: Windows lists each file's size
    // and mtime with its name, so a walk there stats nothing and its only
    // calls are listings, one per folder. 64 folders keep every thread busy.
    for i in 0..256 {
        touch(dir.path(), &format!("M{}/p{i}.stl", i % 64));
    }
    let cancel = CancellationToken::new();
    let all = [String::new()];
    let local = walk_from(
        &printdex_core::fs::RealFs,
        dir.path(),
        &all,
        LibraryKind::Local,
        &cancel,
    )
    .unwrap();
    let fs = ChaosFs::new().with_latency(Duration::from_millis(50));
    let net = walk_from(&fs, dir.path(), &all, LibraryKind::Network, &cancel).unwrap();
    // The in-flight count is the measure, not the clock (sleeps overshoot
    // on a busy runner). The pool caps it; at least three quarters of the
    // pool waiting at once shows the calls overlap. A thread spends
    // microseconds between 50 ms calls, so a runner with few cores still
    // gets there; a walk that ran calls one at a time, or on the local
    // pool of a small machine, does not.
    let peak = usize::try_from(fs.peak_in_flight()).unwrap();
    assert!(
        (NETWORK_WALK_THREADS * 3 / 4..=NETWORK_WALK_THREADS).contains(&peak),
        "{peak} in flight on a pool of {NETWORK_WALK_THREADS} ({} calls)",
        fs.calls()
    );
    assert_eq!(net.files, local.files);
    assert_eq!(net.dirs, local.dirs);
    assert!(net.skipped.is_empty());
}
