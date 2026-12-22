//! Engine events, published on a broadcast channel.

use std::path::PathBuf;
use std::sync::Arc;

use crate::backup::{Attention, BackupKind, SnapshotInfo};
use crate::db::Library;
use crate::error::CoreError;
use crate::ids::{LibraryId, ModelId};
use crate::scan::ScanSummary;
use crate::supervise::TaskName;
use crate::thumbs::{ThumbFailure, ThumbKind, ThumbTarget};

/// Where a ready thumbnail's PNG is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThumbSource {
    /// A file in the thumbnail cache.
    File(PathBuf),
    /// The encoded PNG itself: the cache could not be written (a full disk
    /// pauses it), so the thumbnail is only delivered, not kept.
    Memory(Arc<[u8]>),
}

/// Stage of a running scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanPhase {
    Walking,
    Fingerprinting,
    Writing,
}

/// Something that changed in the engine.
#[derive(Clone, Debug)]
pub enum EngineEvent {
    LibraryAdded(Library),
    LibraryRemoved(LibraryId),
    LibraryRenamed(Library),
    ScanStarted {
        library: LibraryId,
    },
    ScanProgress {
        library: LibraryId,
        phase: ScanPhase,
        done: u64,
        total: u64,
    },
    ScanFinished {
        library: LibraryId,
        summary: ScanSummary,
    },
    ScanFailed {
        library: LibraryId,
        error: Arc<CoreError>,
    },
    /// A thumbnail is ready: a PNG in the cache, or in memory while the
    /// cache can't be written (see [`ThumbSource`]).
    ThumbnailReady {
        target: ThumbTarget,
        source: ThumbSource,
        kind: ThumbKind,
        /// Set when the thumbnail was just rendered rather than found in
        /// the cache (the app plays the print-in then): where the model's
        /// top edge is, as a fraction of the image height from the top.
        print_in: Option<f32>,
    },
    /// What the user wrote about a model changed (tags, notes, recipe,
    /// print log…).
    ModelDataChanged(ModelId),
    /// The list of tags or collections changed (names or counts).
    OrganizeChanged,
    /// The filament drawer changed (filaments, spools, weigh-ins, usage).
    FilamentChanged,
    /// Printers or their maintenance jobs, done records or readings changed.
    PrintersChanged,
    /// The print queue or a favourite changed.
    QueueChanged,
    /// Slicer preset history changed (new versions, deletions, folders).
    PresetsChanged,
    /// Something happened to slicer presets the user should look at
    /// (sent once, when the alert opens).
    PresetAlert(crate::db::presets::AlertRow),
    /// A missing model was forgotten.
    ModelForgotten(ModelId),
    /// A file action (rename, move, trash) finished or was undone.
    FileOpDone(crate::file_ops::OpSummary),
    /// A scan found sidecars written by another Printdex install.
    SidecarForeign {
        library: LibraryId,
    },
    /// A library's settings changed (sidecars, change detection).
    LibraryChanged(Library),
    /// The monitor reached a library's folder (first check, or it came back).
    LibraryOnline(LibraryId),
    /// The monitor could not reach a library's folder.
    LibraryOffline(LibraryId),
    /// Background measuring stored fit sizes: `models` have a part
    /// measured since the last such event, `left` parts are still waiting
    /// (offline libraries left out). Sent at most every 2 s while
    /// measuring, and when a pass finds nothing more.
    Measured {
        models: Vec<ModelId>,
        left: u64,
    },
    /// No thumbnail for `target`.
    ThumbnailFailed {
        target: ThumbTarget,
        reason: ThumbFailure,
    },
    BackupStarted {
        kind: BackupKind,
    },
    /// Bytes read so far of a backup (or written, of a restore).
    BackupProgress {
        kind: BackupKind,
        done: u64,
        total: u64,
    },
    BackupFinished {
        kind: BackupKind,
        /// The new snapshot (none for prune and check).
        snapshot: Option<SnapshotInfo>,
    },
    BackupFailed {
        kind: BackupKind,
        error: Arc<CoreError>,
    },
    /// What needs the user's attention now (empty: all is well).
    BackupNeedsAttention(Vec<Attention>),
    SyncStarted {
        space: i64,
    },
    SyncFinished {
        space: i64,
        /// Records this install published.
        sent: usize,
        /// Records taken from other installs.
        applied: usize,
    },
    SyncFailed {
        space: i64,
        error: Arc<CoreError>,
    },
    /// Models another install has that this computer doesn't (yet).
    SyncParked {
        space: i64,
        count: usize,
    },
    /// A background writer (sidecars, thumbnail cache) hit a full disk.
    /// `path` is the folder it writes to (a library root, the thumbnail
    /// cache, the database file). Sent at most once per 10 minutes per
    /// folder (not per volume: two folders on one disk can each send it);
    /// the writer keeps its work and finishes once there is space.
    DiskFull {
        path: PathBuf,
    },
    /// A background task panicked repeatedly and was stopped for the rest
    /// of the session.
    TaskStopped(TaskName),
}
