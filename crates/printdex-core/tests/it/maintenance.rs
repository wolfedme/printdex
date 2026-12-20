//! Printer maintenance through the engine: printers from the print log,
//! jobs coming due, done and undo, renames, counter readings.

use std::fs;

use printdex_core::maintenance::State;
use printdex_core::{
    AttemptResult, CoreError, DurationSource, Engine, HistoryEntry, LastMaintained, Maintenance,
    ModelId, NewAttempt, PrintSettings, Volume,
};
use tokio_util::sync::CancellationToken;

const HOUR: i64 = 3_600_000;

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

fn print(printer: &str, hours_ago: i64, minutes: Option<u32>) -> NewAttempt {
    NewAttempt {
        printed_at: printdex_core::time::now_ms() - hours_ago * HOUR,
        result: AttemptResult::Success,
        settings: PrintSettings {
            printer: Some(printer.into()),
            ..PrintSettings::default()
        },
        duration_min: minutes,
        notes: String::new(),
        parts: vec![],
        spools: vec![],
        queue_count: false,
        sliced_from: None,
    }
}

async fn printer_of(
    e: &Engine,
    id: printdex_core::PrinterId,
) -> printdex_core::maintenance::Printer {
    let p = e.maintenance().await.unwrap();
    p.printers
        .into_iter()
        .find(|v| v.printer.id == id)
        .unwrap()
        .printer
}

async fn page(e: &Engine) -> Maintenance {
    e.maintenance().await.unwrap()
}

#[tokio::test]
async fn log_names_show_up_until_added() {
    let (_d, e, m) = fx().await;
    e.log_attempt(m, &print("MK4S", 10, Some(60)))
        .await
        .unwrap();
    e.log_attempt(m, &print(" mk4s ", 9, Some(60)))
        .await
        .unwrap();
    e.log_attempt(m, &print("Ender", 8, None)).await.unwrap();
    let p = page(&e).await;
    assert_eq!(p.unadded.len(), 2);
    assert_eq!(p.unadded[0].name, "MK4S");
    assert_eq!(p.unadded[0].prints, 2);
    assert_eq!(p.unadded[0].guess.as_deref(), Some("prusa-mk4"));
    e.add_printer("MK4S", Some("prusa-mk4"), LastMaintained::Unknown)
        .await
        .unwrap();
    let p = page(&e).await;
    assert_eq!(p.unadded.len(), 1);
    assert_eq!(p.printers[0].total.minutes, 120);
    assert!(!p.printers[0].jobs.is_empty());
    // Same name again, any case: refused.
    let again = e.add_printer("mk4s", None, LastMaintained::Today).await;
    assert!(matches!(again, Err(CoreError::NameTaken(_))));
}

#[tokio::test]
async fn a_job_comes_due_and_done_resets_it() {
    let (_d, e, m) = fx().await;
    // Unknown last maintenance counts every logged print.
    e.log_attempt(m, &print("MK4", 50, Some(150 * 60)))
        .await
        .unwrap();
    let id = e
        .add_printer("MK4", Some("prusa-mk4"), LastMaintained::Unknown)
        .await
        .unwrap();
    let axes = |p: &Maintenance| {
        p.printers[0]
            .jobs
            .iter()
            .find(|j| j.job.preset_job.as_deref() == Some("check-axes"))
            .cloned()
            .unwrap()
    };
    assert_eq!(axes(&page(&e).await).status.state, State::Ok);
    e.log_attempt(m, &print("mk4", 2, Some(60 * 60)))
        .await
        .unwrap();
    let p = page(&e).await;
    assert_eq!(axes(&p).status.state, State::Due);
    assert!(p.due_count() >= 1);
    // Announced once per period.
    let first = e.newly_due().await.unwrap();
    assert!(first.iter().any(|n| n.job == axes(&p).job.id));
    assert!(e.newly_due().await.unwrap().is_empty());

    let done = e
        .mark_done(axes(&p).job.id, printdex_core::time::now_ms(), "oiled")
        .await
        .unwrap();
    assert_eq!(axes(&page(&e).await).status.state, State::Ok);
    let history = e.printer_history(id).await.unwrap();
    assert!(matches!(&history[0], HistoryEntry::Done { done: d, .. } if d.note == "oiled"));
    e.undo_done(done).await.unwrap();
    assert_eq!(axes(&page(&e).await).status.state, State::Due);
    // Undo restores the old period: no second toast.
    assert!(e.newly_due().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_counter_reading_sets_the_hours() {
    let (_d, e, m) = fx().await;
    e.log_attempt(m, &print("P1S", 30, Some(600)))
        .await
        .unwrap();
    let id = e
        .add_printer("P1S", Some("bambu-p1"), LastMaintained::Today)
        .await
        .unwrap();
    let now = printdex_core::time::now_ms();
    e.add_reading(id, 1000 * 60, now - 20 * HOUR).await.unwrap();
    e.log_attempt(m, &print("P1S", 10, Some(90))).await.unwrap();
    let p = page(&e).await;
    assert_eq!(p.printers[0].total.minutes, 1000 * 60 + 90);
    assert_eq!(p.printers[0].total.estimated, 0);
}

#[tokio::test]
async fn renaming_rewrites_past_prints() {
    let (_d, e, m) = fx().await;
    e.log_attempt(m, &print("Prusa", 5, Some(60)))
        .await
        .unwrap();
    let id = e
        .add_printer("Prusa", None, LastMaintained::Unknown)
        .await
        .unwrap();
    e.rename_printer(id, "MK4", true).await.unwrap();
    let data = e.model_data(m).await.unwrap().unwrap();
    assert_eq!(data.attempts[0].settings.printer.as_deref(), Some("MK4"));
    let p = page(&e).await;
    assert_eq!(p.printers[0].printer.name, "MK4");
    assert_eq!(p.printers[0].total.minutes, 60);
    assert!(p.unadded.is_empty());
}

#[tokio::test]
async fn reset_restores_the_makers_list() {
    let (_d, e, _m) = fx().await;
    let id = e
        .add_printer("A1", Some("bambu-a1"), LastMaintained::Today)
        .await
        .unwrap();
    let p = page(&e).await;
    let n = p.printers[0].jobs.len();
    let mut fans = p.printers[0]
        .jobs
        .iter()
        .find(|j| j.job.preset_job.as_deref() == Some("fans"))
        .unwrap()
        .job
        .clone();
    let ptfe = p.printers[0]
        .jobs
        .iter()
        .find(|j| j.job.preset_job.as_deref() == Some("ptfe"))
        .unwrap()
        .job
        .id;
    fans.every.days = Some(30);
    e.save_job(&fans).await.unwrap();
    e.remove_job(ptfe).await.unwrap();
    assert_eq!(page(&e).await.printers[0].jobs.len(), n - 1);
    e.reset_to_preset(id).await.unwrap();
    let p = page(&e).await;
    assert_eq!(p.printers[0].jobs.len(), n);
    let fans = p.printers[0]
        .jobs
        .iter()
        .find(|j| j.job.id == fans.id)
        .unwrap();
    assert_eq!(fans.job.every.days, Some(7));
}

#[tokio::test]
async fn duration_comes_from_the_slicer_then_the_last_print() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("lib/Clip");
    fs::create_dir_all(&root).unwrap();
    crate::filament::sliced_3mf(
        &root.join("clip.3mf"),
        r#"<config><plate><metadata key="prediction" value="3164"/></plate></config>"#,
    );
    fs::write(root.join("b.stl"), b"x").unwrap();
    let e = Engine::open(&dir.path().join("data")).await.unwrap();
    let lib = e.add_library(&dir.path().join("lib"), None).await.unwrap();
    e.rescan(lib.id, CancellationToken::new()).await.unwrap();
    // The 3MF is its own model beside the folder model "Clip" (b.stl).
    let m = e
        .search("clip", 10)
        .await
        .unwrap()
        .into_iter()
        .find(|h| h.name == "clip")
        .unwrap()
        .id;
    assert_eq!(
        e.duration_estimate(m, &[], None).await.unwrap(),
        Some((53, DurationSource::Slicer))
    );
    // Printing only the STL: no slicer estimate, no earlier print.
    assert_eq!(
        e.duration_estimate(m, &["b.stl".into()], None)
            .await
            .unwrap(),
        None
    );
    e.log_attempt(m, &print("MK4", 1, Some(95))).await.unwrap();
    assert_eq!(
        e.duration_estimate(m, &["b.stl".into()], None)
            .await
            .unwrap(),
        Some((95, DurationSource::LastPrint))
    );
}

/// Builds a demo data dir for screenshots: `PRINTDEX_DEMO=/tmp/pd cargo
/// test -p printdex-core --test it maintenance_demo -- --ignored`.
#[tokio::test]
#[ignore = "writes a demo data dir for screenshots"]
async fn maintenance_demo() {
    let Ok(out) = std::env::var("PRINTDEX_DEMO") else {
        return;
    };
    let out = std::path::PathBuf::from(out);
    let _ = fs::remove_dir_all(&out);
    let root = out.join("lib/Benchy");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("benchy.stl"), b"x").unwrap();
    let e = Engine::open(&out.join("data")).await.unwrap();
    let lib = e.add_library(&out.join("lib"), None).await.unwrap();
    e.rescan(lib.id, CancellationToken::new()).await.unwrap();
    let m = e.search("benchy", 1).await.unwrap()[0].id;
    // MK4S: busy, three-hour prints over the last three months.
    for i in 0..70 {
        let mins = if i % 9 == 0 {
            None
        } else {
            Some(150 + (i % 5) * 20)
        };
        e.log_attempt(m, &print("MK4S", 6 + i64::from(i) * 30, mins))
            .await
            .unwrap();
    }
    // P1S: lighter use.
    for i in 0..24 {
        e.log_attempt(m, &print("Bambu P1S", 20 + i64::from(i) * 60, Some(95)))
            .await
            .unwrap();
    }
    // A printer only in the log.
    for i in 0..3 {
        e.log_attempt(m, &print("Ender 3", 40 + i64::from(i) * 100, None))
            .await
            .unwrap();
    }
    let mk4 = e
        .add_printer("MK4S", Some("prusa-mk4"), LastMaintained::Unknown)
        .await
        .unwrap();
    let p1 = e
        .add_printer("Bambu P1S", Some("bambu-p1"), LastMaintained::Unknown)
        .await
        .unwrap();
    let now = printdex_core::time::now_ms();
    e.add_reading(mk4, 820 * 60, now - 100 * 24 * HOUR)
        .await
        .unwrap();
    let page = e.maintenance().await.unwrap();
    let ago = [30_i64, 2, 12, 55, 8, 80, 20, 40, 5, 70];
    for pv in &page.printers {
        for (i, jv) in pv.jobs.iter().enumerate() {
            let days = ago.get(i).copied().unwrap_or(15);
            let days = if pv.printer.id == p1 {
                days / 2 + 3
            } else {
                days
            };
            e.mark_done(jv.job.id, now - days * 24 * HOUR, "")
                .await
                .unwrap();
        }
    }
}

// ---------------------------------------------------------------------------
// Build volume

#[tokio::test]
async fn add_printer_fills_volume_from_preset() {
    let (_d, e, _) = fx().await;
    let id = e
        .add_printer("P1S", Some("bambu-p1"), LastMaintained::Today)
        .await
        .unwrap();
    assert_eq!(
        printer_of(&e, id).await.build_volume,
        Some(Volume([256; 3]))
    );
    let g = e
        .add_printer("Other", None, LastMaintained::Today)
        .await
        .unwrap();
    assert_eq!(printer_of(&e, g).await.build_volume, None);
}

#[tokio::test]
async fn changing_model_updates_untouched_volume() {
    let (_d, e, _) = fx().await;
    let id = e
        .add_printer("X", Some("bambu-p1"), LastMaintained::Today)
        .await
        .unwrap();
    let mut p = printer_of(&e, id).await;
    p.model = Some("prusa-mk4".into());
    e.update_printer(&p).await.unwrap();
    assert_eq!(
        printer_of(&e, id).await.build_volume,
        Some(Volume([250, 210, 220]))
    );
}

#[tokio::test]
async fn changing_model_keeps_custom_volume() {
    let (_d, e, _) = fx().await;
    let id = e
        .add_printer("X", Some("bambu-p1"), LastMaintained::Today)
        .await
        .unwrap();
    let mut p = printer_of(&e, id).await;
    p.build_volume = Some(Volume([300, 300, 300]));
    e.update_printer(&p).await.unwrap();
    p.model = Some("prusa-mk4".into());
    e.update_printer(&p).await.unwrap();
    assert_eq!(
        printer_of(&e, id).await.build_volume,
        Some(Volume([300; 3]))
    );
    // Changed in the same call as the model: the caller's value wins.
    let mut q = printer_of(&e, id).await;
    q.model = Some("bambu-a1-mini".into());
    q.build_volume = Some(Volume([111, 112, 113]));
    e.update_printer(&q).await.unwrap();
    assert_eq!(
        printer_of(&e, id).await.build_volume,
        Some(Volume([111, 112, 113]))
    );
    // Out of range is refused.
    q.build_volume = Some(Volume([0, 100, 100]));
    assert!(e.update_printer(&q).await.is_err());
    q.build_volume = Some(Volume([100, 2001, 100]));
    assert!(e.update_printer(&q).await.is_err());
}

/// Runs `sql` on the database in `data`, with no engine open.
async fn raw_sql(data: &std::path::Path, sql: &'static str) {
    let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(data.join("printdex.db"));
    let pool = sqlx::SqlitePool::connect_with(opts).await.unwrap();
    sqlx::query(sql).execute(&pool).await.unwrap();
    pool.close().await;
}

#[tokio::test]
async fn open_backfills_preset_volume_once() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let id = {
        let e = Engine::open(&data).await.unwrap();
        e.add_printer("MK4", Some("prusa-mk4"), LastMaintained::Today)
            .await
            .unwrap()
    };
    // As a database from before build volumes: no volume, never filled.
    raw_sql(
        &data,
        "UPDATE printers SET build_x = NULL, build_y = NULL, build_z = NULL;
         DELETE FROM meta WHERE key = 'preset_volumes_filled';",
    )
    .await;
    {
        let e = Engine::open(&data).await.unwrap();
        let mut p = printer_of(&e, id).await;
        assert_eq!(p.build_volume, Some(Volume([250, 210, 220])));
        // The user clears it.
        p.build_volume = None;
        e.update_printer(&p).await.unwrap();
    }
    let e = Engine::open(&data).await.unwrap();
    assert_eq!(
        printer_of(&e, id).await.build_volume,
        None,
        "a cleared volume stays cleared"
    );
}
