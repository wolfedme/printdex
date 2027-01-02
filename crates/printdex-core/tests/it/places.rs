//! Places: one folder or server for backup, sync or both.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use printdex_core::backup::secrets::{MemoryBackend, SecretBackend, Store};
use printdex_core::backup::{
    BackupConfig, BackupScope, SchedulerConfig, Target, TargetConfig, TargetSecrets,
};
use printdex_core::places::{Found, PlaceAt, PlaceInfo};
use printdex_core::sync::library_space_dir;
use printdex_core::{
    AttemptResult, BackupError, CoreError, Engine, LibraryId, ModelId, NewAttempt, PlaceError,
    PrintSettings, SyncError,
};
use tokio_util::sync::CancellationToken;

struct Pc {
    engine: Engine,
    lib: LibraryId,
}

impl Pc {
    async fn open(dir: &Path, os: Option<Arc<dyn SecretBackend>>) -> Pc {
        let root = dir.join("lib");
        for f in ["dragon/body.stl", "castle/keep.stl", "boat.stl"] {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f.as_bytes()).unwrap();
        }
        let engine = Engine::open(&dir.join("data"))
            .await
            .unwrap()
            .with_secret_store(Arc::new(Store::with_backend(os)));
        let lib = match engine.library_by_path(&root).await.unwrap() {
            Some(l) => l.id,
            None => engine.add_library(&root, None).await.unwrap().id,
        };
        engine.rescan(lib, CancellationToken::new()).await.unwrap();
        Pc { engine, lib }
    }

    async fn model(&self, name: &str) -> ModelId {
        let hits = self.engine.search(name, 10).await.unwrap();
        hits.into_iter().find(|h| h.name == name).unwrap().id
    }

    async fn note(&self, text: &str) {
        let id = self.model("dragon").await;
        self.engine.set_notes(id, text).await.unwrap();
    }

    async fn notes(&self) -> String {
        let id = self.model("dragon").await;
        self.engine.model_data(id).await.unwrap().unwrap().notes
    }

    async fn sync(&self) {
        self.engine.sync_now().await.unwrap();
        for s in self.engine.sync_status().await.unwrap() {
            assert_eq!(s.last_error, None);
        }
    }

    async fn place(&self, id: i64) -> PlaceInfo {
        let all = self.engine.places().await.unwrap();
        all.into_iter().find(|p| p.id == id).unwrap()
    }

    /// Adds `folder` with both switches on.
    async fn both(&self, folder: &Path, pass: &str) -> i64 {
        let id = self
            .engine
            .add_place(at(folder), &pw(pass), true)
            .await
            .unwrap()
            .id;
        self.engine.set_place_backup(id, true).await.unwrap();
        self.engine.set_place_sync(id, true).await.unwrap();
        id
    }

    async fn back_up(&self) {
        self.engine.backup_now(BackupScope::Data).await.unwrap();
    }
}

fn folder(path: &Path) -> Target {
    Target::Folder { path: path.into() }
}

fn at(path: &Path) -> PlaceAt {
    PlaceAt::Target(folder(path))
}

fn pw(pass: &str) -> TargetSecrets {
    TargetSecrets {
        secret: None,
        passphrase: pass.into(),
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out.sort();
    out
}

fn dirs() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let t = tempfile::tempdir().unwrap();
    let (a, b, nas) = (t.path().join("a"), t.path().join("b"), t.path().join("nas"));
    (t, a, b, nas)
}

/// The two-computer story: one place does both jobs, the second computer
/// finds both, and maintenance leaves the sync files alone.
#[tokio::test]
async fn one_place_does_both_and_a_second_computer_finds_it() {
    let (_t, a, b, nas) = dirs();
    let a = Pc::open(&a, None).await;
    let check = a.engine.test_place(&at(&nas), &pw("pw")).await.unwrap();
    assert_eq!((check.backup, check.sync), (Found::Nothing, Found::Nothing));
    let id = a.both(&nas, "pw").await;
    a.note("from a").await;
    a.sync().await;
    a.back_up().await;
    assert!(nas.join("config").is_file(), "the backup is at the top");
    assert!(nas.join("sync/space.toml").is_file());
    let p = a.place(id).await;
    assert!(p.backup && p.sync && p.encrypted && !p.missing.any());
    assert!(p.last_backup.is_some());

    let b = Pc::open(&b, None).await;
    let locked = b.engine.test_place(&at(&nas), &pw("no")).await.unwrap();
    assert_eq!((locked.backup, locked.sync), (Found::Locked, Found::Locked));
    assert!(locked.refused());
    let err = b.engine.add_place(at(&nas), &pw("no"), true).await;
    assert!(matches!(
        err,
        Err(CoreError::Backup(BackupError::WrongPassphrase))
    ));
    assert!(b.engine.places().await.unwrap().is_empty());
    let check = b.engine.test_place(&at(&nas), &pw("pw")).await.unwrap();
    assert_eq!((check.backup, check.sync), (Found::Opens, Found::Opens));
    assert_eq!(check.computers, 1);
    let idb = b
        .engine
        .add_place(at(&nas), &pw("pw"), true)
        .await
        .unwrap()
        .id;
    let started = b.engine.set_place_sync(idb, true).await.unwrap();
    assert_eq!((started.linked, started.unmatched), (1, false));
    b.sync().await;
    assert_eq!(b.notes().await, "from a");

    // Prune and check, as the scheduler runs them, with sync/ in there.
    let before = walk(&nas.join("sync"));
    let repo_opts = printdex_core::backup::RepoOptions::default();
    let (target, secrets) = (folder(&nas), pw("pw"));
    tokio::task::spawn_blocking(move || {
        let mut repo = printdex_core::backup::Repo::open(&target, &secrets, &repo_opts).unwrap();
        repo.prune().unwrap();
        repo.check(100.0).unwrap();
    })
    .await
    .unwrap();
    assert_eq!(walk(&nas.join("sync")), before);
    let snaps = a
        .engine
        .data_snapshots(&folder(&nas), &pw("pw"))
        .await
        .unwrap();
    assert_eq!(snaps.len(), 1);
}

#[tokio::test]
async fn sync_off_and_on_continues() {
    let (_t, a, b, nas) = dirs();
    let (a, b) = (Pc::open(&a, None).await, Pc::open(&b, None).await);
    let ida = a.both(&nas, "").await;
    a.sync().await;
    b.both(&nas, "").await;
    b.sync().await;
    a.engine.set_place_sync(ida, false).await.unwrap();
    a.note("while off").await;
    a.engine.sync_now().await.unwrap();
    b.sync().await;
    assert_ne!(b.notes().await, "while off");
    assert!(!a.place(ida).await.sync);
    a.engine.set_place_sync(ida, true).await.unwrap();
    a.sync().await;
    b.sync().await;
    assert_eq!(b.notes().await, "while off");
}

#[tokio::test]
async fn backup_moves_and_runs_again_at_the_new_place() {
    let (t, a, _b, nas) = dirs();
    let a = Pc::open(&a, None).await;
    let first = a.both(&nas, "").await;
    a.back_up().await;
    let old = walk(&nas);
    let usb = t.path().join("usb");
    let second = a
        .engine
        .add_place(at(&usb), &pw("x"), true)
        .await
        .unwrap()
        .id;
    tokio::time::sleep(Duration::from_millis(5)).await;
    a.engine.set_place_backup(second, true).await.unwrap();
    assert!(!a.place(first).await.backup && a.place(first).await.sync);
    assert!(a.place(second).await.last_backup.is_none());
    let _s = a.engine.start_backup_scheduler_with(SchedulerConfig {
        tick: Duration::from_millis(50),
        launch_grace: 0,
    });
    for _ in 0..200 {
        if a.place(second).await.last_backup.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        usb.join("config").is_file(),
        "the scheduler backed up there"
    );
    for f in old {
        assert!(f.exists(), "{} was removed", f.display());
    }
}

#[tokio::test]
async fn a_library_place_syncs_but_never_backs_up() {
    let (_t, a, _b, _nas) = dirs();
    let root = a.join("lib");
    let a = Pc::open(&a, None).await;
    let id = a
        .engine
        .add_place(PlaceAt::Library(a.lib), &pw(""), true)
        .await
        .unwrap()
        .id;
    let err = a.engine.set_place_backup(id, true).await;
    assert!(matches!(
        err,
        Err(CoreError::Place(PlaceError::BackupInLibrary))
    ));
    let s = a.engine.set_place_sync(id, true).await.unwrap();
    assert_eq!(s.linked, 1);
    a.sync().await;
    assert!(library_space_dir(&root).join("space.toml").is_file());
    let again = a
        .engine
        .add_place(PlaceAt::Library(a.lib), &pw(""), true)
        .await;
    assert!(matches!(
        again,
        Err(CoreError::Place(PlaceError::AlreadyAdded))
    ));
}

/// Computer B has the old passphrase stored: after a restart it asks once,
/// and nothing is lost.
#[tokio::test]
async fn passphrase_changes_for_both_jobs_and_other_computers_ask_once() {
    let (_t, a, b_dir, nas) = dirs();
    let os: Arc<dyn SecretBackend> = Arc::new(MemoryBackend::default());
    let a = Pc::open(&a, None).await;
    let id = a.both(&nas, "").await;
    a.note("one").await;
    a.sync().await;
    a.back_up().await;
    let b = Pc::open(&b_dir, Some(os.clone())).await;
    let idb = b.both(&nas, "").await;
    b.sync().await;
    drop(b);

    for new in ["first", "second", "", "third"] {
        a.engine
            .change_place_passphrase(id, new, true)
            .await
            .unwrap();
        let c = a.engine.test_place(&at(&nas), &pw(new)).await.unwrap();
        assert_eq!((c.backup, c.sync), (Found::Opens, Found::Opens), "{new:?}");
        assert_eq!(a.place(id).await.encrypted, !new.is_empty());
        a.note(new).await;
        a.sync().await;
        a.back_up().await;
    }

    let b = Pc::open(&b_dir, Some(os)).await;
    b.engine.sync_now().await.unwrap();
    assert!(b.place(idb).await.missing.any());
    let wrong = b.engine.unlock_place(idb, None, Some("first"), true).await;
    assert!(wrong.is_err());
    b.engine
        .unlock_place(idb, None, Some("third"), true)
        .await
        .unwrap();
    let old_failure = b.place(idb).await.space.unwrap().last_error;
    assert_eq!(old_failure, None, "shown after it was solved");
    b.sync().await;
    assert_eq!(b.notes().await, "third");
    b.back_up().await;
    assert!(!b.place(idb).await.missing.any());
}

/// The backup step fails (its key folder can't be written): sync goes back
/// too, and both still open with the old passphrase.
#[cfg(unix)]
#[tokio::test]
async fn a_half_failed_passphrase_change_keeps_the_old_one() {
    let (_t, a, _b, nas) = dirs();
    let a = Pc::open(&a, None).await;
    let id = a.both(&nas, "old").await;
    a.sync().await;
    a.back_up().await;
    // Not a permission: tests may run as root. A file in its place fails.
    let keys = nas.join("keys");
    let aside = nas.join("keys-aside");
    let key = walk(&keys).remove(0);
    let bytes = fs::read(&key).unwrap();
    fs::rename(&keys, &aside).unwrap();
    fs::write(&keys, b"").unwrap();
    assert!(
        a.engine
            .change_place_passphrase(id, "new", true)
            .await
            .is_err()
    );
    fs::remove_file(&keys).unwrap();
    fs::rename(&aside, &keys).unwrap();
    assert_eq!(fs::read(&key).unwrap(), bytes);
    let c = a.engine.test_place(&at(&nas), &pw("old")).await.unwrap();
    assert_eq!((c.backup, c.sync), (Found::Opens, Found::Opens));
    a.sync().await;
    a.back_up().await;
}

#[tokio::test]
async fn an_address_without_the_data_needs_a_fresh_start() {
    let (t, a, _b, nas) = dirs();
    let a = Pc::open(&a, None).await;
    let id = a.both(&nas, "pw").await;
    a.sync().await;
    a.back_up().await;
    let empty = t.path().join("empty");
    let err = a
        .engine
        .edit_place(id, folder(&empty), None, true, false)
        .await;
    assert!(matches!(
        err,
        Err(CoreError::Place(PlaceError::NothingThere))
    ));
    assert_eq!(a.place(id).await.location, nas.display().to_string());
    // Moved by hand: found, nothing starts over.
    let moved = t.path().join("moved");
    fs::rename(&nas, &moved).unwrap();
    a.engine
        .edit_place(id, folder(&moved), None, true, false)
        .await
        .unwrap();
    a.note("after the move").await;
    a.sync().await;
    a.back_up().await;
    assert!(!nas.exists());
    a.engine
        .edit_place(id, folder(&empty), None, true, true)
        .await
        .unwrap();
    a.sync().await;
    a.back_up().await;
    assert!(empty.join("config").is_file() && empty.join("sync/space.toml").is_file());
    let p = a.place(id).await;
    assert_eq!(p.space.unwrap().libraries.len(), 1);
}

#[tokio::test]
async fn removing_a_place_keeps_its_files() {
    let (_t, a, _b, nas) = dirs();
    let os = Arc::new(MemoryBackend::default());
    let a = Pc::open(&a, Some(os.clone())).await;
    let id = a.both(&nas, "pw").await;
    a.sync().await;
    a.back_up().await;
    let files = walk(&nas);
    a.engine.remove_place(id).await.unwrap();
    assert!(a.engine.places().await.unwrap().is_empty());
    assert!(a.engine.backup_config().await.unwrap().targets.is_empty());
    assert!(a.engine.sync_status().await.unwrap().is_empty());
    assert!(os.values().is_empty());
    assert_eq!(walk(&nas), files);
}

/// Backup and sync set up separately, as before places.
async fn separate(a: &Pc, nas: &Path, backup: &str, sync: &str) {
    let saved = a
        .engine
        .configure_backup(BackupConfig {
            targets: vec![TargetConfig {
                id: 0,
                target: folder(nas),
                encrypted: !backup.is_empty(),
            }],
            ..BackupConfig::default()
        })
        .await
        .unwrap();
    a.engine
        .set_target_secrets(saved.targets[0].id, &pw(backup), true);
    a.engine
        .add_target_space(folder(nas), &TargetSecrets::default(), sync, true)
        .await
        .unwrap();
}

#[tokio::test]
async fn separate_setups_join_only_with_the_same_passphrase() {
    for (backup, sync, places) in [
        ("", "", 1),
        ("pw", "pw", 1),
        ("pw", "other", 2),
        ("pw", "", 2),
    ] {
        let (_t, a, _b, nas) = dirs();
        let a = Pc::open(&a, None).await;
        separate(&a, &nas, backup, sync).await;
        let space = a.engine.sync_status().await.unwrap().remove(0);
        a.engine.link_library(space.id, a.lib, None).await.unwrap();
        for _ in 0..2 {
            a.engine.carry_over_places().await.unwrap();
            let all = a.engine.places().await.unwrap();
            assert_eq!(all.len(), places, "{backup:?} {sync:?}");
            assert!(all.iter().any(|p| p.backup) && all.iter().any(|p| p.sync));
            assert!(all.iter().all(|p| !p.missing.any()));
        }
        a.back_up().await;
        a.sync().await;
    }
}

/// A passphrase given for data that has none is told apart from a wrong one.
#[tokio::test]
async fn data_without_a_passphrase_is_recognised() {
    let (_t, a, b, nas) = dirs();
    let a = Pc::open(&a, None).await;
    a.both(&nas, "").await;
    a.back_up().await;
    a.sync().await;
    let b = Pc::open(&b, None).await;
    let c = b.engine.test_place(&at(&nas), &pw("new")).await.unwrap();
    assert_eq!((c.backup, c.sync), (Found::Plain, Found::Plain));
    assert!(
        b.engine
            .add_place(at(&nas), &pw("new"), true)
            .await
            .is_err()
    );
    b.engine.add_place(at(&nas), &pw(""), true).await.unwrap();
}

#[tokio::test]
async fn sync_switched_off_as_a_whole_stays_off() {
    let (_t, a, _b, nas) = dirs();
    let a = Pc::open(&a, None).await;
    separate(&a, &nas, "", "").await;
    a.engine.set_sync_enabled(false).await.unwrap();
    a.engine.carry_over_places().await.unwrap();
    let all = a.engine.places().await.unwrap();
    assert_eq!(all.len(), 1);
    assert!(all[0].backup && !all[0].sync && all[0].space.is_some());
    a.engine.set_place_sync(all[0].id, true).await.unwrap();
    a.engine.carry_over_places().await.unwrap();
    assert!(a.place(all[0].id).await.sync);
}

/// `space.toml` of an encrypted space in format 1: the stretched passphrase
/// is the key.
fn v1_space_file(pass: &str) -> String {
    use printdex_core::sync::crypto::{KdfParams, check_value, derive};
    let kdf = KdfParams {
        log_n: 4,
        ..KdfParams::generate()
    };
    let check = check_value(&derive(pass, &kdf).unwrap()).unwrap();
    format!(
        "format = 1\nspace_id = \"0193a5b0-0000-7000-8000-000000000001\"\ncreated_at = 1\n\
         check = \"{check}\"\n[kdf]\nsalt = \"{}\"\nlog_n = 4\nr = 8\np = 1\n",
        kdf.salt
    )
}

/// Sync data written by Printdex 0.3: no wrapped key, files at the top.
#[tokio::test]
async fn older_sync_data_gains_and_changes_a_passphrase() {
    for old in ["", "old"] {
        let (t, a, b, nas) = dirs();
        let (a, b) = (Pc::open(&a, None).await, Pc::open(&b, None).await);
        fs::create_dir_all(&nas).unwrap();
        let space = if old.is_empty() {
            "format = 1\nspace_id = \"0193a5b0-0000-7000-8000-000000000001\"\ncreated_at = 1\n"
                .to_owned()
        } else {
            v1_space_file(old)
        };
        fs::write(nas.join("space.toml"), space).unwrap();
        for pc in [&a, &b] {
            let id = pc
                .engine
                .add_place(at(&nas), &pw(old), true)
                .await
                .unwrap()
                .id;
            pc.engine.set_place_sync(id, true).await.unwrap();
            pc.sync().await;
        }
        a.note("written before").await;
        let photo = t.path().join("p.png");
        image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]))
            .save(&photo)
            .unwrap();
        let model = a.model("dragon").await;
        let attempt = a
            .engine
            .log_attempt(
                model,
                &NewAttempt {
                    printed_at: 1_000,
                    result: AttemptResult::Success,
                    settings: PrintSettings::default(),
                    duration_min: None,
                    notes: String::new(),
                    parts: Vec::new(),
                    spools: Vec::new(),
                    queue_count: false,
                    sliced_from: None,
                },
            )
            .await
            .unwrap();
        a.engine.add_photo(attempt, &photo).await.unwrap();
        a.sync().await;
        let id = a.engine.places().await.unwrap()[0].id;
        a.engine
            .change_place_passphrase(id, "new", true)
            .await
            .unwrap();
        assert!(!nas.join("sync").exists(), "it stays where it is");
        a.sync().await;
        // B first reads everything now: old files and new ones.
        b.engine.sync_now().await.unwrap();
        let idb = b.engine.places().await.unwrap()[0].id;
        if b.place(idb).await.missing.any() {
            b.engine
                .unlock_place(idb, None, Some("new"), true)
                .await
                .unwrap();
        }
        b.sync().await;
        assert_eq!(b.notes().await, "written before", "{old:?}");
        let data = b
            .engine
            .model_data(b.model("dragon").await)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(data.attempts[0].photos.len(), 1, "{old:?}");
        let c = b.engine.test_place(&at(&nas), &pw("")).await.unwrap();
        assert_eq!(c.sync, Found::Locked);
        let e = b.engine.unlock_space(1, "bad", true).await;
        assert!(matches!(
            e,
            Err(CoreError::Sync(SyncError::WrongPassphrase))
        ));
    }
}
