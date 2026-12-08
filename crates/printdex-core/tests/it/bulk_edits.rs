//! Bulk material and tag edits over thousands of models: few write
//! transactions, every changed model's sidecar and sync noted exactly once.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use printdex_core::sidecar::SidecarFile;
use printdex_core::{
    Engine, EngineEvent, Material, ModelId, PrintSettings, Recipe, RecipeNote, Supports,
};
use tokio_util::sync::CancellationToken;

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    engine: Engine,
    /// Model ids by name, in name order.
    models: Vec<(String, ModelId)>,
}

/// A library of `n` folder models, `M00000/a.stl`, scanned.
async fn library(n: usize) -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    for i in 0..n {
        let d = root.join(format!("M{i:05}"));
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("a.stl"), b"x").unwrap();
    }
    let engine = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = engine.add_library(&root, None).await.unwrap();
    engine
        .rescan(lib.id, CancellationToken::new())
        .await
        .unwrap();
    let limit = u32::try_from(n + 10).unwrap();
    let models: Vec<_> = engine
        .search("", limit)
        .await
        .unwrap()
        .into_iter()
        .map(|h| (h.name, h.id))
        .collect();
    assert_eq!(models.len(), n);
    Fx {
        _dir: dir,
        root,
        engine,
        models,
    }
}

impl Fx {
    fn ids(&self) -> Vec<ModelId> {
        self.models.iter().map(|(_, id)| *id).collect()
    }

    fn sidecar(&self, name: &str) -> SidecarFile {
        let text = fs::read_to_string(self.root.join(name).join(".printdex.toml")).unwrap();
        SidecarFile::parse(&text).unwrap()
    }
}

fn tag_count(tags: &[printdex_core::TagCount], name: &str) -> u64 {
    tags.iter().find(|t| t.name == name).map_or(0, |t| t.count)
}

/// `ModelDataChanged` events waiting on `rx`, counted per model.
fn changed_events(
    rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>,
) -> HashMap<ModelId, usize> {
    let mut seen = HashMap::new();
    loop {
        match rx.try_recv() {
            Ok(EngineEvent::ModelDataChanged(id)) => *seen.entry(id).or_default() += 1,
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => return seen,
            Err(e) => panic!("events: {e}"),
        }
    }
}

#[tokio::test]
async fn set_material_on_many_models_uses_few_transactions() {
    let f = library(3_000).await;
    let ids = f.ids();
    let kept = Recipe {
        settings: PrintSettings {
            material: Some(Material::Pla),
            supports: Some(Supports::Tree),
            bed_temp: Some(60),
            ..PrintSettings::default()
        },
        notes: vec![RecipeNote {
            material: None,
            text: "Brim".into(),
        }],
        ..Recipe::default()
    };
    for &id in &ids[..20] {
        f.engine.set_recipe(id, Some(&kept)).await.unwrap();
    }
    // Let the change notes of the setup land before counting.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let before = f.engine.write_transactions();
    let n = f
        .engine
        .set_material(&ids, Some(Material::Petg))
        .await
        .unwrap();
    let txs = f.engine.write_transactions() - before;

    assert_eq!(n, 3_000);
    assert!(txs <= 10, "{txs} write transactions for 3,000 models");
    for (i, &id) in ids.iter().enumerate() {
        let r = f.engine.model_data(id).await.unwrap().unwrap().recipe;
        let r = r.unwrap_or_else(|| panic!("model {i} has no recipe"));
        assert_eq!(r.settings.material, Some(Material::Petg), "model {i}");
        if i < 20 {
            assert_eq!(r.settings.supports, Some(Supports::Tree));
            assert_eq!(r.settings.bed_temp, Some(60));
            assert_eq!(r.notes, kept.notes);
        } else {
            assert_eq!(r.settings.bed_temp, None);
        }
    }
    // The material is searchable (full-text row refreshed).
    let hits = f.engine.search("petg", 5_000).await.unwrap();
    assert_eq!(hits.len(), 3_000);

    // Same again changes nothing; clearing drops the material-only recipes.
    let again = f
        .engine
        .set_material(&ids, Some(Material::Petg))
        .await
        .unwrap();
    assert_eq!(again, 0);
    let cleared = f.engine.set_material(&ids, None).await.unwrap();
    assert_eq!(cleared, 3_000);
    let first = f.engine.model_data(ids[0]).await.unwrap().unwrap().recipe;
    assert_eq!(first.unwrap().settings.bed_temp, Some(60));
    let last = f
        .engine
        .model_data(ids[2_999])
        .await
        .unwrap()
        .unwrap()
        .recipe;
    assert_eq!(last, None);
}

#[tokio::test]
async fn bulk_tag_add_and_remove() {
    let f = library(2_500).await;
    let ids = f.ids();

    let before = f.engine.write_transactions();
    let added = f.engine.add_tag_many(&ids, "x").await.unwrap();
    assert!(f.engine.write_transactions() - before <= 10);
    assert_eq!(added, 2_500);
    assert_eq!(tag_count(&f.engine.tags().await.unwrap(), "x"), 2_500);
    assert_eq!(
        f.engine.search("x", 5_000).await.unwrap().len(),
        2_500,
        "tag is searchable"
    );

    let removed = f.engine.remove_tag_many(&ids[..1_000], "X").await.unwrap();
    assert_eq!(removed, 1_000);
    assert_eq!(tag_count(&f.engine.tags().await.unwrap(), "x"), 1_500);
    let data = f.engine.model_data(ids[0]).await.unwrap().unwrap();
    assert!(data.tags.is_empty());

    // Already tagged: nothing changes.
    let again = f.engine.add_tag_many(&ids[1_000..], "x").await.unwrap();
    assert_eq!(again, 0);
    // Removing from models without it: nothing changes.
    let none = f.engine.remove_tag_many(&ids[..1_000], "x").await.unwrap();
    assert_eq!(none, 0);
    // Removing the last uses drops the tag.
    let rest = f.engine.remove_tag_many(&ids, "x").await.unwrap();
    assert_eq!(rest, 1_500);
    assert_eq!(tag_count(&f.engine.tags().await.unwrap(), "x"), 0);

    assert!(f.engine.add_tag_many(&ids, "  ").await.is_err());
}

#[tokio::test]
async fn bulk_edits_notify_sidecars_and_sync_once_per_model() {
    let f = library(300).await;
    let ids = f.ids();
    let queued = f.engine.sync_queued().await.unwrap();
    let mut rx = f.engine.subscribe();

    // Duplicates in the selection still change (and notify) a model once.
    let mut sel: Vec<ModelId> = ids[..200].to_vec();
    sel.extend_from_slice(&ids[..50]);
    assert_eq!(f.engine.add_tag_many(&sel, "bulk").await.unwrap(), 200);
    let seen = changed_events(&mut rx);
    assert_eq!(seen.len(), 200);
    for id in &ids[..200] {
        assert_eq!(seen.get(id), Some(&1), "tag add notified once");
    }

    assert_eq!(
        f.engine
            .set_material(&ids, Some(Material::Asa))
            .await
            .unwrap(),
        300
    );
    let seen = changed_events(&mut rx);
    assert_eq!(seen.len(), 300);
    assert!(seen.values().all(|&n| n == 1), "material notified once");

    assert_eq!(
        f.engine.remove_tag_many(&ids[..100], "bulk").await.unwrap(),
        100
    );
    let seen = changed_events(&mut rx);
    assert_eq!(seen.len(), 100);
    assert!(seen.values().all(|&n| n == 1), "tag remove notified once");

    f.engine.flush_sidecars().await;
    for (i, (name, _)) in f.models.iter().enumerate() {
        let s = f.sidecar(name);
        let want: &[&str] = if (100..200).contains(&i) {
            &["bulk"]
        } else {
            &[]
        };
        assert_eq!(s.tags, want, "{name}");
        let r = s
            .recipe
            .unwrap_or_else(|| panic!("{name} sidecar has no recipe"));
        assert_eq!(r.settings.material, Some(Material::Asa), "{name}");
    }

    let now = f.engine.sync_queued().await.unwrap();
    assert!(
        now >= 300,
        "every changed model waits for sync ({queued} -> {now})"
    );
}
