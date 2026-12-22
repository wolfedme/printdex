//! Timing harness: initial scan, unchanged rescan, subtree rescan, start
//! to usable, search latency, idle CPU and memory.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use printdex_core::events::EngineEvent;
use printdex_core::fs::{ChaosFs, Fs, RealFs};
use printdex_core::{
    ChangeMode, Engine, Grouping, Material, PrintableFormat, Scope, SearchFilter, SortOrder, Volume,
};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

use super::r#gen::{VOCABULARY, pick};

/// Benchmark results. Times in milliseconds, except search (microseconds).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BenchReport {
    pub models: u64,
    pub initial_scan_ms: u64,
    pub rescan_ms: u64,
    /// Files whose contents the unchanged rescan read (must be 0).
    pub rescan_fingerprinted: u64,
    /// Rescan of one model folder, as after a watcher event.
    pub subtree_rescan_ms: u64,
    /// Reopening the engine on the filled database plus the first page of
    /// results: what the app waits for before the grid shows.
    pub start_to_usable_ms: u64,
    pub search_p50_us: u64,
    pub search_p95_us: u64,
    pub search_max_us: u64,
    pub queries: u32,
    /// CPU used while idle with the monitor watching 3 libraries, in
    /// percent of one core (0 when the idle phase was skipped).
    pub idle_cpu_pct: f64,
    /// Resident memory of the bench process at the end, in MB.
    pub rss_mb: u64,
    /// Resident memory right after the initial scan, in MB.
    #[serde(default)]
    pub rss_scan_mb: u64,
    /// Peak resident memory during the initial scan, in MB (Linux; 0
    /// elsewhere).
    #[serde(default)]
    pub rss_scan_peak_mb: u64,
    /// Peak resident memory during the unchanged rescan, in MB (Linux; 0
    /// elsewhere).
    #[serde(default)]
    pub rss_rescan_peak_mb: u64,
    /// 95th percentile of one-letter searches (the broadest), in µs.
    #[serde(default)]
    pub search_broad_p95_us: u64,
    /// 95th percentile of a whole word plus the start of another, in µs.
    #[serde(default)]
    pub search_specific_p95_us: u64,
    /// Slowest filter chip on a blank search, as the app runs it: every
    /// match as ids plus the first [`CARD_PAGE`] cards, in ms.
    #[serde(default)]
    pub chip_ms: u64,
    /// A blank search in folder sections, as the overview runs it at All:
    /// every match as ids with sections plus the first [`CARD_PAGE`]
    /// cards, in ms.
    #[serde(default)]
    pub grouped_ms: u64,
    /// From starting the monitor to the end of its start-up scans, in ms
    /// (0 when the idle phase was skipped).
    #[serde(default)]
    pub settle_ms: u64,
    /// With `--fits`: the same blank search timed with and without a
    /// "Fits on" filter (see [`FitsTimes`]).
    #[serde(default)]
    pub fits: Option<FitsTimes>,
}

/// Blank search times in ms, as the app runs it (ids plus the first page
/// of cards), with and without a fits filter, flat and in folder sections:
/// medians of interleaved repeats.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FitsTimes {
    pub flat_ms: u64,
    pub flat_fits_ms: u64,
    pub grouped_ms: u64,
    pub grouped_fits_ms: u64,
    /// Models the fits filter keeps.
    pub kept: u64,
}

/// How to run the bench.
#[derive(Clone, Debug)]
pub struct BenchOptions {
    pub queries: u32,
    pub seed: u64,
    /// Delay added to every filesystem call, like a slow network share.
    pub chaos_latency: Duration,
    /// How long to measure idle CPU (0 skips it).
    pub idle: Duration,
    /// Also time searches with a "Fits on" filter for this build volume,
    /// after giving every part a synthetic fit size.
    pub fits: Option<Volume>,
}

/// Results per search, like a UI result page.
const SEARCH_LIMIT: u32 = 100;

/// Cards the app reads with a result: one page (`search::PAGE` there).
const CARD_PAGE: usize = 100;

/// A search as the app runs it: every match as ids, then the first page
/// of cards.
async fn app_search(
    engine: &Engine,
    filter: &SearchFilter,
    grouping: Grouping,
) -> anyhow::Result<()> {
    let refs = engine
        .search_refs(&Scope::All, "", filter, SortOrder::Name, grouping)
        .await?;
    let ids: Vec<_> = refs.refs.iter().take(CARD_PAGE).map(|r| r.id).collect();
    engine.hits(&ids).await?;
    Ok(())
}

/// Scans `library` twice into a fresh temporary database, rescans one
/// model folder, reopens the engine, runs `queries` prefix searches (2–5
/// characters of vocabulary words), then idles with the monitor running.
pub async fn run(library: &Path, opts: &BenchOptions) -> anyhow::Result<BenchReport> {
    let data = tempfile::tempdir()?;
    let fs: Arc<dyn Fs> = if opts.chaos_latency.is_zero() {
        Arc::new(RealFs)
    } else {
        Arc::new(ChaosFs::new().with_latency(opts.chaos_latency))
    };
    let cache = data.path().join("cache");
    let engine = Engine::open_with_fs(data.path(), &cache, fs.clone()).await?;
    // As the app runs by default: measuring in the background.
    engine.set_background_measuring(true);
    let lib = engine.add_library(library, None).await?;
    if !opts.chaos_latency.is_zero() {
        // A slow share: walked like one (the monitor is not running yet
        // to detect the kind again).
        printdex_core::db::Db::open(&data.path().join("printdex.db"))
            .await?
            .set_library_kind(lib.id, printdex_core::LibraryKind::Network)
            .await?;
    }

    reset_peak_rss();
    let t = Instant::now();
    engine.rescan(lib.id, CancellationToken::new()).await?;
    let initial_scan_ms = ms(t);
    let rss_scan_mb = rss_mb();
    let rss_scan_peak_mb = peak_rss_mb();

    reset_peak_rss();
    let t = Instant::now();
    let rescan = engine.rescan(lib.id, CancellationToken::new()).await?;
    let rescan_ms = ms(t);
    let rss_rescan_peak_mb = peak_rss_mb();

    let models = engine.stats().await?.models;
    let folder = engine
        .search("", 1)
        .await?
        .into_iter()
        .next()
        .map(|h| h.rel_path);
    let subtree_rescan_ms = match folder {
        Some(rel) => {
            let t = Instant::now();
            engine
                .rescan_paths(lib.id, vec![rel], CancellationToken::new())
                .await?;
            ms(t)
        }
        None => 0,
    };
    // As closing does: a dropped engine's workers live on, and would
    // measure next to the reopened one's.
    engine.set_background_measuring(false);
    drop(engine);

    let t = Instant::now();
    let engine = Engine::open_with_fs(data.path(), &cache, fs).await?;
    engine.set_background_measuring(true);
    engine.search("", SEARCH_LIMIT).await?;
    let start_to_usable_ms = ms(t);

    let vocab: Vec<&str> = VOCABULARY.split_whitespace().collect();
    let mut rng = fastrand::Rng::with_seed(opts.seed);
    let mut times = Vec::with_capacity(opts.queries as usize);
    for _ in 0..opts.queries {
        let word = pick(&mut rng, &vocab);
        let len = rng.usize(2..=5);
        let prefix: String = word.chars().take(len).collect();
        let t = Instant::now();
        engine.search(&prefix, SEARCH_LIMIT).await?;
        times.push(u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX));
    }
    times.sort_unstable();
    let pct = |p: f64| percentile(&times, p);

    // A quarter as many broad and specific searches as prefix ones.
    let mut broad = Vec::new();
    let mut specific = Vec::new();
    for _ in 0..opts.queries.div_ceil(4) {
        let first: String = pick(&mut rng, &vocab).chars().take(1).collect();
        broad.push(timed_search(&engine, &first).await?);
        let word = pick(&mut rng, &vocab);
        let next: String = pick(&mut rng, &vocab).chars().take(2).collect();
        specific.push(timed_search(&engine, &format!("{word} {next}")).await?);
    }
    broad.sort_unstable();
    specific.sort_unstable();

    let chips = [
        SearchFilter {
            formats: vec![PrintableFormat::ThreeMf],
            ..SearchFilter::default()
        },
        SearchFilter {
            multi_part: Some(true),
            ..SearchFilter::default()
        },
        SearchFilter {
            materials: vec![Material::Petg],
            ..SearchFilter::default()
        },
    ];
    let mut chip_ms = 0;
    for filter in &chips {
        let t = Instant::now();
        app_search(&engine, filter, Grouping::Flat).await?;
        chip_ms = chip_ms.max(ms(t));
    }
    let t = Instant::now();
    app_search(&engine, &SearchFilter::default(), Grouping::Folder).await?;
    let grouped_ms = ms(t);

    let (idle_cpu_pct, settle_ms) = if opts.idle.is_zero() {
        (0.0, 0)
    } else {
        idle_cpu(&engine, opts.idle).await?
    };

    // After the idle phase: the synthetic fit sizes alter the data.
    let fits = match opts.fits {
        Some(vol) => Some(fits_times(&engine, data.path(), vol).await?),
        None => None,
    };

    Ok(BenchReport {
        models,
        initial_scan_ms,
        rescan_ms,
        rescan_fingerprinted: rescan.fingerprinted,
        subtree_rescan_ms,
        start_to_usable_ms,
        search_p50_us: pct(0.50),
        search_p95_us: pct(0.95),
        search_max_us: times.last().copied().unwrap_or(0),
        queries: opts.queries,
        idle_cpu_pct,
        rss_mb: rss_mb(),
        rss_scan_mb,
        rss_scan_peak_mb,
        rss_rescan_peak_mb,
        search_broad_p95_us: percentile(&broad, 0.95),
        search_specific_p95_us: percentile(&specific, 0.95),
        chip_ms,
        grouped_ms,
        settle_ms,
        fits,
    })
}

/// Gives every part a synthetic fit size (about half fit a 256 mm bed),
/// then times blank searches with and without a fits filter for `vol`.
async fn fits_times(engine: &Engine, data: &Path, vol: Volume) -> anyhow::Result<FitsTimes> {
    let opts = sqlx::sqlite::SqliteConnectOptions::new().filename(data.join("printdex.db"));
    let pool = sqlx::SqlitePool::connect_with(opts).await?;
    sqlx::query(
        "UPDATE parts SET fit_a = 20 + abs(random()) % 500,
                fit_b = 10 + abs(random()) % 8 * 20, fit_c = 5 + abs(random()) % 8 * 10,
                measured_fp = fp_hash",
    )
    .execute(&pool)
    .await?;
    pool.close().await;
    let on = SearchFilter {
        fits_on: vec![(printdex_core::PrinterId::new(), vol)],
        ..SearchFilter::default()
    };
    let none = SearchFilter::default();
    let search = |filter: &SearchFilter, grouping| {
        let filter = filter.clone();
        async move {
            let t = Instant::now();
            app_search(engine, &filter, grouping).await?;
            anyhow::Ok(ms(t))
        }
    };
    // Interleaved, so drift in the machine's speed hits all four alike.
    let (mut flat, mut flat_fits, mut grouped, mut grouped_fits) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for _ in 0..FITS_REPEATS {
        flat.push(search(&none, Grouping::Flat).await?);
        flat_fits.push(search(&on, Grouping::Flat).await?);
        grouped.push(search(&none, Grouping::Folder).await?);
        grouped_fits.push(search(&on, Grouping::Folder).await?);
    }
    let median = |mut v: Vec<u64>| {
        v.sort_unstable();
        percentile(&v, 0.5)
    };
    Ok(FitsTimes {
        flat_ms: median(flat),
        flat_fits_ms: median(flat_fits),
        grouped_ms: median(grouped),
        grouped_fits_ms: median(grouped_fits),
        kept: engine.count(&Scope::All, "", &on).await?,
    })
}

/// Rounds of the interleaved fits timing (medians are reported).
const FITS_REPEATS: usize = 7;

/// One search of a result page, in µs.
async fn timed_search(engine: &Engine, query: &str) -> anyhow::Result<u64> {
    let t = Instant::now();
    engine.search(query, SEARCH_LIMIT).await?;
    Ok(u64::try_from(t.elapsed().as_micros()).unwrap_or(u64::MAX))
}

/// Starts a new peak for [`peak_rss_mb`] (Linux; does nothing elsewhere).
fn reset_peak_rss() {
    // "5" resets the process's peak resident set size (VmHWM).
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

/// Peak resident memory of this process since the last
/// [`reset_peak_rss`], in MB (Linux; 0 elsewhere).
fn peak_rss_mb() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find_map(|l| l.strip_prefix("VmHWM:"))
                .and_then(|v| v.trim().trim_end_matches("kB").trim().parse::<u64>().ok())
        })
        .map_or(0, |kb| kb / 1024)
}

/// Longest wait for the monitor's start-up work before measuring idle CPU.
const SETTLE_LIMIT: Duration = Duration::from_secs(60);

/// Resident memory of this process in MB (0 when unknown).
fn rss_mb() -> u64 {
    process_stats().map(|(_, rss)| rss / 1_048_576).unwrap_or(0)
}

/// Adds two small extra libraries, starts the monitor and measures the
/// CPU the process uses over `idle`, once the monitor's start-up work is
/// done (plus a settling second). Also returns how long that start-up
/// work took, in ms.
async fn idle_cpu(engine: &Engine, idle: Duration) -> anyhow::Result<(f64, u64)> {
    let extra = tempfile::tempdir()?;
    for name in ["a", "b"] {
        let dir = extra.path().join(name);
        std::fs::create_dir_all(dir.join("Hook"))?;
        std::fs::write(dir.join("Hook/hook.stl"), b"solid hook\nendsolid hook\n")?;
        let lib = engine.add_library(&dir, None).await?;
        engine.rescan(lib.id, CancellationToken::new()).await?;
    }
    // The monitor runs one catch-up rescan per library at start (once its
    // watcher is armed, or right away on a timer). Measure only after that
    // work: every library not in manual mode has finished one scan, or
    // `SETTLE_LIMIT` (a safety cap), whichever comes first.
    let mut pending: HashSet<_> = engine
        .libraries()
        .await?
        .into_iter()
        .filter(|l| l.change_mode.resolve(l.kind) != ChangeMode::Manual)
        .map(|l| l.id)
        .collect();
    let mut events = engine.subscribe();
    let started = Instant::now();
    let monitor = engine.start_monitor();
    let settle = async {
        while !pending.is_empty() {
            match events.recv().await {
                Ok(EngineEvent::ScanFinished { library, .. }) => {
                    pending.remove(&library);
                }
                Err(RecvError::Closed) => break,
                Ok(_) | Err(RecvError::Lagged(_)) => {}
            }
        }
    };
    let _ = tokio::time::timeout(SETTLE_LIMIT, settle).await;
    let settle_ms = ms(started);
    tokio::time::sleep(Duration::from_secs(1)).await;
    let before = process_stats().map(|(cpu, _)| cpu);
    let t = Instant::now();
    tokio::time::sleep(idle).await;
    let after = process_stats().map(|(cpu, _)| cpu);
    let wall = t.elapsed().as_secs_f64() * 1000.0;
    drop(monitor);
    let cpu = match (before, after) {
        (Some(b), Some(a)) if wall > 0.0 => (a.saturating_sub(b) as f64 / wall) * 100.0,
        _ => 0.0,
    };
    Ok((cpu, settle_ms))
}

/// This process's accumulated CPU time (ms) and resident memory (bytes).
fn process_stats() -> Option<(u64, u64)> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = sysinfo::get_current_pid().ok()?;
    let mut sys = System::new().ok()?;
    sys.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_cpu().with_memory(),
    );
    let p = sys.process(pid)?;
    Some((p.accumulated_cpu_time(), p.memory()))
}

fn ms(t: Instant) -> u64 {
    u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The `p` (0 to 1) percentile of `sorted` by the nearest-rank method, or 0
/// for no samples.
fn percentile(sorted: &[u64], p: f64) -> u64 {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "`as` saturates: an out-of-range or NaN `p` gives 0 or usize::MAX, and the clamp below keeps the rank in 1..=len"
    )]
    let rank = (sorted.len() as f64 * p).ceil() as usize;
    sorted
        .get(rank.clamp(1, sorted.len().max(1)) - 1)
        .copied()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::percentile;

    #[test]
    fn percentile_of_no_samples_is_zero() {
        assert_eq!(percentile(&[], 0.5), 0);
        assert_eq!(percentile(&[], 0.0), 0);
    }

    #[test]
    fn percentile_ranks_stay_in_range() {
        let v = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10];
        assert_eq!(percentile(&v, 0.0), 1);
        assert_eq!(percentile(&v, 0.5), 5);
        assert_eq!(percentile(&v, 0.99), 10);
        assert_eq!(percentile(&v, 1.0), 10);
        // Out-of-range and non-finite fractions saturate rather than panic.
        assert_eq!(percentile(&v, 7.0), 10);
        assert_eq!(percentile(&v, -1.0), 1);
        assert_eq!(percentile(&v, f64::NAN), 1);
    }
}
