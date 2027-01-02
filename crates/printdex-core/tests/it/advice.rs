//! AI print advice: part facts measured locally and cached.

use std::fs;
use std::path::Path;

use printdex_core::{Engine, ModelId};

/// An ASCII STL of a closed box from `lo` to `hi`.
pub(crate) fn box_stl(lo: [f32; 3], hi: [f32; 3]) -> String {
    let v = |i: usize| {
        [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ]
    };
    let quads = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let mut s = String::from("solid box\n");
    for q in quads {
        for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
            s.push_str("facet normal 0 0 0\nouter loop\n");
            for i in t {
                let p = v(i);
                s.push_str(&format!("vertex {} {} {}\n", p[0], p[1], p[2]));
            }
            s.push_str("endloop\nendfacet\n");
        }
    }
    s.push_str("endsolid box\n");
    s
}

pub(crate) struct Fx {
    pub dir: tempfile::TempDir,
    pub engine: Engine,
}

impl Fx {
    /// A library at `<tmp>/lib` holding `files` (path, content).
    pub(crate) async fn new(files: &[(&str, String)]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        for (f, body) in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        // Never the real OS keychain: a test must not touch the user's key.
        let engine = Engine::open(&dir.path().join("data"))
            .await
            .unwrap()
            .with_secret_store(std::sync::Arc::new(
                printdex_core::backup::secrets::Store::with_backend(None),
            ));
        let lib = engine.add_library(&root, None).await.unwrap();
        engine
            .rescan(lib.id, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        Fx { dir, engine }
    }

    pub(crate) fn root(&self) -> std::path::PathBuf {
        self.dir.path().join("lib")
    }

    pub(crate) async fn only_model(&self) -> ModelId {
        let hits = self.engine.search("", 10).await.unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        hits[0].id
    }
}

fn remove(p: &Path) {
    fs::remove_file(p).unwrap();
}

#[tokio::test]
async fn model_facts_measures_each_part() {
    let fx = Fx::new(&[
        ("m/cube.stl", box_stl([0.0; 3], [20.0; 3])),
        ("m/pin.stl", box_stl([0.0; 3], [5.0, 5.0, 60.0])),
    ])
    .await;
    let id = fx.only_model().await;
    let facts = fx.engine.model_facts(id).await.unwrap();
    assert_eq!(facts.len(), 2);
    let mut sizes: Vec<[f32; 3]> = facts.iter().map(|(_, f)| f.unwrap().size_mm).collect();
    sizes.sort_by(|a, b| a[2].total_cmp(&b[2]));
    assert_eq!(sizes, vec![[20.0, 20.0, 20.0], [5.0, 5.0, 60.0]]);
}

#[tokio::test]
async fn model_facts_unreadable_part_is_none() {
    let fx = Fx::new(&[
        ("m/a_good.stl", box_stl([0.0; 3], [20.0; 3])),
        ("m/b_bad.stl", "solid nope\nthis is not an stl\n".to_owned()),
    ])
    .await;
    let id = fx.only_model().await;
    let facts = fx.engine.model_facts(id).await.unwrap();
    assert_eq!(facts.iter().filter(|(_, f)| f.is_some()).count(), 1);
    assert_eq!(facts.iter().filter(|(_, f)| f.is_none()).count(), 1);
}

#[tokio::test]
async fn model_facts_is_cached() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    assert!(fx.engine.model_facts(id).await.unwrap()[0].1.is_some());
    remove(&fx.root().join("m/cube.stl"));
    assert!(fx.engine.model_facts(id).await.unwrap()[0].1.is_some());
}

fn attempt(
    result: printdex_core::AttemptResult,
    material: &str,
    layer: f32,
) -> printdex_core::NewAttempt {
    printdex_core::NewAttempt {
        printed_at: 1_700_000_000_000,
        result,
        settings: printdex_core::PrintSettings {
            material: printdex_core::Material::parse(material),
            layer_mm: Some(layer),
            ..Default::default()
        },
        duration_min: None,
        notes: "stringing on the hull".to_owned(),
        parts: Vec::new(),
        spools: Vec::new(),
        queue_count: false,
        sliced_from: None,
    }
}

#[tokio::test]
async fn context_has_no_paths() {
    let fx = Fx::new(&[(
        "secret/folder/Benchy/hull.stl",
        box_stl([0.0; 3], [20.0; 3]),
    )])
    .await;
    let id = fx.only_model().await;
    let ctx = fx
        .engine
        .advice_context(id, printdex_core::advice::Moment::StartingSettings)
        .await
        .unwrap();
    let json = serde_json::to_string(&ctx).unwrap();
    assert!(json.contains("hull.stl"), "{json}");
    assert!(!json.contains('/'), "{json}");
    assert!(!json.contains('\\'), "{json}");
    assert!(!json.contains("secret"), "{json}");
    assert!(
        !json.contains(&fx.dir.path().display().to_string()),
        "{json}"
    );
}

#[tokio::test]
async fn history_picks_same_material_successes() {
    use printdex_core::AttemptResult::{Failed, Success};
    let fx = Fx::new(&[
        ("a/a.stl", box_stl([0.0; 3], [20.0; 3])),
        ("b/b.stl", box_stl([0.0; 3], [21.0; 3])),
    ])
    .await;
    let hits = fx.engine.search("", 10).await.unwrap();
    let (a, b) = (hits[0].id, hits[1].id);
    fx.engine
        .log_attempt(b, &attempt(Success, "PETG", 0.2))
        .await
        .unwrap();
    fx.engine
        .log_attempt(b, &attempt(Success, "PLA", 0.12))
        .await
        .unwrap();
    fx.engine
        .log_attempt(b, &attempt(Failed, "PETG", 0.28))
        .await
        .unwrap();
    fx.engine
        .log_attempt(a, &attempt(Failed, "PETG", 0.16))
        .await
        .unwrap();
    let ctx = fx
        .engine
        .advice_context(a, printdex_core::advice::Moment::StartingSettings)
        .await
        .unwrap();
    assert_eq!(ctx.material.as_deref(), Some("PETG"));
    let layers: Vec<Option<f32>> = ctx.history.iter().map(|s| s.layer_mm).collect();
    assert_eq!(layers, vec![Some(0.2)]);
}

/// A provider that answers with fixed text and records what it got.
struct Canned {
    replies: std::sync::Mutex<Vec<String>>,
    images: std::sync::Mutex<Vec<usize>>,
    vision: bool,
}

impl Canned {
    fn new(replies: &[&str], vision: bool) -> Canned {
        Canned {
            replies: std::sync::Mutex::new(replies.iter().rev().map(|s| (*s).to_owned()).collect()),
            images: std::sync::Mutex::new(Vec::new()),
            vision,
        }
    }
}

impl printdex_core::advice::AdviceProvider for Canned {
    fn label(&self) -> String {
        "canned".to_owned()
    }
    fn reads_images(&self) -> bool {
        self.vision
    }
    fn advise<'a>(
        &'a self,
        _ctx: &'a printdex_core::advice::AdviceContext,
        images: &'a [printdex_core::advice::Image],
    ) -> printdex_core::advice::provider::AdviceFuture<'a> {
        self.images.lock().unwrap().push(images.len());
        let r = self.replies.lock().unwrap().pop().unwrap_or_default();
        Box::pin(async move { Ok(r) })
    }
}

const GOOD: &str = r#"{"summary":"Start here","settings":[{"field":"layer_mm","value":"0.2","reason":"fine"}],"notes":[],"findings":[]}"#;

#[tokio::test]
async fn advise_off_is_off_error() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let r = fx
        .engine
        .advise(
            id,
            printdex_core::advice::Moment::StartingSettings,
            &printdex_core::advice::AiConfig::Off,
            true,
            tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert_eq!(r.unwrap_err(), printdex_core::advice::AdviceError::Off);
}

#[tokio::test]
async fn advise_claude_without_key_is_no_key() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let cfg = printdex_core::advice::AiConfig::Claude {
        model: "claude-opus-5-5".into(),
    };
    fx.engine.set_ai_key(&cfg, None);
    let r = fx
        .engine
        .advise(
            id,
            printdex_core::advice::Moment::StartingSettings,
            &cfg,
            false,
            Default::default(),
        )
        .await;
    assert_eq!(r.unwrap_err(), printdex_core::advice::AdviceError::NoKey);
}

#[tokio::test]
async fn advise_retries_once_on_junk_then_reads() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let p = Canned::new(&["Sure! here you go", GOOD], false);
    let a = fx
        .engine
        .advise_with(
            &p,
            id,
            printdex_core::advice::Moment::StartingSettings,
            false,
            Default::default(),
        )
        .await
        .unwrap();
    assert_eq!(a.answer.summary, "Start here");
    assert_eq!(a.label, "canned");
    assert!(a.sent.contains("cube.stl"));
}

#[tokio::test]
async fn advise_sends_pictures_only_when_on_and_read() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let m = printdex_core::advice::Moment::StartingSettings;
    let on = Canned::new(&[GOOD], true);
    fx.engine
        .advise_with(&on, id, m, true, Default::default())
        .await
        .unwrap();
    let off = Canned::new(&[GOOD], true);
    fx.engine
        .advise_with(&off, id, m, false, Default::default())
        .await
        .unwrap();
    let blind = Canned::new(&[GOOD], false);
    fx.engine
        .advise_with(&blind, id, m, true, Default::default())
        .await
        .unwrap();
    assert_eq!(*on.images.lock().unwrap(), vec![4]);
    assert_eq!(*off.images.lock().unwrap(), vec![0]);
    assert_eq!(*blind.images.lock().unwrap(), vec![0]);
}

#[tokio::test]
async fn advise_cancelled_is_cancelled() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    let p = Canned::new(&[GOOD], false);
    let r = fx
        .engine
        .advise_with(
            &p,
            id,
            printdex_core::advice::Moment::StartingSettings,
            false,
            cancel,
        )
        .await;
    assert_eq!(
        r.unwrap_err(),
        printdex_core::advice::AdviceError::Cancelled
    );
}

#[tokio::test]
async fn advise_names_parts_it_could_not_measure() {
    let fx = Fx::new(&[
        ("m/cube.stl", box_stl([0.0; 3], [20.0; 3])),
        ("m/broken.stl", "solid nope\nthis is not an stl".to_owned()),
    ])
    .await;
    let id = fx.only_model().await;
    let p = Canned::new(&[GOOD], false);
    let a = fx
        .engine
        .advise_with(
            &p,
            id,
            printdex_core::advice::Moment::StartingSettings,
            false,
            tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(a.unmeasured, vec!["broken.stl".to_owned()]);
}

#[tokio::test]
async fn after_failure_context_has_attempt_and_notes() {
    use printdex_core::AttemptResult::Failed;
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let aid = fx
        .engine
        .log_attempt(id, &attempt(Failed, "PETG", 0.28))
        .await
        .unwrap();
    let ctx = fx
        .engine
        .advice_context(id, printdex_core::advice::Moment::AfterFailure(aid))
        .await
        .unwrap();
    assert_eq!(ctx.moment, "after_failure");
    let a = ctx.attempt.expect("the failed attempt");
    assert_eq!(a.result, "failed");
    assert_eq!(a.notes, "stringing on the hull");
    assert_eq!(a.settings.layer_mm, Some(0.28));
}

#[tokio::test]
async fn after_failure_sends_photos_only_when_pictures_on() {
    use printdex_core::AttemptResult::Failed;
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    let aid = fx
        .engine
        .log_attempt(id, &attempt(Failed, "PLA", 0.2))
        .await
        .unwrap();
    let photo = fx.dir.path().join("spaghetti.png");
    image::RgbImage::from_pixel(8, 8, image::Rgb([200, 30, 30]))
        .save(&photo)
        .unwrap();
    fx.engine.add_photo(aid, &photo).await.unwrap();
    let m = printdex_core::advice::Moment::AfterFailure(aid);
    let on = Canned::new(&[GOOD], true);
    fx.engine
        .advise_with(&on, id, m, true, Default::default())
        .await
        .unwrap();
    let off = Canned::new(&[GOOD], true);
    fx.engine
        .advise_with(&off, id, m, false, Default::default())
        .await
        .unwrap();
    // Four renders plus the attempt's photo; nothing with pictures off.
    assert_eq!(*on.images.lock().unwrap(), vec![5]);
    assert_eq!(*off.images.lock().unwrap(), vec![0]);
}

/// Each service keeps its own key, and only a server of one's own goes
/// without.
#[tokio::test]
async fn online_services_have_their_own_keys() {
    use printdex_core::advice::{AdviceError, AiConfig, Service};
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let groq = AiConfig::online(Service::Groq);
    let mistral = AiConfig::online(Service::Mistral);
    fx.engine.set_ai_key(&groq, Some(" gsk-1 "));
    assert!(fx.engine.has_ai_key(&groq));
    assert!(!fx.engine.has_ai_key(&mistral));
    assert_eq!(fx.engine.ai_test(&mistral).await, Err(AdviceError::NoKey));
    fx.engine.set_ai_key(&groq, None);
    assert!(!fx.engine.has_ai_key(&groq));

    let own = AiConfig::Online {
        service: Service::Other,
        url: "http://127.0.0.1:9/v1".into(),
        model: "m".into(),
        vision: false,
    };
    assert!(matches!(
        fx.engine.ai_test(&own).await,
        Err(AdviceError::Unreachable(_))
    ));
}
