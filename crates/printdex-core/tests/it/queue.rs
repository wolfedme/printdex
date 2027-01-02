//! The print queue and favourites through the engine.

use std::fs;
use std::path::PathBuf;

use printdex_core::sidecar::SidecarFile;
use printdex_core::{
    AttemptId, AttemptResult, Engine, EngineEvent, Filament, LibraryId, Material, ModelId,
    NewAttempt, Place, PrintSettings, QueueLine, QueueOptions, Scope, SearchFilter, Smart,
    SortOrder,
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
        queue_count: false,
        sliced_from: None,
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
    assert_eq!(f.e.queue_count().await.unwrap(), 2);
    f.e.queue_mark_done(f.m[0]).await.unwrap();
    assert_eq!(f.order().await, [2]);
    assert_eq!(
        f.e.queue_count().await.unwrap(),
        1,
        "done entries don't count"
    );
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
    let batch =
        f.e.queue_add_many(&[f.m[0], f.m[1], f.m[2], f.m[3], ModelId::new()])
            .await
            .unwrap();
    assert_eq!(batch.count(), 3);
    assert_eq!(batch.added, [f.m[1], f.m[2]]);
    assert_eq!(batch.reopened.len(), 1, "the done one reopened");
    assert_eq!(f.order().await, [0, 1, 2, 3]);
    let q = f.e.queue().await.unwrap();
    assert_eq!(q[0].entry.wanted, 3);
    assert_eq!(q[1].entry.wanted, 1);

    // Undo: the new ones come off, the reopened one goes back to done.
    f.e.queue_take_back(&batch).await.unwrap();
    assert_eq!(f.order().await, [0]);
    let done = f.e.queue_done(10).await.unwrap();
    assert!(done.iter().any(|d| d.entry.model == f.m[3]), "done again");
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

// Counting prints down (#228).

/// A print of `parts` at `at`, with "Takes one off the queue" at `count`.
fn print(at: i64, result: AttemptResult, parts: &[&str], count: bool) -> NewAttempt {
    NewAttempt {
        parts: parts.iter().map(|p| p.to_string()).collect(),
        queue_count: count,
        ..success(None, at, result)
    }
}

impl Fx {
    async fn queue_n(&self, i: usize, wanted: u32) {
        let o = QueueOptions {
            wanted,
            ..QueueOptions::default()
        };
        self.e.queue_add(self.m[i], &o).await.unwrap();
    }

    async fn log(&self, i: usize, a: &NewAttempt) -> AttemptId {
        self.e.log_attempt(self.m[i], a).await.unwrap()
    }

    /// (counted, left, done) of model `i`'s entry, active or done.
    async fn state(&self, i: usize) -> (u32, u32, bool) {
        let mut all = self.e.queue().await.unwrap();
        all.extend(self.e.queue_done(100).await.unwrap());
        let q = all.iter().find(|q| q.entry.model == self.m[i]).unwrap();
        (q.counted, q.left, q.entry.done_at.is_some())
    }

    async fn attempt(&self, i: usize, id: AttemptId) -> printdex_core::Attempt {
        let data = self.e.model_data(self.m[i]).await.unwrap().unwrap();
        data.attempts.into_iter().find(|a| a.id == id).unwrap()
    }
}

#[tokio::test]
async fn success_counts_down() {
    let f = Fx::new().await;
    f.queue_n(0, 3).await;
    let a = f
        .log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(0).await, (1, 2, false));
    assert!(f.attempt(0, a).await.queue_count);
    // Another model's entry is untouched.
    f.add(1).await;
    assert_eq!(f.state(1).await, (0, 1, false));
}

#[tokio::test]
async fn partial_and_failed_do_not_count() {
    let f = Fx::new().await;
    f.queue_n(0, 3).await;
    let p = f
        .log(0, &print(1_000, AttemptResult::Partial, &[], true))
        .await;
    let x = f
        .log(0, &print(2_000, AttemptResult::Failed, &[], true))
        .await;
    assert_eq!(f.state(0).await, (0, 3, false));
    assert!(!f.attempt(0, p).await.queue_count);
    assert!(!f.attempt(0, x).await.queue_count);
}

#[tokio::test]
async fn switch_off_does_not_count() {
    let f = Fx::new().await;
    f.queue_n(0, 2).await;
    let a = f
        .log(0, &print(1_000, AttemptResult::Success, &[], false))
        .await;
    assert_eq!(f.state(0).await, (0, 2, false));
    assert!(!f.attempt(0, a).await.queue_count);
    // Not queued: nothing to count, nothing fails.
    f.log(1, &print(1_000, AttemptResult::Success, &[], true))
        .await;
}

#[tokio::test]
async fn last_print_marks_done() {
    let f = Fx::new().await;
    f.queue_n(0, 2).await;
    f.add(1).await;
    f.log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    f.log(0, &print(2_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(0).await, (2, 0, true));
    assert_eq!(f.order().await, [1]);
    // A done entry takes no more.
    let a = f
        .log(0, &print(3_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(0).await, (2, 0, true));
    assert!(!f.attempt(0, a).await.queue_count);
}

#[tokio::test]
async fn delete_counted_attempt_reopens() {
    let f = Fx::new().await;
    f.queue_n(0, 1).await;
    let a = f
        .log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(0).await, (1, 0, true));
    f.e.delete_attempt(a).await.unwrap();
    assert_eq!(f.state(0).await, (0, 1, false));
    assert_eq!(f.order().await, [0]);
    // Deleting an uncounted attempt of an entry marked done keeps it done.
    let b = f
        .log(0, &print(2_000, AttemptResult::Failed, &[], true))
        .await;
    f.e.queue_mark_done(f.m[0]).await.unwrap();
    f.e.delete_attempt(b).await.unwrap();
    assert_eq!(f.state(0).await, (0, 1, true));
}

#[tokio::test]
async fn edit_success_to_failed_unlinks_and_back_needs_switch() {
    let f = Fx::new().await;
    f.queue_n(0, 1).await;
    let id = f
        .log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(0).await, (1, 0, true));

    let mut a = f.attempt(0, id).await;
    a.result = AttemptResult::Failed;
    f.e.update_attempt(&a).await.unwrap();
    assert_eq!(f.state(0).await, (0, 1, false));
    let mut a = f.attempt(0, id).await;
    assert!(!a.queue_count);

    // Back to Success with the switch as loaded (off): still not counted.
    a.result = AttemptResult::Success;
    f.e.update_attempt(&a).await.unwrap();
    assert_eq!(f.state(0).await, (0, 1, false));

    // The user turns it on again.
    let mut a = f.attempt(0, id).await;
    a.queue_count = true;
    f.e.update_attempt(&a).await.unwrap();
    assert_eq!(f.state(0).await, (1, 0, true));
    assert!(f.attempt(0, id).await.queue_count);

    // Switching it off unlinks and reopens.
    let mut a = f.attempt(0, id).await;
    a.queue_count = false;
    f.e.update_attempt(&a).await.unwrap();
    assert_eq!(f.state(0).await, (0, 1, false));
}

#[tokio::test]
async fn no_double_count_on_edit() {
    let f = Fx::new().await;
    f.queue_n(0, 3).await;
    let id = f
        .log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    for n in 0..3 {
        let mut a = f.attempt(0, id).await;
        assert!(a.queue_count);
        a.notes = format!("edit {n}");
        f.e.update_attempt(&a).await.unwrap();
    }
    assert_eq!(f.state(0).await, (1, 2, false));

    // The entry done through this attempt keeps its link on edit.
    f.queue_n(1, 1).await;
    let id = f
        .log(1, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    let mut a = f.attempt(1, id).await;
    a.notes = "still counts".into();
    f.e.update_attempt(&a).await.unwrap();
    assert_eq!(f.state(1).await, (1, 0, true));
    assert!(f.attempt(1, id).await.queue_count);

    // A success logged without the switch can't join a done entry later.
    let other = f
        .log(1, &print(2_000, AttemptResult::Success, &[], false))
        .await;
    let mut a = f.attempt(1, other).await;
    a.queue_count = true;
    f.e.update_attempt(&a).await.unwrap();
    assert_eq!(f.state(1).await, (1, 0, true));
    assert!(!f.attempt(1, other).await.queue_count);
}

#[tokio::test]
async fn queue_line_default_follows_parts() {
    let f = Fx::new().await;
    let s = |v: &[&str]| v.iter().map(|p| p.to_string()).collect::<Vec<_>>();
    assert_eq!(f.e.queue_line(f.m[0], &[]).await.unwrap(), None);
    let o = QueueOptions {
        wanted: 3,
        parts: s(&["a.stl", "b.stl"]),
        ..QueueOptions::default()
    };
    f.e.queue_add(f.m[0], &o).await.unwrap();
    let line = |left, on| {
        Some(QueueLine {
            left,
            wanted: 3,
            default_on: on,
        })
    };
    assert_eq!(f.e.queue_line(f.m[0], &[]).await.unwrap(), line(3, true));
    assert_eq!(
        f.e.queue_line(f.m[0], &s(&["a.stl"])).await.unwrap(),
        line(3, false)
    );
    assert_eq!(
        f.e.queue_line(f.m[0], &s(&["b.stl", "a.stl", "c.stl"]))
            .await
            .unwrap(),
        line(3, true)
    );
    f.log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.e.queue_line(f.m[0], &[]).await.unwrap(), line(2, true));
    // A done entry has no line.
    f.e.queue_mark_done(f.m[0]).await.unwrap();
    assert_eq!(f.e.queue_line(f.m[0], &[]).await.unwrap(), None);
}

#[tokio::test]
async fn import_attempt_never_counts() {
    let f = Fx::new().await;
    f.queue_n(0, 3).await;
    let counted = f
        .log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    f.e.flush_sidecars().await;
    let path = f.root().join("Alpha/.printdex.toml");
    let mut s = SidecarFile::parse(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(s.attempts.len(), 1);
    // The sidecar carries nothing about the queue.
    assert!(!fs::read_to_string(&path).unwrap().contains("queue"));
    // A hand edit of the counted attempt, and a new successful one.
    s.attempts[0].notes = "edited".into();
    s.attempts[0].updated_at += 1000;
    let mut new = s.attempts[0].clone();
    new.id = AttemptId::new().to_string();
    s.attempts.push(new);
    s.updated_at += 1000;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    fs::write(&path, s.to_toml().unwrap()).unwrap();
    f.e.rescan(f.lib, CancellationToken::new()).await.unwrap();

    let data = f.e.model_data(f.m[0]).await.unwrap().unwrap();
    assert_eq!(data.attempts.len(), 2);
    assert_eq!(f.state(0).await, (1, 2, false));
    assert!(f.attempt(0, counted).await.queue_count);
    assert_eq!(f.attempt(0, counted).await.notes, "edited");
}

#[tokio::test]
async fn queue_order_matches_queue_without_grams() {
    let f = Fx::new().await;
    f.add(1).await;
    f.add_at(0, Place::Next).await;
    let full = f.e.queue().await.unwrap();
    let light = f.e.queue_order().await.unwrap();
    let ids = |q: &[printdex_core::QueueItem]| {
        q.iter()
            .map(|i| (i.entry.model, i.place, i.left))
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&light), ids(&full));
    assert!(light.iter().all(|i| i.grams_per_print.is_none()));
}

// Undo puts back exactly what was there.

#[tokio::test]
async fn remove_then_restore_puts_it_back() {
    let f = Fx::new().await;
    f.add(0).await;
    let o = QueueOptions {
        wanted: 4,
        place: Place::End,
        parts: vec!["part.stl".into()],
        note: "in grey".into(),
    };
    f.e.queue_add(f.m[1], &o).await.unwrap();
    f.add(2).await;
    f.log(1, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    f.log(1, &print(2_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(1).await, (2, 2, false));
    let before = f.e.queue().await.unwrap()[1].entry.clone();
    let snap = f.e.queue_remove(f.m[1]).await.unwrap().unwrap();
    assert_eq!(f.order().await, [0, 2]);
    // Nothing to take off: nothing to put back.
    assert_eq!(f.e.queue_remove(f.m[1]).await.unwrap(), None);
    f.e.queue_restore(&snap).await.unwrap();
    assert_eq!(f.order().await, [0, 1, 2]);
    assert_eq!(f.state(1).await, (2, 2, false), "2 of 4 left, not 4");
    let after = f.e.queue().await.unwrap()[1].entry.clone();
    assert_eq!(
        (
            after.wanted,
            after.position,
            &after.parts,
            &after.note,
            after.added_at
        ),
        (
            before.wanted,
            before.position,
            &before.parts,
            &before.note,
            before.added_at
        )
    );
}

#[tokio::test]
async fn undo_requeue_returns_to_done() {
    let f = Fx::new().await;
    f.queue_n(0, 1).await;
    f.log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    assert_eq!(f.state(0).await, (1, 0, true));
    let done_at = f.e.queue_done(10).await.unwrap()[0].entry.done_at;
    let got =
        f.e.queue_add(f.m[0], &QueueOptions::default())
            .await
            .unwrap();
    let printdex_core::Queued::Reopened(snap) = got else {
        panic!("reopened, got {got:?}");
    };
    assert_eq!(f.state(0).await, (0, 1, false));
    f.e.queue_restore(&snap).await.unwrap();
    assert_eq!(f.state(0).await, (1, 0, true));
    assert!(f.order().await.is_empty());
    assert_eq!(f.e.queue_done(10).await.unwrap()[0].entry.done_at, done_at);
}

#[tokio::test]
async fn add_reports_what_it_did() {
    let f = Fx::new().await;
    let o = QueueOptions::default();
    assert_eq!(
        f.e.queue_add(f.m[0], &o).await.unwrap(),
        printdex_core::Queued::New
    );
    let was = f.e.queue().await.unwrap()[0].entry.clone();
    let o2 = QueueOptions {
        wanted: 3,
        ..QueueOptions::default()
    };
    match f.e.queue_add(f.m[0], &o2).await.unwrap() {
        printdex_core::Queued::Updated(s) => assert_eq!(s.entry, was),
        other => panic!("updated, got {other:?}"),
    }
}

#[tokio::test]
async fn quick_add_leaves_active_entry_alone() {
    let f = Fx::new().await;
    let o = QueueOptions {
        wanted: 4,
        place: Place::End,
        parts: vec![],
        note: "keep".into(),
    };
    f.e.queue_add(f.m[0], &o).await.unwrap();
    f.add(1).await;
    let before = f.e.queue().await.unwrap();
    assert_eq!(
        f.e.queue_add_if_absent(f.m[0]).await.unwrap(),
        printdex_core::Queued::Already
    );
    assert_eq!(f.e.queue().await.unwrap(), before);
    // Not queued: added at the end with one print.
    assert_eq!(
        f.e.queue_add_if_absent(f.m[2]).await.unwrap(),
        printdex_core::Queued::New
    );
    assert_eq!(f.order().await, [0, 1, 2]);
}

fn slice(grams: &str) -> String {
    format!(
        r##"<config><plate><filament id="1" type="PETG" color="#2C2A31" used_g="{grams}"/></plate></config>"##
    )
}

#[tokio::test]
async fn grams_read_once_until_files_change() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib");
    for name in ["Clip", "Hook"] {
        fs::create_dir_all(root.join(name)).unwrap();
    }
    let clip = root.join("Clip/clip.3mf");
    super::filament::sliced_3mf(&clip, &slice("84.4"));
    fs::write(root.join("Hook/hook.stl"), b"hook").unwrap();
    let e = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = e.add_library(&root, None).await.unwrap().id;
    e.rescan(lib, CancellationToken::new()).await.unwrap();
    let id = |name: &str| {
        let e = e.clone();
        let name = name.to_owned();
        async move { e.search(&name, 5).await.unwrap()[0].id }
    };
    let (c, h) = (id("clip").await, id("hook").await);
    e.queue_add(c, &QueueOptions::default()).await.unwrap();
    e.queue_add(h, &QueueOptions::default()).await.unwrap();
    let grams = |q: &[printdex_core::QueueItem]| {
        q.iter()
            .map(|i| (i.entry.model, i.grams_per_print))
            .collect::<Vec<_>>()
    };
    assert_eq!(grams(&e.queue().await.unwrap()), [(c, Some(84)), (h, None)]);
    // The file goes unreadable without a scan: a reorder reads no file,
    // so the grams stay.
    fs::write(&clip, b"not a zip").unwrap();
    e.queue_move(h, Place::Next).await.unwrap();
    assert_eq!(grams(&e.queue().await.unwrap()), [(h, None), (c, Some(84))]);
    // Other parts picked: read again.
    let only = QueueOptions {
        parts: vec!["other.3mf".into()],
        ..QueueOptions::default()
    };
    e.queue_update(c, &only).await.unwrap();
    assert_eq!(grams(&e.queue().await.unwrap())[1], (c, None));
    e.queue_update(c, &QueueOptions::default()).await.unwrap();
    // The file changed and a scan saw it: read again.
    super::filament::sliced_3mf(&clip, &slice("120.0"));
    e.rescan(lib, CancellationToken::new()).await.unwrap();
    assert_eq!(grams(&e.queue().await.unwrap())[1], (c, Some(120)));
}

#[tokio::test]
async fn printed_this_week_counts_counted_prints() {
    let f = Fx::new().await;
    let now = printdex_core::time::now_ms();
    f.queue_n(0, 3).await;
    f.queue_n(1, 1).await;
    f.queue_n(2, 1).await;
    // Two counted prints this week, one last month, one not counted.
    f.log(0, &print(now - DAY, AttemptResult::Success, &[], true))
        .await;
    f.log(0, &print(now - 2 * DAY, AttemptResult::Success, &[], true))
        .await;
    f.log(1, &print(now - 30 * DAY, AttemptResult::Success, &[], true))
        .await;
    f.log(0, &print(now, AttemptResult::Success, &[], false))
        .await;
    // Marked done by hand: no print.
    f.e.queue_mark_done(f.m[2]).await.unwrap();
    let week = f.e.queue_printed_since(now - 7 * DAY).await.unwrap();
    assert_eq!(week, 2);
}

#[tokio::test]
async fn upgrade_from_before_the_queue_keeps_models_and_prints() {
    let f = Fx::new().await;
    let old = f
        .log(0, &success(Some(30), 1_000, AttemptResult::Success))
        .await;
    let Fx { dir, e, m, .. } = f;
    e.close().await;
    drop(e);
    // Back to the schema before 0015 (queue and favourites), data kept;
    // later migrations (0017 material columns) are undone first.
    {
        let path = dir.path().join("data/printdex.db");
        let mut c = SqliteConnection::connect(&format!("sqlite://{}", path.display()))
            .await
            .unwrap();
        for sql in [
            // The advice facts cache (0026) came later.
            "DROP TABLE advice_facts",
            // Fit maxima on the model row (0025) came later.
            "DROP TRIGGER parts_fit_ai",
            "DROP TRIGGER parts_fit_ai_measured",
            "DROP TRIGGER parts_fit_arrive",
            "DROP TRIGGER parts_fit_arrive_pending",
            "DROP TRIGGER parts_fit_change",
            "DROP TRIGGER parts_fit_leave",
            "DROP TRIGGER parts_fit_ad",
            "DROP INDEX parts_fit_pending",
            "DROP INDEX parts_fit",
            "ALTER TABLE models DROP COLUMN fit_max_a",
            "ALTER TABLE models DROP COLUMN fit_max_b",
            "ALTER TABLE models DROP COLUMN fit_max_c",
            // Fit sizes and build volumes (0024) came later.
            "DROP INDEX parts_unfit",
            "ALTER TABLE parts DROP COLUMN fit_a",
            "ALTER TABLE parts DROP COLUMN fit_b",
            "ALTER TABLE parts DROP COLUMN fit_c",
            "ALTER TABLE parts DROP COLUMN measure_failed_fp",
            "ALTER TABLE printers DROP COLUMN build_x",
            "ALTER TABLE printers DROP COLUMN build_y",
            "ALTER TABLE printers DROP COLUMN build_z",
            // Sliced files (0023) came later.
            "ALTER TABLE sync_models DROP COLUMN merged",
            "ALTER TABLE libraries DROP COLUMN sliced_merge_done",
            "ALTER TABLE attempts DROP COLUMN sliced_from",
            "DROP TABLE sliced_cache",
            "ALTER TABLE assets DROP COLUMN kind",
            // Queue print marks (0022) came later.
            "DROP TRIGGER queue_printed_on_count",
            "DROP TABLE queue_printed",
            // The file-action planned count (0019) came later.
            "ALTER TABLE file_ops DROP COLUMN planned",
            // Places (0027) came later.
            "ALTER TABLE sync_spaces DROP COLUMN active",
            "ALTER TABLE sync_spaces DROP COLUMN folder",
            "ALTER TABLE sync_spaces DROP COLUMN place_id",
            "DROP TABLE places",
            // Printer maintenance (0018) came later.
            "DROP TABLE maintenance_notified",
            "DROP TABLE printer_tombstones",
            "DROP TABLE maintenance_done",
            "DROP TABLE printer_readings",
            "DROP TABLE maintenance_jobs",
            "DROP TABLE preset_alerts",
            "DROP TABLE preset_versions",
            "DROP TABLE presets",
            "DROP TABLE preset_roots",
            "DROP TABLE printers",
            "DROP TRIGGER parts_material_ai",
            "DROP TRIGGER parts_material_ad",
            "DROP TRIGGER parts_material_leave",
            "DROP TRIGGER parts_material_arrive",
            "DROP TRIGGER recipes_material_ai",
            "DROP TRIGGER recipes_material_au",
            "DROP TRIGGER recipes_material_ad",
            "DROP TRIGGER attempts_material_ai",
            "DROP TRIGGER attempts_material_au",
            "DROP TRIGGER attempts_material_ad",
            "DROP INDEX parts_present_material",
            "ALTER TABLE models DROP COLUMN own_material",
            "ALTER TABLE models DROP COLUMN part_materials",
            "DROP VIEW queue_order",
            "DROP TABLE queue_counted",
            "DROP TABLE queue_entries",
            "ALTER TABLE models DROP COLUMN favourite",
            "DELETE FROM _sqlx_migrations WHERE version >= 15",
        ] {
            sqlx::query(sql).execute(&mut c).await.unwrap();
        }
        let left: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
            .fetch_one(&mut c)
            .await
            .unwrap();
        assert_eq!(left, 14);
        c.close().await.unwrap();
    }
    let e = Engine::open(&dir.path().join("data")).await.unwrap();
    // Nothing queued or starred; the print is still there.
    assert!(e.queue().await.unwrap().is_empty());
    let hits = e
        .search_in(
            &Scope::All,
            "",
            &SearchFilter::default(),
            SortOrder::Name,
            100,
        )
        .await
        .unwrap();
    assert_eq!(hits.len(), NAMES.len());
    assert!(hits.iter().all(|h| !h.favourite && h.queue_place.is_none()));
    let data = e.model_data(m[0]).await.unwrap().unwrap();
    assert_eq!(data.attempts.len(), 1);
    assert_eq!(data.attempts[0].id, old);
    assert!(!data.attempts[0].queue_count);
    // The queue and stars work on the upgraded data.
    e.set_favourite(m[0], true).await.unwrap();
    let o = QueueOptions {
        wanted: 2,
        ..QueueOptions::default()
    };
    e.queue_add(m[0], &o).await.unwrap();
    e.log_attempt(m[0], &print(2_000, AttemptResult::Success, &[], true))
        .await
        .unwrap();
    let q = e.queue().await.unwrap();
    assert_eq!((q.len(), q[0].counted, q[0].left), (1, 1, 1));
    assert!(q[0].hit.favourite);
    assert_eq!(e.model_data(m[0]).await.unwrap().unwrap().attempts.len(), 2);
}

#[tokio::test]
async fn queue_prints_stay_marked_after_remove_and_requeue() {
    let f = Fx::new().await;
    let now = crate_now();
    f.queue_n(0, 2).await;
    f.queue_n(1, 1).await;
    let a = f
        .log(0, &print(now, AttemptResult::Success, &[], true))
        .await;
    let b = f
        .log(1, &print(now, AttemptResult::Success, &[], true))
        .await;
    // Bravo is done; queued again it starts from nothing.
    f.e.queue_add(f.m[1], &QueueOptions::default())
        .await
        .unwrap();
    assert_eq!(f.state(1).await, (0, 1, false));
    // Alpha is taken off the queue.
    f.e.queue_remove(f.m[0]).await.unwrap();
    // Both prints still came from the queue.
    assert!(f.attempt(0, a).await.from_queue);
    assert!(f.attempt(1, b).await.from_queue);
    assert!(!f.attempt(0, a).await.queue_count, "no entry to count on");
    let week = f.e.queue_printed_since(now - 7 * DAY).await.unwrap();
    assert_eq!(week, 2);
    // A print that no longer counts (edited to failed) loses the mark.
    f.queue_n(2, 2).await;
    let c = f
        .log(2, &print(now, AttemptResult::Success, &[], true))
        .await;
    let mut edited = f.attempt(2, c).await;
    edited.result = AttemptResult::Failed;
    f.e.update_attempt(&edited).await.unwrap();
    assert!(!f.attempt(2, c).await.from_queue);
    assert_eq!(f.e.queue_printed_since(now - 7 * DAY).await.unwrap(), 2);
    // A print logged without the queue switch is never marked.
    let d = f
        .log(3, &print(now, AttemptResult::Success, &[], false))
        .await;
    assert!(!f.attempt(3, d).await.from_queue);
}

#[tokio::test]
async fn guarded_undo_leaves_a_changed_entry_alone() {
    let f = Fx::new().await;
    f.queue_n(0, 1).await;
    f.log(0, &print(1_000, AttemptResult::Success, &[], true))
        .await;
    // "Queue again" on a done entry, and how it left the entry.
    let got =
        f.e.queue_add(f.m[0], &QueueOptions::default())
            .await
            .unwrap();
    let printdex_core::Queued::Reopened(snap) = got else {
        panic!("reopened, got {got:?}");
    };
    let after = f.e.queue_mark(f.m[0]).await.unwrap();
    assert!(after.is_some_and(|m| !m.done && m.counted == 0));
    // Edited since (a later write stamps it again): Undo leaves it.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let edit = QueueOptions {
        wanted: 4,
        ..QueueOptions::default()
    };
    f.e.queue_update(f.m[0], &edit).await.unwrap();
    assert!(!f.e.queue_restore_if(&snap, after).await.unwrap());
    assert_eq!(f.state(0).await, (0, 4, false), "the edit stays");
    // Unchanged since: Undo puts it back to done.
    let now = f.e.queue_mark(f.m[0]).await.unwrap();
    assert!(f.e.queue_restore_if(&snap, now).await.unwrap());
    assert_eq!(f.state(0).await, (1, 0, true));

    // A removed entry queued again since is not overwritten.
    f.add(1).await;
    let gone = f.e.queue_remove(f.m[1]).await.unwrap().unwrap();
    f.queue_n(1, 3).await;
    assert!(!f.e.queue_restore_if(&gone, None).await.unwrap());
    assert_eq!(f.state(1).await, (0, 3, false));

    // An edit's undo: refused after a print counted, else applied.
    f.queue_n(2, 3).await;
    let before = QueueOptions {
        wanted: 3,
        ..QueueOptions::default()
    };
    f.e.queue_update(
        f.m[2],
        &QueueOptions {
            wanted: 5,
            ..before.clone()
        },
    )
    .await
    .unwrap();
    let saved = f.e.queue_mark(f.m[2]).await.unwrap();
    f.log(2, &print(2_000, AttemptResult::Success, &[], true))
        .await;
    assert!(!f.e.queue_update_if(f.m[2], &before, saved).await.unwrap());
    assert_eq!(f.state(2).await, (1, 4, false));
    let now = f.e.queue_mark(f.m[2]).await.unwrap();
    assert!(f.e.queue_update_if(f.m[2], &before, now).await.unwrap());
    assert_eq!(f.state(2).await, (1, 2, false));
}

fn crate_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}
