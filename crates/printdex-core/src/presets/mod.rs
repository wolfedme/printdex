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

pub mod store;

use std::collections::BTreeSet;
use std::path::PathBuf;

/// Where the engine looks for slicer config folders, and (tests) which
/// slicers count as running.
#[derive(Clone, Debug)]
pub struct PresetEnv {
    pub home: Option<PathBuf>,
    /// `%APPDATA%` on Windows.
    pub appdata: Option<PathBuf>,
    pub os: Os,
    /// `None`: ask the OS which slicers run. `Some`: this set (tests).
    pub running: Option<BTreeSet<Slicer>>,
}

impl Default for PresetEnv {
    fn default() -> Self {
        PresetEnv {
            home: directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()),
            appdata: std::env::var_os("APPDATA").map(PathBuf::from),
            os: Os::current(),
            running: None,
        }
    }
}
