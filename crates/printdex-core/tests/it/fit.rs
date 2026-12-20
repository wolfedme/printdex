//! Fit in search filters, card hits and the model view.

use std::fs;

use printdex_core::maintenance::Printer;
use printdex_core::{
    Engine, FitState, Grouping, LastMaintained, ModelId, PrinterId, Scope, SearchFilter, SortOrder,
    Volume,
};
use sqlx::sqlite::SqliteConnectOptions;

struct Fx {
    dir: tempfile::TempDir,
    engine: Engine,
}

impl Fx {
    async fn new(files: &[&str]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        for f in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, f).unwrap();
        }
        let engine = Engine::open(&dir.path().join("data")).await.unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        engine
            .rescan(lib.id, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        Fx { dir, engine }
    }

    /// Runs `sql` on the data file with `bind` text arguments.
    async fn exec(&self, sql: &'static str, bind: &[&str]) {
        let opts = SqliteConnectOptions::new().filename(self.dir.path().join("data/printdex.db"));
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        let mut q = sqlx::query(sql);
        for b in bind {
            q = q.bind(*b);
        }
        q.execute(&pool).await.unwrap();
        pool.close().await;
    }

    /// Stores a measured fit size on the part at `rel`.
    async fn measure(&self, rel: &str, fit: [f32; 3]) {
        let opts = SqliteConnectOptions::new().filename(self.dir.path().join("data/printdex.db"));
        let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
        sqlx::query(
            "UPDATE parts SET fit_a = ?, fit_b = ?, fit_c = ?, measured_fp = fp_hash
             WHERE rel_path = ?",
        )
        .bind(f64::from(fit[0]))
        .bind(f64::from(fit[1]))
        .bind(f64::from(fit[2]))
        .bind(rel)
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;
    }

    async fn printer(&self, name: &str, volume: Option<[u16; 3]>) -> PrinterId {
        let id = self
            .engine
            .add_printer(name, None, LastMaintained::Today)
            .await
            .unwrap();
        let mut p = self.row(id).await;
        p.build_volume = volume.map(Volume);
        self.engine.update_printer(&p).await.unwrap();
        id
    }

    async fn row(&self, id: PrinterId) -> Printer {
        let m = self.engine.maintenance().await.unwrap();
        m.printers
            .into_iter()
            .map(|v| v.printer)
            .chain(m.archived)
            .find(|p| p.id == id)
            .unwrap()
    }

    async fn model(&self, rel: &str) -> ModelId {
        let all = self
            .engine
            .search_refs(
                &Scope::All,
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                Grouping::Flat,
            )
            .await
            .unwrap();
        let ids: Vec<_> = all.refs.iter().map(|r| r.id).collect();
        self.engine
            .hits(&ids)
            .await
            .unwrap()
            .into_iter()
            .find(|h| h.rel_path == rel)
            .unwrap()
            .id
    }

    async fn names(&self, filter: &SearchFilter, grouping: Grouping) -> Vec<String> {
        let refs = self
            .engine
            .search_refs(&Scope::All, "", filter, SortOrder::Name, grouping)
            .await
            .unwrap();
        let mut v: Vec<_> = self
            .engine
            .hits(&refs.refs.iter().map(|r| r.id).collect::<Vec<_>>())
            .await
            .unwrap()
            .into_iter()
            .map(|h| h.name)
            .collect();
        v.sort();
        v
    }
}

fn on(id: PrinterId, v: [u16; 3]) -> SearchFilter {
    SearchFilter {
        fits_on: vec![(id, Volume(v))],
        ..SearchFilter::default()
    }
}

const FILES: &[&str] = &[
    "Fits/a.stl",
    "Partly/a.stl",
    "Partly/b.stl",
    "Big/a.stl",
    "Unmeasured/a.stl",
];

async fn three_models() -> (Fx, PrinterId) {
    let fx = Fx::new(FILES).await;
    fx.measure("Fits/a.stl", [100.0, 50.0, 10.0]).await;
    fx.measure("Partly/a.stl", [100.0, 50.0, 10.0]).await;
    fx.measure("Partly/b.stl", [400.0, 300.0, 10.0]).await;
    fx.measure("Big/a.stl", [400.0, 300.0, 10.0]).await;
    let p = fx.printer("MK4", Some([250, 210, 220])).await;
    (fx, p)
}

#[tokio::test]
async fn fits_filter_keeps_fits_and_partly() {
    let (fx, p) = three_models().await;
    let f = on(p, [250, 210, 220]);
    assert!(!f.is_empty());
    for g in [Grouping::Flat, Grouping::Folder] {
        assert_eq!(fx.names(&f, g).await, ["Fits", "Partly"]);
    }
}

#[tokio::test]
async fn fits_filter_any_of_two_printers() {
    let (fx, p) = three_models().await;
    let big = fx.printer("Big", Some([500, 500, 500])).await;
    let f = SearchFilter {
        fits_on: vec![(p, Volume([250, 210, 220])), (big, Volume([500, 500, 500]))],
        ..SearchFilter::default()
    };
    assert_eq!(
        fx.names(&f, Grouping::Flat).await,
        ["Big", "Fits", "Partly"]
    );
}

#[tokio::test]
async fn unmeasured_model_left_out_of_filter() {
    let (fx, p) = three_models().await;
    let names = fx.names(&on(p, [250, 210, 220]), Grouping::Flat).await;
    assert!(!names.contains(&"Unmeasured".to_owned()));
    // A part measured for an older version of the file doesn't count.
    fx.exec(
        "UPDATE parts SET measured_fp = coalesce(fp_hash, 0) + 1 WHERE rel_path = 'Fits/a.stl'",
        &[],
    )
    .await;
    assert_eq!(
        fx.names(&on(p, [250, 210, 220]), Grouping::Flat).await,
        ["Partly"]
    );
}

#[tokio::test]
async fn hit_fit_too_big_only_when_no_part_fits_any_printer() {
    let (fx, p) = three_models().await;
    let mut by_name = std::collections::HashMap::new();
    let refs = fx
        .engine
        .search_refs(
            &Scope::All,
            "",
            &SearchFilter::default(),
            SortOrder::Name,
            Grouping::Flat,
        )
        .await
        .unwrap();
    let ids: Vec<_> = refs.refs.iter().map(|r| r.id).collect();
    for h in fx.engine.hits(&ids).await.unwrap() {
        by_name.insert(h.name.clone(), h.fit);
    }
    assert_eq!(by_name["Fits"], FitState::Fits);
    assert_eq!(by_name["Partly"], FitState::Partly);
    assert_eq!(by_name["Big"], FitState::TooBig);
    assert_eq!(by_name["Unmeasured"], FitState::Unknown);

    // A second printer that takes the big part makes it fit somewhere.
    let big = fx.printer("Big", Some([500, 500, 500])).await;
    let hits = fx.engine.hits(&ids).await.unwrap();
    let fit = |n: &str| hits.iter().find(|h| h.name == n).unwrap().fit;
    assert_eq!(fit("Big"), FitState::Fits);
    assert_eq!(fit("Partly"), FitState::Fits);

    // A scope narrows the summary to those printers.
    let hits = fx.engine.hits_for(&ids, Some(&[p])).await.unwrap();
    assert_eq!(
        hits.iter().find(|h| h.name == "Big").unwrap().fit,
        FitState::TooBig
    );
    let hits = fx.engine.hits_for(&ids, Some(&[big])).await.unwrap();
    assert_eq!(
        hits.iter().find(|h| h.name == "Big").unwrap().fit,
        FitState::Fits
    );
}

#[tokio::test]
async fn no_printers_with_volume_means_unknown() {
    let fx = Fx::new(FILES).await;
    fx.measure("Fits/a.stl", [100.0, 50.0, 10.0]).await;
    let m = fx.model("Fits").await;
    let fit = |h: Vec<printdex_core::ModelHit>| h[0].fit;
    assert_eq!(fit(fx.engine.hits(&[m]).await.unwrap()), FitState::Unknown);
    // A printer without a volume.
    fx.printer("NoVol", None).await;
    assert_eq!(fit(fx.engine.hits(&[m]).await.unwrap()), FitState::Unknown);
    // An archived printer with one.
    let id = fx.printer("Old", Some([250, 210, 220])).await;
    let mut p = fx.row(id).await;
    p.archived = true;
    fx.engine.update_printer(&p).await.unwrap();
    assert_eq!(fit(fx.engine.hits(&[m]).await.unwrap()), FitState::Unknown);
    assert!(fx.engine.model(m).await.unwrap().unwrap().fit.is_empty());
}

#[tokio::test]
async fn detail_lists_per_printer_state_and_too_big_parts() {
    let (fx, p) = three_models().await;
    let big = fx.printer("Big", Some([500, 500, 500])).await;
    let d = fx
        .engine
        .model(fx.model("Partly").await)
        .await
        .unwrap()
        .unwrap();
    let state = |id| d.fit.iter().find(|f| f.0 == id).unwrap().clone();
    assert_eq!(state(p), (p, "MK4".to_owned(), FitState::Partly));
    assert_eq!(state(big), (big, "Big".to_owned(), FitState::Fits));
    assert_eq!(d.parts[0].fit, Some([100.0, 50.0, 10.0]));
    assert!(d.parts[0].too_big_for.is_empty());
    assert_eq!(d.parts[1].fit, Some([400.0, 300.0, 10.0]));
    assert_eq!(d.parts[1].too_big_for, ["MK4"]);
}

#[tokio::test]
async fn unmeasured_in_counts_models_with_a_part_to_measure() {
    let (fx, p) = three_models().await;
    let count = |f: SearchFilter| {
        let e = &fx.engine;
        async move { e.unmeasured_in(&Scope::All, "", &f).await.unwrap() }
    };
    // Only "Unmeasured" has a part without a size; a fits filter doesn't narrow it.
    assert_eq!(count(SearchFilter::default()).await, 1);
    assert_eq!(count(on(p, [250, 210, 220])).await, 1);
    // A part measured for an older version of its file counts again.
    fx.exec(
        "UPDATE parts SET measured_fp = coalesce(fp_hash, 0) + 1 WHERE rel_path = 'Fits/a.stl'",
        &[],
    )
    .await;
    assert_eq!(count(SearchFilter::default()).await, 2);
    let none = SearchFilter::default();
    let narrowed = fx.engine.unmeasured_in(&Scope::All, "unmeasured", &none);
    assert_eq!(narrowed.await.unwrap(), 1);
    // A part that failed to measure for this version no longer waits.
    fx.exec(
        "UPDATE parts SET measure_failed_fp = fp_hash WHERE rel_path = 'Unmeasured/a.stl'",
        &[],
    )
    .await;
    assert_eq!(count(SearchFilter::default()).await, 1);
    assert_eq!(fx.engine.measure_left().await.unwrap(), 1, "agrees");
}
