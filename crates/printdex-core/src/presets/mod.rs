//! Slicer presets (slicer presets design): where Bambu Studio and
//! OrcaSlicer keep user presets, reading them, the `.info` file a restore
//! writes, the change list between versions, and the rules for thinning
//! history and raising alerts. Everything here is pure: no database and,
//! except [`store`], no disk.

pub mod diff;
pub mod parse;
pub mod paths;
pub mod rules;

pub use diff::{Change, change_list};
pub use parse::{InfoFile, PresetMeta, parse_info, parse_preset, restored_info};
pub use paths::{DetectedRoot, Os, PresetKind, Slicer, candidate_roots, slicer_of_folder};
pub use rules::{left_behind, mass_deleted, running_slicers, thin};

/// Preset files larger than this are skipped (real presets are a few KB).
pub const MAX_PRESET_BYTES: u64 = 4 * 1024 * 1024;
