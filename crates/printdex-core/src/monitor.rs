//! The library monitor: notices changes and offline shares without the
//! user pressing Refresh.
//!
//! Per library it checks the root every [`MonitorConfig::probe_every`]
//! (`LibraryOnline` / `LibraryOffline` events; coming back online rescans),
//! and depending on the library's [`ChangeMode`]:
//!
//! - **Watch**: filesystem events are debounced, collected into the paths
//!   they touch, and rescanned as a subtree scan. Too many paths, or a
//!   watcher that dropped events, rescans the whole library. A watcher that
//!   cannot start (inotify limit, unsupported filesystem) falls back to a
//!   timer, and so does a library with more folders than the OS lets
//!   Printdex watch (see [`watch_mode`]). Once the watcher is armed, one
//!   catch-up rescan of the whole library picks up what changed while
//!   Printdex was closed; events the watcher lost while it was being set
//!   up are covered by it, events lost later rescan the whole library.
//!   notify's inotify watches also report opens, so a scan's own walk can
//!   overflow the kernel queue: events lost during a scan cause one
//!   follow-up rescan, a second such loss postpones the next full rescan
//!   by [`ChangeMode::SHARE_MINUTES`] minutes, and after that the
//!   library's own overflows stop rescanning it, so scans never chain
//!   (see [`Chain`]).
//! - **Every N minutes**: a full (incremental) rescan on a timer, and one
//!   catch-up rescan right after start.
//! - **Manual**: only the online checks.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::db::{ChangeMode, Library, LibraryKind};
use crate::engine::{Engine, LibraryStatus, folder_status};
use crate::error::CoreError;
use crate::events::EngineEvent;
use crate::ids::LibraryId;
use crate::supervise::{TaskName, spawn_supervised};
use crate::walk::is_sidecar_name;

/// Timings and limits of the monitor. The defaults are the product's;
/// tests shrink them.
#[derive(Clone, Debug)]
pub struct MonitorConfig {
    /// How often each library root is checked.
    pub probe_every: Duration,
    /// Quiet time after the last filesystem event before rescanning.
    pub debounce: Duration,
    /// Longest a burst of events can postpone a rescan.
    pub debounce_cap: Duration,
    /// More changed paths than this rescans the whole library.
    pub max_paths: usize,
    /// Length of a "minute" for [`ChangeMode::Every`] (tests shorten it).
    pub minute: Duration,
    /// Wait before retrying when a scan of the library is already running.
    pub busy_retry: Duration,
    /// Detect each library's volume kind again when the monitor starts.
    pub redetect: bool,
    /// Tests: pretend the watcher cannot start.
    #[doc(hidden)]
    pub fail_watch: bool,
    /// Tests: the watcher reports lost events while it is being set up,
    /// and once more right after (where a real one reads its overflow).
    #[doc(hidden)]
    pub fake_overflow: bool,
    /// Tests: the watcher reports lost events this long after arming.
    #[doc(hidden)]
    pub fake_lost_after: Option<Duration>,
    /// Tests: the watcher reports lost events whenever a scan of its
    /// library starts (as a walk overflowing the kernel queue would).
    #[doc(hidden)]
    pub fake_overflow_on_scan: bool,
    /// Tests: the system's watch limit, in place of [`max_watches`].
    #[doc(hidden)]
    pub max_watches: Option<u64>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        MonitorConfig {
            probe_every: Duration::from_secs(30),
            debounce: Duration::from_secs(2),
            debounce_cap: Duration::from_secs(20),
            max_paths: 500,
            minute: Duration::from_secs(60),
            busy_retry: Duration::from_secs(5),
            redetect: true,
            fail_watch: false,
            fake_overflow: false,
            fake_lost_after: None,
            fake_overflow_on_scan: false,
            max_watches: None,
        }
    }
}

/// A running monitor. Dropping it stops it.
#[derive(Debug)]
pub struct Monitor {
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

/// How long [`Monitor::stop`] waits for a clean finish.
const STOP_GRACE: Duration = Duration::from_secs(2);

impl Monitor {
    /// Stops the monitor and waits for it to finish. A supervisor sleeping
    /// out a restart backoff doesn't see the cancel, so after a short grace
    /// it is aborted instead of waited out (#165).
    pub async fn stop(mut self) {
        self.cancel.cancel();
        if let Some(mut task) = self.task.take()
            && tokio::time::timeout(STOP_GRACE, &mut task).await.is_err()
        {
            task.abort();
            let _ = task.await;
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Engine {
    /// Starts the monitor with the product's timings. Call inside a tokio
    /// runtime; keep the handle for as long as libraries should be watched.
    pub fn start_monitor(&self) -> Monitor {
        self.start_monitor_with(MonitorConfig::default())
    }

    /// Starts the monitor with `config`.
    pub fn start_monitor_with(&self, config: MonitorConfig) -> Monitor {
        let cancel = CancellationToken::new();
        let engine = self.clone();
        let token = cancel.clone();
        // A restart re-enters with the config and lines the libraries up
        // with the database again.
        let task = spawn_supervised(TaskName::Monitor, self.events.clone(), move || {
            supervise(
                engine.clone(),
                config.clone(),
                engine.subscribe(),
                token.clone(),
            )
        });
        Monitor {
            cancel,
            task: Some(task),
        }
    }
}

/// What a library worker was started with; a change restarts it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WorkerKey {
    path: PathBuf,
    kind: LibraryKind,
    mode: ChangeMode,
    /// The share of the watch limit it was given (see [`watch_modes`]).
    watch: WatchMode,
}

impl WorkerKey {
    fn of(lib: &Library, watch: WatchMode) -> WorkerKey {
        WorkerKey {
            path: lib.path.clone(),
            kind: lib.kind,
            mode: lib.change_mode,
            watch,
        }
    }
}

struct Worker {
    key: WorkerKey,
    cancel: CancellationToken,
}

async fn supervise(
    engine: Engine,
    config: MonitorConfig,
    mut events: broadcast::Receiver<EngineEvent>,
    cancel: CancellationToken,
) {
    // Stops this run's library workers however it ends, also when it
    // panics, so a restart does not start them twice.
    let run = cancel.child_token();
    let _stop_workers = run.clone().drop_guard();
    let mut workers: HashMap<LibraryId, Worker> = HashMap::new();
    let start = |workers: &mut HashMap<LibraryId, Worker>, lib: Library, watch: WatchMode| {
        if let Some(old) = workers.remove(&lib.id) {
            old.cancel.cancel();
        }
        let token = run.child_token();
        workers.insert(
            lib.id,
            Worker {
                key: WorkerKey::of(&lib, watch),
                cancel: token.clone(),
            },
        );
        let (engine, config) = (engine.clone(), config.clone());
        spawn_supervised(
            TaskName::LibraryWatcher(lib.id),
            engine.events.clone(),
            move || {
                run_library(
                    engine.clone(),
                    lib.clone(),
                    watch,
                    config.clone(),
                    token.clone(),
                )
            },
        );
    };
    // Lines the workers up with `libs`: stops those of removed libraries
    // and (re)starts every one whose settings or share of the watch limit
    // changed. The share of one library depends on the others, so any
    // library event can move another library between watch and timer.
    let line_up = |workers: &mut HashMap<LibraryId, Worker>, libs: Vec<Library>| {
        workers.retain(|id, w| {
            let keep = libs.iter().any(|l| l.id == *id);
            if !keep {
                w.cancel.cancel();
            }
            keep
        });
        let limit = config.max_watches.or_else(max_watches);
        let modes = watch_modes(&libs, limit);
        for lib in libs {
            let watch = modes.get(&lib.id).copied().unwrap_or(WatchMode::Watch);
            if workers.get(&lib.id).map(|w| &w.key) != Some(&WorkerKey::of(&lib, watch)) {
                start(workers, lib, watch);
            }
        }
    };

    let mut libs = engine.libraries().await.unwrap_or_default();
    if config.redetect {
        for lib in &mut libs {
            let path = lib.path.clone();
            let kind = tokio::task::spawn_blocking(move || crate::volume::detect(&path))
                .await
                .unwrap_or(lib.kind);
            if kind != lib.kind && engine.db.set_library_kind(lib.id, kind).await.is_ok() {
                tracing::info!(library = %lib.display_name, kind = kind.as_str(), "library volume kind changed");
                lib.kind = kind;
            }
        }
    }
    line_up(&mut workers, libs);

    loop {
        crate::fsx::faults::checkpoint_at(TaskName::Monitor, "supervise");
        let event = tokio::select! {
            () = cancel.cancelled() => break,
            e = events.recv() => e,
        };
        match event {
            Ok(
                EngineEvent::LibraryAdded(_)
                | EngineEvent::LibraryRemoved(_)
                | EngineEvent::LibraryChanged(_),
            )
            // Missed events: line the workers up with the database.
            | Err(broadcast::error::RecvError::Lagged(_)) => match engine.libraries().await {
                Ok(libs) => line_up(&mut workers, libs),
                Err(e) => tracing::warn!(error = %e, "could not list libraries for the monitor"),
            },
            Ok(_) => {}
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    for w in workers.into_values() {
        w.cancel.cancel();
    }
}

/// Whether a library is watched, or checked on a timer because watching
/// it would take too much of the OS's watch limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchMode {
    Watch,
    /// `folders` (from the last full scan) is over 80 % of `limit`.
    TooManyFolders {
        folders: u64,
        limit: u64,
    },
}

impl std::fmt::Display for WatchMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WatchMode::Watch => f.write_str("watching"),
            WatchMode::TooManyFolders { folders, limit } => write!(
                f,
                "{folders} folders would take over 80 % of the {limit} watches the system allows"
            ),
        }
    }
}

/// Whether a library of `dirs` folders can be watched when the system
/// allows `max_watches` watches (one per folder; `None`: no known limit).
/// Above 80 % of the limit the library is checked on a timer instead, so
/// `watch()` neither fails half-way nor starves other programs.
pub fn watch_mode(dirs: u64, max_watches: Option<u64>) -> WatchMode {
    match max_watches {
        Some(limit) if dirs.saturating_mul(5) > limit.saturating_mul(4) => {
            WatchMode::TooManyFolders {
                folders: dirs,
                limit,
            }
        }
        _ => WatchMode::Watch,
    }
}

/// The system's limit on watches: Linux's
/// `/proc/sys/fs/inotify/max_user_watches`, read once per process. `None`
/// elsewhere (no such limit) or when it cannot be read.
pub fn max_watches() -> Option<u64> {
    static LIMIT: OnceLock<Option<u64>> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        if cfg!(target_os = "linux") {
            std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
                .ok()?
                .trim()
                .parse()
                .ok()
        } else {
            None
        }
    })
}

/// How the monitor treats `lib` when its change mode resolves to watching,
/// with `libs` (all libraries, `lib` among them) sharing the system's
/// watch limit: see [`watch_modes`].
pub fn library_watch_mode(lib: &Library, libs: &[Library]) -> WatchMode {
    let mut modes = watch_modes(libs, max_watches());
    modes.remove(&lib.id).unwrap_or_else(|| {
        // Not in the list: as if it were the only library.
        watch_mode(lib.folder_count.unwrap_or(0), max_watches())
    })
}

/// [`watch_mode`] for every library of `libs` whose change mode resolves
/// to watching, with the watch limit shared between them: the libraries
/// take their folders (as their last full scan counted them; unknown before
/// the first full scan, counted as none) from the limit oldest first, and
/// one that would push the total over 80 % of it is checked on a timer
/// instead, leaving its share to the libraries after it (#222). Libraries
/// that aren't watched are left out.
pub fn watch_modes(libs: &[Library], max_watches: Option<u64>) -> HashMap<LibraryId, WatchMode> {
    let mut watched: Vec<&Library> = libs
        .iter()
        .filter(|l| l.change_mode.resolve(l.kind) == ChangeMode::Watch)
        .collect();
    // Ids are UUID v7: oldest first.
    watched.sort_by_key(|l| l.id);
    let mut used = 0u64;
    let mut out = HashMap::with_capacity(watched.len());
    for lib in watched {
        let dirs = lib.folder_count.unwrap_or(0);
        let mode = watch_mode(used.saturating_add(dirs), max_watches);
        if mode == WatchMode::Watch {
            used = used.saturating_add(dirs);
        }
        out.insert(lib.id, mode);
    }
    out
}

/// What the watcher thread tells the library worker.
enum WatchMsg {
    /// Changed paths, with the event's kind (logged at debug).
    Paths(Vec<PathBuf>, notify::EventKind),
    /// Events were lost or the watcher failed: rescan everything. With
    /// when the watcher reported it.
    Lost(String, Instant),
}

/// Starts watching `root`. Lost events reported before `watch()` returns
/// are dropped: the catch-up rescan that follows arming covers them. (On
/// Linux, adding one watch per folder makes the kernel queue overflow on a
/// large library. notify reads that overflow only after `watch()` returns,
/// so it is usually the catch-up's debounce that absorbs it.)
fn start_watcher(
    root: &Path,
    tx: mpsc::UnboundedSender<WatchMsg>,
    config: &MonitorConfig,
    fake_scans: Option<(LibraryId, broadcast::Receiver<EngineEvent>)>,
) -> notify::Result<notify::RecommendedWatcher> {
    use notify::{EventKind, RecursiveMode, Watcher};
    let armed = Arc::new(AtomicBool::new(false));
    let handle = {
        let armed = armed.clone();
        move |res: notify::Result<notify::Event>| {
            let msg = match res {
                Ok(ev) if ev.need_rescan() => {
                    WatchMsg::Lost("watcher asked for a rescan".into(), Instant::now())
                }
                // Reading files (our own scans, a slicer) changes nothing.
                Ok(ev) if matches!(ev.kind, EventKind::Access(_)) => return,
                // Windows reports a folder as modified when an entry in it
                // changes; that entry's own event already says what changed.
                Ok(ev) if is_folder_touch(&ev) => return,
                Ok(ev) => WatchMsg::Paths(ev.paths, ev.kind),
                Err(e) => WatchMsg::Lost(e.to_string(), Instant::now()),
            };
            if matches!(msg, WatchMsg::Lost(..)) && !armed.load(Ordering::Acquire) {
                return;
            }
            let _ = tx.send(msg);
        }
    };
    let overflow = || Ok(notify::Event::default().set_flag(notify::event::Flag::Rescan));
    // Symlinks are not followed, as in the scan's walk: changes behind one
    // are never scanned, and following them would take watches the
    // library's folder count doesn't hold (#222).
    let mut watcher = notify::RecommendedWatcher::new(
        handle.clone(),
        notify::Config::default().with_follow_symlinks(false),
    )?;
    if config.fake_overflow {
        handle(overflow());
    }
    watcher.watch(root, RecursiveMode::Recursive)?;
    armed.store(true, Ordering::Release);
    if config.fake_overflow {
        handle(overflow());
    }
    if let Some(after) = config.fake_lost_after {
        let handle = handle.clone();
        std::thread::spawn(move || {
            std::thread::sleep(after);
            handle(overflow());
        });
    }
    if let Some((id, mut scans)) = fake_scans {
        let handle = handle.clone();
        std::thread::spawn(move || {
            loop {
                match scans.blocking_recv() {
                    Ok(EngineEvent::ScanStarted { library }) if library == id => {
                        handle(overflow());
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });
    }
    Ok(watcher)
}

/// Whether `ev` only says that existing folders' contents were modified,
/// which never needs a rescan of its own: creates, removes and renames
/// inside them arrive as events of their own. Metadata changes still count
/// (a folder that becomes readable must be rescanned).
fn is_folder_touch(ev: &notify::Event) -> bool {
    use notify::event::{EventKind, ModifyKind};
    matches!(
        ev.kind,
        EventKind::Modify(ModifyKind::Any | ModifyKind::Data(_))
    ) && !ev.paths.is_empty()
        && ev.paths.iter().all(|p| p.is_dir())
}

/// `path` relative to `root`, `/`-joined: `Some("")` for the root itself,
/// `None` for paths outside it and Printdex's own sidecars (writing one
/// must not trigger a rescan). A path with a non-UTF-8 component maps to
/// its nearest UTF-8 ancestor (`""` for the root), so the folder is
/// rescanned and the rest of it stays watched.
fn relevant(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    let mut cut = false;
    for c in rel.components() {
        let Some(name) = c.as_os_str().to_str() else {
            cut = true;
            break;
        };
        parts.push(name);
    }
    if !cut
        && parts.last().is_some_and(|n| {
            is_sidecar_name(n) || crate::fsx::is_probe_name(n) || crate::fsx::is_temp_name(n)
        })
    {
        return None;
    }
    Some(parts.join("/"))
}

/// Keeps a scan's own walk from causing an endless chain of full rescans.
///
/// notify's inotify watches report opens, and a scan opens every folder it
/// walks, so a scan can overflow the kernel queue; the overflow cannot be
/// told apart from one caused by real changes. Events lost outside any
/// scan rescan the whole library at once and start afresh. Events lost
/// during one of the monitor's scans (or within `grace` after it) form a
/// streak, counted once per scan, full or path rescan alike:
///
/// 1. one follow-up full rescan;
/// 2. the next full rescan waits `backoff` (retried if it fails);
/// 3. then, if the watcher reported changed paths since the last full
///    rescan (someone is editing: a long copy whose overflows land inside
///    the path rescans), one more full rescan `backoff` later; otherwise
///    the streak stops: lost events from the library's own scans no longer
///    rescan it, until events are lost outside a scan or a streak overflow
///    comes over `2 × backoff` after the previous one. Reported paths,
///    timers, Refresh and the online check work as always.
struct Chain {
    /// The last scan the monitor ran.
    last: Option<Window>,
    /// Scans in the current streak that lost events.
    level: u32,
    /// When the streak last counted an overflow.
    streak_at: Option<Instant>,
    grace: Duration,
    backoff: Duration,
    /// A postponed full rescan.
    retry: Option<Instant>,
    /// The watcher reported changed paths since the last full rescan.
    edited: bool,
}

#[derive(Clone, Copy)]
struct Window {
    start: Instant,
    end: Instant,
    /// Lost events in it were counted already.
    counted: bool,
}

impl Chain {
    fn new(grace: Duration, backoff: Duration) -> Chain {
        Chain {
            last: None,
            level: 0,
            streak_at: None,
            grace,
            backoff,
            retry: None,
            edited: false,
        }
    }

    /// A scan ran from `start` to now.
    fn scanned(&mut self, start: Instant) {
        self.last = Some(Window {
            start,
            end: Instant::now(),
            counted: false,
        });
    }

    /// Events reported lost at `at`: queue the full rescan they need.
    fn lost(&mut self, at: Instant, pending: &mut Pending, config: &MonitorConfig) {
        let grace = self.grace;
        let during = self
            .last
            .as_mut()
            .filter(|w| at >= w.start && at <= w.end + grace);
        let Some(window) = during else {
            // Not caused by a scan of ours: real changes were lost.
            self.level = 0;
            self.streak_at = None;
            pending.full = true;
            pending.debounce(config);
            return;
        };
        if window.counted {
            return;
        }
        window.counted = true;
        if self
            .streak_at
            .is_some_and(|t| at.saturating_duration_since(t) > self.backoff * 2)
        {
            self.level = 0;
        }
        self.level += 1;
        self.streak_at = Some(at);
        match self.level {
            1 => {
                pending.full = true;
                pending.debounce(config);
            }
            2 => {
                tracing::info!(
                    minutes = self.backoff.as_secs() / 60,
                    "events lost again during a rescan; rescanning later"
                );
                self.retry.get_or_insert(Instant::now() + self.backoff);
            }
            _ if self.edited => {
                // Real changes may be among the lost events.
                self.retry.get_or_insert(Instant::now() + self.backoff);
            }
            _ => tracing::warn!(
                "this library's own scans overflow the watcher; \
                 not rescanning it for that again"
            ),
        }
    }

    /// The postponed rescan is due: it becomes the pending one.
    fn retry_now(&mut self, pending: &mut Pending) {
        if self.retry.take().is_some() {
            pending.retry = true;
            pending.now_full();
        }
    }

    /// A full rescan finished: `ok`, or it failed and a postponed rescan
    /// it stood for is put back.
    fn full_done(&mut self, ok: bool, pending: &Pending) {
        if ok {
            self.retry = None;
            self.edited = false;
        } else if pending.retry {
            self.retry.get_or_insert(Instant::now() + self.backoff);
        }
    }

    fn retry_due(&self) -> Option<Instant> {
        self.retry
    }
}

/// Drops paths inside another pending path (`a/b` when `a` is pending).
fn outermost(paths: &BTreeSet<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in paths {
        // BTreeSet order puts `a` before `a/b`; `a b` sorts between them,
        // so compare against every kept path, not just the last.
        if !out
            .iter()
            .any(|o| p.starts_with(o.as_str()) && p[o.len()..].starts_with('/'))
        {
            out.push(p.clone());
        }
    }
    out
}

/// Changes waiting for the next rescan.
#[derive(Default)]
struct Pending {
    paths: BTreeSet<String>,
    full: bool,
    first: Option<Instant>,
    due: Option<Instant>,
    /// It stands for a postponed rescan (see [`Chain`]).
    retry: bool,
}

impl Pending {
    fn add(&mut self, paths: impl IntoIterator<Item = String>, config: &MonitorConfig) {
        for p in paths {
            if p.is_empty() {
                self.full = true;
            } else {
                self.paths.insert(p);
            }
        }
        if self.paths.len() > config.max_paths {
            self.full = true;
        }
        self.debounce(config);
    }

    fn debounce(&mut self, config: &MonitorConfig) {
        let now = Instant::now();
        let first = *self.first.get_or_insert(now);
        self.due = Some((now + config.debounce).min(first + config.debounce_cap));
    }

    fn now_full(&mut self) {
        self.full = true;
        self.due = Some(Instant::now());
        self.first.get_or_insert(Instant::now());
    }

    fn clear(&mut self) {
        *self = Pending::default();
    }
}

async fn sleep_until(due: Option<Instant>) {
    match due {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

async fn tick(timer: &mut Option<tokio::time::Interval>) {
    match timer {
        Some(t) => {
            t.tick().await;
        }
        None => std::future::pending().await,
    }
}

async fn run_library(
    engine: Engine,
    lib: Library,
    watch: WatchMode,
    config: MonitorConfig,
    cancel: CancellationToken,
) {
    let id = lib.id;
    let mut mode = lib.change_mode.resolve(lib.kind);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut _watcher = None;
    let mut pending = Pending::default();
    if mode == ChangeMode::Watch
        && let reason @ WatchMode::TooManyFolders { .. } = watch
    {
        tracing::info!(library = %lib.display_name, %reason,
            "not watching library; checking it every {} minutes instead", ChangeMode::SHARE_MINUTES);
        mode = ChangeMode::Every(ChangeMode::SHARE_MINUTES);
    }
    if mode == ChangeMode::Watch {
        let root = lib.path.clone();
        let watch_config = config.clone();
        let fake_scans = config
            .fake_overflow_on_scan
            .then(|| (id, engine.events.subscribe()));
        let started = tokio::task::spawn_blocking(move || {
            if watch_config.fail_watch {
                return Err(notify::Error::generic("watching disabled (test)"));
            }
            start_watcher(&root, tx, &watch_config, fake_scans)
        })
        .await;
        match started {
            Ok(Ok(w)) => _watcher = Some(w),
            Ok(Err(e)) => {
                tracing::warn!(library = %lib.display_name, error = %e,
                    "cannot watch library; checking it every {} minutes instead", ChangeMode::SHARE_MINUTES);
                mode = ChangeMode::Every(ChangeMode::SHARE_MINUTES);
            }
            Err(e) => {
                tracing::warn!(library = %lib.display_name, error = %e, "watcher setup failed");
                mode = ChangeMode::Every(ChangeMode::SHARE_MINUTES);
            }
        }
    }
    if mode != ChangeMode::Manual {
        // Watching (armed) or on a timer: one full rescan catches up with
        // what changed while nothing looked. Debounced, so lost events the
        // watcher reads just after arming merge into it.
        pending.full = true;
        pending.debounce(&config);
    }
    let mut chain = Chain::new(
        config.debounce,
        config.minute * u32::from(ChangeMode::SHARE_MINUTES),
    );
    let mut timer = match mode {
        ChangeMode::Every(m) => {
            let period = config.minute * u32::from(m.max(1));
            let mut t = tokio::time::interval_at(Instant::now() + period, period);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            Some(t)
        }
        _ => None,
    };
    let mut probe = tokio::time::interval(config.probe_every);
    probe.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut online: Option<bool> = None;

    loop {
        crate::fsx::faults::checkpoint_at(TaskName::Monitor, "library");
        tokio::select! {
            () = cancel.cancelled() => break,
            _ = probe.tick() => {
                let now_online =
                    folder_status(engine.fs.clone(), lib.path.clone()).await == LibraryStatus::Online;
                if online != Some(now_online) {
                    let event = if now_online {
                        EngineEvent::LibraryOnline(id)
                    } else {
                        EngineEvent::LibraryOffline(id)
                    };
                    let _ = engine.events.send(event);
                    if online == Some(false) && now_online {
                        tracing::info!(library = %lib.display_name, "library is back online; rescanning");
                        // A file action the drop interrupted is settled
                        // first (a sidecar joins its model).
                        if let Err(e) = engine.reconcile_ops().await {
                            tracing::warn!(error = %e, "could not settle interrupted file actions");
                        }
                        pending.now_full();
                    }
                    online = Some(now_online);
                }
            }
            () = sleep_until(chain.retry_due()) => {
                if online != Some(false) {
                    chain.retry_now(&mut pending);
                } else {
                    chain.retry = None;
                }
            }
            () = tick(&mut timer) => {
                if online != Some(false) {
                    pending.now_full();
                }
            }
            msg = rx.recv(), if _watcher.is_some() => match msg {
                Some(WatchMsg::Paths(paths, kind)) => {
                    let rels: Vec<String> =
                        paths.iter().filter_map(|p| relevant(&lib.path, p)).collect();
                    tracing::debug!(library = %id, ?kind, ?paths, ?rels, "watcher event");
                    if !rels.is_empty() {
                        chain.edited = true;
                        pending.add(rels, &config);
                    }
                }
                Some(WatchMsg::Lost(why, at)) => {
                    tracing::warn!(library = %lib.display_name, %why, "watcher lost events; rescanning the library");
                    chain.lost(at, &mut pending, &config);
                    let now = Instant::now();
                    tracing::debug!(
                        library = %id,
                        level = chain.level,
                        lost_ago = ?now.saturating_duration_since(at),
                        last_scan_ago = ?chain.last.map(|w| (
                            now.saturating_duration_since(w.start),
                            now.saturating_duration_since(w.end),
                        )),
                        retry_in = ?chain.retry.map(|t| t.saturating_duration_since(now)),
                        full = pending.full,
                        "lost events counted"
                    );
                }
                None => _watcher = None,
            },
            () = sleep_until(pending.due) => {
                if online == Some(false) {
                    // The online check rescans when it comes back.
                    pending.clear();
                    continue;
                }
                let started = Instant::now();
                tracing::debug!(library = %id, full = pending.full, paths = ?pending.paths,
                    retry = pending.retry, edited = chain.edited, "monitor rescan");
                let result = if pending.full {
                    engine.rescan(id, cancel.child_token()).await
                } else {
                    engine
                        .rescan_paths(id, outermost(&pending.paths), cancel.child_token())
                        .await
                };
                if !matches!(result, Err(CoreError::AlreadyScanning(_))) {
                    chain.scanned(started);
                    if pending.full {
                        // A successful full rescan covers a postponed one.
                        chain.full_done(result.is_ok(), &pending);
                    }
                }
                match result {
                    Err(CoreError::AlreadyScanning(_)) => {
                        pending.due = Some(Instant::now() + config.busy_retry);
                    }
                    Err(CoreError::LibraryOffline(_)) => {
                        pending.clear();
                        if online != Some(false) {
                            online = Some(false);
                            let _ = engine.events.send(EngineEvent::LibraryOffline(id));
                        }
                    }
                    Err(CoreError::Cancelled) => break,
                    Err(e) => {
                        tracing::warn!(library = %lib.display_name, error = %e, "monitor rescan failed");
                        pending.clear();
                    }
                    Ok(_) => pending.clear(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relevant_paths() {
        let root = Path::new("/lib");
        assert_eq!(
            relevant(root, Path::new("/lib/a/b.stl")).as_deref(),
            Some("a/b.stl")
        );
        assert_eq!(relevant(root, Path::new("/lib")).as_deref(), Some(""));
        assert_eq!(relevant(root, Path::new("/elsewhere/x")), None);
        assert_eq!(relevant(root, Path::new("/lib/a/.printdex.toml")), None);
        assert_eq!(relevant(root, Path::new("/lib/.b.stl.printdex.toml")), None);
        // The write probe a full scan makes, and its temporary file, and
        // the temporary file of a sidecar write: named the way fsx names them.
        let probe = root.join(format!("{}42", crate::fsx::PROBE_PREFIX));
        assert_eq!(relevant(root, &probe), None);
        for target in [
            probe,
            root.join("a/.printdex.toml"),
            root.join("a/.b.stl.printdex.toml"),
        ] {
            let tmp = crate::fsx::temp_path(&target).unwrap();
            assert_eq!(relevant(root, &tmp), None, "{tmp:?}");
        }
        assert_eq!(
            relevant(root, Path::new("/lib/.tmp-notatemp")).as_deref(),
            Some(".tmp-notatemp")
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_change_triggers_parent_rescan() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let root = Path::new("/lib");
        let bad = |rel: &[u8]| Path::new("/lib").join(OsStr::from_bytes(rel));
        assert_eq!(
            relevant(root, &bad(b"a/b/bad\xff/x.stl")).as_deref(),
            Some("a/b")
        );
        assert_eq!(relevant(root, &bad(b"a/bad\xff.stl")).as_deref(), Some("a"));
        assert_eq!(relevant(root, &bad(b"bad\xff.stl")).as_deref(), Some(""));
    }

    #[test]
    fn outermost_drops_nested_paths() {
        let set: BTreeSet<String> = ["a", "a b", "a/b", "a/b/c.stl", "ab", "c/d"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(outermost(&set), ["a", "a b", "ab", "c/d"]);
    }

    #[test]
    fn many_paths_make_a_full_rescan() {
        let config = MonitorConfig {
            max_paths: 2,
            ..MonitorConfig::default()
        };
        let mut p = Pending::default();
        p.add(["a".to_string(), "b".to_string()], &config);
        assert!(!p.full);
        p.add(["c".to_string()], &config);
        assert!(p.full);
        let mut p = Pending::default();
        p.add([String::new()], &config);
        assert!(p.full, "a change at the root rescans everything");
    }
}
