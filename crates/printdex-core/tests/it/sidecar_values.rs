//! Hand-edited sidecars with out-of-range values: the scan finishes, the
//! good fields import, and the bad values are clamped or dropped.

use std::fs;

use printdex_core::sidecar::SidecarFile;
use printdex_core::{Engine, Library, ModelId};
use tokio_util::sync::CancellationToken;

struct Fx {
    _dir: tempfile::TempDir,
    engine: Engine,
    lib: Library,
}

impl Fx {
    async fn new(toml: &str) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        fs::create_dir_all(root.join("Bin")).unwrap();
        fs::write(root.join("Bin/a.stl"), b"a").unwrap();
        let engine = Engine::open(&dir.path().join("data")).await.unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
        fs::write(root.join("Bin/.printdex.toml"), toml).unwrap();
        Fx {
            _dir: dir,
            engine,
            lib,
        }
    }

    async fn scan(&self) {
        let s = self
            .engine
            .rescan(self.lib.id, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(s.sidecars_imported, 1);
        self.engine.flush_sidecars().await;
    }

    async fn model(&self) -> ModelId {
        self.engine
            .search("Bin", 10)
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.name == "Bin")
            .unwrap()
            .id
    }

    fn file(&self) -> SidecarFile {
        SidecarFile::parse(&fs::read_to_string(self.lib.path.join("Bin/.printdex.toml")).unwrap())
            .unwrap()
    }
}

const ID1: &str = "0192f3a0-0000-7000-8000-000000000001";
const ID2: &str = "0192f3a0-0000-7000-8000-000000000002";

#[tokio::test]
async fn tags_and_text_are_bounded() {
    let long_tag = "t".repeat(500);
    let notes = "n".repeat(200_000);
    let mut toml = format!(
        "schema = 1\nupdated_at = 5000\nnotes = \"{}\"\ntags = [\"  a  \", \"\", \"   \", \"a\", \"{long_tag}\"",
        notes.chars().take(150_000).collect::<String>()
    );
    for i in 0..300 {
        toml.push_str(&format!(", \"x{i}\""));
    }
    toml.push_str("]\n");
    let f = Fx::new(&toml).await;
    f.scan().await;
    let data = f.engine.model_data(f.model().await).await.unwrap().unwrap();
    // The database's own 64 KiB limit is tighter than the sidecar's.
    assert_eq!(data.notes.len(), 64 * 1024);
    // 200 kept by the sidecar; the over-long one is then refused by the
    // database's own 64-character tag limit.
    assert_eq!(data.tags.len(), 199);
    assert!(data.tags.contains(&"a".to_string()));
    assert_eq!(data.tags.iter().filter(|t| *t == "a").count(), 1);
    assert!(data.tags.iter().all(|t| t.chars().count() <= 100));
    assert!(data.tags.iter().all(|t| !t.trim().is_empty()));
}

#[tokio::test]
async fn bad_numbers_and_times_are_dropped() {
    let toml = format!(
        r#"schema = 1
updated_at = 5000
notes = "kept"

[recipe]
updated_at = -5
[recipe.settings]
nozzle_mm = nan
layer_mm = -0.2

[[attempts]]
id = "{ID1}"
printed_at = 1763000000000
result = "success"
duration_min = 4000000000
[attempts.settings]
nozzle_mm = inf
layer_mm = 0.2

[[attempts]]
id = "{ID2}"
printed_at = 9000000000000000000
result = "success"

[[attempts]]
id = "{ID2}"
printed_at = -1
result = "success"
"#
    );
    let f = Fx::new(&toml).await;
    f.scan().await;
    let data = f.engine.model_data(f.model().await).await.unwrap().unwrap();
    assert_eq!(data.notes, "kept");
    assert_eq!(data.attempts.len(), 1);
    let a = &data.attempts[0];
    // Over the database limit: the duration is dropped, the attempt kept.
    assert_eq!(a.duration_min, None);
    assert_eq!(a.settings.nozzle_mm, None);
    assert_eq!(a.settings.layer_mm, Some(0.2));
    let r = data.recipe.unwrap();
    assert_eq!(r.settings.nozzle_mm, None);
    assert_eq!(r.settings.layer_mm, None);
}

#[tokio::test]
async fn non_uuid_attempt_id_is_regenerated_once() {
    let toml = format!(
        r#"schema = 1
updated_at = 5000

[recipe]
updated_at = 5000
from_attempt = "bogus"

[[attempts]]
id = "not-a-uuid"
printed_at = 1763000000000
result = "success"
notes = "keep me"

[[attempts]]
id = "{ID1}"
printed_at = 1763000000001
result = "failed"
"#
    );
    let f = Fx::new(&toml).await;
    f.scan().await;
    let data = f.engine.model_data(f.model().await).await.unwrap().unwrap();
    assert_eq!(data.attempts.len(), 2);
    assert!(data.attempts.iter().any(|a| a.notes == "keep me"));
    assert_eq!(data.recipe.unwrap().from_attempt, None);
    // The file now carries the new id, and re-importing it adds nothing.
    let written = f.file();
    assert!(written.attempts.iter().all(|a| a.id != "not-a-uuid"));
    assert_eq!(written.recipe.unwrap().from_attempt, None);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let text = fs::read_to_string(f.lib.path.join("Bin/.printdex.toml")).unwrap();
    fs::write(f.lib.path.join("Bin/.printdex.toml"), &text).unwrap();
    f.scan().await;
    let data = f.engine.model_data(f.model().await).await.unwrap().unwrap();
    assert_eq!(data.attempts.len(), 2);
    assert_eq!(
        fs::read_to_string(f.lib.path.join("Bin/.printdex.toml")).unwrap(),
        text
    );
}

#[tokio::test]
async fn oversized_custom_settings_and_recipe_notes_are_clipped_not_lost() {
    // 150 custom settings (over the 100 the database takes), with one
    // over-long key and value, on both the attempt and the recipe, and
    // 150 recipe notes (over 100).
    let mut custom = String::new();
    for i in 0..150 {
        custom.push_str(&format!("k{i:03} = \"v{i}\"\n"));
    }
    custom.push_str(&format!(
        "\"{}\" = \"{}\"\n",
        "K".repeat(400),
        "V".repeat(2000)
    ));
    let mut notes = String::new();
    for i in 0..150 {
        notes.push_str(&format!("[[recipe.notes]]\ntext = \"note {i}\"\n"));
    }
    let toml = format!(
        r#"schema = 1
updated_at = 5000

[[attempts]]
id = "{ID1}"
printed_at = 1763000000000
result = "success"
notes = "keep me"
[attempts.settings]
layer_mm = 0.2
[attempts.settings.custom]
{custom}
[recipe]
updated_at = 5000
[recipe.settings]
layer_mm = 0.3
[recipe.settings.custom]
{custom}
{notes}"#
    );
    let f = Fx::new(&toml).await;
    f.scan().await;
    let data = f.engine.model_data(f.model().await).await.unwrap().unwrap();
    assert_eq!(data.attempts.len(), 1, "the attempt was refused");
    let a = &data.attempts[0];
    assert_eq!(a.notes, "keep me");
    assert_eq!(a.settings.layer_mm, Some(0.2));
    assert_eq!(a.settings.custom.len(), 100);
    assert!(
        a.settings
            .custom
            .iter()
            .all(|(k, v)| k.len() <= 256 && v.len() <= 1024)
    );
    let r = data.recipe.expect("the recipe was refused");
    assert_eq!(r.settings.layer_mm, Some(0.3));
    assert_eq!(r.settings.custom.len(), 100);
    assert_eq!(r.notes.len(), 100);
    assert_eq!(r.notes[0].text, "note 0");
    // The rewritten file keeps them too.
    let written = f.file();
    assert_eq!(written.attempts.len(), 1);
    assert_eq!(written.recipe.unwrap().notes.len(), 100);
}

#[tokio::test]
async fn non_uuid_attempt_id_is_the_same_in_every_install() {
    let toml = r#"schema = 1
updated_at = 5000

[[attempts]]
id = "not-a-uuid"
printed_at = 1763000000000
result = "success"
"#;
    // Two installs import the file before either rewrites it.
    let mut ids = Vec::new();
    for _ in 0..2 {
        let f = Fx::new(toml).await;
        f.scan().await;
        let data = f.engine.model_data(f.model().await).await.unwrap().unwrap();
        assert_eq!(data.attempts.len(), 1);
        ids.push(data.attempts[0].id);
    }
    assert_eq!(ids[0], ids[1]);
}

#[tokio::test]
async fn templated_sidecars_with_the_same_junk_id_keep_both_attempts() {
    // Two models whose hand-written sidecars come from one template: no
    // model_id, the same non-UUID attempt id and print time.
    let toml = r#"schema = 1
updated_at = 5000

[[attempts]]
id = "1"
printed_at = 1763000000000
result = "success"
notes = "templated"
"#;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    for m in ["Bin", "Box"] {
        fs::create_dir_all(root.join(m)).unwrap();
        fs::write(root.join(m).join("a.stl"), b"a").unwrap();
    }
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    for m in ["Bin", "Box"] {
        fs::write(root.join(m).join(".printdex.toml"), toml).unwrap();
    }
    let s = engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(s.sidecars_imported, 2);
    engine.flush_sidecars().await;
    let hits = engine.search("", 10).await.unwrap();
    let mut ids = Vec::new();
    for m in ["Bin", "Box"] {
        let id = hits.iter().find(|h| h.name == m).unwrap().id;
        let data = engine.model_data(id).await.unwrap().unwrap();
        assert_eq!(data.attempts.len(), 1, "{m} lost its attempt");
        assert_eq!(data.attempts[0].notes, "templated");
        ids.push(data.attempts[0].id);
        let written =
            SidecarFile::parse(&fs::read_to_string(root.join(m).join(".printdex.toml")).unwrap())
                .unwrap();
        assert_eq!(written.attempts.len(), 1, "{m}'s file lost its attempt");
    }
    assert_ne!(ids[0], ids[1]);
}
