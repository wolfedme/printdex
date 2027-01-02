//! Two-way sync end to end: two (or three) engines, each with its own data
//! folder, syncing through a folder space.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use printdex_core::backup::secrets::Store;
use printdex_core::backup::{Target, TargetSecrets};
use printdex_core::sync::library_space_dir;
use printdex_core::{
    AttemptResult, CoreError, Engine, Library, ModelId, NewAttempt, Place, PrintSettings,
    QueueOptions, Recipe, SyncError,
};
use tokio_util::sync::CancellationToken;

fn touch(root: &Path, rel: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, rel.as_bytes()).unwrap();
}

const FILES: &[&str] = &[
    "dragon/body.stl",
    "dragon/wing.stl",
    "castle/keep.stl",
    "boat.stl",
];

/// One install: its own data folder and a library.
pub(crate) struct Install {
    pub(crate) engine: Engine,
    lib: Library,
}

impl Install {
    async fn open(data: &Path, root: &Path) -> Install {
        let engine = Engine::open(data)
            .await
            .unwrap()
            .with_secret_store(Arc::new(Store::with_backend(None)));
        let lib = match engine.library_by_path(root).await.unwrap() {
            Some(l) => l,
            None => engine.add_library(root, None).await.unwrap(),
        };
        engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
        Install { engine, lib }
    }

    pub(crate) async fn model(&self, name: &str) -> ModelId {
        self.engine
            .search(name, 10)
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.name == name)
            .unwrap_or_else(|| panic!("no model {name}"))
            .id
    }

    async fn notes(&self, name: &str) -> String {
        let id = self.model(name).await;
        self.engine.model_data(id).await.unwrap().unwrap().notes
    }

    pub(crate) async fn sync(&self) {
        let reports = self.engine.sync_now().await.unwrap();
        for s in self.engine.sync_status().await.unwrap() {
            assert_eq!(s.last_error, None, "space {} failed: {reports:?}", s.id);
        }
    }

    pub(crate) async fn rescan(&self) {
        self.engine
            .rescan(self.lib.id, CancellationToken::new())
            .await
            .unwrap();
    }
}

/// Two installs with their own copies of the files, syncing through a
/// folder target.
pub(crate) struct OwnCopies {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) a: Install,
    pub(crate) b: Install,
}

impl OwnCopies {
    pub(crate) async fn new(passphrase: &str) -> OwnCopies {
        OwnCopies::staggered(passphrase, [None, None]).await
    }

    /// Like [`OwnCopies::new`], with one file per install (`late`: A's,
    /// B's) added by a second scan, so its model gets a later local id.
    async fn staggered(passphrase: &str, late: [Option<&str>; 2]) -> OwnCopies {
        let dir = tempfile::tempdir().unwrap();
        for (who, late) in ["a", "b"].into_iter().zip(late) {
            for f in FILES.iter().filter(|f| Some(**f) != late) {
                touch(&dir.path().join(who).join("lib"), f);
            }
        }
        let a = Install::open(&dir.path().join("a/data"), &dir.path().join("a/lib")).await;
        let b = Install::open(&dir.path().join("b/data"), &dir.path().join("b/lib")).await;
        for ((who, late), i) in ["a", "b"].into_iter().zip(late).zip([&a, &b]) {
            if let Some(f) = late {
                touch(&dir.path().join(who).join("lib"), f);
                i.rescan().await;
            }
        }
        let fx = OwnCopies { dir, a, b };
        let target = fx.target();
        let sa =
            fx.a.engine
                .add_target_space(target.clone(), &TargetSecrets::default(), passphrase, true)
                .await
                .unwrap();
        fx.a.engine
            .link_library(sa.id, fx.a.lib.id, None)
            .await
            .unwrap();
        fx.a.sync().await;
        let sb =
            fx.b.engine
                .add_target_space(target, &TargetSecrets::default(), passphrase, true)
                .await
                .unwrap();
        // B reads A's identities first, so it can suggest the match.
        fx.b.sync().await;
        let libs = fx.b.engine.space_libraries(sb.id).await.unwrap();
        assert_eq!(libs.len(), 1);
        assert_eq!(
            libs[0].suggested,
            Some(fx.b.lib.id),
            "fingerprints suggest B's library"
        );
        fx.b.engine
            .link_library(sb.id, fx.b.lib.id, Some(libs[0].id))
            .await
            .unwrap();
        fx.b.sync().await;
        fx.a.sync().await;
        fx
    }

    fn target(&self) -> Target {
        Target::Folder {
            path: self.space_dir(),
        }
    }

    /// The key of a space without a passphrase, to read its batches.
    fn key(&self) -> printdex_core::sync::crypto::SpaceKey {
        use printdex_core::sync::crypto::{KdfParams, derive, unwrap};
        #[derive(serde::Deserialize)]
        struct File {
            kdf: KdfParams,
            key: String,
        }
        let text = fs::read_to_string(self.space_dir().join("space.toml")).unwrap();
        let file: File = toml::from_str(&text).unwrap();
        unwrap(&derive("", &file.kdf).unwrap(), &file.key).unwrap()
    }

    fn space_dir(&self) -> PathBuf {
        self.dir.path().join("space")
    }

    pub(crate) async fn round(&self) {
        self.a.sync().await;
        self.b.sync().await;
        self.a.sync().await;
    }
}

fn attempt(notes: &str) -> NewAttempt {
    NewAttempt {
        printed_at: 1_763_000_000_000,
        result: AttemptResult::Success,
        settings: PrintSettings::default(),
        duration_min: Some(42),
        notes: notes.into(),
        parts: vec![],
        spools: vec![],
        queue_count: false,
        sliced_from: None,
    }
}

#[tokio::test]
async fn two_installs_converge() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    fx.a.engine.add_tag(da, "Dragon").await.unwrap();
    fx.a.engine.set_notes(da, "Print slow.").await.unwrap();
    fx.b.engine
        .log_attempt(db, &attempt("came out great"))
        .await
        .unwrap();
    fx.round().await;
    for (i, id) in [(&fx.a, da), (&fx.b, db)] {
        let d = i.engine.model_data(id).await.unwrap().unwrap();
        assert_eq!(d.tags, vec!["Dragon".to_string()]);
        assert_eq!(d.notes, "Print slow.");
        assert_eq!(d.attempts.len(), 1);
        assert_eq!(d.attempts[0].notes, "came out great");
        assert_eq!(d.attempts[0].duration_min, Some(42));
    }
    // Removing travels too.
    fx.b.engine.remove_tag(db, "dragon").await.unwrap();
    let att = fx.b.engine.model_data(db).await.unwrap().unwrap().attempts[0].id;
    fx.b.engine.delete_attempt(att).await.unwrap();
    fx.round().await;
    let d = fx.a.engine.model_data(da).await.unwrap().unwrap();
    assert!(d.tags.is_empty());
    assert!(d.attempts.is_empty());
}

#[tokio::test]
async fn recipes_and_collections_travel() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let recipe = Recipe {
        required: ["layer_mm".to_string()].into(),
        settings: PrintSettings {
            layer_mm: Some(0.12),
            ..PrintSettings::default()
        },
        ..Recipe::default()
    };
    fx.a.engine.set_recipe(da, Some(&recipe)).await.unwrap();
    let gifts = fx.a.engine.create_collection("Gifts").await.unwrap();
    fx.a.engine.add_to_collection(gifts.id, da).await.unwrap();
    fx.round().await;
    let db = fx.b.model("dragon").await;
    let d = fx.b.engine.model_data(db).await.unwrap().unwrap();
    let r = d.recipe.expect("recipe synced");
    assert_eq!(r.settings.layer_mm, Some(0.12));
    assert!(r.required.contains("layer_mm"));
    assert_eq!(d.collections.len(), 1);
    assert_eq!(d.collections[0].name, "Gifts");
    // Renaming a collection on B renames it on A, not a new one.
    fx.b.engine
        .rename_collection(d.collections[0].id, "Presents")
        .await
        .unwrap();
    fx.b.engine.set_recipe(db, None).await.unwrap();
    fx.round().await;
    let names: Vec<String> =
        fx.a.engine
            .collections()
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
    assert_eq!(names, vec!["Presents".to_string()]);
    assert!(
        fx.a.engine
            .model_data(da)
            .await
            .unwrap()
            .unwrap()
            .recipe
            .is_none()
    );
}

#[tokio::test]
async fn offline_edits_both_survive() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("castle").await;
    let db = fx.b.model("castle").await;
    // Different fields: both kept.
    fx.a.engine.add_tag(da, "terrain").await.unwrap();
    fx.b.engine
        .set_source(db, Some("https://example.com/castle"))
        .await
        .unwrap();
    // Same text field: newer wins, the other is kept.
    fx.a.engine.set_notes(da, "from A").await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    fx.b.engine.set_notes(db, "from B").await.unwrap();
    fx.round().await;
    fx.b.sync().await;
    for (i, id) in [(&fx.a, da), (&fx.b, db)] {
        let d = i.engine.model_data(id).await.unwrap().unwrap();
        assert_eq!(d.tags, vec!["terrain".to_string()]);
        assert_eq!(d.source.as_deref(), Some("https://example.com/castle"));
        assert_eq!(d.notes, "from B");
    }
    let history = fx.a.engine.edit_history(da).await.unwrap();
    assert_eq!(history.len(), 1, "A keeps its losing notes");
    assert_eq!(history[0].value, serde_json::json!("from A"));
    assert!(fx.b.engine.edit_history(db).await.unwrap().is_empty());
    // Restoring puts it back everywhere.
    fx.a.engine.restore_edit(history[0].id).await.unwrap();
    fx.round().await;
    assert_eq!(fx.b.notes("castle").await, "from A");
    assert!(fx.a.engine.edit_history(da).await.unwrap().is_empty());
}

#[tokio::test]
async fn sequential_edits_keep_no_history() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("boat").await;
    let db = fx.b.model("boat").await;
    fx.a.engine.set_notes(da, "first").await.unwrap();
    fx.round().await;
    fx.b.sync().await;
    fx.b.engine.set_notes(db, "second").await.unwrap();
    fx.round().await;
    assert_eq!(fx.a.notes("boat").await, "second");
    assert!(fx.a.engine.edit_history(da).await.unwrap().is_empty());
}

#[tokio::test]
async fn catalogue_numbers_agree() {
    let fx = OwnCopies::new("").await;
    for name in ["dragon", "castle", "boat"] {
        let na =
            fx.a.engine
                .model(fx.a.model(name).await)
                .await
                .unwrap()
                .unwrap()
                .number;
        let nb =
            fx.b.engine
                .model(fx.b.model(name).await)
                .await
                .unwrap()
                .unwrap()
                .number;
        assert_eq!(na, nb, "{name}");
    }
}

#[tokio::test]
async fn encrypted_space_roundtrip_and_locked() {
    let fx = OwnCopies::new("correct horse").await;
    let da = fx.a.model("dragon").await;
    fx.a.engine.set_notes(da, "secret notes").await.unwrap();
    fx.round().await;
    assert_eq!(fx.b.notes("dragon").await, "secret notes");
    // Nothing readable in the space.
    for entry in walk(&fx.space_dir()) {
        if entry.extension().is_some_and(|e| e == "chg") {
            let bytes = fs::read(&entry).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("secret notes"));
        }
    }
    // A third install without the passphrase can't join.
    let c_dir = fx.dir.path().join("c");
    for f in FILES {
        touch(&c_dir.join("lib"), f);
    }
    let c = Install::open(&c_dir.join("data"), &c_dir.join("lib")).await;
    let err = c
        .engine
        .add_target_space(fx.target(), &TargetSecrets::default(), "", true)
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::Sync(SyncError::PassphraseNeeded)),
        "{err:?}"
    );
    let err = c
        .engine
        .add_target_space(fx.target(), &TargetSecrets::default(), "wrong", true)
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::Sync(SyncError::WrongPassphrase)),
        "{err:?}"
    );
}

#[tokio::test]
async fn locked_space_reports() {
    let fx = OwnCopies::new("pw").await;
    // A fresh engine on A's data has the space but not the passphrase
    // (the test secret store lasts one session).
    let data = fx.dir.path().join("a/data");
    let root = fx.a.lib.path.clone();
    drop(fx.a);
    let a = Install::open(&data, &root).await;
    let status = a.engine.sync_status().await.unwrap();
    assert!(status[0].locked);
    a.engine.sync_now().await.unwrap();
    let status = a.engine.sync_status().await.unwrap();
    assert!(
        status[0]
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("passphrase"),
        "{:?}",
        status[0].last_error
    );
    a.engine
        .unlock_space(status[0].id, "pw", false)
        .await
        .unwrap();
    a.sync().await;
    assert!(!a.engine.sync_status().await.unwrap()[0].locked);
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
async fn bad_batch_keeps_cursor() {
    let fx = OwnCopies::new("").await;
    let db = fx.b.model("dragon").await;
    fx.b.engine.set_notes(db, "B's notes").await.unwrap();
    fx.b.sync().await;
    // Damage B's newest batch.
    let mut batches: Vec<PathBuf> = walk(&fx.space_dir())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "chg"))
        .filter(|p| {
            p.to_string_lossy()
                .contains(&fx.b.engine.install_id().to_string())
        })
        .collect();
    batches.sort();
    let newest = batches.last().unwrap().clone();
    let good = fs::read(&newest).unwrap();
    fs::write(&newest, &good[..good.len() / 2]).unwrap();
    fx.a.engine.sync_now().await.unwrap();
    let st = fx.a.engine.sync_status().await.unwrap();
    assert!(st[0].last_error.is_some());
    assert_eq!(fx.a.notes("dragon").await, "");
    // Fixed: the next sync applies it.
    fs::write(&newest, &good).unwrap();
    fx.a.sync().await;
    assert_eq!(fx.a.notes("dragon").await, "B's notes");
}

/// A batch carrying a value no install would write (notes past the
/// database's limit) still applies, bounded, instead of failing the
/// model (#208).
#[tokio::test]
async fn oversized_synced_notes_are_clipped_not_refused() {
    use printdex_core::sync::log;
    let fx = OwnCopies::new("").await;
    let db = fx.b.model("dragon").await;
    fx.b.engine.set_notes(db, "short").await.unwrap();
    fx.b.engine.log_attempt(db, &attempt("ok")).await.unwrap();
    fx.b.sync().await;
    let mut batches: Vec<PathBuf> = walk(&fx.space_dir())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "chg"))
        .filter(|p| {
            p.to_string_lossy()
                .contains(&fx.b.engine.install_id().to_string())
        })
        .collect();
    batches.sort();
    let newest = batches.last().unwrap().clone();
    let mut batch = log::decode(&fs::read(&newest).unwrap(), Some(&fx.key())).unwrap();
    let huge = "n".repeat(3 * 1024 * 1024);
    let mut hit = 0;
    for r in &mut batch.records {
        match &r.key {
            printdex_core::sync::Key::Model {
                field: log::ModelField::Notes,
                ..
            } => {
                r.value = serde_json::json!(huge);
                hit += 1;
            }
            printdex_core::sync::Key::Attempt {
                field: log::AttemptField::DurationMin,
                ..
            } => {
                r.value = serde_json::json!(u32::MAX);
                hit += 1;
            }
            _ => {}
        }
    }
    assert_eq!(hit, 2, "the batch holds the notes and the duration");
    fs::write(&newest, log::encode(&batch, Some(&fx.key())).unwrap()).unwrap();
    fx.a.sync().await;
    let notes = fx.a.notes("dragon").await;
    assert_eq!(notes.len(), printdex_core::model_data::TEXT_MAX_BYTES);
    let da = fx.a.model("dragon").await;
    let d = fx.a.engine.model_data(da).await.unwrap().unwrap();
    assert_eq!(d.attempts.len(), 1, "the print still arrives");
    assert_eq!(d.attempts[0].duration_min, None);
    // Nothing to publish back: the clipped value is what A stored.
    let queued = fx.a.engine.sync_queued().await.unwrap();
    assert_eq!(queued, 0);
}

#[tokio::test]
async fn steady_state_cheap() {
    let fx = OwnCopies::new("").await;
    let count = || {
        walk(&fx.space_dir())
            .into_iter()
            .filter(|p| p.extension().is_some_and(|e| e == "chg"))
            .count()
    };
    let before = count();
    fx.round().await;
    fx.round().await;
    assert_eq!(count(), before, "no batches without changes");
}

#[tokio::test]
async fn photo_travels() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let att = fx.a.engine.log_attempt(da, &attempt("")).await.unwrap();
    let img = fx.dir.path().join("photo.png");
    image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]))
        .save(&img)
        .unwrap();
    fx.a.engine.add_photo(att, &img).await.unwrap();
    fx.round().await;
    let db = fx.b.model("dragon").await;
    let d = fx.b.engine.model_data(db).await.unwrap().unwrap();
    assert_eq!(d.attempts.len(), 1);
    assert_eq!(d.attempts[0].photos.len(), 1);
    let got = fs::read(&d.attempts[0].photos[0].path).unwrap();
    assert_eq!(got, fs::read(&img).unwrap());
}

#[tokio::test]
async fn nfd_published_path_matches_nfc_local_folder() {
    let fx = OwnCopies::new("").await;
    // B has two folders with identical content, so fingerprints alone
    // can't tell them apart; the path has to.
    for rel in ["B\u{fc}cher/a.stl", "Zwilling/a.stl"] {
        fs::create_dir_all(fx.b.lib.path.join(rel).parent().unwrap()).unwrap();
        fs::write(fx.b.lib.path.join(rel), "same bytes").unwrap();
    }
    fx.b.rescan().await;
    // A (say, a Mac) spells the same folder decomposed.
    let nfd = "Bu\u{0308}cher/a.stl";
    fs::create_dir_all(fx.a.lib.path.join(nfd).parent().unwrap()).unwrap();
    fs::write(fx.a.lib.path.join(nfd), "same bytes").unwrap();
    fx.a.rescan().await;
    let sa = fx.a.model("Bu\u{0308}cher").await;
    fx.a.engine.set_notes(sa, "from the mac").await.unwrap();
    fx.round().await;
    assert_eq!(fx.b.notes("B\u{fc}cher").await, "from the mac");
    assert_eq!(fx.b.notes("Zwilling").await, "");
}

#[tokio::test]
async fn parked_until_scan() {
    let fx = OwnCopies::new("").await;
    // A gets a model B doesn't have yet.
    touch(&fx.a.lib.path, "ship/hull.stl");
    fx.a.rescan().await;
    let sa = fx.a.model("ship").await;
    fx.a.engine.set_notes(sa, "needs supports").await.unwrap();
    fx.round().await;
    let space = fx.b.engine.sync_status().await.unwrap()[0].id;
    let parked = fx.b.engine.parked_models(space).await.unwrap();
    assert_eq!(parked.len(), 1);
    assert_eq!(parked[0].path, "ship");
    // The files arrive on B (say, through Syncthing) and a scan finds them.
    touch(&fx.b.lib.path, "ship/hull.stl");
    fx.b.rescan().await;
    fx.b.sync().await;
    assert_eq!(fx.b.notes("ship").await, "needs supports");
    assert!(fx.b.engine.parked_models(space).await.unwrap().is_empty());
}

#[tokio::test]
async fn moved_folder_keeps_data() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("castle").await;
    fx.a.engine.set_notes(da, "big print").await.unwrap();
    fx.round().await;
    // B had moved its castle folder before; the fingerprints still match.
    let b_root = fx.b.lib.path.clone();
    fs::rename(b_root.join("castle"), b_root.join("fort")).unwrap();
    fx.b.rescan().await;
    assert_eq!(fx.b.notes("fort").await, "big print");
    fx.a.engine.set_notes(da, "bigger print").await.unwrap();
    fx.round().await;
    assert_eq!(fx.b.notes("fort").await, "bigger print");
    for who in ["a", "b"] {
        let db = fx.dir.path().join(who).join("data/printdex.db");
        crate::part_columns::assert_part_columns(&db).await;
    }
}

#[tokio::test]
async fn shared_library_no_sidecar_echo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("nas");
    for f in FILES {
        touch(&root, f);
    }
    let a = Install::open(&dir.path().join("a"), &root).await;
    let b = Install::open(&dir.path().join("b"), &root).await;
    a.engine.add_library_space(a.lib.id, "").await.unwrap();
    a.sync().await;
    // B joins the same library's space.
    b.engine.add_library_space(b.lib.id, "").await.unwrap();
    b.sync().await;
    a.sync().await;
    assert!(library_space_dir(&root).join("space.toml").exists());
    let da = a.model("dragon").await;
    a.engine.set_notes(da, "shared notes").await.unwrap();
    a.engine.flush_sidecars().await;
    a.sync().await;
    b.sync().await;
    assert_eq!(b.notes("dragon").await, "shared notes");
    // B rescans and sees A's sidecar: no new change from B.
    b.engine.flush_sidecars().await;
    b.rescan().await;
    let reports = b.engine.sync_now().await.unwrap();
    assert_eq!(reports[0].sent, 0, "{reports:?}");
    assert_eq!(b.notes("dragon").await, "shared notes");
}

#[tokio::test]
async fn forget_device_rules() {
    let fx = OwnCopies::new("").await;
    let st = fx.a.engine.sync_status().await.unwrap();
    let b_id = fx.b.engine.install_id();
    assert!(st[0].devices.iter().any(|d| d.install == b_id));
    let err = fx.a.engine.forget_device(st[0].id, b_id).await.unwrap_err();
    assert!(matches!(err, CoreError::Sync(SyncError::DeviceRecent)));
}

#[tokio::test]
async fn compaction_keeps_new_installs_whole() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    // Enough changes for two snapshots.
    fx.a.engine.set_sync_snapshot_after(5);
    for i in 0..30 {
        fx.a.engine
            .set_notes(da, &format!("rev {i}"))
            .await
            .unwrap();
        fx.a.engine
            .add_tag(da, &format!("t{}", i % 3))
            .await
            .unwrap();
        fx.a.sync().await;
    }
    fx.a.engine.set_notes(da, "final").await.unwrap();
    fx.a.sync().await;
    let a_logs = walk(&fx.space_dir())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "chg"))
        .filter(|p| {
            p.to_string_lossy()
                .contains(&fx.a.engine.install_id().to_string())
        })
        .count();
    assert!(a_logs < 10, "old batches were removed ({a_logs} left)");
    let snaps = walk(&fx.space_dir())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "snap"))
        .count();
    assert!(snaps >= 1, "a snapshot was written");
    // A new install joins and gets everything.
    let c_dir = fx.dir.path().join("c");
    for f in FILES {
        touch(&c_dir.join("lib"), f);
    }
    let c = Install::open(&c_dir.join("data"), &c_dir.join("lib")).await;
    let s = c
        .engine
        .add_target_space(fx.target(), &TargetSecrets::default(), "", true)
        .await
        .unwrap();
    c.sync().await;
    let lib = c.engine.space_libraries(s.id).await.unwrap()[0].id;
    c.engine
        .link_library(s.id, c.lib.id, Some(lib))
        .await
        .unwrap();
    c.sync().await;
    assert_eq!(c.notes("dragon").await, "final");
    let d = c
        .engine
        .model_data(c.model("dragon").await)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(d.tags.len(), 3);
}

#[tokio::test]
async fn off_switch_holds_changes_until_on() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    assert!(fx.a.engine.sync_enabled().await.unwrap());
    fx.a.engine.set_sync_enabled(false).await.unwrap();
    fx.a.engine.set_notes(da, "held back").await.unwrap();
    fx.round().await;
    let d = fx.b.engine.model_data(db).await.unwrap().unwrap();
    assert_eq!(d.notes, "");
    fx.a.engine.set_sync_enabled(true).await.unwrap();
    fx.round().await;
    let d = fx.b.engine.model_data(db).await.unwrap().unwrap();
    assert_eq!(d.notes, "held back");
}

#[tokio::test]
async fn attribution_names_the_other_device() {
    let fx = OwnCopies::new("").await;
    fx.b.engine.set_device_name("Laptop").await.unwrap();
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    fx.b.engine.set_notes(db, "from the laptop").await.unwrap();
    let att =
        fx.b.engine
            .log_attempt(db, &attempt("laptop print"))
            .await
            .unwrap();
    fx.round().await;
    let who = fx.a.engine.sync_attribution(da).await.unwrap();
    assert_eq!(who.notes.as_deref(), Some("Laptop"));
    assert_eq!(who.attempts.get(&att).map(String::as_str), Some("Laptop"));
    // Edited here and not synced yet: no longer the laptop's.
    fx.a.engine.set_notes(da, "mine now").await.unwrap();
    let who = fx.a.engine.sync_attribution(da).await.unwrap();
    assert_eq!(who.notes, None);
}

#[tokio::test]
async fn a_new_device_name_arrives_without_other_changes() {
    let fx = OwnCopies::new("").await;
    fx.round().await;
    fx.b.engine.set_device_name("Laptop").await.unwrap();
    fx.round().await;
    let devices = fx.a.engine.sync_status().await.unwrap().remove(0).devices;
    assert!(devices.iter().any(|d| d.name == "Laptop"), "{devices:?}");
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    if !dir.exists() {
        return Vec::new();
    }
    walk(dir)
}

#[tokio::test]
async fn synced_photo_partial_write_leaves_no_file() {
    use printdex_core::fsx::faults::{Action, Op, arm};
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let att = fx.a.engine.log_attempt(da, &attempt("")).await.unwrap();
    let img = fx.dir.path().join("photo.png");
    image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]))
        .save(&img)
        .unwrap();
    fx.a.engine.add_photo(att, &img).await.unwrap();
    fx.a.sync().await;

    let photos = fx.dir.path().join("b/data/photos");
    let g = arm(
        &photos,
        Op::Write,
        0,
        Action::Fail(std::io::ErrorKind::StorageFull),
    );
    let _ = fx.b.engine.sync_now().await;
    assert_eq!(g.fired(), 1, "the photo write went through fsx");
    assert!(
        files_under(&photos).is_empty(),
        "{:?}",
        files_under(&photos)
    );
}

// ---------------------------------------------------------------------
// Filament drawer
// ---------------------------------------------------------------------

fn drawer_filament() -> printdex_core::Filament {
    let mut f = printdex_core::Filament::new(printdex_core::Material::Petg);
    f.brand = "Prusament".into();
    f.name = "Galaxy Black".into();
    f.color = Some([0x2a, 0x2a, 0x30]);
    f
}

async fn left(e: &Engine, s: printdex_core::SpoolId) -> Option<u32> {
    e.filaments()
        .await
        .unwrap()
        .iter()
        .flat_map(|f| f.spools.iter())
        .find(|v| v.spool.id == s)
        .map(|v| v.remaining_g)
}

#[tokio::test]
async fn drawer_syncs_between_installs() {
    let fx = OwnCopies::new("").await;
    let f = fx.a.engine.save_filament(&drawer_filament()).await.unwrap();
    let s = fx.a.engine.add_spools(f, 1).await.unwrap()[0].id;
    fx.a.engine
        .weigh_in(s, 640, 1_763_000_000_000)
        .await
        .unwrap();
    fx.round().await;
    let v = fx.b.engine.filaments().await.unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].filament.display_name(), "Prusament PETG Galaxy Black");
    assert_eq!(v[0].filament.color, Some([0x2a, 0x2a, 0x30]));
    assert_eq!(v[0].spools[0].spool.number, 1);
    assert_eq!(left(&fx.b.engine, s).await, Some(640));
    // Deleting travels.
    fx.b.engine.delete_spool(s).await.unwrap();
    fx.round().await;
    assert_eq!(left(&fx.a.engine, s).await, None);
    assert_eq!(fx.a.engine.filaments().await.unwrap().len(), 1);
    fx.round().await;
    assert_eq!(left(&fx.b.engine, s).await, None, "not resurrected");
}

#[tokio::test]
async fn offline_weigh_ins_converge() {
    let fx = OwnCopies::new("").await;
    let f = fx.a.engine.save_filament(&drawer_filament()).await.unwrap();
    let s = fx.a.engine.add_spools(f, 1).await.unwrap()[0].id;
    fx.round().await;
    let t = 1_763_000_000_000;
    fx.a.engine.weigh_in(s, 700, t).await.unwrap();
    fx.b.engine.weigh_in(s, 520, t + 3_600_000).await.unwrap();
    fx.round().await;
    assert_eq!(left(&fx.a.engine, s).await, Some(520));
    assert_eq!(left(&fx.b.engine, s).await, Some(520));
}

#[tokio::test]
async fn usage_from_other_install_applies() {
    let fx = OwnCopies::new("").await;
    let f = fx.a.engine.save_filament(&drawer_filament()).await.unwrap();
    let s = fx.a.engine.add_spools(f, 1).await.unwrap()[0].id;
    fx.round().await;
    let db = fx.b.model("dragon").await;
    let mut a = attempt("used the black");
    a.spools = vec![printdex_core::SpoolUse {
        spool: s,
        grams: 84,
    }];
    fx.b.engine.log_attempt(db, &a).await.unwrap();
    fx.round().await;
    assert_eq!(left(&fx.a.engine, s).await, Some(916));
    let da = fx.a.model("dragon").await;
    let got = fx.a.engine.model_data(da).await.unwrap().unwrap();
    assert_eq!(got.attempts[0].spools.len(), 1);
    // Deleting the print gives the grams back everywhere.
    let id = got.attempts[0].id;
    fx.a.engine.delete_attempt(id).await.unwrap();
    fx.round().await;
    assert_eq!(left(&fx.b.engine, s).await, Some(1000));
}

#[tokio::test]
async fn spool_number_clash_renumbers_later() {
    let fx = OwnCopies::new("").await;
    let f = fx.a.engine.save_filament(&drawer_filament()).await.unwrap();
    fx.round().await;
    let sa = fx.a.engine.add_spools(f, 1).await.unwrap()[0].id;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let sb = fx.b.engine.add_spools(f, 1).await.unwrap()[0].id;
    fx.round().await;
    fx.round().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let v = e.filaments().await.unwrap();
        let num = |id| {
            v[0].spools
                .iter()
                .find(|s| s.spool.id == id)
                .map(|s| s.spool.number)
                .unwrap()
        };
        assert_eq!(num(sa), 1, "the older spool keeps #1");
        assert_eq!(num(sb), 2);
    }
}

#[tokio::test]
async fn recipe_filament_travels() {
    let fx = OwnCopies::new("").await;
    let f = fx.a.engine.save_filament(&drawer_filament()).await.unwrap();
    let da = fx.a.model("dragon").await;
    let r = Recipe {
        filament: Some(f),
        ..Recipe::default()
    };
    fx.a.engine.set_recipe(da, Some(&r)).await.unwrap();
    fx.round().await;
    let db = fx.b.model("dragon").await;
    let got =
        fx.b.engine
            .model_data(db)
            .await
            .unwrap()
            .unwrap()
            .recipe
            .unwrap();
    assert_eq!(got.filament, Some(f));
}

// The print queue and favourites (#229).

/// Names of the active queue, next up first.
async fn queue_names(e: &Engine) -> Vec<String> {
    e.queue()
        .await
        .unwrap()
        .into_iter()
        .map(|i| i.hit.name)
        .collect()
}

async fn queue_item(e: &Engine, name: &str) -> Option<printdex_core::QueueItem> {
    let mut all = e.queue().await.unwrap();
    all.extend(e.queue_done(100).await.unwrap());
    all.into_iter().find(|i| i.hit.name == name)
}

fn opts(wanted: u32, note: &str, parts: &[&str]) -> QueueOptions {
    QueueOptions {
        wanted,
        place: Place::End,
        parts: parts.iter().map(|p| p.to_string()).collect(),
        note: note.into(),
    }
}

#[tokio::test]
async fn queue_syncs_between_installs() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let ca = fx.a.model("castle").await;
    fx.a.engine
        .queue_add(da, &opts(3, "red", &["body.stl"]))
        .await
        .unwrap();
    fx.a.engine.queue_add(ca, &opts(1, "", &[])).await.unwrap();
    fx.round().await;
    assert_eq!(queue_names(&fx.b.engine).await, ["dragon", "castle"]);
    let d = queue_item(&fx.b.engine, "dragon").await.unwrap();
    assert_eq!(d.entry.wanted, 3);
    assert_eq!(d.entry.note, "red");
    assert_eq!(d.entry.parts, ["body.stl"]);
    assert_eq!(d.left, 3);
    // Edits on B come back to A.
    let db = fx.b.model("dragon").await;
    fx.b.engine
        .queue_update(db, &opts(5, "blue", &[]))
        .await
        .unwrap();
    fx.round().await;
    let d = queue_item(&fx.a.engine, "dragon").await.unwrap();
    assert_eq!((d.entry.wanted, d.entry.note.as_str()), (5, "blue"));
    assert!(d.entry.parts.is_empty());
    // It went to the end, too.
    assert_eq!(queue_names(&fx.a.engine).await, ["castle", "dragon"]);
    // Marking done travels.
    fx.a.engine.queue_mark_done(da).await.unwrap();
    fx.round().await;
    assert_eq!(queue_names(&fx.b.engine).await, ["castle"]);
    assert!(
        queue_item(&fx.b.engine, "dragon")
            .await
            .unwrap()
            .entry
            .done_at
            .is_some()
    );
}

#[tokio::test]
async fn reorder_on_both_converges() {
    // A scans the castle last, B the boat: their local ids order the two
    // the opposite way.
    let fx = OwnCopies::staggered("", [Some("castle/keep.stl"), Some("boat.stl")]).await;
    let (ba, ca) = (fx.a.model("boat").await, fx.a.model("castle").await);
    let (bb, cb) = (fx.b.model("boat").await, fx.b.model("castle").await);
    assert_ne!(ba < ca, bb < cb, "local ids disagree");
    for name in ["dragon", "castle", "boat"] {
        let id = fx.a.model(name).await;
        fx.a.engine.queue_add(id, &opts(1, "", &[])).await.unwrap();
    }
    fx.round().await;
    assert_eq!(
        queue_names(&fx.b.engine).await,
        ["dragon", "castle", "boat"]
    );
    // Both move a different entry to the top while apart: the same
    // position, a tie.
    fx.a.engine.queue_move(ba, Place::Next).await.unwrap();
    fx.b.engine.queue_move(cb, Place::Next).await.unwrap();
    fx.round().await;
    fx.b.sync().await;
    let a = queue_names(&fx.a.engine).await;
    let b = queue_names(&fx.b.engine).await;
    assert_eq!(a, b);
    assert_eq!(a.len(), 3);
    assert_eq!(a[2], "dragon", "both moves kept: {a:?}");
    let pos = |q: Vec<printdex_core::QueueItem>| -> Vec<f64> {
        q.iter().map(|i| i.entry.position).collect()
    };
    let pa = pos(fx.a.engine.queue().await.unwrap());
    assert_eq!(pa[0], pa[1], "a tie: {pa:?}");
    assert_eq!(pa, pos(fx.b.engine.queue().await.unwrap()));
    // Place numbers on the grid agree with the page.
    for (i, names) in [(&fx.a, &a), (&fx.b, &b)] {
        for (n, name) in names.iter().enumerate() {
            let hit = i
                .engine
                .search(name, 10)
                .await
                .unwrap()
                .into_iter()
                .find(|h| &h.name == name)
                .unwrap();
            assert_eq!(hit.queue_place, Some(n as u32 + 1), "{name}");
        }
    }
}

#[tokio::test]
async fn offline_prints_on_two_installs_both_count() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    fx.a.engine.queue_add(da, &opts(2, "", &[])).await.unwrap();
    fx.round().await;
    assert_eq!(queue_item(&fx.b.engine, "dragon").await.unwrap().left, 2);
    // One print each, while apart.
    let print = NewAttempt {
        queue_count: true,
        ..attempt("")
    };
    fx.a.engine.log_attempt(da, &print).await.unwrap();
    fx.b.engine.log_attempt(db, &print).await.unwrap();
    assert_eq!(queue_item(&fx.a.engine, "dragon").await.unwrap().left, 1);
    fx.round().await;
    fx.b.sync().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let d = queue_item(e, "dragon").await.unwrap();
        assert_eq!((d.counted, d.left), (2, 0));
        assert!(d.entry.done_at.is_some(), "done, not at 1 left");
        assert!(queue_names(e).await.is_empty());
    }
    // Losing one on B (result changed) reopens it on both.
    let data = fx.b.engine.model_data(db).await.unwrap().unwrap();
    let mut a = data.attempts[0].clone();
    a.result = AttemptResult::Failed;
    a.queue_count = false;
    fx.b.engine.update_attempt(&a).await.unwrap();
    fx.round().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let d = queue_item(e, "dragon").await.unwrap();
        assert_eq!((d.counted, d.left), (1, 1));
        assert_eq!(d.entry.done_at, None);
    }
    // Deleting A's counted print uncounts it everywhere.
    let mine = fx.a.engine.model_data(da).await.unwrap().unwrap();
    let counted = mine.attempts.iter().find(|a| a.queue_count).unwrap().id;
    fx.a.engine.delete_attempt(counted).await.unwrap();
    fx.round().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let d = queue_item(e, "dragon").await.unwrap();
        assert_eq!((d.counted, d.left), (0, 2));
    }
}

#[tokio::test]
async fn same_model_queued_on_both_merges() {
    let fx = OwnCopies::new("").await;
    let ba = fx.a.model("boat").await;
    let bb = fx.b.model("boat").await;
    fx.a.engine
        .queue_add(ba, &opts(2, "from A", &[]))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    fx.b.engine
        .queue_add(bb, &opts(4, "from B", &[]))
        .await
        .unwrap();
    fx.round().await;
    fx.b.sync().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        assert_eq!(queue_names(e).await, ["boat"], "one entry");
        let d = queue_item(e, "boat").await.unwrap();
        assert_eq!((d.entry.wanted, d.entry.note.as_str()), (4, "from B"));
    }
    // Then different fields while apart: both kept.
    fx.a.engine
        .queue_update(ba, &opts(4, "note A", &[]))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    fx.b.engine
        .queue_update(bb, &opts(7, "from B", &[]))
        .await
        .unwrap();
    fx.round().await;
    fx.b.sync().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let d = queue_item(e, "boat").await.unwrap();
        assert_eq!((d.entry.wanted, d.entry.note.as_str()), (7, "note A"));
    }
}

#[tokio::test]
async fn remove_syncs() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    fx.a.engine.queue_add(da, &opts(2, "", &[])).await.unwrap();
    let print = NewAttempt {
        queue_count: true,
        ..attempt("")
    };
    fx.a.engine.log_attempt(da, &print).await.unwrap();
    fx.round().await;
    assert_eq!(queue_names(&fx.b.engine).await, ["dragon"]);
    fx.b.engine.queue_remove(db).await.unwrap();
    fx.round().await;
    assert!(queue_item(&fx.a.engine, "dragon").await.is_none());
    // The attempt stays; queueing again works and travels.
    assert_eq!(
        fx.a.engine
            .model_data(da)
            .await
            .unwrap()
            .unwrap()
            .attempts
            .len(),
        1
    );
    fx.a.engine
        .queue_add(da, &opts(1, "again", &[]))
        .await
        .unwrap();
    fx.round().await;
    let d = queue_item(&fx.b.engine, "dragon").await.unwrap();
    assert_eq!((d.entry.note.as_str(), d.counted, d.left), ("again", 0, 1));
}

#[tokio::test]
async fn purged_done_entries_stay_local() {
    use sqlx::Connection;
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    fx.a.engine.queue_add(da, &opts(1, "", &[])).await.unwrap();
    fx.a.engine.queue_mark_done(da).await.unwrap();
    fx.round().await;
    // Done long ago (as far as both installs know).
    let old = printdex_core::time::now_ms() - printdex_core::DONE_KEEP_MS - 1000;
    let path = fx.dir.path().join("a/data/printdex.db");
    let mut c = sqlx::SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    sqlx::query("UPDATE queue_entries SET done_at = ?")
        .bind(old)
        .execute(&mut c)
        .await
        .unwrap();
    c.close().await.unwrap();
    fx.a.engine.set_notes(da, "touched").await.unwrap();
    fx.round().await;
    assert!(queue_item(&fx.b.engine, "dragon").await.is_some());
    // A reopens and purges it; it tells no one.
    let OwnCopies { dir, a, b } = fx;
    drop(a);
    let a = Install::open(&dir.path().join("a/data"), &dir.path().join("a/lib")).await;
    let fx = OwnCopies { dir, a, b };
    assert!(queue_item(&fx.a.engine, "dragon").await.is_none());
    let da = fx.a.model("dragon").await;
    fx.a.engine.set_notes(da, "again").await.unwrap();
    let db = fx.b.model("dragon").await;
    fx.b.engine.set_notes(db, "from B").await.unwrap();
    fx.round().await;
    assert!(
        queue_item(&fx.b.engine, "dragon").await.is_some(),
        "B purges on its own"
    );
    assert!(
        queue_item(&fx.a.engine, "dragon").await.is_none(),
        "not brought back"
    );
}

#[tokio::test]
async fn favourite_syncs() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    let starred = |e: Engine| async move {
        e.search("dragon", 10)
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.name == "dragon")
            .unwrap()
            .favourite
    };
    fx.a.engine.set_favourite(da, true).await.unwrap();
    fx.round().await;
    assert!(starred(fx.b.engine.clone()).await);
    fx.b.engine.set_favourite(db, false).await.unwrap();
    fx.round().await;
    assert!(!starred(fx.a.engine.clone()).await);
}

/// Whether `name` is starred on `e`.
async fn starred(e: &Engine, name: &str) -> bool {
    e.search(name, 10)
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.name == name)
        .unwrap()
        .favourite
}

/// Forgets every published favourite key on `who`'s install, as an
/// install that synced before favourites existed.
async fn forget_favourite_rows(fx: &OwnCopies, who: &str) {
    use sqlx::Connection;
    let path = fx.dir.path().join(who).join("data/printdex.db");
    let mut c = sqlx::SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    let n = sqlx::query("DELETE FROM sync_fields WHERE key LIKE '%favourite%'")
        .execute(&mut c)
        .await
        .unwrap()
        .rows_affected();
    assert!(n > 0, "favourite rows were published");
    c.close().await.unwrap();
}

#[tokio::test]
async fn star_survives_first_sync_after_upgrade() {
    let fx = OwnCopies::new("").await;
    forget_favourite_rows(&fx, "a").await;
    forget_favourite_rows(&fx, "b").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    fx.a.engine.set_favourite(da, true).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    // A later edit on B: its never-set favourite must not beat A's star.
    fx.b.engine.set_notes(db, "from B").await.unwrap();
    fx.round().await;
    fx.b.sync().await;
    assert!(starred(&fx.a.engine, "dragon").await, "A keeps its star");
    assert!(starred(&fx.b.engine, "dragon").await, "B gets the star");
    assert_eq!(fx.a.notes("dragon").await, "from B");
}

#[tokio::test]
async fn unstar_after_star_syncs() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    let db = fx.b.model("dragon").await;
    fx.a.engine.set_favourite(da, true).await.unwrap();
    fx.round().await;
    assert!(starred(&fx.b.engine, "dragon").await);
    // Unstarred where it was starred.
    fx.a.engine.set_favourite(da, false).await.unwrap();
    fx.round().await;
    assert!(!starred(&fx.b.engine, "dragon").await);
    // Starred again on B, then unstarred on A later: the unstar wins.
    fx.b.engine.set_favourite(db, true).await.unwrap();
    fx.round().await;
    assert!(starred(&fx.a.engine, "dragon").await);
    fx.a.engine.set_favourite(da, false).await.unwrap();
    fx.round().await;
    fx.b.sync().await;
    assert!(!starred(&fx.a.engine, "dragon").await);
    assert!(!starred(&fx.b.engine, "dragon").await);
}

#[tokio::test]
async fn undo_of_remove_syncs() {
    let fx = OwnCopies::new("").await;
    let da = fx.a.model("dragon").await;
    fx.a.engine
        .queue_add(da, &opts(4, "red", &[]))
        .await
        .unwrap();
    let print = NewAttempt {
        queue_count: true,
        ..attempt("")
    };
    fx.a.engine.log_attempt(da, &print).await.unwrap();
    fx.a.engine.log_attempt(da, &print).await.unwrap();
    fx.round().await;
    let snap = fx.a.engine.queue_remove(da).await.unwrap().unwrap();
    fx.round().await;
    assert!(queue_item(&fx.b.engine, "dragon").await.is_none());
    fx.a.engine.queue_restore(&snap).await.unwrap();
    fx.round().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let d = queue_item(e, "dragon").await.unwrap();
        assert_eq!((d.counted, d.left, d.entry.note.as_str()), (2, 2, "red"));
    }
}

// ---------------------------------------------------------------------------
// Printers and maintenance

#[tokio::test]
async fn printers_and_done_records_sync() {
    use printdex_core::LastMaintained;
    let fx = OwnCopies::new("").await;
    let p =
        fx.a.engine
            .add_printer("MK4", Some("prusa-mk4"), LastMaintained::Today)
            .await
            .unwrap();
    fx.round().await;
    let b = fx.b.engine.maintenance().await.unwrap();
    assert_eq!(b.printers.len(), 1);
    assert_eq!(b.printers[0].printer.id, p);
    let n = b.printers[0].jobs.len();
    assert!(n > 0);
    let job = b.printers[0].jobs[0].job.id;
    // Both tick the job off while apart: both records survive.
    let t = printdex_core::time::now_ms();
    fx.a.engine.mark_done(job, t - 1000, "a").await.unwrap();
    fx.b.engine.mark_done(job, t - 500, "b").await.unwrap();
    fx.round().await;
    fx.round().await;
    for e in [&fx.a.engine, &fx.b.engine] {
        let h = e.printer_history(p).await.unwrap();
        assert_eq!(h.len(), 2, "both done records");
        assert_eq!(e.maintenance().await.unwrap().printers[0].jobs.len(), n);
    }
    // Deleting the printer travels and isn't resurrected.
    fx.b.engine.delete_printer(p).await.unwrap();
    fx.round().await;
    assert!(fx.a.engine.maintenance().await.unwrap().printers.is_empty());
    fx.round().await;
    assert!(fx.b.engine.maintenance().await.unwrap().printers.is_empty());
}

/// An older Printdex publishes printer rows without a `build` key: the
/// volume here stays.
#[tokio::test]
async fn old_peer_row_without_build_keeps_volume() {
    use printdex_core::LastMaintained;
    use printdex_core::sync::log;
    let fx = OwnCopies::new("").await;
    let p =
        fx.a.engine
            .add_printer("MK4", Some("prusa-mk4"), LastMaintained::Today)
            .await
            .unwrap();
    fx.round().await;
    let volume = |e: &Engine| {
        let e = e.clone();
        async move {
            let m = e.maintenance().await.unwrap();
            (
                m.printers[0].printer.build_volume,
                m.printers[0].printer.notes.clone(),
            )
        }
    };
    let want = Some(printdex_core::Volume([250, 210, 220]));
    assert_eq!(volume(&fx.b.engine).await, (want, String::new()));
    // A edits the notes; its newest batch loses the `build` key.
    let mut printer = fx.a.engine.maintenance().await.unwrap().printers[0]
        .printer
        .clone();
    printer.notes = "from A".into();
    fx.a.engine.update_printer(&printer).await.unwrap();
    fx.a.sync().await;
    let mut batches: Vec<PathBuf> = walk(&fx.space_dir())
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "chg"))
        .filter(|p| {
            p.to_string_lossy()
                .contains(&fx.a.engine.install_id().to_string())
        })
        .collect();
    batches.sort();
    let newest = batches.last().unwrap().clone();
    let mut batch = log::decode(&fs::read(&newest).unwrap(), Some(&fx.key())).unwrap();
    let mut hit = 0;
    for r in &mut batch.records {
        if matches!(
            &r.key,
            printdex_core::sync::Key::Device { kind: log::DeviceKind::Printer, id } if id.to_string() == p.0.to_string()
        ) {
            r.value.as_object_mut().unwrap().remove("build");
            hit += 1;
        }
    }
    assert_eq!(hit, 1, "the batch holds the printer row");
    fs::write(&newest, log::encode(&batch, Some(&fx.key())).unwrap()).unwrap();
    // Printer rows B has published so far.
    let printer_rows_from_b = || {
        let mut n = 0;
        for path in walk(&fx.space_dir()).into_iter().filter(|p| {
            p.extension().is_some_and(|e| e == "chg")
                && p.to_string_lossy()
                    .contains(&fx.b.engine.install_id().to_string())
        }) {
            let batch = log::decode(&fs::read(&path).unwrap(), Some(&fx.key())).unwrap();
            n += batch
                .records
                .iter()
                .filter(|r| {
                    matches!(
                        &r.key,
                        printdex_core::sync::Key::Device { kind: log::DeviceKind::Printer, id } if id.to_string() == p.0.to_string()
                    )
                })
                .count();
        }
        n
    };
    let before = printer_rows_from_b();
    fx.b.sync().await;
    assert_eq!(volume(&fx.b.engine).await, (want, "from A".into()));
    // B doesn't answer the older row with its own, again every cycle.
    fx.b.sync().await;
    fx.b.sync().await;
    assert_eq!(printer_rows_from_b(), before, "no printer row pushed back");
}
