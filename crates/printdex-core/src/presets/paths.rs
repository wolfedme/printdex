//! Where slicers keep their config folders, per OS.

use std::path::{Path, PathBuf};

/// A slicer whose user presets Printdex captures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Slicer {
    BambuStudio,
    OrcaSlicer,
}

impl Slicer {
    pub const ALL: [Slicer; 2] = [Slicer::BambuStudio, Slicer::OrcaSlicer];

    /// The value stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            Slicer::BambuStudio => "bambu_studio",
            Slicer::OrcaSlicer => "orca_slicer",
        }
    }

    pub fn parse(s: &str) -> Option<Slicer> {
        Slicer::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// The name people know it by.
    pub fn display(self) -> &'static str {
        match self {
            Slicer::BambuStudio => "Bambu Studio",
            Slicer::OrcaSlicer => "OrcaSlicer",
        }
    }

    /// The config folder's own name.
    fn folder(self) -> &'static str {
        match self {
            Slicer::BambuStudio => "BambuStudio",
            Slicer::OrcaSlicer => "OrcaSlicer",
        }
    }

    fn flatpak_ids(self) -> &'static [&'static str] {
        match self {
            Slicer::BambuStudio => &["com.bambulab.BambuStudio"],
            Slicer::OrcaSlicer => &[
                "com.orcaslicer.OrcaSlicer",
                "io.github.softfever.OrcaSlicer",
            ],
        }
    }
}

/// The kind of a preset: its folder under the account folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PresetKind {
    Machine,
    Filament,
    Process,
}

impl PresetKind {
    pub const ALL: [PresetKind; 3] = [
        PresetKind::Machine,
        PresetKind::Filament,
        PresetKind::Process,
    ];

    /// The folder name, also the value stored in the database.
    pub fn dir(self) -> &'static str {
        match self {
            PresetKind::Machine => "machine",
            PresetKind::Filament => "filament",
            PresetKind::Process => "process",
        }
    }

    pub fn parse(s: &str) -> Option<PresetKind> {
        PresetKind::ALL.into_iter().find(|v| v.dir() == s)
    }
}

/// An operating system, for laying out config paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Linux,
    MacOs,
    Windows,
}

impl Os {
    pub fn current() -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }
}

/// A place a slicer may keep its config folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedRoot {
    pub slicer: Slicer,
    pub path: PathBuf,
    pub flatpak: bool,
}

/// Every place the supported slicers may keep their config folder on `os`,
/// whether it exists or not. `appdata` is `%APPDATA%` on Windows.
pub fn candidate_roots(home: &Path, appdata: Option<&Path>, os: Os) -> Vec<DetectedRoot> {
    let mut roots = Vec::new();
    for slicer in Slicer::ALL {
        let native = match os {
            Os::Linux => Some(home.join(".config").join(slicer.folder())),
            Os::MacOs => Some(
                home.join("Library")
                    .join("Application Support")
                    .join(slicer.folder()),
            ),
            Os::Windows => appdata.map(|a| a.join(slicer.folder())),
        };
        if let Some(path) = native {
            roots.push(DetectedRoot {
                slicer,
                path,
                flatpak: false,
            });
        }
        if os == Os::Linux {
            for id in slicer.flatpak_ids() {
                roots.push(DetectedRoot {
                    slicer,
                    path: home
                        .join(".var")
                        .join("app")
                        .join(id)
                        .join("config")
                        .join(slicer.folder()),
                    flatpak: true,
                });
            }
        }
    }
    roots
}

/// The slicer a user-added config folder belongs to, by its name.
pub fn slicer_of_folder(path: &Path) -> Option<Slicer> {
    let name = path.file_name()?.to_string_lossy().to_lowercase();
    let name: String = name.chars().filter(char::is_ascii_alphanumeric).collect();
    if name.contains("bambustudio") {
        Some(Slicer::BambuStudio)
    } else if name.contains("orcaslicer") {
        Some(Slicer::OrcaSlicer)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(roots: &[DetectedRoot]) -> Vec<PathBuf> {
        roots.iter().map(|r| r.path.clone()).collect()
    }

    #[test]
    fn linux_roots_include_native_and_flatpak() {
        let roots = candidate_roots(Path::new("/h"), None, Os::Linux);
        let p = paths(&roots);
        assert!(p.contains(&PathBuf::from("/h/.config/BambuStudio")));
        assert!(p.contains(&PathBuf::from("/h/.config/OrcaSlicer")));
        assert!(p.contains(&PathBuf::from(
            "/h/.var/app/io.github.softfever.OrcaSlicer/config/OrcaSlicer"
        )));
        assert!(p.contains(&PathBuf::from(
            "/h/.var/app/com.bambulab.BambuStudio/config/BambuStudio"
        )));
        let orca_flat = roots
            .iter()
            .find(|r| {
                r.path == Path::new("/h/.var/app/com.orcaslicer.OrcaSlicer/config/OrcaSlicer")
            })
            .expect("orca flatpak");
        assert!(orca_flat.flatpak);
        assert_eq!(orca_flat.slicer, Slicer::OrcaSlicer);
    }

    #[test]
    fn macos_and_windows_roots() {
        let mac = paths(&candidate_roots(Path::new("/h"), None, Os::MacOs));
        assert_eq!(
            mac,
            vec![
                PathBuf::from("/h/Library/Application Support/BambuStudio"),
                PathBuf::from("/h/Library/Application Support/OrcaSlicer"),
            ]
        );
        let win = paths(&candidate_roots(
            Path::new("/h"),
            Some(Path::new("/A")),
            Os::Windows,
        ));
        assert_eq!(
            win,
            vec![
                PathBuf::from("/A/BambuStudio"),
                PathBuf::from("/A/OrcaSlicer")
            ]
        );
        assert!(candidate_roots(Path::new("/h"), None, Os::Windows).is_empty());
    }

    #[test]
    fn user_folders_are_matched_by_name() {
        assert_eq!(
            slicer_of_folder(Path::new("/x/OrcaSlicer")),
            Some(Slicer::OrcaSlicer)
        );
        assert_eq!(
            slicer_of_folder(Path::new("/x/bambustudio-portable")),
            Some(Slicer::BambuStudio)
        );
        assert_eq!(slicer_of_folder(Path::new("/x/configs")), None);
    }
}
