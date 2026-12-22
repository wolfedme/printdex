//! Thumbnails: a queue fed by what is on screen, a cache keyed by file
//! content, and `ThumbnailReady` events.
//!
//! The app calls [`ThumbnailService::request_visible`] with everything it
//! shows that has no thumbnail yet. That call never blocks: it replaces the
//! queue (items that left the screen are dropped, jobs already running
//! finish) and wakes the workers. Workers check the cache first, then parse
//! and render on the rayon pool, write the PNG atomically, and announce it.
//!
//! Sources, in order: (for a model's cover) an image in the model folder,
//! then a render of the part. Pictures embedded in 3MF files are not used:
//! they are slicer plate shots that don't match the rest of the shelf. Cache files are named after the source's identity (part
//! fingerprint, or image path, size and mtime), so a moved file reuses its
//! thumbnail and a changed file gets a new one. The cache folder is safe to
//! delete.
//!
//! When nothing visible is waiting, the same workers measure every other
//! part in the background, one at a time (see `Inner::feed`), so the
//! "Fits my printer" filter knows sizes of models never shown.
//!
//! A full disk pauses the cache: after a write fails with `StorageFull`, no
//! cache file is written for [`CACHE_PAUSE`], and the disk is reported once
//! ([`crate::disk_full`]). Thumbnails still render and are delivered in
//! memory ([`ThumbSource::Memory`]), so the app shows them and doesn't ask
//! again; nothing is retried per file.

use std::collections::{HashSet, VecDeque};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use tokio::sync::{Notify, Semaphore, broadcast};
use xxhash_rust::xxh3::xxh3_64;

use crate::cpu::run_cpu;
use crate::db::{Db, ImageSource, MeasureCursor, ModelSources, PartSource};
use crate::disk_full::DiskFullNotice;
use crate::events::{EngineEvent, ThumbSource};
use crate::fs::Fs;
use crate::ids::{LibraryId, ModelId, PartId};
use crate::supervise::{TaskName, spawn_supervised};
use crate::walk::PrintableFormat;

/// Thumbnail size in pixels. The grid shows them at up to about 1.3× this
/// size on a 2× display, the model view's tiles much smaller.
pub const THUMB_WIDTH: u32 = 384;
pub const THUMB_HEIGHT: u32 = 288;
/// Bumped when the look of rendered thumbnails changes; old files are then
/// simply ignored.
const CACHE_VERSION: &str = "v2";
/// Mesh memory allowed in flight across all jobs, in MiB.
pub const BUDGET_MIB: u32 = 768;
/// Most triangles the 3D viewer loads, whatever the budget allows.
pub const VIEWER_MAX_TRIANGLES: u64 = 20_000_000;
/// Largest folder image decoded for a cover.
const MAX_IMAGE_BYTES: u64 = 64 << 20;
/// Default size limit of the thumbnail cache.
pub const DEFAULT_CACHE_LIMIT: u64 = 1_000_000_000;
/// Eviction trims the cache to this share of the limit, so it does not
/// run again after every new thumbnail.
const EVICT_TO_PERCENT: u64 = 90;
/// A cache hit refreshes the file's time (for least-recently-used
/// eviction) at most this often.
const TOUCH_AFTER: Duration = Duration::from_secs(3600);
/// How long the cache writes nothing after a write found the disk full.
pub const CACHE_PAUSE: Duration = Duration::from_secs(5 * 60);
/// Triangle budget of the "full detail" 3D preview. Beyond this, even full
/// detail is decimated, so a 50M-triangle file can't exhaust GPU memory.
pub const FULL_DETAIL_TRIANGLES: usize = 8_000_000;

/// Largest 3D preview that gets smooth normals (about 0.2 s of welding on
/// top of the load); full-detail meshes beyond it are drawn faceted, which
/// at that density only shows when zoomed far in.
pub const SMOOTH_PREVIEW_TRIANGLES: usize = 1_000_000;

/// How much of a mesh the 3D preview loads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Detail {
    /// Decimated to [`printdex_mesh::PREVIEW_TRIANGLES`] for smooth orbiting.
    Preview,
    /// Every triangle, up to [`FULL_DETAIL_TRIANGLES`].
    Full,
}

/// A part's mesh, ready for the 3D viewer.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub mesh: printdex_mesh::Mesh,
    /// Size along X, Y and Z in mm, of the full mesh.
    pub dims: [f32; 3],
    /// Per-object sorted size in mm, of the full mesh (the fit size).
    pub fit: [f32; 3],
    /// Triangles in the file.
    pub triangles: u64,
    /// Whether `mesh` has fewer triangles than the file.
    pub decimated: bool,
    /// Smooth corner normals for shading `mesh` (see
    /// [`printdex_mesh::corner_normals`]); `None` for meshes so dense that
    /// facets never show and welding would only slow the load.
    pub normals: Option<Vec<printdex_mesh::PackedNormal>>,
    /// The model's material, for the viewer's colours.
    pub material: printdex_render::Material,
}

/// Something that has a thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThumbTarget {
    /// A model's cover.
    Model(ModelId),
    /// One part (printable file).
    Part(PartId),
    /// Measuring one part in the background, with no thumbnail: the
    /// service's own idle work. Never requested by or sent to the app.
    Measure(PartId),
}

/// Where a thumbnail came from. Renders have a transparent background and
/// stand on the bed line (the app draws a contact shadow under them);
/// folder images are opaque pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThumbKind {
    Render,
    Image,
}

impl ThumbKind {
    /// From a cache file name: keys start with `p` or `i`.
    fn of(path: &Path) -> ThumbKind {
        match path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.chars().next())
        {
            Some('i') => ThumbKind::Image,
            _ => ThumbKind::Render,
        }
    }
}

/// Why there is no thumbnail. Codes, not sentences, so the UI can
/// translate them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThumbFailure {
    /// The file could not be read right now (offline share, permissions).
    /// Not remembered: the next request tries again.
    Unreadable,
    /// The file is not a valid mesh or image.
    Invalid,
    /// More triangles than Printdex previews.
    TooLarge,
    /// The model has nothing to preview.
    NoSource,
}

impl ThumbFailure {
    fn code(&self) -> &'static str {
        match self {
            ThumbFailure::Unreadable => "unreadable",
            ThumbFailure::Invalid => "invalid",
            ThumbFailure::TooLarge => "too-large",
            ThumbFailure::NoSource => "no-source",
        }
    }

    fn from_code(s: &str) -> ThumbFailure {
        match s.trim() {
            "too-large" => ThumbFailure::TooLarge,
            "no-source" => ThumbFailure::NoSource,
            _ => ThumbFailure::Invalid,
        }
    }
}

/// Pending and running jobs. Pure bookkeeping, so it is unit tested
/// without threads.
///
/// Next to the visible work sits the idle lane: parts to measure (see
/// `Inner::feed`). A measuring job starts only when no visible work is
/// pending, and only one at a time.
#[derive(Debug, Default)]
pub(crate) struct Queue {
    pending: VecDeque<ThumbTarget>,
    running: HashSet<ThumbTarget>,
    /// Jobs whose worker panicked, until the restart that follows.
    crashed: HashSet<ThumbTarget>,
    /// Parts waiting to be measured, in order.
    idle: VecDeque<PartId>,
    /// A measuring job is running.
    idle_running: bool,
    /// Measuring is paused or switched off: no measuring job starts.
    idle_held: bool,
    /// Measuring jobs whose worker panicked, for the feeder to mark failed.
    crashed_measures: Vec<PartId>,
}

impl Queue {
    /// Replaces the pending jobs with `targets`, in order, without
    /// duplicates or jobs already running. The idle lane is left alone
    /// (and measuring is never visible work).
    pub fn set_visible(&mut self, targets: impl IntoIterator<Item = ThumbTarget>) {
        let mut seen = HashSet::new();
        self.pending = targets
            .into_iter()
            .filter(|t| {
                !matches!(t, ThumbTarget::Measure(_))
                    && !self.running.contains(t)
                    && seen.insert(*t)
            })
            .collect();
    }

    /// Takes the next job and marks it running: visible work first, then
    /// one measuring job when none runs and the lane isn't held.
    pub fn next(&mut self) -> Option<ThumbTarget> {
        let t = match self.pending.pop_front() {
            Some(t) => t,
            None if self.idle_running || self.idle_held => return None,
            None => {
                let id = self.idle.pop_front()?;
                self.idle_running = true;
                ThumbTarget::Measure(id)
            }
        };
        self.running.insert(t);
        Some(t)
    }

    pub fn done(&mut self, t: ThumbTarget) {
        self.running.remove(&t);
        if matches!(t, ThumbTarget::Measure(_)) {
            self.idle_running = false;
        }
    }

    /// After a panic ended every worker: the jobs that were running next
    /// to the one that panicked go back to the front of the queue (#165);
    /// the one that panicked waits until the app asks for it again, so it
    /// is not retried in a loop. A measuring job that panicked leaves the
    /// lane for [`Queue::take_crashed_measures`].
    pub fn restart(&mut self) {
        let crashed = std::mem::take(&mut self.crashed);
        let mut back = Vec::new();
        for t in self.running.drain() {
            match t {
                ThumbTarget::Measure(id) if crashed.contains(&t) => self.crashed_measures.push(id),
                ThumbTarget::Measure(id) => self.idle.push_front(id),
                _ if crashed.contains(&t) || self.pending.contains(&t) => {}
                _ => back.push(t),
            }
        }
        self.idle_running = false;
        for t in back.into_iter().rev() {
            self.pending.push_front(t);
        }
    }

    /// Adds parts to the end of the idle lane.
    pub fn push_idle(&mut self, ids: impl IntoIterator<Item = PartId>) {
        self.idle.extend(ids);
    }

    /// Puts a part whose measuring job did not start back at the front of
    /// the idle lane.
    pub fn requeue_idle(&mut self, id: PartId) {
        self.idle.push_front(id);
    }

    /// Drops the parts waiting in the idle lane (a running job finishes).
    pub fn clear_idle(&mut self) {
        self.idle.clear();
    }

    /// Holds the idle lane (no measuring job starts) or lets it go.
    pub fn hold_idle(&mut self, held: bool) {
        self.idle_held = held;
    }

    /// The idle lane is empty and no measuring job runs.
    pub fn idle_drained(&self) -> bool {
        self.idle.is_empty() && !self.idle_running
    }

    /// The measuring jobs that panicked since the last call.
    pub fn take_crashed_measures(&mut self) -> Vec<PartId> {
        std::mem::take(&mut self.crashed_measures)
    }

    /// Nothing pending or running: a batch has finished.
    pub fn is_idle(&self) -> bool {
        self.pending.is_empty() && self.running.is_empty()
    }

    #[cfg(test)]
    fn pending(&self) -> Vec<ThumbTarget> {
        self.pending.iter().copied().collect()
    }
}

/// Memory weight of loading a file, in MiB, capped at the whole budget.
pub(crate) fn weight(format: PrintableFormat, size: u64) -> u32 {
    // Rough bytes in memory per byte on disk: binary STL holds 36 of every
    // 50 bytes plus projected positions; a plain OBJ spends 35 to 40 bytes
    // on disk per triangle against 48 counted in memory; 3MF is
    // compressed XML.
    let factor = match format {
        PrintableFormat::Stl => 1.5,
        PrintableFormat::Obj => 2.0,
        PrintableFormat::ThreeMf => 6.0,
    };
    mib(size as f64 * factor)
}

/// `bytes` in whole MiB, clamped to [1, BUDGET_MIB].
fn mib(bytes: f64) -> u32 {
    let mib = (bytes / f64::from(1u32 << 20))
        .ceil()
        .clamp(1.0, f64::from(BUDGET_MIB));
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "mib is clamped to [1, BUDGET_MIB], which fits u32; the cast also saturates and never panics"
    )]
    let weight = mib as u32;
    weight
}

/// Memory weight of loading the file at `path`. For a 3MF this is the
/// uncompressed size of its model parts, read from the zip's central
/// directory (nothing is decompressed), since a small archive can hold
/// huge XML; when that can't be read, [`weight`]'s estimate. Blocking.
pub(crate) fn weight_of(format: PrintableFormat, path: &Path, size: u64) -> u32 {
    if format == PrintableFormat::ThreeMf
        && let Some(bytes) = threemf_model_bytes(path)
    {
        return mib(bytes as f64);
    }
    weight(format, size)
}

/// Sum of the uncompressed sizes of the `.model` entries of the 3MF at
/// `path`, as the central directory states them.
fn threemf_model_bytes(path: &Path) -> Option<u64> {
    let mut file = crate::fsx::open_regular(path).ok()?;
    // Read before any permit is held: a directory too big to list cheaply
    // falls back to the size estimate, and the load stays bounded by its
    // own limits (#208).
    if zip_directory_bytes(&mut file)? > MAX_ZIP_DIRECTORY {
        return None;
    }
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).ok()?;
    let models: Vec<usize> = (0..zip.len())
        .filter(|&i| {
            zip.name_for_index(i)
                .and_then(Result::ok)
                .is_some_and(|n| n.to_ascii_lowercase().ends_with(".model"))
        })
        .collect();
    let mut total = 0u64;
    for i in models {
        total = total.saturating_add(zip.by_index_raw(i).ok()?.size());
    }
    Some(total)
}

/// Largest zip central directory listed to weigh a 3MF before its permit.
const MAX_ZIP_DIRECTORY: u64 = 4 << 20;

/// The size of the central directory a zip's end record states, from its
/// last 64 KiB; `u64::MAX` for a ZIP64 archive (sizes elsewhere). `None`
/// when there is no end record. Leaves the file position at the start.
fn zip_directory_bytes(file: &mut std::fs::File) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    const EOCD: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
    let len = file.metadata().ok()?.len();
    let tail = len.min(22 + u64::from(u16::MAX));
    file.seek(SeekFrom::Start(len - tail)).ok()?;
    let mut buf = Vec::new();
    file.by_ref().take(tail).read_to_end(&mut buf).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let at = buf.windows(4).rposition(|w| w == EOCD)?;
    let rec = buf.get(at..at + 22)?;
    let entries = u16::from_le_bytes([*rec.get(10)?, *rec.get(11)?]);
    let size = u32::from_le_bytes([*rec.get(12)?, *rec.get(13)?, *rec.get(14)?, *rec.get(15)?]);
    if entries == u16::MAX || size == u32::MAX {
        return Some(u64::MAX);
    }
    Some(u64::from(size))
}

/// [`weight_of`] off the async threads.
async fn weight_of_source(src: &PartSource) -> u32 {
    let (format, path, size) = (src.format, src.path.clone(), src.size);
    if format != PrintableFormat::ThreeMf {
        return weight(format, size);
    }
    tokio::task::spawn_blocking(move || weight_of(format, &path, size))
        .await
        .unwrap_or_else(|_| weight(format, size))
}

/// Memory a thumbnail holds per triangle, in bytes: the 36-byte mesh
/// next to the renderer's 60-byte vertex buffer, more than the 48 the
/// load itself takes.
const THUMBNAIL: u64 = 100;
/// Memory a 3D preview holds per triangle, in bytes: the loaded mesh
/// while decimation welds and clusters it.
const VIEWER: u64 = 80;

/// The permit, in MiB, for a file of `weight` (MiB of loaded mesh at
/// [`printdex_mesh::BYTES_PER_TRIANGLE`]) used at `per_triangle` bytes.
fn permit_for(weight: u32, per_triangle: u64) -> u32 {
    let per = per_triangle.max(printdex_mesh::BYTES_PER_TRIANGLE) as f64;
    let bytes = f64::from(weight) * f64::from(1u32 << 20);
    mib(bytes * per / printdex_mesh::BYTES_PER_TRIANGLE as f64)
}

/// Mesh limits for a use holding `per_triangle` bytes per triangle under
/// a permit of `permit_mib`, with at most `max_triangles` triangles.
fn budget_limits(permit_mib: u32, max_triangles: u64, per_triangle: u64) -> printdex_mesh::Limits {
    let bytes = u64::from(permit_mib) << 20;
    let mut limits = printdex_mesh::Limits::for_bytes_with(bytes, per_triangle);
    limits.max_triangles = limits.max_triangles.min(max_triangles);
    limits
}

/// Runs `job` on the CPU pool under the shared memory budget: first
/// holding a permit for `weight` MiB of mesh used at `per_triangle` bytes
/// each ([`permit_for`]) with mesh limits that fit it; when the
/// file turns out bigger than its weight suggested (component instances,
/// compact OBJ), once more holding the whole budget. Either way the load
/// stays within the budget.
async fn budgeted<T, F>(
    budget: &Arc<Semaphore>,
    weight: u32,
    max_triangles: u64,
    per_triangle: u64,
    job: F,
) -> Result<T, ThumbFailure>
where
    T: Send + 'static,
    F: Fn(printdex_mesh::Limits) -> Result<T, ThumbFailure> + Send + Sync + 'static,
{
    budgeted_within(budget, weight, BUDGET_MIB, max_triangles, per_triangle, job).await
}

/// [`budgeted`] holding at most `max_mib` of the budget, the retry
/// included: a file that needs more fails `TooLarge`.
async fn budgeted_within<T, F>(
    budget: &Arc<Semaphore>,
    weight: u32,
    max_mib: u32,
    max_triangles: u64,
    per_triangle: u64,
    job: F,
) -> Result<T, ThumbFailure>
where
    T: Send + 'static,
    F: Fn(printdex_mesh::Limits) -> Result<T, ThumbFailure> + Send + Sync + 'static,
{
    let job = Arc::new(job);
    let max_mib = max_mib.clamp(1, BUDGET_MIB);
    let mut mib = permit_for(weight, per_triangle).min(max_mib);
    loop {
        let Ok(permit) = budget.clone().acquire_many_owned(mib).await else {
            return Err(ThumbFailure::Unreadable);
        };
        let limits = budget_limits(mib, max_triangles, per_triangle);
        let run = job.clone();
        // The job owns the permit: a dropped future (the viewer aborts a
        // load when the selection changes) leaves the job running, and
        // its memory stays counted until it ends.
        let result = run_cpu(move || {
            let result = crate::diagnostics::recovering(|| run(limits));
            drop(permit);
            result
        })
        .await;
        match result {
            Err(ThumbFailure::TooLarge)
                if mib < max_mib
                    && budget_limits(max_mib, max_triangles, per_triangle) != limits =>
            {
                // The semaphore is FIFO: this waits until every load
                // queued ahead of it has finished, and loads queued after
                // it wait for this one.
                mib = max_mib;
            }
            other => return other,
        }
    }
}

/// Handle to the thumbnail workers. Cheap to clone.
#[derive(Clone, Debug)]
pub struct ThumbnailService {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    db: Db,
    events: broadcast::Sender<EngineEvent>,
    dir: PathBuf,
    queue: Mutex<Queue>,
    wake: Notify,
    budget: Arc<Semaphore>,
    gpu: Arc<Gpu>,
    /// Cache size limit in bytes.
    limit: AtomicU64,
    /// Something was written since the last eviction check.
    dirty: AtomicBool,
    /// The end of the pause after a cache write found the disk full.
    /// Checked before each write but not held during it, so the workers
    /// already writing when the disk fills (at most one each) still try.
    paused_until: Mutex<Option<tokio::time::Instant>>,
    disk_full: Arc<DiskFullNotice>,
    /// Reaches library folders, to skip offline ones when measuring.
    fs: Arc<dyn Fs>,
    /// Wakes the measuring feeder (one waiter, so a wake is never lost).
    feed: Notify,
    /// The next fetch starts a new pass from the top.
    new_pass: AtomicBool,
    /// Whether measuring is on and how many pauses hold it.
    measuring: Mutex<MeasureControl>,
    /// Libraries whose folder could not be reached: not measured now.
    offline: Mutex<Vec<LibraryId>>,
    /// What measuring did since the last `Measured` event.
    measured: Mutex<MeasuredSince>,
    /// When the user last asked for something (thumbnails on screen, a
    /// search): measuring waits `MEASURE_QUIET` after it.
    activity: Mutex<Option<tokio::time::Instant>>,
}

/// Whether background measuring may run.
#[derive(Debug)]
struct MeasureControl {
    /// The user's setting.
    on: bool,
    /// Live [`MeasurePause`] guards.
    pauses: usize,
}

impl MeasureControl {
    fn runs(&self) -> bool {
        self.on && self.pauses == 0
    }
}

/// What measuring did since the last `Measured` event.
#[derive(Debug, Default)]
struct MeasuredSince {
    /// Models with a part measured, each once.
    models: Vec<ModelId>,
    /// Measuring jobs finished, whatever their outcome.
    jobs: u64,
    /// When the last event was sent.
    sent: Option<tokio::time::Instant>,
    /// Parts left to measure: counted at the first event of a pass and
    /// when it drains, one less for each part measured or marked failed
    /// between.
    left: Option<u64>,
}

/// Keeps background measuring paused while alive (see
/// [`ThumbnailService::pause_measuring`]).
#[derive(Debug)]
#[must_use = "measuring resumes as soon as the guard drops"]
pub struct MeasurePause {
    inner: Arc<Inner>,
}

impl Drop for MeasurePause {
    fn drop(&mut self) {
        let resumed = {
            let mut m = lock_measuring(&self.inner.measuring);
            m.pauses = m.pauses.saturating_sub(1);
            lock(&self.inner.queue).hold_idle(!m.runs());
            m.pauses == 0
        };
        if resumed {
            // What a scan or restore changed is looked at again, once the
            // app has shown its results (a quiet spell, as after a search).
            *lock_activity(&self.inner.activity) = Some(tokio::time::Instant::now());
            self.inner.restart_feed();
        }
    }
}

/// The thumbnail GPU, opened on first use. A render that fails on the GPU
/// is redone on the CPU, and the GPU is not used again this session.
#[derive(Debug, Default)]
pub(crate) struct Gpu {
    renderer: OnceLock<Option<printdex_render::GpuRenderer>>,
    broken: AtomicBool,
}

impl Gpu {
    /// The GPU renderer, or `None` to render on the CPU. Blocking on first
    /// call (opens the device); call it on a worker.
    fn get(&self) -> Option<&printdex_render::GpuRenderer> {
        if self.broken.load(Ordering::Relaxed) {
            return None;
        }
        self.renderer
            .get_or_init(|| {
                let gpu = printdex_render::GpuRenderer::new();
                match &gpu {
                    Some(g) => {
                        tracing::info!(adapter = %g.description, "thumbnails render on the GPU")
                    }
                    None => tracing::info!("no suitable GPU; thumbnails render on the CPU"),
                }
                gpu
            })
            .as_ref()
    }

    /// Renders on the GPU when there is one, else (or on any GPU failure)
    /// on the CPU.
    fn render(
        &self,
        mesh: &printdex_mesh::Mesh,
        opts: &printdex_render::RenderOptions,
    ) -> printdex_render::Image {
        if let Some(gpu) = self.get() {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::diagnostics::recovering(|| gpu.render(mesh, opts))
            }));
            match result {
                Ok(Ok(img)) => return img,
                Ok(Err(e)) => {
                    tracing::warn!(error = %e, "GPU thumbnail failed; using the CPU from now on")
                }
                Err(_) => tracing::warn!("GPU thumbnail panicked; using the CPU from now on"),
            }
            self.broken.store(true, Ordering::Relaxed);
        }
        printdex_render::render(mesh, opts)
    }
}

/// What [`Inner::store`] did.
enum Stored {
    File(PathBuf),
    /// The disk is full, now or recently (the cache is paused).
    Full,
    /// Not written for another reason.
    Failed,
}

/// What a job produced.
enum Outcome {
    Ready(ThumbSource, ThumbKind),
    /// Just rendered (not from the cache), with the model's top edge as a
    /// fraction of the image height.
    Rendered(ThumbSource, f32),
    Failed(ThumbFailure),
    /// The model or part no longer exists.
    Gone,
}

impl ThumbnailService {
    /// Starts the workers. Must be called inside a tokio runtime.
    pub(crate) fn start(
        db: Db,
        events: broadcast::Sender<EngineEvent>,
        cache_dir: &Path,
        disk_full: Arc<DiskFullNotice>,
        fs: Arc<dyn Fs>,
    ) -> ThumbnailService {
        let inner = Arc::new(Inner {
            db,
            events,
            dir: cache_dir.join("thumbs").join(CACHE_VERSION),
            queue: Mutex::new(Queue::default()),
            wake: Notify::new(),
            budget: Arc::new(Semaphore::new(BUDGET_MIB as usize)),
            gpu: Arc::new(Gpu::default()),
            limit: AtomicU64::new(DEFAULT_CACHE_LIMIT),
            dirty: AtomicBool::new(true),
            paused_until: Mutex::new(None),
            disk_full,
            fs,
            feed: Notify::new(),
            new_pass: AtomicBool::new(true),
            // Off until the app switches it on from its setting.
            measuring: Mutex::new(MeasureControl {
                on: false,
                pauses: 0,
            }),
            offline: Mutex::new(Vec::new()),
            measured: Mutex::new(MeasuredSince::default()),
            // Opening is busy (the first search, the first screen of
            // thumbnails): measuring starts once that has settled.
            activity: Mutex::new(Some(tokio::time::Instant::now())),
        });
        let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
        // One more for the measuring job, which runs one at a time, so
        // visible work keeps as many workers as it had.
        let workers = (cores / 2).clamp(1, 4) + 1;
        let run = inner.clone();
        spawn_supervised(TaskName::Thumbnails, inner.events.clone(), move || {
            run_workers(run.clone(), workers)
        });
        ThumbnailService { inner }
    }

    /// Makes `targets` (on screen, most important first) the work to do.
    /// Returns at once; results arrive as events.
    pub fn request_visible(&self, targets: impl IntoIterator<Item = ThumbTarget>) {
        self.note_activity();
        lock(&self.inner.queue).set_visible(targets);
        self.inner.wake.notify_waiters();
    }

    /// Notes that the user just asked for something (a search, a page of
    /// cards): background measuring waits until they have been quiet for
    /// `MEASURE_QUIET`.
    pub(crate) fn note_activity(&self) {
        *lock_activity(&self.inner.activity) = Some(tokio::time::Instant::now());
    }

    /// Switches background measuring on or off (Settings › Storage; off
    /// when the engine opens, until the app applies its setting). Off,
    /// the parts waiting in the idle lane are dropped; a job already
    /// running finishes.
    pub fn set_measuring(&self, on: bool) {
        {
            let mut m = lock_measuring(&self.inner.measuring);
            m.on = on;
            let mut q = lock(&self.inner.queue);
            q.hold_idle(!m.runs());
            if !on {
                q.clear_idle();
            }
        }
        self.inner.restart_feed();
    }

    /// Pauses background measuring until the guard drops; guards nest, and
    /// measuring resumes when the last one drops. Scans, backups and
    /// restores hold one, so measuring never competes with them. A job
    /// already running finishes.
    pub fn pause_measuring(&self) -> MeasurePause {
        let mut m = lock_measuring(&self.inner.measuring);
        m.pauses += 1;
        lock(&self.inner.queue).hold_idle(true);
        MeasurePause {
            inner: self.inner.clone(),
        }
    }

    /// Parts waiting to be measured, leaving out libraries found offline.
    pub async fn measure_left(&self) -> crate::Result<u64> {
        let offline = lock_offline(&self.inner.offline).clone();
        self.inner.db.unmeasured_count_except(&offline).await
    }

    /// Folder holding the cached thumbnails.
    pub fn cache_dir(&self) -> &Path {
        &self.inner.dir
    }

    /// Loads part `id`'s mesh for the 3D viewer, decimated for `detail`.
    /// Runs on the worker pool under the same memory budget as
    /// thumbnails; dropping the future drops the result.
    pub async fn load_preview(&self, id: PartId, detail: Detail) -> Result<Preview, ThumbFailure> {
        let src = match self.inner.db.part_source(id).await {
            Ok(Some(src)) => src,
            Ok(None) => return Err(ThumbFailure::NoSource),
            Err(e) => {
                tracing::warn!(%id, error = %e, "preview lookup failed");
                return Err(ThumbFailure::Unreadable);
            }
        };
        let target = match detail {
            Detail::Preview => printdex_mesh::PREVIEW_TRIANGLES,
            Detail::Full => FULL_DETAIL_TRIANGLES,
        };
        let weight = weight_of_source(&src).await;
        let (path, format, material) = (src.path.clone(), src.format, src.material);
        budgeted(
            &self.inner.budget,
            weight,
            VIEWER_MAX_TRIANGLES,
            VIEWER,
            move |limits| build_preview(&path, format, material, target, limits),
        )
        .await
    }

    /// Sets the cache size limit and trims the cache to it.
    pub async fn set_cache_limit(&self, bytes: u64) {
        self.inner.limit.store(bytes, Ordering::Relaxed);
        self.inner.dirty.store(true, Ordering::Relaxed);
        self.inner.evict_if_needed().await;
    }

    pub fn cache_limit(&self) -> u64 {
        self.inner.limit.load(Ordering::Relaxed)
    }

    /// Bytes the thumbnail cache uses on disk.
    pub async fn cache_usage(&self) -> u64 {
        let root = self.inner.root().to_owned();
        tokio::task::spawn_blocking(move || cache_files(&root).iter().map(|f| f.size).sum())
            .await
            .unwrap_or(0)
    }

    /// Deletes every cached thumbnail; they are rendered again when next
    /// shown.
    pub async fn clear_cache(&self) -> std::io::Result<()> {
        let root = self.inner.root().to_owned();
        // Safe because the cache holds only thumbnails, which are rendered again.
        tokio::task::spawn_blocking(move || match std::fs::remove_dir_all(&root) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        })
        .await
        .map_err(std::io::Error::other)?
    }
}

/// One file in the cache.
#[derive(Debug)]
struct CacheFile {
    path: PathBuf,
    size: u64,
    used: SystemTime,
}

/// Every file under `root`, recursively.
fn cache_files(root: &Path) -> Vec<CacheFile> {
    let mut out = Vec::new();
    let mut dirs = vec![root.to_owned()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else {
                continue;
            };
            if meta.is_dir() {
                dirs.push(e.path());
            } else {
                out.push(CacheFile {
                    path: e.path(),
                    size: meta.len(),
                    used: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                });
            }
        }
    }
    out
}

/// Deletes the least recently used files under `root` until it holds at
/// most `EVICT_TO_PERCENT` of `limit`, if it holds more than `limit`.
/// Returns the bytes freed.
fn evict(root: &Path, limit: u64) -> u64 {
    let mut files = cache_files(root);
    let mut total: u64 = files.iter().map(|f| f.size).sum();
    if total <= limit {
        return 0;
    }
    let goal = limit / 100 * EVICT_TO_PERCENT;
    files.sort_by_key(|f| f.used);
    let mut freed = 0;
    for f in files {
        if total <= goal {
            break;
        }
        // Safe because the cache holds only thumbnails, which are rendered again.
        if std::fs::remove_file(&f.path).is_ok() {
            total -= f.size;
            freed += f.size;
        }
    }
    freed
}

/// Marks a cached file as just used, unless it was recently.
fn touch(path: &Path) {
    let now = SystemTime::now();
    let stale = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .is_ok_and(|t| now.duration_since(t).unwrap_or_default() > TOUCH_AFTER);
    if stale && let Ok(f) = std::fs::File::options().append(true).open(path) {
        let _ = f.set_modified(now);
    }
}

fn lock(q: &Mutex<Queue>) -> std::sync::MutexGuard<'_, Queue> {
    q.lock().unwrap_or_else(|p| p.into_inner())
}

/// Locks the measuring switch. Taken before the queue, never after.
fn lock_measuring(m: &Mutex<MeasureControl>) -> std::sync::MutexGuard<'_, MeasureControl> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn lock_offline(m: &Mutex<Vec<LibraryId>>) -> std::sync::MutexGuard<'_, Vec<LibraryId>> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn lock_activity(
    m: &Mutex<Option<tokio::time::Instant>>,
) -> std::sync::MutexGuard<'_, Option<tokio::time::Instant>> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// One supervised run: `n` workers on their own tasks. A panic in any of
/// them ends the run (the others are aborted with it) and the supervisor
/// restarts all of them.
async fn run_workers(inner: Arc<Inner>, n: usize) {
    // A restart follows a panic: nothing is running any more.
    lock(&inner.queue).restart();
    let mut set = tokio::task::JoinSet::new();
    for _ in 0..n {
        set.spawn(crate::diagnostics::recovering_future(worker(inner.clone())));
    }
    set.spawn(crate::diagnostics::recovering_future(inner.clone().feed()));
    while let Some(done) = set.join_next().await {
        if let Err(e) = done
            && e.is_panic()
        {
            std::panic::resume_unwind(e.into_panic());
        }
    }
}

/// Marks its job crashed when dropped by a panic (not when the worker is
/// aborted because a sibling panicked).
struct CrashMark<'a> {
    inner: &'a Inner,
    target: ThumbTarget,
}

impl Drop for CrashMark<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            lock(&self.inner.queue).crashed.insert(self.target);
        }
    }
}

async fn worker(inner: Arc<Inner>) {
    loop {
        crate::fsx::faults::checkpoint(TaskName::Thumbnails);
        let target = loop {
            let notified = inner.wake.notified();
            if let Some(t) = lock(&inner.queue).next() {
                break t;
            }
            notified.await;
        };
        // Notes the job if its worker panics (dropped while unwinding).
        let _crash = CrashMark {
            inner: &inner,
            target,
        };
        let outcome = match target {
            ThumbTarget::Part(id) => inner.part(id).await,
            ThumbTarget::Model(id) => inner.model(id).await,
            ThumbTarget::Measure(id) => {
                inner.measure_turn(id).await;
                let drained = {
                    let mut q = lock(&inner.queue);
                    q.done(target);
                    q.idle_drained()
                };
                if drained {
                    inner.feed.notify_one();
                }
                continue;
            }
        };
        let idle = {
            let mut q = lock(&inner.queue);
            q.done(target);
            q.is_idle()
        };
        if idle {
            inner.evict_if_needed().await;
        }
        let event = match outcome {
            Outcome::Ready(source, kind) => EngineEvent::ThumbnailReady {
                target,
                kind,
                source,
                print_in: None,
            },
            Outcome::Rendered(source, top) => EngineEvent::ThumbnailReady {
                target,
                kind: ThumbKind::Render,
                source,
                print_in: Some(top),
            },
            Outcome::Failed(reason) => EngineEvent::ThumbnailFailed { target, reason },
            Outcome::Gone => continue,
        };
        let _ = inner.events.send(event);
    }
}

/// Cache key of a part's file content.
fn part_key(p: &PartSource) -> String {
    let content = p
        .fp_hash
        .unwrap_or_else(|| xxh3_64(&p.mtime_ns.to_le_bytes()));
    // Unknown changed from the grey ramp to natural filament, so it takes
    // a new key; ASA/ABS took over the old grey ramp under its own key.
    let material = match p.material {
        printdex_render::Material::Unknown => "-nat",
        printdex_render::Material::Asa => "-asa",
        printdex_render::Material::Petg => "-petg",
        printdex_render::Material::Pla => "-pla",
        printdex_render::Material::Tpu => "-tpu",
    };
    format!("p{:016x}{:016x}{material}", p.size, content)
}

fn image_key(i: &ImageSource) -> String {
    let mut buf = i.rel_path.as_bytes().to_vec();
    buf.extend(i.size.to_le_bytes());
    buf.extend(i.mtime_ns.to_le_bytes());
    format!("i{:016x}", xxh3_64(&buf))
}

/// The image that best serves as a cover: names that say so first, then
/// the first by path.
fn best_image(images: &[ImageSource]) -> Option<&ImageSource> {
    const HINTS: &[&str] = &["cover", "preview", "thumb", "render"];
    images
        .iter()
        .find(|i| {
            let name = i.rel_path.rsplit('/').next().unwrap_or("").to_lowercase();
            HINTS.iter().any(|h| name.contains(h))
        })
        .or_else(|| images.first())
}

fn mesh_format(f: PrintableFormat) -> printdex_mesh::Format {
    match f {
        PrintableFormat::Stl => printdex_mesh::Format::Stl,
        PrintableFormat::ThreeMf => printdex_mesh::Format::ThreeMf,
        PrintableFormat::Obj => printdex_mesh::Format::Obj,
    }
}

/// Memory weight in MiB of decoding a `width` x `height` image: the RGBA8
/// pixels plus the thumbnail, clamped to [1, BUDGET_MIB].
pub(crate) fn image_weight(width: u32, height: u32) -> u32 {
    let pixels =
        u64::from(width) * u64::from(height) + u64::from(THUMB_WIDTH) * u64::from(THUMB_HEIGHT);
    #[expect(
        clippy::cast_precision_loss,
        reason = "an estimate in MiB; precision beyond f64's 53 bits is irrelevant"
    )]
    let bytes = pixels.saturating_mul(4) as f64;
    mib(bytes)
}

/// The image's declared size, read from its header without decoding.
fn image_dimensions<R: std::io::BufRead + std::io::Seek>(
    src: R,
) -> Result<(u32, u32), ThumbFailure> {
    image::ImageReader::new(src)
        .with_guessed_format()
        .map_err(|_| ThumbFailure::Invalid)?
        .into_dimensions()
        .map_err(|_| ThumbFailure::Invalid)
}

/// Reads at most [`MAX_IMAGE_BYTES`] of `path`; a file that grew past it
/// since it was listed is too large, not read in full.
fn read_image_capped(path: &Path) -> Result<Vec<u8>, ThumbFailure> {
    use std::io::Read as _;
    crate::fsx::faults::check(crate::fsx::faults::Op::Read, path)
        .map_err(|_| ThumbFailure::Unreadable)?;
    let file = crate::fsx::open_regular(path).map_err(|_| ThumbFailure::Unreadable)?;
    let mut bytes = Vec::new();
    file.take(MAX_IMAGE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ThumbFailure::Unreadable)?;
    if bytes.len() as u64 > MAX_IMAGE_BYTES {
        return Err(ThumbFailure::TooLarge);
    }
    Ok(bytes)
}

/// Decodes an image of declared size `dims` into a thumbnail PNG on the
/// CPU pool while holding permits from the shared budget: the decoded
/// pixels plus `encoded` bytes of file data. `read` runs only once the
/// permits are held, so queued images keep no file data in memory.
async fn budgeted_image<R>(
    budget: &Arc<Semaphore>,
    dims: (u32, u32),
    encoded: u64,
    read: R,
) -> Result<Vec<u8>, ThumbFailure>
where
    R: FnOnce() -> Result<Vec<u8>, ThumbFailure> + Send + 'static,
{
    let mib = image_weight(dims.0, dims.1)
        .saturating_add(mib(encoded as f64))
        .min(BUDGET_MIB);
    let Ok(permit) = budget.clone().acquire_many_owned(mib).await else {
        return Err(ThumbFailure::Unreadable);
    };
    // Owned by the job, as in [`budgeted`].
    run_cpu(move || {
        let result = crate::diagnostics::recovering(|| image_to_png(&read()?));
        drop(permit);
        result
    })
    .await
}

/// The thumbnail PNG of the image file at `path` (`size` bytes when
/// listed), its header read before anything is decoded or held.
async fn budgeted_image_file(
    budget: &Arc<Semaphore>,
    path: PathBuf,
    size: u64,
) -> Result<Vec<u8>, ThumbFailure> {
    let head = path.clone();
    let dims = run_cpu(move || {
        crate::diagnostics::recovering(|| {
            crate::fsx::faults::check(crate::fsx::faults::Op::Read, &head)
                .map_err(|_| ThumbFailure::Unreadable)?;
            let file = crate::fsx::open_regular(&head).map_err(|_| ThumbFailure::Unreadable)?;
            image_dimensions(std::io::BufReader::new(file))
        })
    })
    .await?;
    budgeted_image(budget, dims, size, move || read_image_capped(&path)).await
}

/// The thumbnail PNG of an image already in memory.
#[cfg(test)]
async fn budgeted_image_bytes(
    budget: &Arc<Semaphore>,
    bytes: Vec<u8>,
) -> Result<Vec<u8>, ThumbFailure> {
    let dims = image_dimensions(Cursor::new(&bytes))?;
    let len = bytes.len() as u64;
    budgeted_image(budget, dims, len, move || Ok(bytes)).await
}

/// Scales any image down to fit the thumbnail box and encodes it as PNG.
fn image_to_png(bytes: &[u8]) -> Result<Vec<u8>, ThumbFailure> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| ThumbFailure::Invalid)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 << 20);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| ThumbFailure::Invalid)?;
    let small = if img.width() > THUMB_WIDTH || img.height() > THUMB_HEIGHT {
        img.thumbnail(THUMB_WIDTH, THUMB_HEIGHT)
    } else {
        img
    };
    encode(small.to_rgba8())
}

fn encode(img: image::RgbaImage) -> Result<Vec<u8>, ThumbFailure> {
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| ThumbFailure::Invalid)?;
    Ok(out.into_inner())
}

/// What rendering a part produced.
struct Rendered {
    png: Vec<u8>,
    /// First row with any of the model, as a fraction of the height.
    top: f32,
    dims: [f32; 3],
    /// Per-object sorted size, what fitting a printer compares.
    fit: [f32; 3],
    triangles: u64,
}

/// Loads the part at `path` for the viewer, decimated to `target`.
fn build_preview(
    path: &Path,
    format: PrintableFormat,
    material: printdex_render::Material,
    target: usize,
    limits: printdex_mesh::Limits,
) -> Result<Preview, ThumbFailure> {
    let (mesh, bounds, triangles) = load_or_reduce(path, format, limits, target)?;
    // Before decimating: that drops the object boundaries.
    let fit = fit_of(&mesh, &bounds);
    let mesh = printdex_mesh::decimate(mesh, target);
    let normals = (mesh.triangles() <= SMOOTH_PREVIEW_TRIANGLES)
        .then(|| printdex_mesh::corner_normals(&mesh));
    Ok(Preview {
        normals,
        decimated: (mesh.triangles() as u64) < triangles,
        mesh,
        dims: bounds.size(),
        fit,
        triangles,
        material,
    })
}

/// A loaded mesh's fit size. Without object boundaries (STL, OBJ, a reduced
/// STL) the part is one object, so the exact `bounds` sorted: a reduced
/// mesh's own positions can be smaller. Per-object sizes only for 3MF.
fn fit_of(mesh: &printdex_mesh::Mesh, bounds: &printdex_mesh::Bounds) -> [f32; 3] {
    if mesh.object_starts.is_empty() {
        return printdex_mesh::sorted_size(bounds.size());
    }
    printdex_mesh::fit_size(mesh).unwrap_or_else(|| printdex_mesh::sorted_size(bounds.size()))
}

/// Triangles a thumbnail of a file too large to load whole is reduced to.
const THUMB_REDUCED_TRIANGLES: usize = 2_000_000;

/// The part at `path`, its exact bounds and its own triangle count. A
/// binary STL too large to load whole is read in chunks and reduced to at
/// most `target` triangles within the same memory (#208).
pub(crate) fn load_or_reduce(
    path: &Path,
    format: PrintableFormat,
    limits: printdex_mesh::Limits,
    target: usize,
) -> Result<(printdex_mesh::Mesh, printdex_mesh::Bounds, u64), ThumbFailure> {
    match load_mesh(path, format, limits) {
        Ok(mesh) => {
            let bounds = mesh.bounds().ok_or(ThumbFailure::Invalid)?;
            let triangles = mesh.triangles() as u64;
            Ok((mesh, bounds, triangles))
        }
        Err(ThumbFailure::TooLarge) if format == PrintableFormat::Stl => {
            // Read twice: never a pipe or device posing as a file.
            crate::fsx::open_regular(path).map_err(|_| ThumbFailure::Unreadable)?;
            let reduced = printdex_mesh::load_stl_reduced(path, target, limits.max_bytes())
                .map_err(|e| match e {
                    printdex_mesh::MeshError::Io(_) => ThumbFailure::Unreadable,
                    printdex_mesh::MeshError::TooLarge { .. } => ThumbFailure::TooLarge,
                    // An ASCII STL past the limit stays too large.
                    printdex_mesh::MeshError::Malformed(_) => ThumbFailure::TooLarge,
                })?;
            let bounds = reduced.bounds.ok_or(ThumbFailure::Invalid)?;
            // Too little memory for a grid that keeps any triangle.
            if reduced.mesh.triangles() == 0 {
                return Err(ThumbFailure::TooLarge);
            }
            tracing::debug!(
                path = %path.display(),
                triangles = reduced.triangles,
                kept = reduced.mesh.triangles(),
                "reduced a part too large to load whole"
            );
            Ok((reduced.mesh, bounds, reduced.triangles))
        }
        Err(e) => Err(e),
    }
}

fn load_mesh(
    path: &Path,
    format: PrintableFormat,
    limits: printdex_mesh::Limits,
) -> Result<printdex_mesh::Mesh, ThumbFailure> {
    use printdex_mesh::MeshError;
    crate::fsx::faults::check(crate::fsx::faults::Op::Read, path)
        .map_err(|_| ThumbFailure::Unreadable)?;
    printdex_mesh::load(path, mesh_format(format), limits).map_err(|e| match e {
        MeshError::Io(_) => ThumbFailure::Unreadable,
        MeshError::TooLarge { .. } => ThumbFailure::TooLarge,
        MeshError::Malformed(_) => ThumbFailure::Invalid,
    })
}

/// The first row of `img` with a visible pixel; the height when empty.
fn top_row(img: &printdex_render::Image) -> u32 {
    let row = usize::try_from(img.width)
        .unwrap_or(usize::MAX)
        .saturating_mul(4);
    if row == 0 {
        return img.height;
    }
    img.rgba
        .chunks(row)
        .position(|r| r.chunks(4).any(|px| px.get(3).is_some_and(|&a| a > 0)))
        .map_or(img.height, |y| u32::try_from(y).unwrap_or(img.height))
}

/// Whether the file at `path` still has the size and mtime the scan stored.
fn matches_scan(path: &Path, size: u64, mtime_ns: i64) -> bool {
    std::fs::metadata(path).is_ok_and(|m| {
        m.len() == size
            && m.modified()
                .map(crate::time::system_time_to_ns)
                .unwrap_or(0)
                == mtime_ns
    })
}

fn render_part(
    path: &Path,
    format: PrintableFormat,
    material: printdex_render::Material,
    gpu: &Gpu,
    limits: printdex_mesh::Limits,
) -> Result<Rendered, ThumbFailure> {
    let (mesh, bounds, triangles) = load_or_reduce(path, format, limits, THUMB_REDUCED_TRIANGLES)?;
    let fit = fit_of(&mesh, &bounds);
    let img = gpu.render(
        &mesh,
        &printdex_render::RenderOptions {
            width: THUMB_WIDTH,
            height: THUMB_HEIGHT,
            material,
            ..printdex_render::RenderOptions::default()
        },
    );
    drop(mesh);
    let top = top_row(&img) as f32 / img.height.max(1) as f32;
    let rgba =
        image::RgbaImage::from_raw(img.width, img.height, img.rgba).ok_or(ThumbFailure::Invalid)?;
    Ok(Rendered {
        png: encode(rgba)?,
        top,
        dims: bounds.size(),
        fit,
        triangles,
    })
}

/// Parts the feeder fetches at a time.
const MEASURE_BATCH: u32 = 200;
/// How long the feeder sleeps when nothing is left, unless woken sooner
/// (a scan, the setting, a library coming back).
const MEASURE_RECHECK: Duration = Duration::from_secs(5 * 60);
/// `Measured` events are sent at most this often while measuring.
const MEASURED_EVERY: Duration = Duration::from_secs(2);
/// Memory a measuring job holds per triangle, in bytes: the loaded mesh
/// alone, nothing is drawn.
const MEASURE: u64 = printdex_mesh::BYTES_PER_TRIANGLE;
/// Most of the shared budget a measuring job holds, in MiB, so it never
/// keeps the thumbnails on screen waiting behind a big read. A larger
/// binary STL is reduced within it (its bounds stay exact); any other
/// file that needs more is marked failed, and measured when shown.
const MEASURE_MAX_MIB: u32 = BUDGET_MIB / 4;
/// How long measuring waits after the user last asked for something.
const MEASURE_QUIET: Duration = Duration::from_millis(1500);
/// Least rest after each measuring job; it also rests at least as long
/// as the job took, so measuring uses at most half of one core. A job on a
/// tiny file still costs about 1.7 ms of CPU around it (database, wakes):
/// at 100 ms that kept an idle app at 1.7 % CPU, over the bench's 1 %.
const MEASURE_REST: Duration = Duration::from_millis(250);

/// What measuring a part found.
struct Measured {
    dims: [f32; 3],
    fit: [f32; 3],
    triangles: u64,
}

/// Measures the part at `path`: its size, fit size and triangle count,
/// from the loaded mesh (a binary STL too large to load whole is reduced
/// like a thumbnail's, keeping its exact bounds).
fn measure_file(
    path: &Path,
    format: PrintableFormat,
    limits: printdex_mesh::Limits,
) -> Result<Measured, ThumbFailure> {
    let (mesh, bounds, triangles) = load_or_reduce(path, format, limits, THUMB_REDUCED_TRIANGLES)?;
    Ok(Measured {
        dims: bounds.size(),
        fit: fit_of(&mesh, &bounds),
        triangles,
    })
}

/// How a feeder wait ended.
#[derive(Debug, PartialEq, Eq)]
enum Woken {
    /// Rung, or something changed that may have new work.
    Rung,
    TimedOut,
}

/// Background measuring: every present part gets a fit size without being
/// shown. The feeder fills the queue's idle lane from the database while
/// it is empty and measuring runs (on, not paused); the workers take one
/// measuring job at a time when no visible work is pending.
impl Inner {
    /// Starts a new pass and wakes the feeder and the workers.
    fn restart_feed(&self) {
        self.new_pass.store(true, Ordering::Relaxed);
        self.feed.notify_one();
        self.wake.notify_waiters();
    }

    fn measuring_runs(&self) -> bool {
        lock_measuring(&self.measuring).runs()
    }

    /// The feeder, one per supervised run. A pass walks the waiting parts
    /// in order (local libraries first, then newest first),
    /// `MEASURE_BATCH` at a time, skipping libraries that are
    /// offline when it starts; parts that couldn't be read (offline,
    /// changing) stay behind it until the next pass. When a pass finds
    /// nothing more it sleeps until rung or for `MEASURE_RECHECK`.
    async fn feed(self: Arc<Self>) {
        let mut events = self.events.subscribe();
        let mut events_open = true;
        let mut cursor = MeasureCursor::START;
        let mut probe = true;
        loop {
            crate::fsx::faults::checkpoint_at(TaskName::Thumbnails, "feeder");
            self.mark_crashed_measures().await;
            if self.new_pass.swap(false, Ordering::Relaxed) {
                cursor = MeasureCursor::START;
                probe = true;
            }
            if !self.measuring_runs() || !lock(&self.queue).idle_drained() {
                self.feed_wait(&mut events, &mut events_open, None).await;
                continue;
            }
            if probe {
                // A pass starts once the user is quiet, like its jobs.
                self.wait_for_quiet().await;
                if !self.measuring_runs() {
                    continue;
                }
                self.probe_offline().await;
                self.forget_left();
                probe = false;
            }
            let offline = lock_offline(&self.offline).clone();
            match self
                .db
                .unmeasured_after(MEASURE_BATCH, cursor, &offline)
                .await
            {
                Ok(batch) if !batch.is_empty() => {
                    cursor.after = batch.last().copied();
                    // Paused or switched off during the fetch: dropped
                    // (resuming starts a new pass).
                    let m = lock_measuring(&self.measuring);
                    if m.runs() {
                        lock(&self.queue).push_idle(batch);
                        drop(m);
                        self.wake.notify_waiters();
                    }
                }
                Ok(_) if cursor.local => {
                    // Local libraries done; the others next.
                    cursor = MeasureCursor {
                        local: false,
                        after: None,
                    };
                }
                Ok(_) => {
                    self.report_measured(true).await;
                    self.feed_wait(&mut events, &mut events_open, Some(MEASURE_RECHECK))
                        .await;
                    cursor = MeasureCursor::START;
                    probe = true;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "looking for parts to measure failed");
                    self.feed_wait(&mut events, &mut events_open, Some(MEASURE_RECHECK))
                        .await;
                }
            }
        }
    }

    /// Waits until rung, until `timeout` (none: no limit), or until an
    /// event may bring new work (a scan finished, a library came back);
    /// keeps the offline libraries up to date meanwhile.
    async fn feed_wait(
        &self,
        events: &mut broadcast::Receiver<EngineEvent>,
        events_open: &mut bool,
        timeout: Option<Duration>,
    ) -> Woken {
        let sleep = async {
            match timeout {
                Some(t) => tokio::time::sleep(t).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = self.feed.notified() => return Woken::Rung,
                () = &mut sleep => return Woken::TimedOut,
                event = events.recv(), if *events_open => match event {
                    Ok(EngineEvent::LibraryOffline(id)) => {
                        {
                            let mut offline = lock_offline(&self.offline);
                            if !offline.contains(&id) {
                                offline.push(id);
                            }
                        }
                        // Its parts may be waiting in the lane: refill it
                        // from a new pass, which leaves them out.
                        let mut q = lock(&self.queue);
                        if !q.idle_drained() {
                            q.clear_idle();
                            self.new_pass.store(true, Ordering::Relaxed);
                            return Woken::Rung;
                        }
                    }
                    Ok(EngineEvent::LibraryOnline(id)) => {
                        lock_offline(&self.offline).retain(|l| *l != id);
                        self.new_pass.store(true, Ordering::Relaxed);
                        return Woken::Rung;
                    }
                    Ok(EngineEvent::ScanFinished { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => {
                        self.new_pass.store(true, Ordering::Relaxed);
                        return Woken::Rung;
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Closed) => *events_open = false,
                },
            }
        }
    }

    /// Finds which libraries' folders can't be reached now.
    async fn probe_offline(&self) {
        let libraries = match self.db.libraries().await {
            Ok(l) => l,
            Err(e) => {
                tracing::warn!(error = %e, "listing libraries to measure failed");
                return;
            }
        };
        let checks: Vec<_> = libraries
            .into_iter()
            .map(|l| {
                let check = crate::engine::folder_status(self.fs.clone(), l.path);
                (l.id, tokio::spawn(check))
            })
            .collect();
        let mut offline = Vec::new();
        for (id, check) in checks {
            if check.await.unwrap_or(crate::LibraryStatus::Offline) == crate::LibraryStatus::Offline
            {
                offline.push(id);
            }
        }
        *lock_offline(&self.offline) = offline;
    }

    /// Marks the measuring jobs that panicked as failed for their file's
    /// current version, so they aren't measured again until it changes.
    async fn mark_crashed_measures(&self) {
        let crashed = lock(&self.queue).take_crashed_measures();
        for id in crashed {
            self.crashed_measure(id).await;
        }
    }

    /// Marks part `id`, whose measuring job panicked, as failed for its
    /// file's current version.
    async fn crashed_measure(&self, id: PartId) {
        tracing::warn!(%id, "measuring a part panicked; not trying it again until it changes");
        let fp = match self.db.part_source(id).await {
            Ok(Some(src)) => src.fp_hash,
            Ok(None) => None,
            Err(e) => {
                tracing::warn!(%id, error = %e, "part lookup failed");
                None
            }
        };
        let settled = match fp {
            Some(fp) => match self.db.set_measure_failed(id, fp).await {
                Ok(()) => true,
                Err(e) => {
                    tracing::warn!(%id, error = %e, "storing a measuring failure failed");
                    false
                }
            },
            None => false,
        };
        self.note_measured(None, settled).await;
    }

    /// One turn of the idle lane: waits until the user has been quiet for
    /// `MEASURE_QUIET`, measures part `id`, then rests at least as long
    /// as the job took and at least `MEASURE_REST` (the lane stays taken
    /// meanwhile). A panic while measuring marks the part failed here; it
    /// never reaches the supervisor, so it can't stop the thumbnails.
    async fn measure_turn(&self, id: PartId) {
        self.wait_for_quiet().await;
        {
            let m = lock_measuring(&self.measuring);
            if !m.runs() {
                // Paused or switched off meanwhile: not started. Off
                // empties the lane, so the part only goes back if paused.
                if m.on {
                    lock(&self.queue).requeue_idle(id);
                }
                return;
            }
        }
        let started = tokio::time::Instant::now();
        let job = crate::supervise::catch_unwind(async {
            crate::fsx::faults::checkpoint_at(TaskName::Thumbnails, "measure");
            self.measure(id).await;
        });
        if job.await.is_err() {
            self.crashed_measure(id).await;
        }
        tokio::time::sleep(started.elapsed().max(MEASURE_REST)).await;
    }

    /// Returns once nothing was asked for in the last `MEASURE_QUIET`.
    async fn wait_for_quiet(&self) {
        loop {
            let Some(last) = *lock_activity(&self.activity) else {
                return;
            };
            let until = last + MEASURE_QUIET;
            if tokio::time::Instant::now() >= until {
                return;
            }
            tokio::time::sleep_until(until).await;
        }
    }

    /// One measuring job: loads part `id` under the shared budget and
    /// stores what it measured. A file that can't be read now (offline,
    /// changing) is left for the next pass; one that is broken, too large
    /// or unreadable as it stands is remembered as failed for this
    /// version of it.
    async fn measure(&self, id: PartId) {
        let src = match self.db.part_source(id).await {
            Ok(Some(src)) => src,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(%id, error = %e, "part lookup failed");
                return;
            }
        };
        if lock_offline(&self.offline).contains(&src.library_id) {
            // Went offline after the fetch: left for a later pass.
            return;
        }
        let weight = weight_of_source(&src).await;
        let (path, format, size, mtime_ns) = (src.path.clone(), src.format, src.size, src.mtime_ns);
        let result = budgeted_within(
            &self.budget,
            weight,
            MEASURE_MAX_MIB,
            u64::MAX,
            MEASURE,
            move |limits| {
                if !matches_scan(&path, size, mtime_ns) {
                    return Err(ThumbFailure::Unreadable);
                }
                let measured = measure_file(&path, format, limits);
                if !matches_scan(&path, size, mtime_ns) {
                    return Err(ThumbFailure::Unreadable);
                }
                measured
            },
        )
        .await;
        let (model, settled) = match result {
            Ok(m) => match self
                .db
                .set_measurements(id, src.fp_hash, m.dims, m.fit, m.triangles)
                .await
            {
                Ok(model) => (model, true),
                Err(e) => {
                    tracing::warn!(%id, error = %e, "storing part measurements failed");
                    (None, false)
                }
            },
            Err(ThumbFailure::Unreadable) if !self.unreadable_for_good(&src).await => (None, false),
            Err(reason) => {
                tracing::debug!(%id, ?reason, "part can't be measured");
                match src.fp_hash {
                    Some(fp) => match self.db.set_measure_failed(id, fp).await {
                        Ok(()) => (None, true),
                        Err(e) => {
                            tracing::warn!(%id, error = %e, "storing a measuring failure failed");
                            (None, false)
                        }
                    },
                    None => (None, false),
                }
            }
        };
        self.note_measured(model, settled).await;
    }

    /// Whether a part that couldn't be read stays unreadable as it is: its
    /// library is online and the file is still the one the scan saw (a
    /// permission error, an archive that can't be read). Then it is marked
    /// failed like a broken file; otherwise (offline, changing) it waits
    /// for the next pass.
    async fn unreadable_for_good(&self, src: &PartSource) -> bool {
        if lock_offline(&self.offline).contains(&src.library_id) {
            return false;
        }
        let (path, size, mtime_ns) = (src.path.clone(), src.size, src.mtime_ns);
        tokio::task::spawn_blocking(move || matches_scan(&path, size, mtime_ns))
            .await
            .unwrap_or(false)
    }

    /// Counts a finished measuring job (of `model`, when it measured a
    /// part; `settled` when the part no longer waits, measured or marked
    /// failed) and sends `Measured` when the last one is old enough.
    async fn note_measured(&self, model: Option<ModelId>, settled: bool) {
        {
            let mut m = self.measured.lock().unwrap_or_else(|p| p.into_inner());
            m.jobs += 1;
            if settled {
                m.left = m.left.map(|n| n.saturating_sub(1));
            }
            if let Some(model) = model
                && !m.models.contains(&model)
            {
                m.models.push(model);
            }
        }
        self.report_measured(false).await;
    }

    /// Drops the running count of parts left, at the start of a pass: the
    /// next `Measured` counts them again. Counting takes a while in a big
    /// library (0.45 s at 400k parts waiting), so it waits for the first
    /// job, which waits until the user is quiet.
    fn forget_left(&self) {
        self.measured.lock().unwrap_or_else(|p| p.into_inner()).left = None;
    }

    /// Counts the parts left to measure (offline libraries left out) and
    /// keeps the count for the `Measured` events.
    async fn count_left(&self) -> Option<u64> {
        let offline = lock_offline(&self.offline).clone();
        match self.db.unmeasured_count_except(&offline).await {
            Ok(n) => {
                self.measured.lock().unwrap_or_else(|p| p.into_inner()).left = Some(n);
                Some(n)
            }
            Err(e) => {
                tracing::warn!(error = %e, "counting parts to measure failed");
                None
            }
        }
    }

    /// Sends `Measured` with what measuring did since the last one: when
    /// `drained` (a pass found nothing more) if anything was done, else
    /// at most every `MEASURED_EVERY`.
    async fn report_measured(&self, drained: bool) {
        let (models, left) = {
            let mut m = self.measured.lock().unwrap_or_else(|p| p.into_inner());
            let now = tokio::time::Instant::now();
            let due = if drained {
                m.jobs > 0
            } else {
                m.sent
                    .is_none_or(|t| now.duration_since(t) >= MEASURED_EVERY)
            };
            if !due {
                return;
            }
            m.sent = Some(now);
            m.jobs = 0;
            // A drained pass counts again; between, the running count.
            let left = if drained { None } else { m.left };
            (std::mem::take(&mut m.models), left)
        };
        let left = match left {
            Some(n) => n,
            None => match self.count_left().await {
                Some(n) => n,
                None => return,
            },
        };
        let _ = self.events.send(EngineEvent::Measured { models, left });
    }
}

impl Inner {
    /// The whole thumbnail cache, every look version.
    fn root(&self) -> &Path {
        self.dir.parent().unwrap_or(&self.dir)
    }

    /// Trims the cache to its limit when something was written since the
    /// last check.
    async fn evict_if_needed(&self) {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let (root, limit) = (self.root().to_owned(), self.limit.load(Ordering::Relaxed));
        let freed = tokio::task::spawn_blocking(move || evict(&root, limit))
            .await
            .unwrap_or(0);
        if freed > 0 {
            tracing::info!(freed, limit, "trimmed the thumbnail cache");
        }
    }

    fn path_for(&self, key: &str, ext: &str) -> PathBuf {
        self.dir.join(&key[1..3]).join(format!("{key}.{ext}"))
    }

    /// The cached result for `key`: a thumbnail, a remembered failure, a
    /// remembered "no embedded thumbnail", or nothing yet.
    async fn cached(&self, key: &str) -> Option<Outcome> {
        let png = self.path_for(key, "png");
        let fail = self.path_for(key, "fail");
        tokio::task::spawn_blocking(move || {
            if png.is_file() {
                touch(&png);
                let kind = ThumbKind::of(&png);
                Some(Outcome::Ready(ThumbSource::File(png), kind))
            } else {
                std::fs::read_to_string(&fail)
                    .ok()
                    .map(|code| Outcome::Failed(ThumbFailure::from_code(&code)))
            }
        })
        .await
        .ok()
        .flatten()
    }

    fn paused(&self) -> std::sync::MutexGuard<'_, Option<tokio::time::Instant>> {
        self.paused_until.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Writes `bytes` under `key` with extension `ext`, atomically, and
    /// returns the file. While the cache is paused (see the module docs)
    /// nothing is tried and the result is [`Stored::Full`].
    async fn store(&self, key: &str, ext: &str, bytes: &Arc<[u8]>) -> Stored {
        let now = tokio::time::Instant::now();
        if self.paused().is_some_and(|until| now < until) {
            return Stored::Full;
        }
        let path = self.path_for(key, ext);
        let (p, b) = (path.clone(), bytes.clone());
        let written = tokio::task::spawn_blocking(move || {
            let dir = p
                .parent()
                .ok_or_else(|| std::io::Error::other("no cache folder"))?;
            std::fs::create_dir_all(dir)?;
            crate::fsx::durable_write(&p, &b, crate::fsx::Durability::Cache)
        })
        .await
        .unwrap_or_else(|e| Err(std::io::Error::other(e.to_string())));
        match written {
            Ok(()) => {
                self.dirty.store(true, Ordering::Relaxed);
                Stored::File(path)
            }
            Err(e) if crate::fsx::is_storage_full(&e) => {
                *self.paused() = Some(tokio::time::Instant::now() + CACHE_PAUSE);
                self.disk_full.report(self.root());
                Stored::Full
            }
            Err(e) => {
                tracing::debug!(path = %path.display(), error = %e, "cannot write to the thumbnail cache");
                Stored::Failed
            }
        }
    }

    /// Stores a rendered PNG: the cache file, or, while the disk is full,
    /// the PNG itself. `None` when the cache can't be written for another
    /// reason (as before the pause existed: no unbounded PNGs in memory
    /// for, say, a read-only cache).
    async fn keep(&self, key: &str, png: Vec<u8>) -> Option<ThumbSource> {
        let png: Arc<[u8]> = png.into();
        match self.store(key, "png", &png).await {
            Stored::File(path) => Some(ThumbSource::File(path)),
            Stored::Full => Some(ThumbSource::Memory(png)),
            Stored::Failed => None,
        }
    }

    /// Remembers a failure that will not go away until the file changes.
    async fn remember(&self, key: &str, reason: &ThumbFailure) {
        if *reason != ThumbFailure::Unreadable {
            let code: Arc<[u8]> = reason.code().as_bytes().into();
            self.store(key, "fail", &code).await;
        }
    }

    async fn part(&self, id: PartId) -> Outcome {
        match self.db.part_source(id).await {
            Ok(Some(src)) => self.part_from(&src).await,
            Ok(None) => Outcome::Gone,
            Err(e) => {
                tracing::warn!(%id, error = %e, "thumbnail lookup failed");
                Outcome::Failed(ThumbFailure::Unreadable)
            }
        }
    }

    /// A part's thumbnail: always our own render.
    async fn part_from(&self, src: &PartSource) -> Outcome {
        self.rendered(src).await
    }

    async fn rendered(&self, src: &PartSource) -> Outcome {
        let key = part_key(src);
        if let Some(hit) = self.cached(&key).await {
            return hit;
        }
        let weight = weight_of_source(src).await;
        let (path, format, material, gpu) =
            (src.path.clone(), src.format, src.material, self.gpu.clone());
        let (size, mtime_ns) = (src.size, src.mtime_ns);
        match budgeted(&self.budget, weight, u64::MAX, THUMBNAIL, move |limits| {
            // A file that is not what the scan saw (a copy in progress)
            // is not remembered as broken: the next rescan sees it whole.
            if !matches_scan(&path, size, mtime_ns) {
                return Err(ThumbFailure::Unreadable);
            }
            let rendered = render_part(&path, format, material, &gpu, limits);
            if !matches_scan(&path, size, mtime_ns) {
                return Err(ThumbFailure::Unreadable);
            }
            rendered
        })
        .await
        {
            Ok(r) => {
                if let Err(e) = self
                    .db
                    .set_measurements(src.id, src.fp_hash, r.dims, r.fit, r.triangles)
                    .await
                {
                    tracing::warn!(error = %e, "storing part measurements failed");
                }
                match self.keep(&key, r.png).await {
                    Some(source) => Outcome::Rendered(source, r.top),
                    None => Outcome::Failed(ThumbFailure::Unreadable),
                }
            }
            Err(reason) => {
                self.remember(&key, &reason).await;
                Outcome::Failed(reason)
            }
        }
    }

    async fn image(&self, img: &ImageSource) -> Outcome {
        let key = image_key(img);
        if let Some(hit) = self.cached(&key).await {
            return hit;
        }
        if img.size > MAX_IMAGE_BYTES {
            return Outcome::Failed(ThumbFailure::TooLarge);
        }
        let png = budgeted_image_file(&self.budget, img.path.clone(), img.size).await;
        match png {
            Ok(png) => match self.keep(&key, png).await {
                Some(source) => Outcome::Ready(source, ThumbKind::Image),
                None => Outcome::Failed(ThumbFailure::Unreadable),
            },
            Err(reason) => {
                self.remember(&key, &reason).await;
                Outcome::Failed(reason)
            }
        }
    }

    async fn model(&self, id: ModelId) -> Outcome {
        let sources = match self.db.model_sources(id).await {
            Ok(Some(s)) => s,
            Ok(None) => return Outcome::Gone,
            Err(e) => {
                tracing::warn!(%id, error = %e, "thumbnail lookup failed");
                return Outcome::Failed(ThumbFailure::Unreadable);
            }
        };
        self.cover(&sources).await
    }

    /// A model's cover: folder image, else a render.
    async fn cover(&self, s: &ModelSources) -> Outcome {
        if let Some(img) = best_image(&s.images)
            && let Outcome::Ready(source, kind) = self.image(img).await
        {
            return Outcome::Ready(source, kind);
        }
        // The first part that renders: a part saved in several formats
        // falls back to its next file when one can't be drawn.
        let mut last = Outcome::Failed(ThumbFailure::NoSource);
        for p in &s.parts {
            last = self.rendered(p).await;
            if !matches!(
                last,
                Outcome::Failed(
                    ThumbFailure::Invalid | ThumbFailure::NoSource | ThumbFailure::TooLarge
                )
            ) {
                break;
            }
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(n: u8) -> ThumbTarget {
        ThumbTarget::Model(ModelId(uuid::Uuid::from_bytes([n; 16])))
    }

    #[test]
    fn fit_of_uses_exact_bounds_without_object_boundaries() {
        // A reduced STL: the mesh is smaller than the true bounds.
        let mesh = printdex_mesh::Mesh {
            positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 2.0, 0.0]],
            object_starts: Vec::new(),
        };
        let bounds = printdex_mesh::Bounds {
            min: [0.0, 0.0, 0.0],
            max: [10.0, 30.0, 20.0],
        };
        assert_eq!(fit_of(&mesh, &bounds), [30.0, 20.0, 10.0]);
    }

    #[test]
    fn top_row_survives_a_short_pixel_buffer() {
        // Three bytes cannot hold one RGBA pixel; there is no alpha to read.
        let img = printdex_render::Image {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0],
        };
        assert_eq!(top_row(&img), 1);
        let img = printdex_render::Image {
            width: 1,
            height: 2,
            rgba: vec![0, 0, 0, 0, 1, 1, 1, 9],
        };
        assert_eq!(top_row(&img), 1);
    }

    #[test]
    fn visible_set_reorders_queue() {
        let mut q = Queue::default();
        q.set_visible([m(1), m(2), m(3)]);
        assert_eq!(q.next(), Some(m(1)));
        // Scrolled: 3 is now first, 2 left the screen, 1 is still running.
        q.set_visible([m(3), m(1), m(4), m(3)]);
        assert_eq!(q.pending(), vec![m(3), m(4)]);
        q.done(m(1));
        // A restart puts back what ran next to the job that panicked.
        q.set_visible([m(5), m(6), m(7)]);
        let (a, b) = (q.next().unwrap(), q.next().unwrap());
        q.crashed.insert(a);
        q.restart();
        assert_eq!(q.pending(), vec![b, m(7)]);
        assert!(q.running.is_empty() && q.crashed.is_empty());
        q.set_visible([m(1)]);
        assert_eq!(q.pending(), vec![m(1)]);
    }

    fn p(n: u8) -> PartId {
        PartId(uuid::Uuid::from_bytes([n; 16]))
    }

    #[test]
    fn idle_lane_waits_for_visible_work() {
        let mut q = Queue::default();
        q.push_idle([p(1), p(2)]);
        q.set_visible([m(1), m(2)]);
        assert_eq!(q.next(), Some(m(1)));
        assert_eq!(q.next(), Some(m(2)));
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(1))));
        // Not idle while measuring, so the cache isn't trimmed per job.
        assert!(!q.is_idle());
    }

    #[test]
    fn only_one_measure_runs_at_a_time() {
        let mut q = Queue::default();
        // Asking with nothing to do leaves the lane drained.
        assert_eq!(q.next(), None);
        assert!(q.idle_drained());
        q.push_idle([p(1), p(2)]);
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(1))));
        assert_eq!(q.next(), None, "one measuring job at a time");
        // Visible work still gets the other workers.
        q.set_visible([m(1)]);
        assert_eq!(q.next(), Some(m(1)));
        q.done(ThumbTarget::Measure(p(1)));
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(2))));
        q.done(ThumbTarget::Measure(p(2)));
        assert!(q.idle_drained());
        // Held (paused or switched off): nothing measured.
        q.push_idle([p(3)]);
        q.hold_idle(true);
        assert_eq!(q.next(), None);
        q.hold_idle(false);
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(3))));
    }

    #[test]
    fn set_visible_keeps_idle_lane() {
        let mut q = Queue::default();
        q.push_idle([p(1), p(2)]);
        q.set_visible([m(1), ThumbTarget::Measure(p(9))]);
        q.set_visible([m(2)]);
        assert_eq!(q.pending(), vec![m(2)], "measuring is never visible work");
        assert_eq!(q.next(), Some(m(2)));
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(1))));
        q.done(ThumbTarget::Measure(p(1)));
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(2))));
    }

    #[test]
    fn requeued_measure_runs_first() {
        let mut q = Queue::default();
        q.push_idle([p(1), p(2)]);
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(1))));
        // Paused before it started: back to the front.
        q.requeue_idle(p(1));
        q.done(ThumbTarget::Measure(p(1)));
        assert!(!q.idle_drained());
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(1))));
    }

    #[test]
    fn restart_drops_crashed_measure() {
        let mut q = Queue::default();
        q.push_idle([p(1), p(2)]);
        q.set_visible([m(1)]);
        let (a, b) = (q.next().unwrap(), q.next().unwrap());
        assert_eq!(b, ThumbTarget::Measure(p(1)));
        // The measuring job panicked; the visible one ran next to it.
        q.crashed.insert(b);
        q.restart();
        assert_eq!(q.take_crashed_measures(), vec![p(1)]);
        assert!(q.take_crashed_measures().is_empty());
        assert_eq!(q.pending(), vec![a]);
        assert_eq!(q.next(), Some(a));
        assert_eq!(q.next(), Some(ThumbTarget::Measure(p(2))));

        // A measuring job next to the one that panicked runs again.
        let mut q = Queue::default();
        q.push_idle([p(1), p(2)]);
        q.set_visible([m(1)]);
        let (a, b) = (q.next().unwrap(), q.next().unwrap());
        q.crashed.insert(a);
        q.restart();
        assert!(q.take_crashed_measures().is_empty());
        assert_eq!(q.next(), Some(b));
    }

    #[test]
    fn budget_weights() {
        assert_eq!(weight(PrintableFormat::Stl, 10), 1);
        assert_eq!(weight(PrintableFormat::Stl, 300 << 20), 450);
        assert_eq!(weight(PrintableFormat::ThreeMf, 1 << 30), BUDGET_MIB);
    }

    #[test]
    fn threemf_weight_uses_uncompressed_size() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bomb.3mf");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        w.start_file("3D/3dmodel.model", opts).unwrap();
        w.write_all(b"<model><!--").unwrap();
        let zeros = vec![b'0'; 1 << 20];
        for _ in 0..200 {
            w.write_all(&zeros).unwrap();
        }
        w.write_all(b"--></model>").unwrap();
        w.finish().unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        assert!(size < 1 << 20, "compressed to {size} bytes");
        assert!(weight_of(PrintableFormat::ThreeMf, &path, size) >= 200);
        // Unreadable archives fall back to six times the file size.
        let junk = dir.path().join("junk.3mf");
        std::fs::write(&junk, vec![7u8; 3 << 20]).unwrap();
        assert_eq!(weight_of(PrintableFormat::ThreeMf, &junk, 3 << 20), 18);
        assert_eq!(weight_of(PrintableFormat::Stl, &junk, 10), 1);
    }

    fn twelve_triangle_stl(dir: &Path) -> PathBuf {
        let mut m = printdex_mesh::Mesh::default();
        for _ in 0..12 {
            m.positions
                .extend_from_slice(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 1.0]]);
        }
        let mut bytes = vec![0u8; 80];
        bytes.extend_from_slice(&12u32.to_le_bytes());
        for t in m.positions.chunks(3) {
            bytes.extend_from_slice(&[0u8; 12]);
            for p in t {
                for v in p {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            bytes.extend_from_slice(&[0u8; 2]);
        }
        let path = dir.join("twelve.stl");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn preview_refuses_over_viewer_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = twelve_triangle_stl(dir.path());
        let build = |cap| {
            build_preview(
                &path,
                PrintableFormat::Stl,
                printdex_render::Material::Unknown,
                printdex_mesh::PREVIEW_TRIANGLES,
                budget_limits(1, cap, VIEWER),
            )
        };
        // Past the cap the file is reduced (#208), but this cap leaves too
        // little memory for a preview with any triangles in it.
        assert_eq!(build(11).unwrap_err(), ThumbFailure::TooLarge);
        assert_eq!(build(VIEWER_MAX_TRIANGLES).unwrap().triangles, 12);
        // The permit bounds it too: one MiB holds 13107 triangles at the
        // viewer's 80 bytes each (load plus decimation).
        assert_eq!(
            budget_limits(1, VIEWER_MAX_TRIANGLES, VIEWER).max_triangles,
            13_107
        );
        assert_eq!(
            budget_limits(BUDGET_MIB, VIEWER_MAX_TRIANGLES, VIEWER),
            printdex_mesh::Limits::for_bytes_with(u64::from(BUDGET_MIB) << 20, 80)
        );
    }

    #[test]
    fn each_use_counts_its_own_working_memory() {
        // A thumbnail holds the mesh and the renderer's vertex buffer:
        // 100 bytes per triangle, so one MiB allows 10485 triangles.
        assert_eq!(budget_limits(1, u64::MAX, THUMBNAIL).max_triangles, 10_485);
        // Its permit grows to match: a file weighed at 48 MiB of mesh
        // takes 100 MiB for a thumbnail and 80 MiB for the viewer.
        assert_eq!(permit_for(48, THUMBNAIL), 100);
        assert_eq!(permit_for(48, VIEWER), 80);
        assert_eq!(permit_for(BUDGET_MIB, THUMBNAIL), BUDGET_MIB);
        assert_eq!(permit_for(1, THUMBNAIL), 3);
    }

    /// An OBJ grid of `2 * (n - 1)^2` triangles written the way common
    /// exporters write one: six decimals, plain `f a b c` faces.
    fn obj_grid(dir: &Path, n: usize) -> PathBuf {
        use std::fmt::Write as _;
        let mut s = String::new();
        for y in 0..n {
            for x in 0..n {
                let (fx, fy) = (x as f64 * 0.137 - 30.0, y as f64 * 0.113 - 25.0);
                let z = (fx * 0.2).sin() * (fy * 0.3).cos() * 4.0;
                writeln!(s, "v {fx:.6} {fy:.6} {z:.6}").unwrap();
            }
        }
        for y in 0..n - 1 {
            for x in 0..n - 1 {
                let a = y * n + x + 1;
                let (b, c, d) = (a + 1, a + n, a + n + 1);
                writeln!(s, "f {a} {b} {d}\nf {a} {d} {c}").unwrap();
            }
        }
        let path = dir.join("grid.obj");
        std::fs::write(&path, s).unwrap();
        path
    }

    #[test]
    fn typical_obj_loads_at_its_first_permit() {
        let dir = tempfile::tempdir().unwrap();
        let path = obj_grid(dir.path(), 501);
        let size = std::fs::metadata(&path).unwrap().len();
        let permit = permit_for(weight(PrintableFormat::Obj, size), THUMBNAIL);
        let limits = budget_limits(permit, u64::MAX, THUMBNAIL);
        let mesh = load_mesh(&path, PrintableFormat::Obj, limits).unwrap();
        assert_eq!(mesh.triangles(), 500_000);
    }

    /// The zip directory's size is read from the end record alone, so a
    /// 3MF with a huge directory isn't listed before its permit (#208).
    #[test]
    fn zip_directory_size_comes_from_the_end_record() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.3mf");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        for i in 0..3 {
            zip.start_file(
                format!("3D/{i}.model"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(b"<model/>").unwrap();
        }
        zip.finish().unwrap();
        let mut f = std::fs::File::open(&path).unwrap();
        let size = zip_directory_bytes(&mut f).unwrap();
        // Three entries of 46 bytes plus the 10-byte names.
        assert_eq!(size, 3 * (46 + 10));
        assert!(threemf_model_bytes(&path).is_some());
        std::fs::write(dir.path().join("b.3mf"), b"not a zip").unwrap();
        let mut f = std::fs::File::open(dir.path().join("b.3mf")).unwrap();
        assert_eq!(zip_directory_bytes(&mut f), None);
    }

    /// An image the PNG encoder refuses is an invalid thumbnail, not a
    /// panic (#165).
    #[test]
    fn unencodable_image_is_invalid() {
        assert_eq!(
            encode(image::RgbaImage::new(0, 0)).unwrap_err(),
            ThumbFailure::Invalid
        );
        assert!(encode(image::RgbaImage::new(2, 2)).is_ok());
    }

    /// A file rewritten in place to the same size is still noticed by its
    /// modified time (#208).
    #[test]
    fn matches_scan_sees_an_mtime_only_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part.stl");
        std::fs::write(&path, b"0123456789").unwrap();
        let meta = std::fs::metadata(&path).unwrap();
        let mtime = crate::time::system_time_to_ns(meta.modified().unwrap());
        assert!(matches_scan(&path, 10, mtime));
        assert!(!matches_scan(&path, 11, mtime), "size differs");
        let later = meta.modified().unwrap() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(!matches_scan(&path, 10, mtime), "same size, new time");
        assert!(!matches_scan(&dir.path().join("gone.stl"), 10, mtime));
    }

    /// A binary STL past the triangle limit is reduced rather than
    /// refused, keeping its exact size and own triangle count (#208).
    #[test]
    fn stl_past_the_limit_is_reduced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dense.stl");
        let n = 200u32;
        let mut bytes = vec![0u8; 80];
        bytes.extend_from_slice(&(2 * n * n).to_le_bytes());
        for x in 0..n {
            for y in 0..n {
                let (x0, y0) = (x as f32, y as f32);
                let quad = [
                    [
                        [x0, y0, 0.0],
                        [x0 + 1.0, y0, 0.0],
                        [x0 + 1.0, y0 + 1.0, 0.0],
                    ],
                    [
                        [x0, y0, 0.0],
                        [x0 + 1.0, y0 + 1.0, 0.0],
                        [x0, y0 + 1.0, 0.0],
                    ],
                ];
                for tri in quad {
                    bytes.extend_from_slice(&[0u8; 12]);
                    for v in tri.iter().flatten() {
                        bytes.extend_from_slice(&v.to_le_bytes());
                    }
                    bytes.extend_from_slice(&[0u8; 2]);
                }
            }
        }
        std::fs::write(&path, bytes).unwrap();
        let limits = printdex_mesh::Limits {
            max_triangles: 10_000,
            ..printdex_mesh::Limits::default()
        };
        assert!(matches!(
            load_mesh(&path, PrintableFormat::Stl, limits),
            Err(ThumbFailure::TooLarge)
        ));
        let (mesh, bounds, triangles) =
            load_or_reduce(&path, PrintableFormat::Stl, limits, 2_000).unwrap();
        assert_eq!(triangles, 80_000);
        assert_eq!(bounds.size(), [200.0, 200.0, 0.0]);
        assert!(
            mesh.triangles() > 0 && mesh.triangles() <= 2_000,
            "{}",
            mesh.triangles()
        );
    }

    #[tokio::test]
    async fn underweighted_load_retries_with_the_whole_budget() {
        let budget = Arc::new(Semaphore::new(BUDGET_MIB as usize));
        let full = budget_limits(BUDGET_MIB, u64::MAX, THUMBNAIL).max_triangles;
        // Needs more than one MiB holds: retried once with everything.
        let need = |n: u64| {
            move |l: printdex_mesh::Limits| {
                if l.max_triangles >= n {
                    Ok(l.max_triangles)
                } else {
                    Err(ThumbFailure::TooLarge)
                }
            }
        };
        assert_eq!(
            budgeted(&budget, 1, u64::MAX, THUMBNAIL, need(100_000)).await,
            Ok(full)
        );
        // More than the whole budget holds stays too large.
        assert_eq!(
            budgeted(&budget, 1, u64::MAX, THUMBNAIL, need(full + 1)).await,
            Err(ThumbFailure::TooLarge)
        );
        // A cap the first permit already reaches is not retried.
        assert_eq!(
            budgeted(&budget, 1, 10, THUMBNAIL, need(11)).await,
            Err(ThumbFailure::TooLarge)
        );
        assert_eq!(budget.available_permits(), BUDGET_MIB as usize);
    }

    #[tokio::test]
    async fn measuring_never_holds_more_than_its_share() {
        let budget = Arc::new(Semaphore::new(BUDGET_MIB as usize));
        let cap = budget_limits(MEASURE_MAX_MIB, u64::MAX, MEASURE).max_triangles;
        // Reports the limits it got and what the budget had left meanwhile.
        let b = budget.clone();
        let seen = move |n: u64| {
            let b = b.clone();
            move |l: printdex_mesh::Limits| {
                if l.max_triangles >= n {
                    Ok((l.max_triangles, b.available_permits()))
                } else {
                    Err(ThumbFailure::TooLarge)
                }
            }
        };
        // Underweighted: retried, but only up to the measuring share.
        let (got, left) =
            budgeted_within(&budget, 1, MEASURE_MAX_MIB, u64::MAX, MEASURE, seen(cap))
                .await
                .unwrap();
        assert_eq!(got, cap);
        assert_eq!(left, (BUDGET_MIB - MEASURE_MAX_MIB) as usize);
        // Heavier than the share: starts at the share, never escalates.
        assert_eq!(
            budgeted_within(
                &budget,
                BUDGET_MIB,
                MEASURE_MAX_MIB,
                u64::MAX,
                MEASURE,
                seen(cap + 1)
            )
            .await,
            Err(ThumbFailure::TooLarge)
        );
        assert_eq!(budget.available_permits(), BUDGET_MIB as usize);
    }

    #[tokio::test]
    async fn dropped_load_keeps_its_permit_until_the_job_ends() {
        let budget = Arc::new(Semaphore::new(BUDGET_MIB as usize));
        let (started_tx, started) = std::sync::mpsc::channel::<()>();
        let (finish, finish_rx) = std::sync::mpsc::channel::<()>();
        let finish_rx = std::sync::Mutex::new(finish_rx);
        let started_tx = std::sync::Mutex::new(started_tx);
        let b = budget.clone();
        let task = tokio::spawn(async move {
            budgeted(&b, 10, u64::MAX, THUMBNAIL, move |_| {
                let _ = started_tx.lock().unwrap().send(());
                let _ = finish_rx.lock().unwrap().recv();
                Ok(())
            })
            .await
        });
        tokio::task::spawn_blocking(move || started.recv().unwrap())
            .await
            .unwrap();
        // The viewer aborts a load when the selection changes.
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        let held = BUDGET_MIB as usize - permit_for(10, THUMBNAIL) as usize;
        assert_eq!(
            budget.available_permits(),
            held,
            "freed while still parsing"
        );
        finish.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while budget.available_permits() != BUDGET_MIB as usize {
            assert!(std::time::Instant::now() < deadline, "never given back");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    #[tokio::test]
    async fn dropped_image_decode_keeps_its_permit_until_the_job_ends() {
        let budget = Arc::new(Semaphore::new(BUDGET_MIB as usize));
        let (started_tx, started) = std::sync::mpsc::channel::<()>();
        let (finish, finish_rx) = std::sync::mpsc::channel::<()>();
        let b = budget.clone();
        let task = tokio::spawn(async move {
            budgeted_image(&b, (4000, 3000), 0, move || {
                let _ = started_tx.send(());
                let _ = finish_rx.recv();
                Err(ThumbFailure::Invalid)
            })
            .await
        });
        tokio::task::spawn_blocking(move || started.recv().unwrap())
            .await
            .unwrap();
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert!(
            budget.available_permits() < BUDGET_MIB as usize,
            "freed while decoding"
        );
        finish.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while budget.available_permits() != BUDGET_MIB as usize {
            assert!(std::time::Instant::now() < deadline, "never given back");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    fn png_header(w: u32, h: u32) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            let mut c = !0u32;
            for &b in data {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 == 1 {
                        (c >> 1) ^ 0xEDB8_8320
                    } else {
                        c >> 1
                    };
                }
            }
            !c
        }
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend(w.to_be_bytes());
        ihdr.extend(h.to_be_bytes());
        ihdr.extend([8, 6, 0, 0, 0]);
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        out.extend(&ihdr);
        out.extend(crc(&ihdr).to_be_bytes());
        // The decoder reads up to the first IDAT before reporting a size.
        let idat = b"IDAT".to_vec();
        out.extend([0, 0, 0, 0]);
        out.extend(&idat);
        out.extend(crc(&idat).to_be_bytes());
        out
    }

    #[tokio::test]
    async fn image_decode_takes_budget_by_pixels() {
        assert_eq!(image_weight(16_000, 16_000), BUDGET_MIB);
        assert_eq!(image_weight(1, 1), 1);
        assert!(image_weight(4000, 3000) > 40 && image_weight(4000, 3000) < 60);
        let bytes = png_header(16_000, 16_000);
        assert_eq!(image_dimensions(Cursor::new(&bytes)), Ok((16_000, 16_000)));
        // Another load holds some budget: the huge image must wait for it.
        let budget = Arc::new(Semaphore::new(BUDGET_MIB as usize));
        let held = budget.acquire_many(1).await.unwrap();
        let waiting = budgeted_image_bytes(&budget, bytes.clone());
        let timed = tokio::time::timeout(std::time::Duration::from_millis(100), waiting).await;
        assert!(timed.is_err(), "decode started without its permits");
        assert_eq!(budget.available_permits(), BUDGET_MIB as usize - 1);
        drop(held);
        // With the budget free it acquires, fails to decode the truncated
        // data, and gives every permit back.
        assert_eq!(
            budgeted_image_bytes(&budget, bytes).await,
            Err(ThumbFailure::Invalid)
        );
        assert_eq!(budget.available_permits(), BUDGET_MIB as usize);
    }

    async fn service(dir: &Path) -> ThumbnailService {
        let db = Db::open(&dir.join("t.db")).await.unwrap();
        let (tx, _) = broadcast::channel(8);
        ThumbnailService::start(
            db,
            tx.clone(),
            dir,
            Arc::new(DiskFullNotice::new(tx)),
            Arc::new(crate::fs::RealFs),
        )
    }

    fn png_file(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        path
    }

    async fn stays_pending_until_released<T>(
        svc: &ThumbnailService,
        fut: impl std::future::Future<Output = T>,
    ) -> T {
        let all = svc.inner.budget.acquire_many(BUDGET_MIB).await.unwrap();
        let mut fut = Box::pin(fut);
        let early = tokio::time::timeout(std::time::Duration::from_millis(200), &mut fut).await;
        assert!(early.is_err(), "decoded without holding budget permits");
        drop(all);
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), fut)
            .await
            .unwrap();
        assert_eq!(svc.inner.budget.available_permits(), BUDGET_MIB as usize);
        out
    }

    #[tokio::test]
    async fn image_thumbnail_waits_for_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let svc = service(dir.path()).await;
        let path = png_file(dir.path(), "a.png");
        let src = ImageSource {
            size: std::fs::metadata(&path).unwrap().len(),
            path,
            rel_path: "a.png".into(),
            mtime_ns: 1,
        };
        let out = stays_pending_until_released(&svc, svc.inner.image(&src)).await;
        assert!(matches!(out, Outcome::Ready(..)));
    }

    #[test]
    fn image_read_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("big.bin");
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(MAX_IMAGE_BYTES + 10).unwrap();
        assert_eq!(read_image_capped(&path), Err(ThumbFailure::TooLarge));
    }

    #[tokio::test]
    async fn budget_limits_concurrent_bytes() {
        let budget = Semaphore::new(BUDGET_MIB as usize);
        let big = weight(PrintableFormat::Stl, 300 << 20);
        let a = budget.acquire_many(big).await.unwrap();
        assert!(
            budget.try_acquire_many(big).is_err(),
            "two 300 MB STLs at once"
        );
        assert!(budget.try_acquire_many(1).is_ok(), "small files still run");
        drop(a);
        assert!(budget.try_acquire_many(big).is_ok());
    }

    fn img(rel: &str) -> ImageSource {
        ImageSource {
            path: PathBuf::from(rel),
            rel_path: rel.into(),
            size: 1,
            mtime_ns: 1,
        }
    }

    #[test]
    fn cover_image_prefers_names_that_say_so() {
        let imgs = [img("a/build.jpg"), img("a/Cover.PNG"), img("a/z.png")];
        assert_eq!(best_image(&imgs).unwrap().rel_path, "a/Cover.PNG");
        assert_eq!(best_image(&imgs[..1]).unwrap().rel_path, "a/build.jpg");
        assert!(best_image(&[]).is_none());
    }

    #[test]
    fn part_key_follows_content_not_path() {
        let a = PartSource {
            id: PartId::new(),
            library_id: LibraryId::new(),
            path: "/x/a.stl".into(),
            format: PrintableFormat::Stl,
            size: 10,
            mtime_ns: 5,
            fp_hash: Some(99),
            material: printdex_render::Material::Unknown,
        };
        let mut b = a.clone();
        b.path = "/y/moved.stl".into();
        b.mtime_ns = 6;
        assert_eq!(part_key(&a), part_key(&b));
        b.fp_hash = Some(100);
        assert_ne!(part_key(&a), part_key(&b));
    }

    #[test]
    fn cache_key_includes_material() {
        let a = PartSource {
            id: PartId::new(),
            library_id: LibraryId::new(),
            path: "/x/a.stl".into(),
            format: PrintableFormat::Stl,
            size: 10,
            mtime_ns: 5,
            fp_hash: Some(99),
            material: printdex_render::Material::Unknown,
        };
        let petg = PartSource {
            material: printdex_render::Material::Petg,
            ..a.clone()
        };
        let asa = PartSource {
            material: printdex_render::Material::Asa,
            ..a.clone()
        };
        let base = "p000000000000000a0000000000000063";
        // Unknown is drawn in natural filament now, under its own key, so
        // the grey renders cached before the change are not reused.
        assert_eq!(part_key(&a), format!("{base}-nat"));
        assert_eq!(part_key(&petg), format!("{base}-petg"));
        assert_eq!(part_key(&asa), format!("{base}-asa"));
    }
}
