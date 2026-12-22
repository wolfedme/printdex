//! printdex-core integration tests, built as one binary: each test file
//! used to link the whole engine (rustic, OpenDAL, sqlx) on its own (#104).

mod advice;
mod backup_config;
mod backup_data;
mod backup_models;
mod backup_repo;
mod backup_restore;
mod backup_scheduler;
mod bad_files;
mod bulk_edits;
mod chaos;
mod disk_full;
mod engine;
mod filament;
mod file_ops;
mod first_scan;
mod fit;
mod ftps;
mod identity;
mod maintenance;
mod monitor;
mod open;
mod part_columns;
mod photos_bounds;
mod presets;
mod prints;
mod queue;
mod rescan;
mod scoped_rescan;
mod sidecar_values;
mod sidecars;
mod sliced;
mod sliced_merge;
mod supervise;
mod sync;
mod thumbs;
