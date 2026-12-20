//! `printdex`: command line front end for the Printdex engine.
#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

mod bench;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use printdex_core::{CoreError, Engine, EngineEvent, ModelId, Place, QueueOptions, ScanPhase};
use tokio_util::sync::CancellationToken;

/// Printdex: organize your 3D-print model library.
#[derive(Debug, Parser)]
#[command(name = "printdex", version = printdex_core::VERSION, about)]
struct Cli {
    /// Folder holding the Printdex database (default: the per-user data folder).
    #[arg(long, global = true, value_name = "PATH")]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Add a library folder if needed, then scan it.
    Scan {
        path: PathBuf,
        /// Display name when the library is added.
        #[arg(long)]
        name: Option<String>,
    },
    /// Search models by name and path.
    Search {
        #[arg(required = true)]
        query: Vec<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Print row counts.
    Stats,
    /// Spools in the filament drawer and grams left.
    #[command(subcommand)]
    Filament(FilamentCommand),
    /// The print queue: what to print next.
    #[command(subcommand)]
    Queue(QueueCommand),
    /// Slicer preset history (Bambu Studio, OrcaSlicer).
    #[command(subcommand)]
    Presets(PresetsCommand),
    /// Synthetic libraries and benchmarks.
    #[command(subcommand)]
    Bench(BenchCommand),
}

#[derive(Debug, Subcommand)]
enum PresetsCommand {
    /// List config folders and presets: id, slicer, account, kind, name,
    /// versions, deleted.
    List,
    /// Capture every preset now (one pass).
    Capture,
    /// Put a preset back into its slicer: its newest version, or --version.
    Restore {
        /// The preset's id.
        preset: String,
        /// A version id from `printdex presets versions`.
        #[arg(long)]
        version: Option<String>,
    },
    /// List a preset's versions, oldest first, with what changed.
    Versions {
        /// The preset's id.
        preset: String,
    },
}

#[derive(Debug, Subcommand)]
enum FilamentCommand {
    /// List spools on hand: number, material, filament, grams left.
    List {
        /// Only filaments their stock rule says to reorder.
        #[arg(long)]
        low: bool,
    },
}

#[derive(Debug, Subcommand)]
enum QueueCommand {
    /// List the queue, next up first: place, model, prints left.
    List,
    /// Queue a model (or update its entry when it is queued).
    Add {
        /// The model's id.
        model: String,
        /// How many to print (1 to 99).
        #[arg(long, default_value_t = 1)]
        amount: u32,
        /// Put it first instead of at the end.
        #[arg(long)]
        next: bool,
    },
}

/// Parses a build volume like `256x256x256` (mm).
fn parse_volume(s: &str) -> Result<printdex_core::Volume, String> {
    let sides: Vec<u16> = s
        .split('x')
        .map(|p| p.trim().parse().map_err(|_| format!("not a size: {p}")))
        .collect::<Result<_, _>>()?;
    match sides[..] {
        [x, y, z] => Ok(printdex_core::Volume([x, y, z])),
        _ => Err("expected XxYxZ".to_owned()),
    }
}

#[derive(Debug, Subcommand)]
enum BenchCommand {
    /// Generate a synthetic model library.
    Gen {
        dir: PathBuf,
        #[arg(long)]
        parts: u64,
        #[arg(long, default_value_t = 1)]
        seed: u64,
    },
    /// Time a scan, an unchanged rescan and searches on a library
    /// (uses a fresh temporary database).
    Run {
        dir: PathBuf,
        #[arg(long, default_value_t = 200)]
        queries: u32,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// Milliseconds added to every filesystem call (a slow share).
        #[arg(long, default_value_t = 0)]
        chaos_latency_ms: u64,
        /// Seconds to measure idle CPU with the monitor running (0 skips).
        #[arg(long, default_value_t = 0)]
        idle_secs: u64,
        /// Also time searches with a "Fits on" filter for this build volume
        /// (mm, like 256x256x256), after giving every part a synthetic fit
        /// size.
        #[arg(long, value_name = "XxYxZ", value_parser = parse_volume)]
        fits: Option<printdex_core::Volume>,
        /// Also write the report as JSON to this file.
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
    },
    /// Compare a JSON report with budgets and the recorded baseline.
    Check {
        report: PathBuf,
        #[arg(long, default_value = "bench/baseline.json")]
        baseline: PathBuf,
    },
}

/// Exit code when a bench check fails.
const EXIT_BENCH_CHECK: u8 = 3;

/// Exit code when an unchanged rescan read file contents.
const EXIT_BENCH_REFINGERPRINTED: u8 = 2;

/// Exit code for a scan stopped with Ctrl-C (128 + SIGINT).
const EXIT_CANCELLED: u8 = 130;

/// mimalloc returns memory freed after a scan to the OS; glibc kept it in
/// per-thread arenas (#222). Safe: the crate implements `GlobalAlloc`.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let _log_guard = init_diagnostics(cli.data_dir.as_deref());
    match run(cli).await {
        Ok(code) => code,
        Err(e) => {
            if matches!(e.downcast_ref::<CoreError>(), Some(CoreError::Cancelled)) {
                eprintln!("cancelled");
                return ExitCode::from(EXIT_CANCELLED);
            }
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Logs to stderr and the data folder's log file, and records panics.
fn init_diagnostics(
    data_dir: Option<&std::path::Path>,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    let data_dir = data_dir
        .map(std::path::Path::to_path_buf)
        .or_else(Engine::default_data_dir)?;
    let log_dir = printdex_core::diagnostics::log_dir(&data_dir);
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "warn,sqlx=error".to_string());
    let guard = printdex_core::diagnostics::init(&log_dir, &filter);
    printdex_core::diagnostics::install_panic_hook(
        log_dir,
        env!("CARGO_PKG_VERSION"),
        printdex_core::diagnostics::CrashSource::Cli,
    );
    guard
}

fn parse_id(s: &str) -> anyhow::Result<printdex_core::ids::Uuid> {
    printdex_core::ids::Uuid::parse_str(s.trim()).map_err(|_| anyhow::anyhow!("not an id: {s}"))
}

async fn presets(engine: &Engine, cmd: PresetsCommand) -> anyhow::Result<()> {
    use printdex_core::ids::{PresetId, PresetVersionId};
    use printdex_core::presets_api::RestoreTarget;
    match cmd {
        PresetsCommand::List => {
            for r in engine.preset_roots().await? {
                let state = if r.gone { "  (gone)" } else { "" };
                println!(
                    "# {}  {}  {} presets{state}",
                    r.slicer.display(),
                    r.path.display(),
                    r.presets
                );
            }
            let filter = printdex_core::db::presets::PresetFilter::default();
            for p in engine.presets(&filter).await? {
                let deleted = if p.deleted_at.is_some() {
                    "\tdeleted"
                } else {
                    ""
                };
                println!(
                    "{}\t{}\t{}\t{}\t{}\t{} versions{deleted}",
                    p.id,
                    p.slicer.display(),
                    p.account,
                    p.kind.dir(),
                    p.name,
                    p.versions
                );
            }
        }
        PresetsCommand::Capture => {
            let s = engine.capture_presets().await?;
            println!(
                "new versions: {}, deleted: {}, folders gone: {}",
                s.new_versions, s.deleted, s.roots_gone
            );
        }
        PresetsCommand::Restore { preset, version } => {
            let out = match version {
                Some(v) => {
                    engine
                        .restore_preset_version(
                            PresetVersionId(parse_id(&v)?),
                            RestoreTarget::Original,
                        )
                        .await?
                }
                None => {
                    engine
                        .restore_deleted(
                            vec![PresetId(parse_id(&preset)?)],
                            RestoreTarget::Original,
                        )
                        .await?
                }
            };
            for path in out.written {
                println!("restored {}", path.display());
            }
        }
        PresetsCommand::Versions { preset } => {
            for v in engine.preset_history(PresetId(parse_id(&preset)?)).await? {
                println!(
                    "{}\t{}\t{:?}\t{} changes",
                    v.id, v.seen_at, v.source, v.total_changes
                );
                for c in v.changes {
                    println!(
                        "\t{}: {} -> {}",
                        c.key,
                        c.old.as_deref().unwrap_or("(none)"),
                        c.new.as_deref().unwrap_or("(none)")
                    );
                }
            }
        }
    }
    Ok(())
}

async fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    if let Command::Bench(cmd) = cli.command {
        return run_bench(cmd).await;
    }
    let data_dir = match cli.data_dir {
        Some(d) => d,
        None => Engine::default_data_dir()
            .ok_or_else(|| anyhow::anyhow!("no data folder found; pass --data-dir"))?,
    };
    let engine = Engine::open(&data_dir).await?;
    match cli.command {
        Command::Scan { path, name } => scan(&engine, &path, name).await?,
        Command::Search { query, limit } => {
            for hit in engine.search(&query.join(" "), limit).await? {
                let missing = if hit.missing { "\t(missing)" } else { "" };
                println!(
                    "{}\t{}\t{} parts{missing}",
                    hit.name, hit.rel_path, hit.part_count
                );
            }
        }
        Command::Stats => {
            let s = engine.stats().await?;
            println!("libraries: {}", s.libraries);
            println!("models: {}", s.models);
            println!("parts: {}", s.parts);
            println!("assets: {}", s.assets);
            println!("missing_models: {}", s.missing_models);
        }
        Command::Filament(FilamentCommand::List { low }) => {
            for f in engine.filaments().await? {
                if low && !f.low {
                    continue;
                }
                for s in f.on_hand() {
                    println!(
                        "#{:<4} {:<5} {:<40} {:>6} g{}",
                        s.spool.number,
                        f.filament.material.label(),
                        f.filament.display_name(),
                        s.remaining_g,
                        if f.low { "  reorder" } else { "" }
                    );
                }
            }
        }
        Command::Queue(QueueCommand::List) => {
            // No grams or time printed: the cheap read, no 3MF opened.
            for q in engine.queue_order().await? {
                println!(
                    "{}  {}  {} of {} left",
                    q.place, q.hit.name, q.left, q.entry.wanted
                );
            }
        }
        Command::Queue(QueueCommand::Add {
            model,
            amount,
            next,
        }) => {
            let id = printdex_core::ids::Uuid::parse_str(model.trim())
                .map(ModelId)
                .map_err(|_| anyhow::anyhow!("not a model id: {model}"))?;
            let opts = QueueOptions {
                wanted: amount,
                place: if next { Place::Next } else { Place::End },
                ..QueueOptions::default()
            };
            engine.queue_add(id, &opts).await?;
        }
        Command::Presets(cmd) => presets(&engine, cmd).await?,
        Command::Bench(_) => unreachable!("handled above"),
    }
    Ok(ExitCode::SUCCESS)
}

async fn run_bench(cmd: BenchCommand) -> anyhow::Result<ExitCode> {
    match cmd {
        BenchCommand::Gen { dir, parts, seed } => {
            let r = bench::r#gen::generate(&dir, &bench::r#gen::GenSpec { parts, seed })?;
            println!("models: {}", r.models);
            println!("model_folders: {}", r.model_dirs);
            println!("parts: {}", r.parts);
            println!("assets: {}", r.assets);
            println!("sliced: {}", r.sliced);
            println!("bytes: {}", r.bytes);
            println!("words: {}", r.words.len());
            Ok(ExitCode::SUCCESS)
        }
        BenchCommand::Run {
            dir,
            queries,
            seed,
            chaos_latency_ms,
            idle_secs,
            fits,
            report,
        } => {
            let opts = bench::run::BenchOptions {
                queries,
                seed,
                chaos_latency: std::time::Duration::from_millis(chaos_latency_ms),
                idle: std::time::Duration::from_secs(idle_secs),
                fits,
            };
            let r = bench::run::run(&dir, &opts).await?;
            println!("models: {}", r.models);
            println!("initial_scan_ms: {}", r.initial_scan_ms);
            println!("rescan_ms: {}", r.rescan_ms);
            println!("rescan_fingerprinted: {}", r.rescan_fingerprinted);
            println!("subtree_rescan_ms: {}", r.subtree_rescan_ms);
            println!("start_to_usable_ms: {}", r.start_to_usable_ms);
            println!("search_p50_us: {}", r.search_p50_us);
            println!("search_p95_us: {}", r.search_p95_us);
            println!("search_max_us: {}", r.search_max_us);
            println!("queries: {}", r.queries);
            println!("search_broad_p95_us: {}", r.search_broad_p95_us);
            println!("search_specific_p95_us: {}", r.search_specific_p95_us);
            println!("chip_ms: {}", r.chip_ms);
            println!("grouped_ms: {}", r.grouped_ms);
            if let Some(f) = &r.fits {
                println!("fits_kept: {}", f.kept);
                println!(
                    "fits_flat_ms: {} (without filter {})",
                    f.flat_fits_ms, f.flat_ms
                );
                println!(
                    "fits_grouped_ms: {} (without filter {})",
                    f.grouped_fits_ms, f.grouped_ms
                );
            }
            if idle_secs > 0 {
                println!("settle_ms: {}", r.settle_ms);
                println!("idle_cpu_pct: {:.2}", r.idle_cpu_pct);
            }
            println!("rss_scan_mb: {}", r.rss_scan_mb);
            println!("rss_scan_peak_mb: {}", r.rss_scan_peak_mb);
            println!("rss_rescan_peak_mb: {}", r.rss_rescan_peak_mb);
            println!("rss_mb: {}", r.rss_mb);
            if let Some(path) = report {
                std::fs::write(&path, serde_json::to_string_pretty(&r)?)?;
            }
            if r.rescan_fingerprinted != 0 {
                eprintln!(
                    "error: unchanged rescan read {} files",
                    r.rescan_fingerprinted
                );
                return Ok(ExitCode::from(EXIT_BENCH_REFINGERPRINTED));
            }
            Ok(ExitCode::SUCCESS)
        }
        BenchCommand::Check { report, baseline } => {
            let r: bench::run::BenchReport =
                serde_json::from_str(&std::fs::read_to_string(&report)?)?;
            let b: bench::check::Baseline =
                serde_json::from_str(&std::fs::read_to_string(&baseline)?)?;
            let findings = bench::check::compare(&r, &b);
            if b.baseline.is_none() {
                println!("no recorded baseline yet: checking budgets only");
            }
            for f in &findings {
                let tag = if f.fails { "FAIL" } else { "warn" };
                println!("{tag} {}: {}", f.metric, f.message);
            }
            if findings.iter().any(|f| f.fails) {
                return Ok(ExitCode::from(EXIT_BENCH_CHECK));
            }
            println!("ok");
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn scan(engine: &Engine, path: &Path, name: Option<String>) -> anyhow::Result<()> {
    let lib = match engine.library_by_path(path).await? {
        Some(lib) => lib,
        None => engine.add_library(path, name).await?,
    };

    let cancel = CancellationToken::new();
    let ctrl_c = tokio::spawn({
        let cancel = cancel.clone();
        async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
            }
        }
    });
    let progress = tokio::spawn(print_phases(engine.subscribe(), lib.id));

    let result = engine.rescan(lib.id, cancel).await;
    ctrl_c.abort();
    progress.abort();
    let s = result?;
    println!(
        "models: +{} missing {} returned {} moved {} · files {} · fingerprinted {} · skipped {} · {} ms",
        s.models_added,
        s.models_missing,
        s.models_returned,
        s.models_moved,
        s.files_seen,
        s.fingerprinted,
        s.skipped,
        s.duration_ms
    );
    Ok(())
}

/// Prints one stderr line whenever the scan of `library` enters a new phase.
async fn print_phases(
    mut rx: tokio::sync::broadcast::Receiver<EngineEvent>,
    library: printdex_core::LibraryId,
) {
    let mut last: Option<ScanPhase> = None;
    loop {
        match rx.recv().await {
            Ok(EngineEvent::ScanProgress {
                library: id,
                phase,
                total,
                ..
            }) if id == library && last.as_ref() != Some(&phase) => {
                let label = match phase {
                    ScanPhase::Walking => "walking library".to_string(),
                    ScanPhase::Fingerprinting => format!("fingerprinting {total} files"),
                    ScanPhase::Writing => format!("writing {total} models"),
                };
                eprintln!("{label}…");
                last = Some(phase);
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
        }
    }
}
