//! Slicer preset history through the engine: capture, deletion, alerts,
//! restore, and data backups (slicer presets design).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use printdex_core::Engine;
use printdex_core::db::presets::{AlertKind, PresetFilter};
use printdex_core::presets::{Os, PresetEnv, Slicer};

pub(crate) struct Fx {
    pub dir: tempfile::TempDir,
    pub engine: Engine,
}

impl Fx {
    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    /// `~/.config/BambuStudio`.
    pub fn bambu(&self) -> PathBuf {
        self.home().join(".config/BambuStudio")
    }
    pub fn orca(&self) -> PathBuf {
        self.home().join(".config/OrcaSlicer")
    }
}

pub(crate) async fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    engine.set_preset_env(PresetEnv {
        home: Some(home),
        appdata: None,
        os: Os::Linux,
        running: Some(BTreeSet::new()),
    });
    Fx { dir, engine }
}

pub(crate) fn preset_json(name: &str, extra: &str) -> String {
    format!(
        r#"{{"name":"{name}","inherits":"Bambu PLA Basic @BBL X1C","version":"2.0.0.0"{extra}}}"#
    )
}

/// Writes `<root>/user/<account>/<kind>/<rel>.json` (and `.info`).
pub(crate) fn write_preset(
    root: &Path,
    account: &str,
    kind: &str,
    rel: &str,
    json: &str,
    info: Option<&str>,
) -> PathBuf {
    let file = root
        .join("user")
        .join(account)
        .join(kind)
        .join(format!("{rel}.json"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, json).unwrap();
    if let Some(info) = info {
        fs::write(file.with_extension("info"), info).unwrap();
    }
    file
}

pub(crate) fn set_mtime(file: &Path, secs_ago: u64) {
    let f = fs::File::options().write(true).open(file).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs_ago))
        .unwrap();
}

async fn all(engine: &Engine) -> Vec<printdex_core::db::presets::PresetListRow> {
    engine.presets(&PresetFilter::default()).await.unwrap()
}

#[tokio::test]
async fn first_capture_records_every_preset() {
    let fx = fx().await;
    write_preset(
        &fx.bambu(),
        "default",
        "filament",
        "My PLA",
        &preset_json("My PLA", ""),
        Some("sync_info = \n"),
    );
    write_preset(
        &fx.orca(),
        "default",
        "process",
        "0.2 fine",
        &preset_json("0.2 fine", ""),
        None,
    );
    write_preset(
        &fx.orca(),
        "default",
        "machine",
        "sub/My X1C",
        &preset_json("My X1C", ""),
        None,
    );
    let s = fx.engine.capture_presets().await.unwrap();
    assert_eq!(s.new_versions, 3);
    let rows = all(&fx.engine).await;
    let names: BTreeSet<_> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, BTreeSet::from(["My PLA", "0.2 fine", "My X1C"]));
    let x1c = rows.iter().find(|r| r.name == "My X1C").unwrap();
    assert_eq!(x1c.rel_path, "sub/My X1C");
    assert_eq!(x1c.slicer, Slicer::OrcaSlicer);
    let roots = fx.engine.preset_roots().await.unwrap();
    assert_eq!(roots.len(), 2);
}

#[tokio::test]
async fn edit_makes_a_version_identical_rewrite_does_not() {
    let fx = fx().await;
    let file = write_preset(
        &fx.bambu(),
        "default",
        "filament",
        "My PLA",
        &preset_json("My PLA", ""),
        None,
    );
    fx.engine.capture_presets().await.unwrap();
    set_mtime(&file, 0);
    fs::write(&file, preset_json("My PLA", "")).unwrap();
    assert_eq!(fx.engine.capture_presets().await.unwrap().new_versions, 0);
    fs::write(
        &file,
        preset_json("My PLA", r#","nozzle_temperature":["215"]"#),
    )
    .unwrap();
    set_mtime(&file, 0);
    assert_eq!(fx.engine.capture_presets().await.unwrap().new_versions, 1);
    let row = &all(&fx.engine).await[0];
    assert_eq!(row.versions, 2);
    let versions = fx.engine.preset_history(row.id).await.unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[1].changes[0].key, "nozzle_temperature");
    assert_eq!(versions[1].changes[0].new.as_deref(), Some("215"));
}

#[tokio::test]
async fn half_written_json_is_skipped_not_deleted() {
    let fx = fx().await;
    let file = write_preset(
        &fx.bambu(),
        "default",
        "filament",
        "My PLA",
        &preset_json("My PLA", ""),
        None,
    );
    fx.engine.capture_presets().await.unwrap();
    fs::write(&file, r#"{"name":"My PL"#).unwrap();
    let s = fx.engine.capture_presets().await.unwrap();
    assert_eq!((s.new_versions, s.deleted), (0, 0));
    let row = &all(&fx.engine).await[0];
    assert_eq!((row.versions, row.deleted_at), (1, None));
}

#[tokio::test]
async fn delete_keeps_history() {
    let fx = fx().await;
    let file = write_preset(
        &fx.bambu(),
        "default",
        "filament",
        "My PLA",
        &preset_json("My PLA", ""),
        None,
    );
    fx.engine.capture_presets().await.unwrap();
    fs::remove_file(&file).unwrap();
    assert_eq!(fx.engine.capture_presets().await.unwrap().deleted, 1);
    let row = &all(&fx.engine).await[0];
    assert!(row.deleted_at.is_some());
    assert_eq!(row.versions, 1);
    assert!(
        fx.engine.preset_alerts().await.unwrap().is_empty(),
        "one delete is no alert"
    );
}

#[tokio::test]
async fn three_deletes_open_one_alert() {
    let fx = fx().await;
    let files: Vec<_> = ["A", "B", "C"]
        .iter()
        .map(|n| write_preset(&fx.bambu(), "123", "filament", n, &preset_json(n, ""), None))
        .collect();
    fx.engine.capture_presets().await.unwrap();
    let mut events = fx.engine.subscribe();
    for f in &files {
        fs::remove_file(f).unwrap();
    }
    fx.engine.capture_presets().await.unwrap();
    fx.engine.capture_presets().await.unwrap();
    let alerts = fx.engine.preset_alerts().await.unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].kind, AlertKind::Deleted);
    assert_eq!(alerts[0].presets.len(), 3);
    assert_eq!(alerts[0].from_account.as_deref(), Some("123"));
    let mut raised = 0;
    while let Ok(e) = events.try_recv() {
        if matches!(e, printdex_core::events::EngineEvent::PresetAlert(_)) {
            raised += 1;
        }
    }
    assert_eq!(raised, 1);
    // They come back: the alert closes.
    for (f, n) in files.iter().zip(["A", "B", "C"]) {
        fs::write(f, preset_json(n, "")).unwrap();
    }
    fx.engine.capture_presets().await.unwrap();
    assert!(fx.engine.preset_alerts().await.unwrap().is_empty());
}

#[tokio::test]
async fn account_switch_opens_left_behind() {
    let fx = fx().await;
    for n in ["A", "B"] {
        let f = write_preset(
            &fx.orca(),
            "1509812367",
            "filament",
            n,
            &preset_json(n, ""),
            None,
        );
        set_mtime(&f, 3600);
    }
    fx.engine.capture_presets().await.unwrap();
    write_preset(
        &fx.orca(),
        "6b89c630-39bb-42cb-a1f0-476bef493c06",
        "filament",
        "A",
        &preset_json("A", ""),
        None,
    );
    fx.engine.capture_presets().await.unwrap();
    let alerts = fx.engine.preset_alerts().await.unwrap();
    assert_eq!(alerts.len(), 1);
    let a = &alerts[0];
    assert_eq!(a.kind, AlertKind::LeftBehind);
    assert_eq!(a.from_account.as_deref(), Some("1509812367"));
    assert_eq!(
        a.to_account.as_deref(),
        Some("6b89c630-39bb-42cb-a1f0-476bef493c06")
    );
    assert_eq!(a.presets.len(), 1);
    fx.engine.capture_presets().await.unwrap();
    assert_eq!(
        fx.engine.preset_alerts().await.unwrap().len(),
        1,
        "raised once"
    );
}

#[tokio::test]
async fn dismissed_left_behind_stays_dismissed() {
    let fx = fx().await;
    for n in ["A", "B"] {
        let f = write_preset(
            &fx.orca(),
            "1509812367",
            "filament",
            n,
            &preset_json(n, ""),
            None,
        );
        set_mtime(&f, 3600);
    }
    fx.engine.capture_presets().await.unwrap();
    write_preset(
        &fx.orca(),
        "6b89c630-39bb-42cb-a1f0-476bef493c06",
        "filament",
        "A",
        &preset_json("A", ""),
        None,
    );
    fx.engine.capture_presets().await.unwrap();
    let a = fx.engine.preset_alerts().await.unwrap().remove(0);
    fx.engine.dismiss_preset_alert(a.id).await.unwrap();
    fx.engine.capture_presets().await.unwrap();
    assert!(
        fx.engine.preset_alerts().await.unwrap().is_empty(),
        "the same presets don't raise it again"
    );
}

#[tokio::test]
async fn empty_new_account_folder_opens_left_behind() {
    let fx = fx().await;
    for n in ["A", "B"] {
        let f = write_preset(
            &fx.orca(),
            "1509812367",
            "filament",
            n,
            &preset_json(n, ""),
            None,
        );
        set_mtime(&f, 3600);
    }
    fx.engine.capture_presets().await.unwrap();
    // Signing in to OrcaCloud makes a new, empty account folder.
    fs::create_dir_all(
        fx.orca()
            .join("user/6b89c630-39bb-42cb-a1f0-476bef493c06/filament"),
    )
    .unwrap();
    fx.engine.capture_presets().await.unwrap();
    let alerts = fx.engine.preset_alerts().await.unwrap();
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    assert_eq!(alerts[0].kind, AlertKind::LeftBehind);
    assert_eq!(alerts[0].presets.len(), 2);
    assert_eq!(
        alerts[0].to_account.as_deref(),
        Some("6b89c630-39bb-42cb-a1f0-476bef493c06")
    );
}

#[tokio::test]
async fn removed_config_folder_marks_root_gone_not_deleted() {
    let fx = fx().await;
    for n in ["A", "B", "C"] {
        write_preset(
            &fx.bambu(),
            "default",
            "filament",
            n,
            &preset_json(n, ""),
            None,
        );
    }
    fx.engine.capture_presets().await.unwrap();
    fs::remove_dir_all(fx.bambu()).unwrap();
    let s = fx.engine.capture_presets().await.unwrap();
    assert_eq!((s.deleted, s.roots_gone), (0, 1));
    assert!(all(&fx.engine).await.iter().all(|r| r.deleted_at.is_none()));
    let alerts = fx.engine.preset_alerts().await.unwrap();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0].kind, AlertKind::RootGone);
    assert_eq!(alerts[0].presets.len(), 3);
    let root = &fx.engine.preset_roots().await.unwrap()[0];
    assert!(root.gone);
    fx.engine.capture_presets().await.unwrap();
    assert_eq!(
        fx.engine.preset_alerts().await.unwrap().len(),
        1,
        "raised once"
    );
}

#[tokio::test]
async fn user_added_root_gone_has_no_alert() {
    let fx = fx().await;
    let portable = fx.dir.path().join("usb/OrcaSlicer");
    write_preset(
        &portable,
        "default",
        "filament",
        "A",
        &preset_json("A", ""),
        None,
    );
    fx.engine
        .add_preset_root(portable.clone(), Slicer::OrcaSlicer)
        .await
        .unwrap();
    fx.engine.capture_presets().await.unwrap();
    assert_eq!(all(&fx.engine).await.len(), 1);
    fs::remove_dir_all(&portable).unwrap();
    let s = fx.engine.capture_presets().await.unwrap();
    assert_eq!((s.deleted, s.roots_gone), (0, 1));
    assert!(fx.engine.preset_alerts().await.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn oversized_and_symlinked_files_are_skipped() {
    let fx = fx().await;
    let real = write_preset(
        &fx.bambu(),
        "default",
        "filament",
        "A",
        &preset_json("A", ""),
        None,
    );
    std::os::unix::fs::symlink(&real, real.with_file_name("Link.json")).unwrap();
    let big = format!(
        r#"{{"name":"Big","version":"1","x":"{}"}}"#,
        "x".repeat(5 * 1024 * 1024)
    );
    write_preset(&fx.bambu(), "default", "filament", "Big", &big, None);
    fx.engine.capture_presets().await.unwrap();
    let names: Vec<_> = all(&fx.engine).await.into_iter().map(|r| r.name).collect();
    assert_eq!(names, vec!["A"]);
}

#[tokio::test]
async fn watcher_captures_an_edit_within_debounce() {
    let fx = fx().await;
    let file = write_preset(
        &fx.bambu(),
        "default",
        "filament",
        "My PLA",
        &preset_json("My PLA", ""),
        None,
    );
    let mut events = fx.engine.subscribe();
    let watch = fx
        .engine
        .start_preset_watch_with(printdex_core::presets_api::PresetWatchConfig {
            interval: Duration::from_secs(3600),
            debounce: Duration::from_millis(100),
        });
    // The first pass runs at start.
    let first = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(printdex_core::events::EngineEvent::PresetsChanged) = events.recv().await {
                break;
            }
        }
    })
    .await;
    assert!(first.is_ok(), "first pass");
    fs::write(&file, preset_json("My PLA", r#","x":"1""#)).unwrap();
    let edited = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(printdex_core::events::EngineEvent::PresetsChanged) = events.recv().await {
                break;
            }
        }
    })
    .await;
    assert!(edited.is_ok(), "edit captured");
    assert_eq!(all(&fx.engine).await[0].versions, 2);
    watch.stop().await;
}

mod restore {
    use super::*;
    use printdex_core::CoreError;
    use printdex_core::presets::parse_info;
    use printdex_core::presets_api::RestoreTarget;

    const INFO: &str =
        "sync_info = \nuser_id = 123\nsetting_id = PFUS1\nbase_id = GFSA04\nupdated_time = 5\n";

    async fn deleted_one(
        fx: &Fx,
        name: &str,
    ) -> (PathBuf, printdex_core::db::presets::PresetListRow) {
        let file = write_preset(
            &fx.bambu(),
            "123",
            "filament",
            name,
            &preset_json(name, ""),
            Some(INFO),
        );
        fx.engine.capture_presets().await.unwrap();
        fs::remove_file(&file).unwrap();
        fs::remove_file(file.with_extension("info")).unwrap();
        fx.engine.capture_presets().await.unwrap();
        let row = all(&fx.engine)
            .await
            .into_iter()
            .find(|r| r.name == name)
            .unwrap();
        (file, row)
    }

    #[tokio::test]
    async fn restore_version_writes_json_and_cleared_info() {
        let fx = fx().await;
        let (file, row) = deleted_one(&fx, "My PLA").await;
        let v = fx.engine.preset_history(row.id).await.unwrap()[0].id;
        let out = fx
            .engine
            .restore_preset_version(v, RestoreTarget::Original)
            .await
            .unwrap();
        assert_eq!(out.written, vec![file.clone()]);
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            preset_json("My PLA", "")
        );
        let info = parse_info(&fs::read_to_string(file.with_extension("info")).unwrap());
        assert_eq!(
            (info.setting_id.as_str(), info.sync_info.as_str()),
            ("", "")
        );
        assert_eq!(
            (info.user_id.as_str(), info.base_id.as_str()),
            ("123", "GFSA04")
        );
        let row = all(&fx.engine).await.into_iter().next().unwrap();
        assert_eq!(row.deleted_at, None);
        // The next pass sees nothing new: the restore was recorded.
        assert_eq!(fx.engine.capture_presets().await.unwrap().new_versions, 0);
    }

    #[tokio::test]
    async fn restore_refused_while_slicer_runs() {
        let fx = fx().await;
        let (file, row) = deleted_one(&fx, "My PLA").await;
        fx.engine.set_preset_env(PresetEnv {
            home: Some(fx.home()),
            appdata: None,
            os: Os::Linux,
            running: Some(BTreeSet::from([Slicer::BambuStudio])),
        });
        let err = fx
            .engine
            .restore_deleted(vec![row.id], RestoreTarget::Original)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CoreError::SlicerRunning(Slicer::BambuStudio)),
            "{err:?}"
        );
        assert_eq!(err.to_string(), "Close Bambu Studio to restore");
        assert!(!file.exists());
    }

    #[tokio::test]
    async fn restore_over_changed_file_captures_it_first() {
        let fx = fx().await;
        let file = write_preset(
            &fx.bambu(),
            "123",
            "filament",
            "My PLA",
            &preset_json("My PLA", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        let id = all(&fx.engine).await[0].id;
        let first = fx.engine.preset_history(id).await.unwrap()[0].id;
        // Changed after the last pass.
        let newer = preset_json("My PLA", r#","temp":"230""#);
        fs::write(&file, &newer).unwrap();
        let out = fx
            .engine
            .restore_preset_version(first, RestoreTarget::Original)
            .await
            .unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            preset_json("My PLA", "")
        );
        assert_eq!(
            fx.engine.preset_history(id).await.unwrap().len(),
            3,
            "first, newer, restored"
        );
        fx.engine.undo_preset_restore(out.undo).await.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);
    }

    #[tokio::test]
    async fn restore_deleted_batch_closes_alert() {
        let fx = fx().await;
        let files: Vec<_> = ["A", "B", "C"]
            .iter()
            .map(|n| write_preset(&fx.bambu(), "123", "filament", n, &preset_json(n, ""), None))
            .collect();
        fx.engine.capture_presets().await.unwrap();
        for f in &files {
            fs::remove_file(f).unwrap();
        }
        fx.engine.capture_presets().await.unwrap();
        let alert = fx.engine.preset_alerts().await.unwrap().remove(0);
        let out = fx
            .engine
            .restore_deleted(alert.presets.clone(), RestoreTarget::Original)
            .await
            .unwrap();
        assert_eq!(out.written.len(), 3);
        assert!(files.iter().all(|f| f.exists()));
        assert!(fx.engine.preset_alerts().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn restore_into_other_account() {
        let fx = fx().await;
        for n in ["A", "B"] {
            let f = write_preset(
                &fx.orca(),
                "1509812367",
                "filament",
                n,
                &preset_json(n, ""),
                Some(INFO),
            );
            set_mtime(&f, 3600);
        }
        fx.engine.capture_presets().await.unwrap();
        let uuid = "6b89c630-39bb-42cb-a1f0-476bef493c06";
        write_preset(
            &fx.orca(),
            uuid,
            "filament",
            "A",
            &preset_json("A", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        let alert = fx.engine.preset_alerts().await.unwrap().remove(0);
        fx.engine
            .restore_deleted(alert.presets.clone(), RestoreTarget::Account(uuid.into()))
            .await
            .unwrap();
        let b = fx.orca().join("user").join(uuid).join("filament/B.json");
        assert!(b.exists());
        let info = parse_info(&fs::read_to_string(b.with_extension("info")).unwrap());
        assert_eq!(info.user_id, uuid);
        assert!(
            fx.engine.preset_alerts().await.unwrap().is_empty(),
            "left-behind alert closes"
        );
        let err = fx
            .engine
            .restore_deleted(alert.presets.clone(), RestoreTarget::Account("../x".into()))
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::PresetInvalid(_)), "{err:?}");
    }

    #[tokio::test]
    async fn undo_puts_back_previous_version() {
        let fx = fx().await;
        let file = write_preset(
            &fx.bambu(),
            "123",
            "filament",
            "A",
            &preset_json("A", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        fs::write(&file, preset_json("A", r#","x":"2""#)).unwrap();
        set_mtime(&file, 0);
        fx.engine.capture_presets().await.unwrap();
        let id = all(&fx.engine).await[0].id;
        let first = fx.engine.preset_history(id).await.unwrap()[0].id;
        let out = fx
            .engine
            .restore_preset_version(first, RestoreTarget::Original)
            .await
            .unwrap();
        fx.engine.undo_preset_restore(out.undo).await.unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            preset_json("A", r#","x":"2""#)
        );
    }

    /// Uses the real system trash, like `file_ops::trash_then_undo_restores`.
    #[tokio::test]
    async fn undo_trashes_a_new_file() {
        let fx = fx().await;
        let (file, row) = deleted_one(&fx, "A").await;
        let out = fx
            .engine
            .restore_deleted(vec![row.id], RestoreTarget::Original)
            .await
            .unwrap();
        fx.engine.undo_preset_restore(out.undo).await.unwrap();
        assert!(!file.exists());
        assert!(fx.engine.preset_alerts().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn undo_leaves_a_file_changed_since() {
        let fx = fx().await;
        let (file, row) = deleted_one(&fx, "A").await;
        let out = fx
            .engine
            .restore_deleted(vec![row.id], RestoreTarget::Original)
            .await
            .unwrap();
        fs::write(&file, preset_json("A", r#","edited":"1""#)).unwrap();
        fx.engine.undo_preset_restore(out.undo).await.unwrap();
        assert!(file.exists(), "the user's edit is never removed");
    }

    #[tokio::test]
    async fn undo_refused_while_slicer_runs() {
        let fx = fx().await;
        let file = write_preset(
            &fx.bambu(),
            "123",
            "filament",
            "A",
            &preset_json("A", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        fs::write(&file, preset_json("A", r#","x":"2""#)).unwrap();
        set_mtime(&file, 0);
        fx.engine.capture_presets().await.unwrap();
        let id = all(&fx.engine).await[0].id;
        let first = fx.engine.preset_history(id).await.unwrap()[0].id;
        let out = fx
            .engine
            .restore_preset_version(first, RestoreTarget::Original)
            .await
            .unwrap();
        fx.engine.set_preset_env(PresetEnv {
            home: Some(fx.home()),
            appdata: None,
            os: Os::Linux,
            running: Some(BTreeSet::from([Slicer::BambuStudio])),
        });
        let err = fx.engine.undo_preset_restore(out.undo).await.unwrap_err();
        assert!(
            matches!(err, CoreError::SlicerRunning(Slicer::BambuStudio)),
            "{err:?}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), preset_json("A", ""));
    }

    #[tokio::test]
    async fn restore_into_a_gone_folder_is_refused() {
        let fx = fx().await;
        let file = write_preset(
            &fx.bambu(),
            "123",
            "filament",
            "A",
            &preset_json("A", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        fs::remove_dir_all(fx.bambu().join("user")).unwrap();
        fx.engine.capture_presets().await.unwrap();
        let id = all(&fx.engine).await[0].id;
        let v = fx.engine.preset_history(id).await.unwrap()[0].id;
        let err = fx
            .engine
            .restore_preset_version(v, RestoreTarget::Original)
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::PresetFolderGone(_)), "{err:?}");
        assert!(!file.exists());
        assert!(!fx.bambu().join("user").exists(), "not recreated");
    }

    #[tokio::test]
    async fn odd_names_round_trip() {
        let fx = fx().await;
        let rel = "PLA @Bambu Lab X1C 0.4 nozzle (2)";
        let (file, row) = deleted_one(&fx, rel).await;
        assert_eq!(row.rel_path, rel);
        fx.engine
            .restore_deleted(vec![row.id], RestoreTarget::Original)
            .await
            .unwrap();
        assert!(file.exists());
    }
}

mod new_computer {
    use super::*;

    fn env(home: PathBuf) -> PresetEnv {
        PresetEnv {
            home: Some(home),
            appdata: None,
            os: Os::Linux,
            running: Some(BTreeSet::new()),
        }
    }

    #[tokio::test]
    async fn old_root_repoints_to_detected_root_and_shows_deleted() {
        let fx = fx().await;
        for n in ["A", "B", "C"] {
            write_preset(
                &fx.bambu(),
                "default",
                "filament",
                n,
                &preset_json(n, ""),
                None,
            );
        }
        fx.engine.capture_presets().await.unwrap();
        // The new computer: another home, the slicer freshly installed.
        fs::remove_dir_all(fx.home()).unwrap();
        let home2 = fx.dir.path().join("home2");
        let bambu2 = home2.join(".config/BambuStudio");
        fs::create_dir_all(bambu2.join("user/default")).unwrap();
        fx.engine.set_preset_env(env(home2));
        fx.engine.capture_presets().await.unwrap();
        let roots = fx.engine.preset_roots().await.unwrap();
        assert_eq!(roots.len(), 1, "{roots:?}");
        assert_eq!(roots[0].path, bambu2);
        assert!(!roots[0].gone);
        let rows = all(&fx.engine).await;
        assert!(rows.iter().all(|r| r.deleted_at.is_some()));
        let ids = rows.iter().map(|r| r.id).collect();
        fx.engine
            .restore_deleted(ids, printdex_core::presets_api::RestoreTarget::Original)
            .await
            .unwrap();
        assert!(bambu2.join("user/default/filament/B.json").exists());
    }

    #[tokio::test]
    async fn missing_account_restores_into_active_account() {
        let fx = fx().await;
        write_preset(
            &fx.bambu(),
            "111",
            "filament",
            "A",
            &preset_json("A", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        fs::remove_dir_all(fx.bambu().join("user/111")).unwrap();
        write_preset(
            &fx.bambu(),
            "222",
            "process",
            "P",
            &preset_json("P", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        let a = all(&fx.engine)
            .await
            .into_iter()
            .find(|r| r.name == "A")
            .unwrap();
        fx.engine
            .restore_deleted(
                vec![a.id],
                printdex_core::presets_api::RestoreTarget::Original,
            )
            .await
            .unwrap();
        assert!(fx.bambu().join("user/222/filament/A.json").exists());
        assert!(!fx.bambu().join("user/111").exists());
    }

    #[tokio::test]
    async fn restore_all_into_another_account_closes_the_alert() {
        let fx = fx().await;
        for n in ["A", "B", "C"] {
            write_preset(
                &fx.bambu(),
                "1234",
                "filament",
                n,
                &preset_json(n, ""),
                None,
            );
        }
        fx.engine.capture_presets().await.unwrap();
        fs::remove_dir_all(fx.home()).unwrap();
        let home2 = fx.dir.path().join("home2");
        let bambu2 = home2.join(".config/BambuStudio");
        fs::create_dir_all(bambu2.join("user/default")).unwrap();
        fx.engine.set_preset_env(env(home2));
        fx.engine.capture_presets().await.unwrap();
        let alert = fx
            .engine
            .preset_alerts()
            .await
            .unwrap()
            .into_iter()
            .find(|a| a.kind == AlertKind::Deleted)
            .expect("the moved presets show as deleted");
        fx.engine
            .restore_deleted(
                alert.presets.clone(),
                printdex_core::presets_api::RestoreTarget::Original,
            )
            .await
            .unwrap();
        assert!(bambu2.join("user/default/filament/B.json").exists());
        fx.engine.capture_presets().await.unwrap();
        assert!(
            fx.engine
                .preset_alerts()
                .await
                .unwrap()
                .iter()
                .all(|a| a.id != alert.id),
            "restored elsewhere still settles the alert"
        );
    }

    #[tokio::test]
    async fn two_candidates_wait_for_choice() {
        let fx = fx().await;
        write_preset(
            &fx.bambu(),
            "default",
            "filament",
            "A",
            &preset_json("A", ""),
            None,
        );
        fx.engine.capture_presets().await.unwrap();
        fs::remove_dir_all(fx.home()).unwrap();
        let home2 = fx.dir.path().join("home2");
        let native = home2.join(".config/BambuStudio");
        let flat = home2.join(".var/app/com.bambulab.BambuStudio/config/BambuStudio");
        fs::create_dir_all(native.join("user/default")).unwrap();
        fs::create_dir_all(flat.join("user/default")).unwrap();
        fx.engine.set_preset_env(env(home2));
        fx.engine.capture_presets().await.unwrap();
        let roots = fx.engine.preset_roots().await.unwrap();
        let old = roots
            .iter()
            .find(|r| r.presets > 0 || !r.choices.is_empty())
            .unwrap();
        assert_eq!(old.choices.len(), 2, "{roots:?}");
        assert_eq!(
            all(&fx.engine).await[0].deleted_at,
            None,
            "nothing moved yet"
        );
        fx.engine
            .choose_preset_root(old.id, flat.clone())
            .await
            .unwrap();
        fx.engine.capture_presets().await.unwrap();
        let roots = fx.engine.preset_roots().await.unwrap();
        assert_eq!(roots.len(), 2, "{roots:?}");
        let moved = roots.iter().find(|r| r.id == old.id).unwrap();
        assert_eq!(moved.path, flat);
        assert!(moved.choices.is_empty());
    }
}
