//! The print queue and favourites through the engine.

use std::fs;
use std::path::PathBuf;

use printdex_core::{
    AttemptResult, Engine, EngineEvent, Filament, LibraryId, Material, ModelId, NewAttempt, Place,
    PrintSettings, QueueOptions, Scope, SearchFilter, Smart, SortOrder,
};
use sqlx::{Connection, SqliteConnection};
use tokio_util::sync::CancellationToken;

const DAY: i64 = 86_400_000;

struct Fx {
    dir: tempfile::TempDir,
    e: Engine,
    lib: LibraryId,
    /// Models by name: Alpha, Bravo, Charlie, Delta, …
    m: Vec<ModelId>,
}

const NAMES: [&str; 4] = ["Alpha", "Bravo", "Charlie", "Delta"];

impl Fx {
    async fn new() -> Fx {
        Fx::with(&NAMES.map(String::from)).await
    }

    async fn with(names: &[String]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        for n in names {
            fs::create_dir_all(root.join(n)).unwrap();
            fs::write(root.join(n).join("part.stl"), n.as_bytes()).unwrap();
        }
        let e = Engine::open(&dir.path().join("data")).await.unwrap();
        let lib = e.add_library(&root, None).await.unwrap().id;
        e.rescan(lib, CancellationToken::new()).await.unwrap();
        let hits = e
            .search_in(
                &Scope::All,
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                1000,
            )
            .await
            .unwrap();
        let m = names
            .iter()
            .map(|n| hits.iter().find(|h| &h.name == n).unwrap().id)
            .collect();
        Fx { dir, e, lib, m }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("lib")
    }

    async fn add(&self, i: usize) {
        self.e
            .queue_add(self.m[i], &QueueOptions::default())
            .await
            .unwrap();
    }

    async fn add_at(&self, i: usize, place: Place) {
        let o = QueueOptions {
            place,
            ..QueueOptions::default()
        };
        self.e.queue_add(self.m[i], &o).await.unwrap();
    }

    /// The active queue as indexes into `m`.
    async fn order(&self) -> Vec<usize> {
        self.e
            .queue()
            .await
            .unwrap()
            .iter()
            .map(|q| self.m.iter().position(|m| *m == q.entry.model).unwrap())
            .collect()
    }

    async fn sql(&self) -> SqliteConnection {
        let path = self.dir.path().join("data/printdex.db");
        SqliteConnection::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap()
    }
}

fn success(duration_min: Option<u32>, at: i64, result: AttemptResult) -> NewAttempt {
    NewAttempt {
        printed_at: at,
        result,
        settings: PrintSettings::default(),
        duration_min,
        notes: String::new(),
        parts: vec![],
        spools: vec![],
    }
}

#[tokio::test]
async fn add_appends_at_end() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add(2).await;
    assert_eq!(f.order().await, [0, 1, 2]);
    let q = f.e.queue().await.unwrap();
    assert_eq!(q.iter().map(|i| i.place).collect::<Vec<_>>(), [1, 2, 3]);
    let a = &q[0];
    assert_eq!((a.entry.wanted, a.counted, a.left), (1, 0, 1));
    assert_eq!(a.hit.name, "Alpha");
    assert!(!a.offline);
    assert_eq!(a.entry.done_at, None);
}

#[tokio::test]
async fn add_next_goes_first() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add_at(2, Place::Next).await;
    assert_eq!(f.order().await, [2, 0, 1]);
}

#[tokio::test]
async fn add_again_updates_not_duplicates() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    let o = QueueOptions {
        wanted: 3,
        place: Place::End,
        parts: vec!["part.stl".into()],
        note: "in grey".into(),
    };
    f.e.queue_add(f.m[0], &o).await.unwrap();
    assert_eq!(f.order().await, [1, 0]);
    let q = f.e.queue().await.unwrap();
    let a = &q[1].entry;
    assert_eq!((a.wanted, a.note.as_str()), (3, "in grey"));
    assert_eq!(a.parts, ["part.stl"]);
    // Amounts are kept to 1–99.
    let o = QueueOptions { wanted: 500, ..o };
    f.e.queue_update(f.m[0], &o).await.unwrap();
    assert_eq!(f.e.queue().await.unwrap()[1].entry.wanted, 99);
    let o = QueueOptions { wanted: 0, ..o };
    f.e.queue_update(f.m[0], &o).await.unwrap();
    assert_eq!(f.e.queue().await.unwrap()[1].entry.wanted, 1);
    assert_eq!(f.e.queue().await.unwrap().len(), 2);
}

#[tokio::test]
async fn update_keeps_place_when_already_there() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add(2).await;
    let o = QueueOptions {
        wanted: 2,
        place: Place::After(f.m[0]),
        ..QueueOptions::default()
    };
    let before = f.e.queue().await.unwrap()[1].entry.position;
    f.e.queue_update(f.m[1], &o).await.unwrap();
    let q = f.e.queue().await.unwrap();
    assert_eq!(f.order().await, [0, 1, 2]);
    assert_eq!((q[1].entry.position, q[1].entry.wanted), (before, 2));
    // Updating a model that isn't queued doesn't queue it.
    f.e.queue_update(f.m[3], &o).await.unwrap();
    assert_eq!(f.order().await, [0, 1, 2]);
}

#[tokio::test]
async fn requeue_done_clears_counts() {
    let f = Fx::new().await;
    let o = QueueOptions {
        wanted: 2,
        ..QueueOptions::default()
    };
    f.e.queue_add(f.m[0], &o).await.unwrap();
    f.add(1).await;
    let attempt =
        f.e.log_attempt(f.m[0], &success(None, 1_000, AttemptResult::Success))
            .await
            .unwrap();
    let mut c = f.sql().await;
    sqlx::query("INSERT INTO queue_counted (model_id, attempt_id) VALUES (?, ?)")
        .bind(f.m[0])
        .bind(attempt)
        .execute(&mut c)
        .await
        .unwrap();
    assert_eq!(f.e.queue().await.unwrap()[0].left, 1);
    f.e.queue_mark_done(f.m[0]).await.unwrap();
    assert_eq!(f.order().await, [1]);
    let done = f.e.queue_done(10).await.unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].counted, 1);
    assert!(done[0].entry.done_at.is_some());
    // Queueing it again reopens it, counted prints cleared, at its place.
    f.add_at(0, Place::Next).await;
    let q = f.e.queue().await.unwrap();
    assert_eq!(f.order().await, [0, 1]);
    assert_eq!((q[0].entry.wanted, q[0].counted, q[0].left), (1, 0, 1));
    assert_eq!(q[0].entry.done_at, None);
    assert!(f.e.queue_done(10).await.unwrap().is_empty());
}

#[tokio::test]
async fn move_after_and_bounds_noop() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add(2).await;
    f.e.queue_move(f.m[0], Place::After(f.m[1])).await.unwrap();
    assert_eq!(f.order().await, [1, 0, 2]);
    let before: Vec<f64> =
        f.e.queue()
            .await
            .unwrap()
            .iter()
            .map(|q| q.entry.position)
            .collect();
    // First up, last down, after the one before it, after itself: nothing.
    f.e.queue_move(f.m[1], Place::Next).await.unwrap();
    f.e.queue_move(f.m[2], Place::End).await.unwrap();
    f.e.queue_move(f.m[0], Place::After(f.m[1])).await.unwrap();
    f.e.queue_move(f.m[0], Place::After(f.m[0])).await.unwrap();
    // Not queued: nothing.
    f.e.queue_move(f.m[3], Place::Next).await.unwrap();
    let after: Vec<f64> =
        f.e.queue()
            .await
            .unwrap()
            .iter()
            .map(|q| q.entry.position)
            .collect();
    assert_eq!(before, after);
    assert_eq!(f.order().await, [1, 0, 2]);
    f.e.queue_move(f.m[2], Place::Next).await.unwrap();
    assert_eq!(f.order().await, [2, 1, 0]);
    f.e.queue_move(f.m[2], Place::End).await.unwrap();
    assert_eq!(f.order().await, [1, 0, 2]);
}

#[tokio::test]
async fn move_alone_is_noop() {
    let f = Fx::new().await;
    f.add(0).await;
    let p = f.e.queue().await.unwrap()[0].entry.position;
    for place in [Place::Next, Place::End, Place::After(f.m[1])] {
        f.e.queue_move(f.m[0], place).await.unwrap();
    }
    f.e.queue_skip(f.m[0]).await.unwrap();
    assert_eq!(f.e.queue().await.unwrap()[0].entry.position, p);
}

#[tokio::test]
async fn skip_moves_to_second() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add(2).await;
    f.e.queue_skip(f.m[0]).await.unwrap();
    assert_eq!(f.order().await, [1, 0, 2]);
    f.e.queue_skip(f.m[1]).await.unwrap();
    assert_eq!(f.order().await, [0, 1, 2]);
}

#[tokio::test]
async fn remove_and_mark_done() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add(2).await;
    f.e.queue_remove(f.m[1]).await.unwrap();
    assert_eq!(f.order().await, [0, 2]);
    f.e.queue_mark_done(f.m[0]).await.unwrap();
    assert_eq!(f.order().await, [2]);
    let done = f.e.queue_done(10).await.unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].entry.model, f.m[0]);
    assert_eq!(done[0].left, 1);
    // Removing or finishing a model that isn't queued is fine.
    f.e.queue_remove(f.m[3]).await.unwrap();
    f.e.queue_mark_done(f.m[3]).await.unwrap();
    // Newest done first.
    f.e.queue_mark_done(f.m[2]).await.unwrap();
    let done: Vec<ModelId> =
        f.e.queue_done(10)
            .await
            .unwrap()
            .iter()
            .map(|q| q.entry.model)
            .collect();
    assert_eq!(done, [f.m[2], f.m[0]]);
    assert_eq!(f.e.queue_done(1).await.unwrap().len(), 1);
}

#[tokio::test]
async fn add_many_skips_queued() {
    let f = Fx::new().await;
    let o = QueueOptions {
        wanted: 3,
        ..QueueOptions::default()
    };
    f.e.queue_add(f.m[0], &o).await.unwrap();
    f.add(3).await;
    f.e.queue_mark_done(f.m[3]).await.unwrap();
    let n =
        f.e.queue_add_many(&[f.m[0], f.m[1], f.m[2], f.m[3], ModelId::new()])
            .await
            .unwrap();
    assert_eq!(n, 3);
    assert_eq!(f.order().await, [0, 1, 2, 3]);
    let q = f.e.queue().await.unwrap();
    assert_eq!(q[0].entry.wanted, 3);
    assert_eq!(q[1].entry.wanted, 1);
}

#[tokio::test]
async fn add_unknown_model_fails() {
    let f = Fx::new().await;
    let r =
        f.e.queue_add(ModelId::new(), &QueueOptions::default())
            .await;
    assert!(matches!(r, Err(printdex_core::CoreError::ModelNotFound)));
}

/// Takes model `i`'s folder away and rescans, so it is missing.
async fn lose(f: &Fx, i: usize) {
    let name = NAMES[i];
    fs::remove_dir_all(f.root().join(name)).unwrap();
    f.e.rescan(f.lib, CancellationToken::new()).await.unwrap();
}

#[tokio::test]
async fn forget_model_drops_entry() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    lose(&f, 0).await;
    f.e.forget_model(f.m[0]).await.unwrap();
    assert_eq!(f.order().await, [1]);
    let mut c = f.sql().await;
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM queue_entries WHERE model_id = ?")
        .bind(f.m[0])
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(n, 0);
}

#[tokio::test]
async fn missing_model_stays_queued() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    lose(&f, 0).await;
    let q = f.e.queue().await.unwrap();
    assert_eq!(f.order().await, [0, 1]);
    assert!(q[0].hit.missing);
    assert_eq!(q[0].hit.name, "Alpha");
    assert_eq!(q[0].grams_per_print, None);
}

#[tokio::test]
async fn offline_library_flagged() {
    let f = Fx::new().await;
    f.add(0).await;
    fs::rename(f.root(), f.dir.path().join("unplugged")).unwrap();
    let q = f.e.queue().await.unwrap();
    assert_eq!(q.len(), 1);
    assert!(q[0].offline);
    assert_eq!(q[0].grams_per_print, None);
    assert_eq!(q[0].minutes_per_print, None);
}

#[tokio::test]
async fn done_older_than_90_days_purged_on_open() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    f.add(2).await;
    f.e.queue_mark_done(f.m[0]).await.unwrap();
    f.e.queue_mark_done(f.m[1]).await.unwrap();
    f.e.close().await;
    let mut c = f.sql().await;
    let old = printdex_core::time::now_ms() - 91 * DAY;
    sqlx::query("UPDATE queue_entries SET done_at = ? WHERE model_id = ?")
        .bind(old)
        .bind(f.m[0])
        .execute(&mut c)
        .await
        .unwrap();
    c.close().await.unwrap();
    let e = Engine::open(&f.dir.path().join("data")).await.unwrap();
    let done: Vec<ModelId> = e
        .queue_done(10)
        .await
        .unwrap()
        .iter()
        .map(|q| q.entry.model)
        .collect();
    assert_eq!(done, [f.m[1]]);
    assert_eq!(e.queue().await.unwrap().len(), 1);
}

#[tokio::test]
async fn favourite_smart_filter_and_hit_flag() {
    let f = Fx::new().await;
    let mut rx = f.e.subscribe();
    f.e.set_favourite(f.m[0], true).await.unwrap();
    let mut saw = (false, false);
    while let Ok(ev) = rx.try_recv() {
        match ev {
            EngineEvent::ModelDataChanged(id) if id == f.m[0] => saw.0 = true,
            EngineEvent::QueueChanged => saw.1 = true,
            _ => {}
        }
    }
    assert_eq!(saw, (true, true));
    f.e.set_favourites(&[f.m[1], f.m[2]], true).await.unwrap();
    f.e.set_favourites(&[f.m[2], ModelId::new()], false)
        .await
        .unwrap();
    let hits =
        f.e.search_in(
            &Scope::Smart(Smart::Favourites),
            "",
            &SearchFilter::default(),
            SortOrder::Name,
            50,
        )
        .await
        .unwrap();
    assert_eq!(
        hits.iter().map(|h| h.id).collect::<Vec<_>>(),
        [f.m[0], f.m[1]]
    );
    assert!(hits.iter().all(|h| h.favourite));
    let all = f.e.search("", 50).await.unwrap();
    let c = all.iter().find(|h| h.id == f.m[2]).unwrap();
    assert!(!c.favourite);
    assert_eq!(f.e.smart_counts().await.unwrap().favourites, 2);
    assert!(
        f.e.set_favourite(ModelId::new(), true).await.is_err(),
        "unknown model"
    );
}

#[tokio::test]
async fn hit_queue_place_matches_order() {
    let f = Fx::new().await;
    f.add(2).await;
    f.add(0).await;
    f.add(3).await;
    let place = |hits: &[printdex_core::ModelHit], i: usize| {
        hits.iter().find(|h| h.id == f.m[i]).unwrap().queue_place
    };
    let hits = f.e.search("", 50).await.unwrap();
    assert_eq!(place(&hits, 2), Some(1));
    assert_eq!(place(&hits, 0), Some(2));
    assert_eq!(place(&hits, 3), Some(3));
    assert_eq!(place(&hits, 1), None);
    f.e.queue_mark_done(f.m[2]).await.unwrap();
    let hits = f.e.search("", 50).await.unwrap();
    assert_eq!(place(&hits, 2), None);
    assert_eq!(place(&hits, 0), Some(1));
    assert_eq!(place(&hits, 3), Some(2));
    // The queue's own hits agree.
    let q = f.e.queue().await.unwrap();
    assert!(q.iter().all(|i| i.hit.queue_place == Some(i.place)));
}

#[tokio::test]
async fn stock_sums_open_spools_by_material() {
    let f = Fx::new().await;
    let petg =
        f.e.save_filament(&Filament::new(Material::Petg))
            .await
            .unwrap();
    let s = f.e.add_spools(petg, 3).await.unwrap();
    f.e.weigh_in(s[0].id, 640, 1_000).await.unwrap();
    f.e.set_used_up(s[2].id, true).await.unwrap();
    let mut black = Filament::new(Material::Petg);
    black.name = "Black".into();
    let black = f.e.save_filament(&black).await.unwrap();
    f.e.add_spools(black, 1).await.unwrap();
    let pla =
        f.e.save_filament(&Filament::new(Material::Pla))
            .await
            .unwrap();
    f.e.add_spools(pla, 1).await.unwrap();
    let stock = f.e.queue_stock().await.unwrap();
    let got: Vec<(Material, u32, u32)> = stock
        .iter()
        .map(|s| (s.material.clone(), s.total_g, s.spools))
        .collect();
    assert_eq!(got, [(Material::Pla, 1000, 1), (Material::Petg, 2640, 3)]);
}

#[tokio::test]
async fn minutes_from_latest_success_else_latest_with_time() {
    let f = Fx::new().await;
    f.add(0).await;
    f.add(1).await;
    let e = &f.e;
    e.log_attempt(f.m[0], &success(Some(50), 1_000, AttemptResult::Success))
        .await
        .unwrap();
    e.log_attempt(f.m[0], &success(Some(90), 2_000, AttemptResult::Failed))
        .await
        .unwrap();
    e.log_attempt(f.m[1], &success(Some(30), 1_000, AttemptResult::Failed))
        .await
        .unwrap();
    e.log_attempt(f.m[1], &success(None, 2_000, AttemptResult::Success))
        .await
        .unwrap();
    let q = e.queue().await.unwrap();
    assert_eq!(q[0].minutes_per_print, Some(50));
    assert_eq!(q[1].minutes_per_print, Some(30));
    // An STL has no sliced usage.
    assert_eq!(q[0].grams_per_print, None);
}

#[tokio::test]
async fn repeated_after_inserts_keep_order() {
    let names: Vec<String> = (0..83).map(|i| format!("M{i:02}")).collect();
    let f = Fx::with(&names).await;
    // Positions 0, 1, 2: the gap after M00 is (1, 2), whose midpoints run
    // out of precision after about 52 halvings (unlike a gap at 0).
    f.add(82).await;
    f.add(0).await;
    f.add(81).await;
    for i in 1..=80 {
        f.add_at(i, Place::After(f.m[0])).await;
    }
    let mut want = vec![82, 0];
    want.extend((1..=80).rev());
    want.push(81);
    assert_eq!(f.order().await, want);
    let q = f.e.queue().await.unwrap();
    assert!(
        q.windows(2)
            .all(|w| w[0].entry.position < w[1].entry.position)
    );
}
