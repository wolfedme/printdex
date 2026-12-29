//! End-to-end engine tests through the public API.

use std::fs;
use std::path::{Path, PathBuf};

use printdex_core::{
    CoreError, Engine, EngineEvent, LibraryStatus, PrintableFormat, Scope, SearchFilter, SortOrder,
};
use tokio_util::sync::CancellationToken;

struct Fx {
    dir: tempfile::TempDir,
    engine: Engine,
}

impl Fx {
    async fn new() -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::open(&dir.path().join("data")).await.unwrap();
        Fx { dir, engine }
    }

    fn lib(&self, files: &[&str]) -> PathBuf {
        let root = self.dir.path().join("lib");
        for f in files {
            touch(&root, f);
        }
        fs::create_dir_all(&root).unwrap();
        root
    }
}

fn touch(root: &Path, rel: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, rel.as_bytes()).unwrap();
}

fn go() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn add_scan_search_roundtrip() {
    let f = Fx::new().await;
    let root = f.lib(&["Red Dragon/a.stl", "Orc/orc.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    assert_eq!(lib.display_name, "lib");
    f.engine.rescan(lib.id, go()).await.unwrap();
    let hits = f.engine.search("dragon", 10).await.unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "Red Dragon");
    assert_eq!(hits[0].part_count, 1);
}

#[tokio::test]
async fn finds_models_by_non_ascii_name() {
    let f = Fx::new().await;
    let root = f.lib(&["龍/x.stl", "Drachen_Ü/y.3MF"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    assert_eq!(f.engine.search("龍", 10).await.unwrap().len(), 1);
    assert_eq!(f.engine.search("drachen", 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn search_with_syntax_chars_does_not_error() {
    let f = Fx::new().await;
    let root = f.lib(&["Red Dragon/a.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    for q in [
        "\"",
        "*",
        "(",
        "-",
        "AND",
        "NEAR(",
        "a:b",
        "dragon (v2)",
        "^",
        "+",
        "{x}",
    ] {
        assert!(f.engine.search(q, 10).await.is_ok(), "query {q:?} failed");
    }
}

#[tokio::test]
async fn rescan_of_offline_library_marks_nothing_missing() {
    let f = Fx::new().await;
    let root = f.lib(&["Red Dragon/a.stl", "Orc/orc.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let away = f.dir.path().join("away");
    fs::rename(&root, &away).unwrap();
    assert!(matches!(
        f.engine.rescan(lib.id, go()).await,
        Err(CoreError::LibraryOffline(_))
    ));
    assert_eq!(f.engine.stats().await.unwrap().missing_models, 0);
    fs::rename(&away, &root).unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let stats = f.engine.stats().await.unwrap();
    assert_eq!((stats.models, stats.missing_models), (2, 0));
}

/// A share offline for 31 days and then back: what the scan finds again is
/// kept (same models, same ids), and only a model really gone and missing
/// for over 30 days is forgotten, once the scan has reached the folder.
#[tokio::test]
async fn offline_library_is_not_purged() {
    use sqlx::Connection;
    let f = Fx::new().await;
    let root = f.lib(&["Hook/hook.stl", "Plain/plain.stl", "Gone/gone.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let id = |name: &'static str| {
        let e = f.engine.clone();
        async move {
            e.search(name, 10)
                .await
                .unwrap()
                .into_iter()
                .find(|h| h.name == name)
                .unwrap()
                .id
        }
    };
    let (hook, plain, gone) = (id("Hook").await, id("Plain").await, id("Gone").await);
    f.engine.add_tag(hook, "keeper").await.unwrap();
    fs::remove_dir_all(root.join("Gone")).unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();

    // Everything looks missing since 31 days ago, as if the share had
    // dropped then.
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
        - 31 * 24 * 60 * 60 * 1000;
    let db = f.dir.path().join("data/printdex.db");
    let mut c = sqlx::SqliteConnection::connect(&format!("sqlite://{}", db.display()))
        .await
        .unwrap();
    for sql in [
        "UPDATE models SET missing_since = ?",
        "UPDATE parts SET missing_since = ?",
    ] {
        sqlx::query(sql).bind(since).execute(&mut c).await.unwrap();
    }
    drop(c);

    let away = f.dir.path().join("away");
    fs::rename(&root, &away).unwrap();
    assert!(matches!(
        f.engine.rescan(lib.id, go()).await,
        Err(CoreError::LibraryOffline(_))
    ));
    for m in [hook, plain, gone] {
        assert!(f.engine.model(m).await.unwrap().is_some(), "offline: {m}");
    }

    fs::rename(&away, &root).unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    for m in [hook, plain] {
        let d = f.engine.model(m).await.unwrap().unwrap();
        assert_eq!(d.missing_since, None, "{}", d.name);
    }
    assert_eq!(f.engine.model(gone).await.unwrap(), None);
    assert_eq!(id("Plain").await, plain);
}

#[tokio::test]
async fn rejects_overlapping_libraries() {
    let f = Fx::new().await;
    let x = f.dir.path().join("x");
    let lib = x.join("lib");
    fs::create_dir_all(lib.join("sub")).unwrap();
    f.engine.add_library(&lib, None).await.unwrap();
    for p in [lib.join("sub"), x.clone(), lib.join(".")] {
        assert!(
            matches!(
                f.engine.add_library(&p, None).await,
                Err(CoreError::LibraryOverlaps { .. })
            ),
            "{p:?} was accepted"
        );
    }
    assert_eq!(f.engine.libraries().await.unwrap().len(), 1);
    assert!(
        f.engine
            .library_by_path(&lib.join("."))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn rejects_missing_path() {
    let f = Fx::new().await;
    let r = f.engine.add_library(&f.dir.path().join("nope"), None).await;
    assert!(matches!(r, Err(CoreError::LibraryPathInvalid(_))));
    let file = f.dir.path().join("file.stl");
    fs::write(&file, b"x").unwrap();
    let r = f.engine.add_library(&file, None).await;
    assert!(matches!(r, Err(CoreError::LibraryPathInvalid(_))));
}

#[tokio::test]
async fn concurrent_rescan_is_rejected() {
    let f = Fx::new().await;
    let names: Vec<String> = (0..2_000)
        .map(|i| format!("M{}/p{i}.stl", i % 200))
        .collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let root = f.lib(&refs);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    let mut rx = f.engine.subscribe();
    let first = tokio::spawn({
        let engine = f.engine.clone();
        async move { engine.rescan(lib.id, go()).await }
    });
    // Wait until the first scan is running.
    loop {
        if let EngineEvent::ScanStarted { .. } = rx.recv().await.unwrap() {
            break;
        }
    }
    assert!(matches!(
        f.engine.rescan(lib.id, go()).await,
        Err(CoreError::AlreadyScanning(_))
    ));
    first.await.unwrap().unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
}

#[tokio::test]
async fn events_reach_subscribers() {
    let f = Fx::new().await;
    let root = f.lib(&["Orc/orc.stl"]);
    let mut rx = f.engine.subscribe();
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let mut seen = Vec::new();
    while let Ok(e) = rx.try_recv() {
        seen.push(match e {
            EngineEvent::LibraryAdded(_) => "added",
            EngineEvent::ScanStarted { .. } => "started",
            EngineEvent::ScanProgress { .. } => continue,
            EngineEvent::ScanFinished { .. } => "finished",
            EngineEvent::ScanFailed { .. } => "failed",
            EngineEvent::LibraryRemoved(_) => "removed",
            EngineEvent::LibraryRenamed(_) => "renamed",
            EngineEvent::ThumbnailReady { .. } | EngineEvent::ThumbnailFailed { .. } => "thumb",
            _ => "other",
        });
    }
    assert_eq!(seen, ["added", "started", "finished"]);
}

#[tokio::test]
async fn data_persists_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let root = dir.path().join("lib");
    touch(&root, "Red Dragon/a.stl");
    {
        let engine = Engine::open(&data).await.unwrap();
        let lib = engine
            .add_library(&root, Some("Minis".into()))
            .await
            .unwrap();
        engine.rescan(lib.id, go()).await.unwrap();
    }
    let engine = Engine::open(&data).await.unwrap();
    let libs = engine.libraries().await.unwrap();
    assert_eq!(libs.len(), 1);
    assert_eq!(libs[0].display_name, "Minis");
    assert_eq!(engine.search("dragon", 10).await.unwrap().len(), 1);
}

#[test]
fn default_data_dir_is_available() {
    assert!(Engine::default_data_dir().is_some());
}

#[tokio::test]
async fn search_in_scopes_to_library() {
    let f = Fx::new().await;
    let a = f.dir.path().join("a");
    let b = f.dir.path().join("b");
    touch(&a, "Dragon/x.stl");
    touch(&a, "Orc/y.stl");
    touch(&b, "Dragon/z.stl");
    let la = f.engine.add_library(&a, None).await.unwrap();
    let lb = f.engine.add_library(&b, None).await.unwrap();
    f.engine.rescan(la.id, go()).await.unwrap();
    f.engine.rescan(lb.id, go()).await.unwrap();
    let none = SearchFilter::default();
    let hits = f
        .engine
        .search_in(&Scope::Library(lb.id), "dragon", &none, SortOrder::Name, 10)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].library_id, lb.id);
    assert_eq!(
        f.engine.count(&Scope::All, "dragon", &none).await.unwrap(),
        2
    );
    assert_eq!(
        f.engine
            .count(&Scope::Library(la.id), "", &none)
            .await
            .unwrap(),
        2
    );
    let counts = f.engine.library_counts().await.unwrap();
    assert_eq!((counts[&la.id], counts[&lb.id]), (2, 1));
}

#[tokio::test]
async fn model_detail_through_engine() {
    let f = Fx::new().await;
    let root = f.lib(&["Bin/a.stl", "Bin/b.obj", "Bin/photo.jpg"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let hit = &f.engine.search("bin", 5).await.unwrap()[0];
    let detail = f.engine.model(hit.id).await.unwrap().unwrap();
    assert_eq!(detail.parts.len(), 2);
    assert_eq!(detail.parts[1].format, PrintableFormat::Obj);
    assert_eq!(detail.assets.len(), 1);
}

#[tokio::test]
async fn remove_library_keeps_files() {
    let f = Fx::new().await;
    let root = f.lib(&["Bin/a.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let mut events = f.engine.subscribe();
    f.engine.remove_library(lib.id).await.unwrap();
    assert!(root.join("Bin/a.stl").is_file());
    assert!(f.engine.libraries().await.unwrap().is_empty());
    assert_eq!(f.engine.stats().await.unwrap().models, 0);
    assert!(
        matches!(events.recv().await.unwrap(), EngineEvent::LibraryRemoved(id) if id == lib.id)
    );
    assert!(matches!(
        f.engine.remove_library(lib.id).await,
        Err(CoreError::LibraryNotFound(_))
    ));
}

#[tokio::test]
async fn rename_library_changes_display_name() {
    let f = Fx::new().await;
    let lib = f.engine.add_library(&f.lib(&[]), None).await.unwrap();
    let renamed = f
        .engine
        .rename_library(lib.id, "  Workshop SSD ")
        .await
        .unwrap();
    assert_eq!(renamed.display_name, "Workshop SSD");
    assert!(matches!(
        f.engine.rename_library(lib.id, "   ").await,
        Err(CoreError::LibraryNameInvalid)
    ));
}

#[tokio::test]
async fn library_status_offline_when_root_missing() {
    let f = Fx::new().await;
    let root = f.lib(&["Bin/a.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    assert_eq!(
        f.engine.library_status(lib.id).await.unwrap(),
        LibraryStatus::Online
    );
    fs::rename(&root, f.dir.path().join("unplugged")).unwrap();
    assert_eq!(
        f.engine.library_status(lib.id).await.unwrap(),
        LibraryStatus::Offline
    );
}

/// Whether this process is held to file permissions (root is not).
#[cfg(unix)]
fn permissions_enforced(dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let probe = dir.join("probe");
    fs::create_dir_all(&probe).unwrap();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o000)).unwrap();
    let enforced = fs::read_dir(&probe).is_err();
    fs::set_permissions(&probe, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir(&probe).unwrap();
    enforced
}

#[cfg(unix)]
#[tokio::test]
async fn skipped_files_are_recorded() {
    use printdex_core::SkipReason;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;
    let f = Fx::new().await;
    if !permissions_enforced(f.dir.path()) {
        return;
    }
    let root = f.lib(&["Dragon/a.stl", "Orc/orc.stl", "Locked/b.stl"]);
    // APFS refuses names that aren't UTF-8, so only Linux gets the bad name;
    // the permission half runs on every unix.
    let non_utf8 = cfg!(target_os = "linux");
    if non_utf8 {
        fs::write(root.join(OsStr::from_bytes(b"Bad\xff.stl")), b"x").unwrap();
    }
    fs::set_permissions(root.join("Locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let lib = f.engine.add_library(&root, None).await.unwrap();
    let scanned = f.engine.rescan(lib.id, go()).await;
    fs::set_permissions(root.join("Locked"), fs::Permissions::from_mode(0o755)).unwrap();
    let summary = scanned.unwrap();
    let mut want = vec![("Locked", SkipReason::Unreadable)];
    if non_utf8 {
        want.insert(0, ("Bad\\xFF.stl", SkipReason::NonUtf8));
    }
    let n = want.len() as u64;
    assert_eq!(summary.skipped, n);
    let (total, list) = f.engine.skipped_files(lib.id, 50).await.unwrap();
    assert_eq!(total, n);
    let got: Vec<(&str, SkipReason)> = list.iter().map(|s| (s.path.as_str(), s.reason)).collect();
    assert_eq!(got, want);
    // Siblings are indexed, and the list can be cut short.
    assert_eq!(f.engine.search("dragon", 10).await.unwrap().len(), 1);
    assert_eq!(f.engine.search("orc", 10).await.unwrap().len(), 1);
    let (total, list) = f.engine.skipped_files(lib.id, 1).await.unwrap();
    assert_eq!((total, list.len()), (n, 1));
}

// APFS refuses names that aren't UTF-8 (os error 92), as in walk.rs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn skips_are_replaced_on_rescan() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = Fx::new().await;
    let root = f.lib(&["Dragon/a.stl"]);
    let bad = root.join(OsStr::from_bytes(b"Bad\xff.stl"));
    fs::write(&bad, b"x").unwrap();
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    assert_eq!(f.engine.skipped_files(lib.id, 50).await.unwrap().0, 1);
    fs::rename(&bad, root.join("Good.stl")).unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    let (total, list) = f.engine.skipped_files(lib.id, 50).await.unwrap();
    assert_eq!((total, list.len()), (0, 0));
}

// APFS refuses names that aren't UTF-8 (os error 92), as in walk.rs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn non_utf8_names_differing_in_bad_bytes_stay_apart() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = Fx::new().await;
    let root = f.lib(&["Dragon/a.stl"]);
    // Both would read "Bad\u{fffd}.stl" if converted lossily (#198).
    for name in [&b"Bad\xff.stl"[..], b"Bad\xfe.stl", b"Bad\xfe\xff.stl"] {
        fs::write(root.join(OsStr::from_bytes(name)), b"x").unwrap();
    }
    let lib = f.engine.add_library(&root, None).await.unwrap();
    let summary = f.engine.rescan(lib.id, go()).await.unwrap();
    let (total, list) = f.engine.skipped_files(lib.id, 50).await.unwrap();
    let got: Vec<&str> = list.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(got, ["Bad\\xFE.stl", "Bad\\xFE\\xFF.stl", "Bad\\xFF.stl"]);
    assert_eq!((summary.skipped, total), (3, 3));
}

// APFS refuses names that aren't UTF-8 (os error 92), as in walk.rs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn subtree_scan_replaces_only_its_own_skips() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let f = Fx::new().await;
    let root = f.lib(&["A/a.stl", "B/b.stl"]);
    let bad_a = root.join("A").join(OsStr::from_bytes(b"x\xff.stl"));
    let bad_b = root.join("B").join(OsStr::from_bytes(b"y\xff.stl"));
    fs::write(&bad_a, b"x").unwrap();
    fs::write(&bad_b, b"x").unwrap();
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    assert_eq!(f.engine.skipped_files(lib.id, 50).await.unwrap().0, 2);
    fs::remove_file(&bad_a).unwrap();
    f.engine
        .rescan_paths(lib.id, vec!["A".into()], go())
        .await
        .unwrap();
    let (total, list) = f.engine.skipped_files(lib.id, 50).await.unwrap();
    assert_eq!(total, 1);
    assert_eq!(list[0].path, "B/y\\xFF.stl");
}

async fn read_only(engine: &Engine, id: printdex_core::LibraryId) -> bool {
    let libs = engine.libraries().await.unwrap();
    libs.iter().find(|l| l.id == id).unwrap().read_only
}

#[cfg(unix)]
#[tokio::test]
async fn read_only_library_is_flagged_and_actions_refuse() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fx::new().await;
    if !permissions_enforced(f.dir.path()) {
        return;
    }
    let root = f.lib(&["Hook/hook.stl", "plain.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    assert!(!lib.read_only);
    f.engine.rescan(lib.id, go()).await.unwrap();
    assert!(!read_only(&f.engine, lib.id).await);
    let hook = f.engine.search("hook", 10).await.unwrap()[0].id;
    let plain = f.engine.search("plain", 10).await.unwrap()[0].id;

    fs::set_permissions(&root, fs::Permissions::from_mode(0o555)).unwrap();
    let scanned = f.engine.rescan(lib.id, go()).await;
    let flagged = read_only(&f.engine, lib.id).await;
    let renamed = f.engine.rename_model(plain, "other").await;
    let moved = f.engine.move_models(&[hook], lib.id, "Sub").await;
    let trashed = f.engine.trash_models(&[hook]).await;
    let left = (
        root.join("plain.stl").exists(),
        root.join("Hook/hook.stl").exists(),
        root.read_dir().unwrap().count(),
    );
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    scanned.unwrap();
    assert!(flagged, "the folder can't be written to");
    for r in [renamed, moved, trashed] {
        assert!(
            matches!(r, Err(CoreError::LibraryReadOnly(id)) if id == lib.id),
            "{r:?}"
        );
    }
    assert_eq!(left, (true, true, 2));
    // No probe file is left behind.
    assert_eq!(root.read_dir().unwrap().count(), 2);

    f.engine.rescan(lib.id, go()).await.unwrap();
    assert!(!read_only(&f.engine, lib.id).await);
    f.engine.rename_model(plain, "other").await.unwrap();
}

#[tokio::test]
async fn library_root_becomes_a_file() {
    let f = Fx::new().await;
    let root = f.lib(&["Hook/hook.stl", "Plain/plain.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    f.engine.rescan(lib.id, go()).await.unwrap();
    fs::remove_dir_all(&root).unwrap();
    fs::write(&root, b"not a folder").unwrap();
    assert_eq!(
        f.engine.library_status(lib.id).await.unwrap(),
        LibraryStatus::Offline
    );
    assert!(matches!(
        f.engine.rescan(lib.id, go()).await,
        Err(CoreError::LibraryOffline(_))
    ));
    assert!(!read_only(&f.engine, lib.id).await);
    let stats = f.engine.stats().await.unwrap();
    assert_eq!((stats.models, stats.missing_models), (2, 0));
    // The grace period never started: nothing carries a missing date.
    for q in ["hook", "plain"] {
        let h = f.engine.search(q, 10).await.unwrap();
        let d = f.engine.model(h[0].id).await.unwrap().unwrap();
        assert_eq!(d.missing_since, None, "{}", d.name);
    }
    // The folder comes back and everything is as it was.
    fs::remove_file(&root).unwrap();
    touch(&root, "Hook/hook.stl");
    touch(&root, "Plain/plain.stl");
    f.engine.rescan(lib.id, go()).await.unwrap();
    let stats = f.engine.stats().await.unwrap();
    assert_eq!((stats.models, stats.missing_models), (2, 0));
}

#[cfg(unix)]
#[tokio::test]
async fn same_folder_twice_via_symlink_is_refused() {
    let f = Fx::new().await;
    let root = f.lib(&["Hook/hook.stl"]);
    f.engine.add_library(&root, None).await.unwrap();
    let link = f.dir.path().join("link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    assert!(matches!(
        f.engine.add_library(&link, None).await,
        Err(CoreError::LibraryOverlaps { .. })
    ));
    assert_eq!(f.engine.libraries().await.unwrap().len(), 1);
}

/// A probe that fails for a reason other than permissions (a full disk)
/// says nothing about the folder: the flag stays as it was.
#[tokio::test]
async fn probe_failing_for_another_reason_keeps_the_flag() {
    use printdex_core::fsx::faults::{self, Action, Op};
    use std::io::ErrorKind;
    let f = Fx::new().await;
    let root = f.lib(&["Hook/hook.stl"]);
    let lib = f.engine.add_library(&root, None).await.unwrap();
    let _g = faults::arm(&root, Op::Write, 0, Action::Fail(ErrorKind::StorageFull));
    f.engine.rescan(lib.id, go()).await.unwrap();
    assert!(!read_only(&f.engine, lib.id).await);
    // Nothing is left behind.
    let names: Vec<_> = fs::read_dir(&root)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
}
