//! The filament drawer through the engine: spools, weigh-ins, print usage.

use std::fs;

use printdex_core::{
    Attempt, AttemptResult, CoreError, Engine, Filament, FilamentView, Material, ModelId,
    NewAttempt, PrintSettings, Recipe, SpoolId, SpoolUse, StockRule,
};
use tokio_util::sync::CancellationToken;

const DAY: i64 = 86_400_000;
const T0: i64 = 1_763_000_000_000;

async fn fx() -> (tempfile::TempDir, Engine, ModelId) {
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
    let id = engine.search("bin", 1).await.unwrap()[0].id;
    (dir, engine, id)
}

fn petg() -> Filament {
    let mut f = Filament::new(Material::Petg);
    f.brand = "Prusament".into();
    f.name = "Galaxy Black".into();
    f.color = Some([0x2a, 0x2a, 0x30]);
    f
}

fn print(at: i64, spools: Vec<SpoolUse>) -> NewAttempt {
    NewAttempt {
        printed_at: at,
        result: AttemptResult::Success,
        settings: PrintSettings::default(),
        duration_min: None,
        notes: String::new(),
        parts: vec![],
        spools,
        queue_count: false,
        sliced_from: None,
    }
}

async fn view(e: &Engine) -> Vec<FilamentView> {
    e.filaments().await.unwrap()
}

async fn left(e: &Engine, s: SpoolId) -> u32 {
    view(e)
        .await
        .iter()
        .flat_map(|f| f.spools.iter())
        .find(|v| v.spool.id == s)
        .unwrap()
        .remaining_g
}

#[tokio::test]
async fn add_filament_and_spools_numbers_increase() {
    let (_d, e, _) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 2).await.unwrap();
    assert_eq!((s[0].number, s[1].number), (1, 2));
    assert_eq!(s[0].net_g, 1000);
    let v = view(&e).await;
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].total_g, 2000);
    assert_eq!(v[0].filament.display_name(), "Prusament PETG Galaxy Black");
}

#[tokio::test]
async fn numbers_never_reused_after_delete() {
    let (_d, e, _) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 2).await.unwrap();
    e.delete_spool(s[1].id).await.unwrap();
    let n = e.add_spools(f, 1).await.unwrap();
    assert_eq!(n[0].number, 3);
}

#[tokio::test]
async fn weigh_in_then_history() {
    let (_d, e, _) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    e.weigh_in(s, 640, T0).await.unwrap();
    e.mark_dried(s, T0 + DAY).await.unwrap();
    assert_eq!(left(&e, s).await, 640);
    let h = e.spool_history(s).await.unwrap();
    assert_eq!(h.len(), 2);
    let spool = &view(&e).await[0].spools[0].spool;
    assert!(spool.opened);
    assert_eq!(spool.last_dried, Some(T0 + DAY));
}

#[tokio::test]
async fn delete_spool_with_usage_refused() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    e.log_attempt(
        m,
        &print(
            T0,
            vec![SpoolUse {
                spool: s,
                grams: 84,
            }],
        ),
    )
    .await
    .unwrap();
    assert!(matches!(
        e.delete_spool(s).await,
        Err(CoreError::SpoolInUse)
    ));
    assert!(matches!(
        e.delete_filament(f).await,
        Err(CoreError::SpoolInUse)
    ));
    e.set_used_up(s, true).await.unwrap();
    let v = view(&e).await;
    assert_eq!(v[0].total_g, 0);
    assert!(v[0].spools[0].spool.used_up_at.is_some());
}

#[tokio::test]
async fn low_stock_count_respects_opt_in() {
    let (_d, e, _) = fx().await;
    let mut f = petg();
    let id = e.save_filament(&f).await.unwrap();
    let s = e.add_spools(id, 1).await.unwrap()[0].id;
    e.weigh_in(s, 180, T0).await.unwrap();
    assert_eq!(e.low_stock_count().await.unwrap(), 0);
    f.rule = Some(StockRule::Grams(300));
    e.save_filament(&f).await.unwrap();
    assert_eq!(e.low_stock_count().await.unwrap(), 1);
    f.rule = Some(StockRule::Spares(1));
    e.save_filament(&f).await.unwrap();
    assert_eq!(
        e.low_stock_count().await.unwrap(),
        1,
        "the only spool is opened"
    );
    e.add_spools(id, 1).await.unwrap();
    assert_eq!(e.low_stock_count().await.unwrap(), 0);
}

#[tokio::test]
async fn log_attempt_with_spool_reduces_remaining() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    e.log_attempt(
        m,
        &print(
            T0,
            vec![SpoolUse {
                spool: s,
                grams: 84,
            }],
        ),
    )
    .await
    .unwrap();
    assert_eq!(left(&e, s).await, 916);
    let a = &e.model_data(m).await.unwrap().unwrap().attempts[0];
    assert_eq!(
        a.spools,
        vec![SpoolUse {
            spool: s,
            grams: 84
        }]
    );
}

#[tokio::test]
async fn late_logged_print_before_weigh_in_no_change() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    e.weigh_in(s, 640, T0 + DAY).await.unwrap();
    // Printed yesterday, logged after this morning's weigh-in.
    e.log_attempt(
        m,
        &print(
            T0,
            vec![SpoolUse {
                spool: s,
                grams: 200,
            }],
        ),
    )
    .await
    .unwrap();
    assert_eq!(left(&e, s).await, 640);
}

async fn only_attempt(e: &Engine, m: ModelId) -> Attempt {
    e.model_data(m).await.unwrap().unwrap().attempts[0].clone()
}

#[tokio::test]
async fn edit_printed_at_across_weigh_in_moves_usage() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    e.weigh_in(s, 640, T0 + DAY).await.unwrap();
    e.log_attempt(
        m,
        &print(
            T0,
            vec![SpoolUse {
                spool: s,
                grams: 200,
            }],
        ),
    )
    .await
    .unwrap();
    let mut a = only_attempt(&e, m).await;
    a.printed_at = T0 + 2 * DAY;
    e.update_attempt(&a).await.unwrap();
    assert_eq!(left(&e, s).await, 440);
}

#[tokio::test]
async fn edit_grams_updates_event() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let sp = e.add_spools(f, 2).await.unwrap();
    let (s1, s2) = (sp[0].id, sp[1].id);
    e.log_attempt(
        m,
        &print(
            T0,
            vec![SpoolUse {
                spool: s1,
                grams: 100,
            }],
        ),
    )
    .await
    .unwrap();
    let mut a = only_attempt(&e, m).await;
    a.spools = vec![
        SpoolUse {
            spool: s1,
            grams: 60,
        },
        SpoolUse {
            spool: s2,
            grams: 30,
        },
    ];
    e.update_attempt(&a).await.unwrap();
    assert_eq!(left(&e, s1).await, 940);
    assert_eq!(left(&e, s2).await, 970);
    a.spools = vec![SpoolUse {
        spool: s2,
        grams: 30,
    }];
    e.update_attempt(&a).await.unwrap();
    assert_eq!(left(&e, s1).await, 1000);
    assert_eq!(e.spool_history(s1).await.unwrap().len(), 0);
}

#[tokio::test]
async fn delete_attempt_restores_grams() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    e.log_attempt(
        m,
        &print(
            T0,
            vec![SpoolUse {
                spool: s,
                grams: 84,
            }],
        ),
    )
    .await
    .unwrap();
    let a = only_attempt(&e, m).await;
    e.delete_attempt(a.id).await.unwrap();
    assert_eq!(left(&e, s).await, 1000);
    e.delete_spool(s).await.unwrap();
}

#[tokio::test]
async fn unknown_spool_refused() {
    let (_d, e, m) = fx().await;
    let r = e
        .log_attempt(
            m,
            &print(
                T0,
                vec![SpoolUse {
                    spool: SpoolId::new(),
                    grams: 5,
                }],
            ),
        )
        .await;
    assert!(matches!(r, Err(CoreError::SpoolNotFound)));
    assert!(
        e.model_data(m)
            .await
            .unwrap()
            .is_none_or(|d| d.attempts.is_empty())
    );
}

#[tokio::test]
async fn recipe_filament_roundtrip() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let r = Recipe {
        filament: Some(f),
        ..Recipe::default()
    };
    e.set_recipe(m, Some(&r)).await.unwrap();
    let got = e.model_data(m).await.unwrap().unwrap().recipe.unwrap();
    assert_eq!(got.filament, Some(f));
}

pub(crate) fn sliced_3mf(path: &std::path::Path, slice: &str) {
    use std::io::Write;
    let f = fs::File::create(path).unwrap();
    let mut w = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default();
    w.start_file("Metadata/slice_info.config", opts).unwrap();
    w.write_all(slice.as_bytes()).unwrap();
    w.finish().unwrap();
}

#[tokio::test]
async fn prefill_matches_colour() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib/Clip");
    fs::create_dir_all(&root).unwrap();
    sliced_3mf(
        &root.join("clip.3mf"),
        r##"<config><plate><filament id="1" type="PETG" color="#2C2A31" used_g="84.4"/>
<filament id="2" type="PLA" color="#FFFFFF" used_g="3"/></plate></config>"##,
    );
    let e = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = e.add_library(&dir.path().join("lib"), None).await.unwrap();
    e.rescan(lib.id, CancellationToken::new()).await.unwrap();
    let m = e.search("clip", 1).await.unwrap()[0].id;
    let f = e.save_filament(&petg()).await.unwrap();
    let mut teal = petg();
    teal.id = printdex_core::FilamentId::new();
    teal.name = "Jungle Teal".into();
    teal.color = Some([0x2b, 0xb3, 0xb9]);
    let t = e.save_filament(&teal).await.unwrap();
    let black = e.add_spools(f, 1).await.unwrap()[0].id;
    e.add_spools(t, 1).await.unwrap();
    let rows = e.usage_prefill(m, &[], None).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].grams, 84);
    assert_eq!(rows[0].spool, Some(black));
    assert_eq!(rows[0].material, Some(Material::Petg));
    assert_eq!(rows[1].spool, None, "no white PLA in the drawer");
    // Only the printed parts count.
    assert!(
        e.usage_prefill(m, &["other.stl".into()], None)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn first_success_takes_single_spool_filament() {
    let (_d, e, m) = fx().await;
    let f = e.save_filament(&petg()).await.unwrap();
    let s = e.add_spools(f, 1).await.unwrap()[0].id;
    let a = e
        .log_attempt(
            m,
            &print(
                T0,
                vec![SpoolUse {
                    spool: s,
                    grams: 12,
                }],
            ),
        )
        .await
        .unwrap();
    assert!(e.recipe_from_first_success(a).await.unwrap());
    let r: Recipe = e.model_data(m).await.unwrap().unwrap().recipe.unwrap();
    assert_eq!(r.filament, Some(f));
}
