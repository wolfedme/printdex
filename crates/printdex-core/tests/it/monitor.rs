//! The library monitor: watching, timers and offline detection.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use printdex_core::db::Db;
use printdex_core::fs::{ChaosFs, Fs, RealFs};
use printdex_core::{
    ChangeMode, Engine, EngineEvent, Library, LibraryKind, MonitorConfig, ScanSummary,
};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

pub(crate) fn touch(root: &Path, rel: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, rel.as_bytes()).unwrap();
}

pub(crate) fn fast() -> MonitorConfig {
    MonitorConfig {
        probe_every: Duration::from_millis(100),
        debounce: Duration::from_millis(300),
        debounce_cap: Duration::from_secs(3),
        minute: Duration::from_millis(50),
        busy_retry: Duration::from_millis(100),
        redetect: false,
        ..MonitorConfig::default()
    }
}

pub(crate) struct Fixture {
    _dir: tempfile::TempDir,
    pub(crate) root: PathBuf,
    data: PathBuf,
    pub(crate) engine: Engine,
    lib: Library,
}

impl Fixture {
    pub(crate) async fn new(mode: ChangeMode, kind: LibraryKind, fs: Arc<dyn Fs>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        touch(&root, "Hook/hook.stl");
        touch(&root, "Bin/bin.stl");
        let data = dir.path().join("data");
        let engine = Engine::open_with_fs(&data, &data.join("cache"), fs)
            .await
            .unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        engine
            .rescan(lib.id, CancellationToken::new())
            .await
            .unwrap();
        let db = Db::open(&data.join("printdex.db")).await.unwrap();
        db.set_change_mode(lib.id, mode).await.unwrap();
        db.set_library_kind(lib.id, kind).await.unwrap();
        let lib = engine.libraries().await.unwrap().remove(0);
        Fixture {
            _dir: dir,
            root,
            data,
            engine,
            lib,
        }
    }
}

/// The monitor's debug lines from every test in this process, with when
/// each was written. Tests pick their own by library id.
static MONITOR_LOG: std::sync::Mutex<Vec<(Instant, String)>> = std::sync::Mutex::new(Vec::new());

struct LogWriter;

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let line = String::from_utf8_lossy(buf).trim_end().to_owned();
        MONITOR_LOG
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((Instant::now(), line));
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// What a monitor test saw, for its failure messages: the library's scan
/// events and the monitor's debug lines about it (watcher events with their
/// kinds, lost events and how the chain counted them, each rescan's paths),
/// in ms since the trace started. On a CI runner nobody can watch, the
/// message says what happened.
struct Trace {
    t0: Instant,
    lib: String,
    events: Arc<std::sync::Mutex<Vec<(Instant, String)>>>,
}

impl Trace {
    fn start(f: &Fixture) -> Trace {
        // A second test finds the subscriber installed; that is fine.
        let _ = tracing_subscriber::fmt()
            .with_env_filter("printdex_core::monitor=debug")
            .without_time()
            .with_ansi(false)
            .with_writer(|| LogWriter)
            .try_init();
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut rx = f.engine.subscribe();
        let (id, seen) = (f.lib.id, events.clone());
        tokio::spawn(async move {
            loop {
                let line = match rx.recv().await {
                    Ok(EngineEvent::ScanStarted { library }) if library == id => {
                        "ScanStarted".to_owned()
                    }
                    Ok(EngineEvent::ScanFinished { library, summary }) if library == id => {
                        format!(
                            "ScanFinished partial={} files_seen={} fingerprinted={} added={} missing={} {}ms",
                            summary.partial,
                            summary.files_seen,
                            summary.fingerprinted,
                            summary.models_added,
                            summary.models_missing,
                            summary.duration_ms
                        )
                    }
                    Ok(EngineEvent::ScanFailed { library, error }) if library == id => {
                        format!("ScanFailed {error}")
                    }
                    Ok(e @ (EngineEvent::LibraryOnline(_) | EngineEvent::LibraryOffline(_))) => {
                        format!("{e:?}")
                    }
                    Ok(_) => continue,
                    Err(broadcast::error::RecvError::Lagged(n)) => format!("(lagged {n})"),
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                seen.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push((Instant::now(), line));
            }
        });
        Trace {
            t0: Instant::now(),
            lib: f.lib.id.to_string(),
            events,
        }
    }

    /// Everything seen so far, in order.
    fn report(&self) -> String {
        let mut lines: Vec<(Instant, String)> = self
            .events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        lines.extend(
            MONITOR_LOG
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .iter()
                .filter(|(_, l)| l.contains(&self.lib))
                .map(|(t, l)| (*t, format!("  log: {l}"))),
        );
        lines.sort_by_key(|(t, _)| *t);
        let mut out = String::from("\ntrace (ms since start):\n");
        for (t, l) in lines {
            let ms = t.saturating_duration_since(self.t0).as_millis();
            out.push_str(&format!("{ms:>6} {l}\n"));
        }
        out
    }
}

/// The next event `pick` accepts, or `None` after `within`.
pub(crate) async fn next<T>(
    rx: &mut broadcast::Receiver<EngineEvent>,
    within: Duration,
    mut pick: impl FnMut(EngineEvent) -> Option<T>,
) -> Option<T> {
    tokio::time::timeout(within, async {
        loop {
            match rx.recv().await {
                Ok(e) => {
                    if let Some(t) = pick(e) {
                        return t;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            }
        }
    })
    .await
    .ok()
}

pub(crate) fn finished(e: EngineEvent) -> Option<ScanSummary> {
    match e {
        EngineEvent::ScanFinished { summary, .. } => Some(summary),
        _ => None,
    }
}

fn started(e: EngineEvent) -> Option<()> {
    matches!(e, EngineEvent::ScanStarted { .. }).then_some(())
}

async fn wait_online(rx: &mut broadcast::Receiver<EngineEvent>) {
    next(rx, Duration::from_secs(5), |e| {
        matches!(e, EngineEvent::LibraryOnline(_)).then_some(())
    })
    .await
    .expect("library online");
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_event_triggers_subtree_rescan_after_debounce() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    wait_caught_up(&mut rx).await;
    let wrote = Instant::now();
    touch(&f.root, "Hook/hook-v2.stl");
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a rescan");
    assert!(wrote.elapsed() >= Duration::from_millis(300), "debounced");
    assert!(summary.partial, "only the changed model's folder is walked");
    assert_eq!(summary.files_seen, 2, "Hook/hook.stl and Hook/hook-v2.stl");
    assert_eq!(summary.fingerprinted, 1);
    assert_eq!(summary.models_missing, 0, "the rest of the library stays");
    let hook = f
        .engine
        .search("hook", 10)
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert_eq!(hook.part_count, 2);
    assert_eq!(f.engine.search("bin", 10).await.unwrap().len(), 1);
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn deleted_folder_seen_by_watcher_goes_missing() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    wait_caught_up(&mut rx).await;
    fs::remove_dir_all(f.root.join("Bin")).unwrap();
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a rescan");
    assert!(summary.partial);
    assert_eq!(summary.models_missing, 1);
    assert!(f.engine.search("bin", 10).await.unwrap().is_empty());
    assert_eq!(f.engine.search("hook", 10).await.unwrap().len(), 1);
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_events_fall_back_to_full_rescan() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        max_paths: 3,
        ..fast()
    });
    wait_caught_up(&mut rx).await;
    for i in 0..6 {
        touch(&f.root, &format!("New{i}/part.stl"));
    }
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a rescan");
    assert!(!summary.partial, "too many changes: the whole library");
    assert_eq!(summary.models_added, 6);
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sidecar_writes_do_not_trigger_rescans() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    wait_caught_up(&mut rx).await;
    fs::write(f.root.join("Hook/.printdex.toml"), "x = 1\n").unwrap();
    assert!(
        next(&mut rx, Duration::from_millis(1200), started)
            .await
            .is_none()
    );
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn network_library_rescans_on_timer() {
    // Auto on a share: every 15 "minutes" (50 ms each here).
    let f = Fixture::new(ChangeMode::Auto, LibraryKind::Network, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    let t = Instant::now();
    wait_caught_up(&mut rx).await;
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a timed rescan");
    assert!(!summary.partial);
    assert!(
        t.elapsed() >= Duration::from_millis(700),
        "waited for the timer"
    );
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_mode_never_rescans() {
    let f = Fixture::new(ChangeMode::Manual, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    wait_online(&mut rx).await;
    touch(&f.root, "Hook/hook-v2.stl");
    assert!(
        next(&mut rx, Duration::from_millis(1500), started)
            .await
            .is_none()
    );
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_then_online_triggers_rescan() {
    let chaos = Arc::new(ChaosFs::new());
    let f = Fixture::new(ChangeMode::Manual, LibraryKind::Network, chaos.clone()).await;
    let mut rx = f.engine.subscribe();
    chaos.unmount(&f.root);
    let monitor = f.engine.start_monitor_with(fast());
    next(&mut rx, Duration::from_secs(5), |e| {
        matches!(e, EngineEvent::LibraryOffline(_)).then_some(())
    })
    .await
    .expect("offline");
    chaos.remount(&f.root);
    wait_online(&mut rx).await;
    let summary = next(&mut rx, Duration::from_secs(5), finished)
        .await
        .expect("rescan on return");
    assert!(!summary.partial);
    assert_eq!(summary.models_missing, 0);
    assert_eq!(f.engine.search("", 10).await.unwrap().len(), 2);
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn watch_failure_falls_back_to_timer() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    // Changed while Printdex was closed: the timer mode catches up at start
    // too, not only after its first period.
    touch(&f.root, "Gear/gear.stl");
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fail_watch: true,
        ..fast()
    });
    let t = Instant::now();
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a catch-up rescan instead of watching");
    assert!(!summary.partial);
    assert_eq!(summary.models_added, 1, "Gear");
    assert!(
        t.elapsed() < Duration::from_millis(700),
        "before the first timer period"
    );
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("then timed rescans");
    assert!(!summary.partial);
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_mode_restarts_the_library() {
    let f = Fixture::new(ChangeMode::Manual, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    wait_online(&mut rx).await;
    f.engine
        .set_change_mode(f.lib.id, ChangeMode::Every(2))
        .await
        .unwrap();
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("the new timer runs");
    assert!(!summary.partial);
    let _ = &f.data;
    monitor.stop().await;
}

/// The catch-up rescan the monitor runs once its watcher is armed: a full
/// rescan, before any change the test makes.
async fn wait_caught_up(rx: &mut broadcast::Receiver<EngineEvent>) {
    let summary = next(rx, Duration::from_secs(10), finished)
        .await
        .expect("the catch-up rescan");
    assert!(!summary.partial, "the catch-up rescan covers the library");
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_overflow_does_not_rescan_twice() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    // The fake watcher reports lost events while `watch()` sets up, and
    // again right after it returns (a real one reads the overflow then).
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fake_overflow: true,
        ..fast()
    });
    let mut scans = 0;
    let mut full = 0;
    let deadline = Instant::now() + Duration::from_secs(3);
    while let Some(e) = next(
        &mut rx,
        deadline.saturating_duration_since(Instant::now()),
        |e| match e {
            EngineEvent::ScanStarted { .. } => Some(None),
            EngineEvent::ScanFinished { summary, .. } => Some(Some(summary)),
            _ => None,
        },
    )
    .await
    {
        match e {
            None => scans += 1,
            Some(s) => full += usize::from(!s.partial),
        }
    }
    assert_eq!(scans, 1, "exactly one catch-up rescan after arming");
    assert_eq!(full, 1, "and it is a full one");
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn catch_up_rescan_finds_changes_made_while_closed() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    // Changed while nothing watches the library.
    touch(&f.root, "Hook/hook-v2.stl");
    touch(&f.root, "Gear/gear.stl");
    let mut rx = f.engine.subscribe();
    let monitor = f.engine.start_monitor_with(fast());
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a catch-up rescan without any watcher event");
    assert!(!summary.partial);
    assert_eq!(summary.models_added, 1, "Gear");
    let hook = f.engine.search("hook", 10).await.unwrap().remove(0);
    assert_eq!(hook.part_count, 2);
    let lib = f.engine.libraries().await.unwrap().remove(0);
    assert_eq!(lib.folder_count, Some(4), "the root, Hook, Bin and Gear");
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn events_lost_after_arming_rescan_the_whole_library() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    // Subtree rescans trust stored rows for the rest of the library, so
    // a batch lost once the watcher runs must rescan all of it.
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fake_lost_after: Some(Duration::from_millis(1500)),
        ..fast()
    });
    wait_caught_up(&mut rx).await;
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .expect("a rescan for the lost events");
    assert!(!summary.partial, "lost events rescan the whole library");
    monitor.stop().await;
}

#[test]
fn watch_limit_preflight_picks_timer_mode() {
    use printdex_core::monitor::{WatchMode, watch_mode};
    assert_eq!(watch_mode(10, None), WatchMode::Watch, "no known limit");
    assert_eq!(watch_mode(10, Some(8192)), WatchMode::Watch);
    assert_eq!(watch_mode(800, Some(1000)), WatchMode::Watch, "80 % fits");
    let too_many = watch_mode(801, Some(1000));
    assert_eq!(
        too_many,
        WatchMode::TooManyFolders {
            folders: 801,
            limit: 1000
        }
    );
    assert!(
        too_many.to_string().contains("801") && too_many.to_string().contains("1000"),
        "the logged reason names both: {too_many}"
    );
}

#[test]
fn watch_limit_is_shared_by_all_watched_libraries() {
    use printdex_core::monitor::{WatchMode, watch_modes};
    let lib = |folders: Option<u64>, mode: ChangeMode, kind: LibraryKind| Library {
        id: printdex_core::LibraryId::new(),
        path: PathBuf::from("/x"),
        display_name: "x".into(),
        kind,
        change_mode: mode,
        sidecar_enabled: true,
        last_full_scan_at: None,
        read_only: false,
        folder_count: folders,
    };
    // Oldest first: ids are UUID v7.
    let a = lib(Some(500), ChangeMode::Auto, LibraryKind::Local);
    let share = lib(Some(5000), ChangeMode::Auto, LibraryKind::Network);
    let b = lib(Some(400), ChangeMode::Watch, LibraryKind::Local);
    let c = lib(Some(300), ChangeMode::Watch, LibraryKind::Network);
    let fresh = lib(None, ChangeMode::Auto, LibraryKind::Local);
    let libs = [
        fresh.clone(),
        c.clone(),
        b.clone(),
        share.clone(),
        a.clone(),
    ];
    let modes = watch_modes(&libs, Some(1000));
    // 500 fits; 500 + 400 is over 800; 500 + 300 fits; unscanned takes none.
    assert_eq!(modes[&a.id], WatchMode::Watch);
    assert_eq!(
        modes[&b.id],
        WatchMode::TooManyFolders {
            folders: 900,
            limit: 1000
        }
    );
    assert_eq!(
        modes[&c.id],
        WatchMode::Watch,
        "a share set to Watch counts"
    );
    assert_eq!(modes[&fresh.id], WatchMode::Watch);
    assert!(
        !modes.contains_key(&share.id),
        "a share on a timer takes none"
    );
    assert_eq!(modes.len(), 4);
    // Each alone would fit, as the old per-library check had it.
    assert!(
        watch_modes(&libs, None)
            .values()
            .all(|m| *m == WatchMode::Watch)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn second_library_past_the_shared_limit_is_checked_on_a_timer() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    // A second watched library of the same size, added later.
    let root2 = f.root.parent().unwrap().join("lib2");
    touch(&root2, "Gear/gear.stl");
    touch(&root2, "Nut/nut.stl");
    let lib2 = f.engine.add_library(&root2, None).await.unwrap();
    f.engine
        .rescan(lib2.id, CancellationToken::new())
        .await
        .unwrap();
    let libs = f.engine.libraries().await.unwrap();
    let count = |id| libs.iter().find(|l| l.id == id).unwrap().folder_count;
    assert_eq!(count(f.lib.id), Some(3), "the root, Hook and Bin");
    assert_eq!(count(lib2.id), Some(3));
    let mut rx = f.engine.subscribe();
    // 3 of 4 fits in 80 %; the second library's 3 more would not. It is
    // checked every "minute" (50 ms here) instead; the first stays quiet.
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        max_watches: Some(4),
        ..fast()
    });
    let mut scans = HashMap::<printdex_core::LibraryId, usize>::new();
    let deadline = Instant::now() + Duration::from_secs(4);
    while let Ok(Ok(e)) = tokio::time::timeout(
        deadline.saturating_duration_since(Instant::now()),
        rx.recv(),
    )
    .await
    {
        if let EngineEvent::ScanFinished { library, summary } = e {
            assert!(!summary.partial);
            *scans.entry(library).or_default() += 1;
        }
    }
    monitor.stop().await;
    let first = scans.get(&f.lib.id).copied().unwrap_or(0);
    let second = scans.get(&lib2.id).copied().unwrap_or(0);
    assert_eq!(first, 1, "the watched library only catches up: {scans:?}");
    assert!(second >= 3, "the second runs on its timer: {scans:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn overflow_during_a_scan_causes_one_follow_up_not_a_chain() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let trace = Trace::start(&f);
    let mut rx = f.engine.subscribe();
    // Every scan's walk overflows the watcher's queue (reported once the
    // debounce is over, while the catch-up runs). One follow-up rescans for
    // it; the follow-up's own overflow postpones the next full rescan by 15
    // "minutes" (15 s here) instead of starting another one at once.
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fake_overflow_on_scan: true,
        minute: Duration::from_secs(1),
        ..fast()
    });
    let mut full = 0;
    let deadline = Instant::now() + Duration::from_secs(4);
    while let Some(s) = next(
        &mut rx,
        deadline.saturating_duration_since(Instant::now()),
        finished,
    )
    .await
    {
        assert!(!s.partial, "{}", trace.report());
        full += 1;
    }
    assert_eq!(full, 2, "the catch-up and one follow-up{}", trace.report());
    // Real changes are still seen at once.
    touch(&f.root, "Hook/hook-v2.stl");
    let summary = next(&mut rx, Duration::from_secs(10), finished)
        .await
        .unwrap_or_else(|| panic!("a rescan for the change{}", trace.report()));
    assert!(summary.partial, "{}", trace.report());
    // That path rescan overflowed too: it continues the streak instead of
    // starting a new follow-up full rescan.
    assert!(
        next(&mut rx, Duration::from_millis(2000), finished)
            .await
            .is_none(),
        "no follow-up after a path rescan's overflow{}",
        trace.report()
    );
    monitor.stop().await;
}

/// Full rescans finished within `within`, with when each finished.
async fn full_scans(rx: &mut broadcast::Receiver<EngineEvent>, within: Duration) -> Vec<Duration> {
    let t = Instant::now();
    let deadline = t + within;
    let mut out = Vec::new();
    while let Some(s) = next(
        rx,
        deadline.saturating_duration_since(Instant::now()),
        finished,
    )
    .await
    {
        assert!(!s.partial);
        out.push(t.elapsed());
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn postponed_rescan_fires_then_the_streak_stops() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    // Every walk overflows; the postponed rescan waits 15 "minutes" (1.5 s).
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fake_overflow_on_scan: true,
        minute: Duration::from_millis(100),
        ..fast()
    });
    let at = full_scans(&mut rx, Duration::from_secs(6)).await;
    assert_eq!(at.len(), 3, "catch-up, follow-up, postponed: {at:?}");
    assert!(
        at[2] - at[1] >= Duration::from_millis(1500),
        "the third waited: {at:?}"
    );
    monitor.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn genuine_overflow_after_a_chain_rescans_at_once() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let mut rx = f.engine.subscribe();
    // Catch-up and follow-up overflow (the next full rescan is postponed
    // by 15 s); then events are lost while no scan runs.
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fake_overflow_on_scan: true,
        fake_lost_after: Some(Duration::from_millis(2500)),
        minute: Duration::from_secs(1),
        ..fast()
    });
    let at = full_scans(&mut rx, Duration::from_secs(4)).await;
    assert!(at.len() >= 3, "{at:?}");
    assert!(at[1] < Duration::from_millis(2500), "{at:?}");
    assert!(
        at[2] >= Duration::from_millis(2500) && at[2] < Duration::from_secs(4),
        "rescanned right after the genuine loss: {at:?}"
    );
    monitor.stop().await;
}

/// The next finished scan within 10 s: whether it was partial (with what
/// `trace` saw when there is none).
async fn next_partial_in(rx: &mut broadcast::Receiver<EngineEvent>, trace: &Trace) -> bool {
    next(rx, Duration::from_secs(10), finished)
        .await
        .unwrap_or_else(|| panic!("a scan{}", trace.report()))
        .partial
}

#[tokio::test(flavor = "multi_thread")]
async fn edits_whose_overflows_land_in_path_rescans_get_a_full_rescan() {
    let f = Fixture::new(ChangeMode::Watch, LibraryKind::Local, Arc::new(RealFs)).await;
    let trace = Trace::start(&f);
    let mut rx = f.engine.subscribe();
    // Every walk overflows (a long copy into the library: its overflows land
    // inside the path rescans and count as the scans' own). Postponed
    // rescans wait 15 "minutes" (1.5 s).
    let monitor = f.engine.start_monitor_with(MonitorConfig {
        fake_overflow_on_scan: true,
        minute: Duration::from_millis(100),
        ..fast()
    });
    let r = || trace.report();
    assert!(!next_partial_in(&mut rx, &trace).await, "catch-up{}", r());
    assert!(
        !next_partial_in(&mut rx, &trace).await,
        "follow-up; the next one waits{}",
        r()
    );
    touch(&f.root, "Copy1/a.stl");
    assert!(
        next_partial_in(&mut rx, &trace).await,
        "the copied path{}",
        r()
    );
    assert!(
        !next_partial_in(&mut rx, &trace).await,
        "the postponed full rescan{}",
        r()
    );
    // The streak is past its follow-ups, but the copy goes on: its
    // overflows still end in a full rescan.
    touch(&f.root, "Copy2/a.stl");
    assert!(
        next_partial_in(&mut rx, &trace).await,
        "the copied path{}",
        r()
    );
    let t = Instant::now();
    let s = next(&mut rx, Duration::from_secs(5), finished)
        .await
        .unwrap_or_else(|| panic!("a full rescan for edits whose events were lost{}", r()));
    assert!(!s.partial, "{}", r());
    assert!(
        t.elapsed() >= Duration::from_millis(1000),
        "postponed{}",
        r()
    );
    // Without edits, the library's own overflows stop rescanning it.
    assert!(
        next(&mut rx, Duration::from_secs(4), finished)
            .await
            .is_none(),
        "no rescan once the edits stop{}",
        r()
    );
    monitor.stop().await;
}
