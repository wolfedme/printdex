//! Printdex engine: libraries, scanning, fingerprints, database and search.
//!
//! This crate has no UI dependencies. The desktop app and the `printdex` CLI
//! both drive it through the [`Engine`] handle.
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

pub mod advice;
mod advice_api;
pub mod backup;
pub mod cpu;
pub mod db;
pub mod diagnostics;
pub mod disk_full;
pub mod engine;
pub mod error;
pub mod events;
pub mod filament;
mod filament_api;
pub mod file_ops;
pub mod fingerprint;
pub mod fit;
pub mod fs;
pub mod fsx;
pub mod grouping;
pub mod identity;
pub mod ids;
pub mod maintenance;
mod maintenance_api;
pub mod model_data;
pub mod monitor;
pub mod paths;
pub mod photos;
pub mod places;
pub mod presets;
pub mod presets_api;
pub mod queue;
mod queue_api;
pub mod scan;
pub mod sections;
pub mod sidecar;
mod sliced_api;
mod supervise;
pub mod sync;
pub mod thumbs;
pub mod time;
mod user_data;
pub mod volume;
pub mod walk;

pub use advice_api::Advice;
pub use db::{
    AssetInfo, ChangeMode, FolderCount, Grouping, Library, LibraryKind, ModelDetail, ModelHit,
    ModelRef, PartInfo, RecipeFacts, Scope, SearchFilter, SearchRefs, Section, SkippedFile, Smart,
    SmartCounts, SortOrder, Stats, format_number, preview_ramp,
};
pub use engine::{Engine, LibraryStatus};
pub use error::{BackupError, CoreError, PlaceError, Result, SyncError};
pub use events::{EngineEvent, ScanPhase, ThumbSource};
pub use filament::{
    EventKind, Filament, FilamentView, Spool, SpoolEvent, SpoolUse, SpoolView, StockRule,
};
pub use filament_api::PrefillRow;
pub use file_ops::{CAN_RESTORE, OpKind, OpState, OpSummary};
pub use fit::{FitState, Volume, model_state, part_fits, summary};
pub use grouping::ModelKind;
pub use ids::{
    AssetId, AttemptId, CollectionId, DoneId, FilamentId, JobId, LibraryId, ModelId, PartId,
    PhotoId, PrinterId, ReadingId, SpoolEventId, SpoolId, TagId,
};
pub use maintenance_api::{
    DurationSource, HistoryEntry, JobView, LastMaintained, Maintenance, NewlyDue, PrinterView,
    UnaddedPrinter,
};
pub use model_data::{
    Adhesion, Attempt, AttemptResult, CollectionInfo, LastPrint, Material, ModelData, NewAttempt,
    PartOverride, PhotoRef, PrintSettings, Recipe, RecipeNote, SlicedRef, Supports, TagCount,
};
pub use monitor::{Monitor, MonitorConfig, WatchMode};
pub use queue::{
    DONE_KEEP_MS, Place, QueueBatch, QueueEntry, QueueMark, QueueOptions, QueueSnapshot, Queued,
};
pub use queue_api::{MaterialStock, QueueItem, QueueLine};
pub use scan::ScanSummary;
pub use sections::{SectionKey, natural_cmp, scope_root, section_key};
pub use sliced_api::{SlicedChoice, SlicedSource, SourcePath};
pub use supervise::TaskName;
pub use thumbs::{
    DEFAULT_CACHE_LIMIT, Detail, MeasurePause, Preview, THUMB_HEIGHT, THUMB_WIDTH, ThumbFailure,
    ThumbKind, ThumbTarget, ThumbnailService,
};
pub use walk::{PrintableFormat, SkipReason};

/// Version of the engine crate.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_set() {
        assert!(!VERSION.is_empty());
    }
}
