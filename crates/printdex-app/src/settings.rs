//! The user's settings, kept in `settings.toml` in the OS config folder.
//!
//! Loading is tolerant: a missing file, a file that does not parse, or a
//! field with an unknown or wrongly typed value falls back to the default
//! for that field only. Startup never fails because of this file.

use std::path::{Path, PathBuf};

use printdex_core::SortOrder;

use crate::theme::ColorTheme;
use crate::whats_new::Version;

/// File name inside the config folder.
pub const FILE_NAME: &str = "settings.toml";

/// Light, dark, or follow the OS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

/// How the library shows models.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ViewMode {
    #[default]
    Grid,
    List,
}

/// How the print queue page lists entries (print queue design §7.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum QueueSort {
    /// The order the user set, with Up next.
    #[default]
    InOrder,
    /// Grouped by material, with stock and time.
    ByMaterial,
}

impl QueueSort {
    pub const ALL: [QueueSort; 2] = [QueueSort::InOrder, QueueSort::ByMaterial];

    fn key(self) -> &'static str {
        match self {
            QueueSort::InOrder => "in-order",
            QueueSort::ByMaterial => "by-material",
        }
    }
}

/// Window translucency: glass where the OS can blur, or always solid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Translucency {
    #[default]
    Auto,
    Off,
}

/// The own title bar is the default except on macOS, whose native title
/// bar (traffic lights) is what people expect there.
pub const OWN_TITLE_BAR_DEFAULT: bool = !cfg!(target_os = "macos");

/// Thumbnail cache size limits on offer, in megabytes (1,000,000 bytes).
pub const CACHE_LIMITS_MB: [u32; 5] = [250, 500, 1000, 2000, 5000];
/// The default cache limit, 1 GB.
pub const DEFAULT_CACHE_MB: u32 = 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub color_theme: ColorTheme,
    pub mode: ThemeMode,
    pub view: ViewMode,
    pub sort: SortOrder,
    /// The print queue page's In order / By material switch.
    pub queue_sort: QueueSort,
    /// The print queue drawer shows beside the library.
    pub queue_drawer: bool,
    pub translucency: Translucency,
    /// Draw Printdex's own title bar instead of the system one.
    pub own_title_bar: bool,
    pub reduce_motion: bool,
    /// Show the overview in folder sections.
    pub group_by_folder: bool,
    /// Keep a history of slicer presets.
    pub presets_enabled: bool,
    /// Measure every model's parts in the background while idle, for "Fits my printer".
    pub measure_in_background: bool,
    /// Thumbnail cache size limit, one of [`CACHE_LIMITS_MB`].
    pub cache_mb: u32,
    /// Check for updates automatically: `None` until the user answered.
    pub update_checks: Option<bool>,
    /// Also update to pre-releases (opt-in).
    pub update_prereleases: bool,
    /// The last version the user ran, for "What's new" after an update.
    pub last_version: Option<Version>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            color_theme: ColorTheme::default(),
            mode: ThemeMode::default(),
            view: ViewMode::default(),
            sort: SortOrder::default(),
            queue_sort: QueueSort::default(),
            queue_drawer: false,
            translucency: Translucency::default(),
            own_title_bar: OWN_TITLE_BAR_DEFAULT,
            reduce_motion: false,
            group_by_folder: true,
            presets_enabled: true,
            measure_in_background: true,
            cache_mb: DEFAULT_CACHE_MB,
            update_checks: None,
            update_prereleases: false,
            last_version: None,
        }
    }
}

impl Settings {
    /// The cache limit in bytes.
    pub fn cache_bytes(&self) -> u64 {
        u64::from(self.cache_mb) * 1_000_000
    }
}

impl ThemeMode {
    pub const ALL: [ThemeMode; 3] = [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark];

    fn key(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Option<ThemeMode> {
        ThemeMode::ALL.into_iter().find(|m| m.key() == key)
    }
}

fn view_key(v: ViewMode) -> &'static str {
    match v {
        ViewMode::Grid => "grid",
        ViewMode::List => "list",
    }
}

fn sort_key(s: SortOrder) -> &'static str {
    match s {
        // Collection order applies only inside a collection, never saved.
        SortOrder::Name | SortOrder::Collection => "name",
        SortOrder::RecentlyAdded => "recently-added",
    }
}

fn translucency_key(t: Translucency) -> &'static str {
    match t {
        Translucency::Auto => "auto",
        Translucency::Off => "off",
    }
}

/// What loading a config file found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ConfigStatus {
    /// Missing or fine.
    #[default]
    Ok,
    /// Unusable content (bad TOML, not UTF-8); renamed to this path.
    SetAside(PathBuf),
    /// Unusable content, and the rename failed. The file is still there and
    /// must not be saved over.
    BrokenKept,
    /// There, but it can't be read (say, permission denied). Its content
    /// may be fine, so it must not be saved over either.
    Unreadable,
}

impl ConfigStatus {
    /// Whether the file is still in place with content this run didn't
    /// load, so saving would overwrite it.
    pub fn keeps_file(&self) -> bool {
        matches!(self, ConfigStatus::BrokenKept | ConfigStatus::Unreadable)
    }
}

/// Reads a config file as text. `None` for the text means use defaults;
/// the status says whether the file was set aside (`aside` does the rename)
/// or is broken and still in place.
pub(crate) fn read_config(
    path: &Path,
    aside: impl FnOnce(&Path) -> Option<PathBuf>,
) -> (Option<String>, ConfigStatus) {
    let broken = |aside: Option<PathBuf>| match aside {
        Some(to) => (None, ConfigStatus::SetAside(to)),
        None => (None, ConfigStatus::BrokenKept),
    };
    match std::fs::read(path) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) if text.parse::<toml::Table>().is_ok() => (Some(text), ConfigStatus::Ok),
            Ok(_) | Err(_) => broken(aside(path)),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, ConfigStatus::Ok),
        Err(e) => {
            tracing::warn!(error = %e, path = %path.display(), "could not read config file; using defaults and not saving over it");
            (None, ConfigStatus::Unreadable)
        }
    }
}

/// Renames a config file to `<name>.broken-<unix_ms>` beside it and says
/// where it went; `None` when the rename failed (logged).
pub(crate) fn set_aside(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    for n in 0..100 {
        let suffix = if n == 0 {
            format!("{at}")
        } else {
            format!("{at}-{n}")
        };
        let to = path.with_file_name(format!("{name}.broken-{suffix}"));
        match printdex_core::fsx::rename_no_replace(path, &to) {
            Ok(()) => {
                tracing::warn!(from = %path.display(), to = %to.display(), "config file does not parse; set aside");
                return Some(to);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "could not set aside broken config file");
                return None;
            }
        }
    }
    None
}

impl Settings {
    /// The settings file in the OS config folder.
    pub fn default_dir() -> Option<PathBuf> {
        directories::ProjectDirs::from("", "", "Printdex").map(|d| d.config_dir().to_path_buf())
    }

    /// Reads settings from `text`, keeping defaults for anything missing or
    /// not understood.
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        let table = match text.parse::<toml::Table>() {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "settings file does not parse; using defaults");
                return s;
            }
        };
        let str_field = |name: &str| table.get(name).and_then(toml::Value::as_str);
        if let Some(v) = str_field("color-theme").and_then(ColorTheme::from_key) {
            s.color_theme = v;
        }
        if let Some(v) = str_field("mode").and_then(ThemeMode::from_key) {
            s.mode = v;
        }
        if let Some(v) = str_field("view").and_then(|k| {
            [ViewMode::Grid, ViewMode::List]
                .into_iter()
                .find(|v| view_key(*v) == k)
        }) {
            s.view = v;
        }
        if let Some(v) = str_field("sort").and_then(|k| {
            [SortOrder::Name, SortOrder::RecentlyAdded]
                .into_iter()
                .find(|v| sort_key(*v) == k)
        }) {
            s.sort = v;
        }
        if let Some(v) =
            str_field("queue-sort").and_then(|k| QueueSort::ALL.into_iter().find(|v| v.key() == k))
        {
            s.queue_sort = v;
        }
        if let Some(v) = str_field("translucency").and_then(|k| {
            [Translucency::Auto, Translucency::Off]
                .into_iter()
                .find(|v| translucency_key(*v) == k)
        }) {
            s.translucency = v;
        }
        if let Some(v) = table.get("own-title-bar").and_then(toml::Value::as_bool) {
            s.own_title_bar = v;
        }
        if let Some(v) = table.get("reduce-motion").and_then(toml::Value::as_bool) {
            s.reduce_motion = v;
        }
        if let Some(v) = table.get("queue-drawer").and_then(toml::Value::as_bool) {
            s.queue_drawer = v;
        }
        if let Some(v) = table.get("group-by-folder").and_then(toml::Value::as_bool) {
            s.group_by_folder = v;
        }
        if let Some(v) = table.get("presets-enabled").and_then(toml::Value::as_bool) {
            s.presets_enabled = v;
        }
        if let Some(v) = table
            .get("measure-in-background")
            .and_then(toml::Value::as_bool)
        {
            s.measure_in_background = v;
        }
        if let Some(v) = table
            .get("cache-limit-mb")
            .and_then(toml::Value::as_integer)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| CACHE_LIMITS_MB.contains(v))
        {
            s.cache_mb = v;
        }
        s.update_checks = table.get("update-checks").and_then(toml::Value::as_bool);
        s.update_prereleases = table
            .get("update-prereleases")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false);
        s.last_version = str_field("last-version").and_then(Version::parse);
        s
    }

    /// The file's text.
    pub fn to_toml(self) -> String {
        let mut t = toml::Table::new();
        t.insert("color-theme".into(), self.color_theme.key().into());
        t.insert("mode".into(), self.mode.key().into());
        t.insert("view".into(), view_key(self.view).into());
        t.insert("sort".into(), sort_key(self.sort).into());
        t.insert("queue-sort".into(), self.queue_sort.key().into());
        t.insert("queue-drawer".into(), self.queue_drawer.into());
        t.insert(
            "translucency".into(),
            translucency_key(self.translucency).into(),
        );
        t.insert("own-title-bar".into(), self.own_title_bar.into());
        t.insert("reduce-motion".into(), self.reduce_motion.into());
        t.insert("group-by-folder".into(), self.group_by_folder.into());
        t.insert("presets-enabled".into(), self.presets_enabled.into());
        t.insert(
            "measure-in-background".into(),
            self.measure_in_background.into(),
        );
        t.insert("cache-limit-mb".into(), i64::from(self.cache_mb).into());
        if let Some(v) = self.update_checks {
            t.insert("update-checks".into(), v.into());
        }
        t.insert("update-prereleases".into(), self.update_prereleases.into());
        if let Some(v) = self.last_version {
            t.insert("last-version".into(), v.to_string().into());
        }
        t.to_string()
    }

    /// Loads `dir/settings.toml`; defaults when it is missing or unreadable.
    /// A file that doesn't parse is set aside (see [`Settings::load_with_status`]).
    #[cfg(test)]
    pub fn load(dir: &Path) -> Settings {
        Settings::load_with_status(dir).0
    }

    /// Like [`Settings::load`], plus what became of a file with unusable
    /// content (`settings.toml.broken-<unix_ms>`). A file that can't be read
    /// at all is left where it is.
    pub fn load_with_status(dir: &Path) -> (Settings, ConfigStatus) {
        Settings::load_with_status_using(dir, set_aside)
    }

    /// [`Settings::load_with_status`] with the rename supplied (for tests).
    pub(crate) fn load_with_status_using(
        dir: &Path,
        aside: impl FnOnce(&Path) -> Option<PathBuf>,
    ) -> (Settings, ConfigStatus) {
        let (text, status) = read_config(&dir.join(FILE_NAME), aside);
        (
            text.map_or_else(Settings::default, |t| Settings::parse(&t)),
            status,
        )
    }

    /// Writes `dir/settings.toml` atomically: a temporary file in the same
    /// folder, then a rename over the old one.
    pub fn save(self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        printdex_core::fsx::durable_write(
            &dir.join(FILE_NAME),
            self.to_toml().as_bytes(),
            printdex_core::fsx::Durability::UserData,
        )
    }
}

/// Shared by the config-file harnesses (`settings`, `apps`).
#[cfg(test)]
pub(crate) mod fuzz_support {

    /// One random mutant of `good`: a truncation, printable-ASCII flips, or
    /// structural characters inserted at random places.
    pub(crate) fn mutate(rng: &mut fastrand::Rng, good: &str, i: usize) -> String {
        const STRUCTURAL: &[u8] = b"\"[]={}\n.,'#";
        let mut b = good.as_bytes().to_vec();
        match i % 3 {
            0 => b.truncate(rng.usize(..=b.len())),
            1 => {
                for _ in 0..rng.usize(1..=6) {
                    let k = rng.usize(..b.len());
                    b[k] = rng.u8(0x20..0x7f);
                }
            }
            _ => {
                for _ in 0..rng.usize(1..=3) {
                    let k = rng.usize(..=b.len());
                    b.insert(k, STRUCTURAL[rng.usize(..STRUCTURAL.len())]);
                }
            }
        }
        String::from_utf8_lossy(&b).into_owned()
    }

    /// Deeply nested TOML values under key `a`, in four syntaxes.
    pub(crate) fn deep_texts(prefix: &str) -> Vec<String> {
        let n = 10_000;
        vec![
            format!("{prefix}a = {}{}\n", "[".repeat(n), "]".repeat(n)),
            format!("{prefix}a = {}1{}\n", "{b = ".repeat(n), "}".repeat(n)),
            format!("{prefix}[[{}]]\n", vec!["a"; n].join(".")),
            format!("{prefix}[{}]\nx = 1\n", vec!["a"; n].join(".")),
        ]
    }

    /// Asserts that `text` fails to parse because of TOML's nesting limit,
    /// not some other error, so a rejection proves the limit (#208).
    pub(crate) fn assert_depth_error(text: String) {
        let err = on_small_stack(move || {
            text.parse::<toml::Table>()
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
        .unwrap_err();
        let shown: String = err.chars().take(200).collect();
        assert!(
            err.contains("recursion") || err.contains("depth"),
            "not a depth error: {shown}"
        );
    }

    /// Runs `f` on a thread with a small stack, so unbounded recursion aborts
    /// the test instead of passing by luck.
    pub(crate) fn on_small_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(f)
            .map_or_else(|e| panic!("spawn: {e}"), |h| h.join())
            .unwrap_or_else(|_| panic!("parser thread died"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed() -> Settings {
        Settings {
            color_theme: ColorTheme::Stone,
            mode: ThemeMode::Dark,
            view: ViewMode::List,
            sort: SortOrder::RecentlyAdded,
            queue_sort: QueueSort::ByMaterial,
            queue_drawer: true,
            translucency: Translucency::Off,
            own_title_bar: !OWN_TITLE_BAR_DEFAULT,
            reduce_motion: true,
            group_by_folder: false,
            presets_enabled: false,
            measure_in_background: false,
            cache_mb: 5000,
            update_checks: Some(true),
            update_prereleases: true,
            last_version: Version::parse("0.2.1"),
        }
    }

    #[test]
    fn defaults_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(Settings::load(dir.path()), Settings::default());
        assert_eq!(Settings::default().color_theme, ColorTheme::Graphite);
        assert_eq!(Settings::default().mode, ThemeMode::System);
    }

    #[test]
    fn group_by_folder_defaults_on_and_round_trips() {
        assert!(Settings::default().group_by_folder);
        let off = Settings {
            group_by_folder: false,
            ..Settings::default()
        };
        assert!(off.to_toml().contains("group-by-folder = false"));
        assert_eq!(Settings::parse(&off.to_toml()), off);
        assert!(Settings::parse("").group_by_folder);
    }

    #[test]
    fn preset_history_defaults_on_and_round_trips() {
        assert!(Settings::default().presets_enabled);
        let off = Settings {
            presets_enabled: false,
            ..Settings::default()
        };
        assert!(off.to_toml().contains("presets-enabled = false"));
        assert_eq!(Settings::parse(&off.to_toml()), off);
        assert!(Settings::parse("").presets_enabled);
    }

    #[test]
    fn measure_in_background_defaults_on_and_round_trips() {
        assert!(Settings::default().measure_in_background);
        let off = Settings {
            measure_in_background: false,
            ..Settings::default()
        };
        assert!(off.to_toml().contains("measure-in-background = false"));
        assert_eq!(Settings::parse(&off.to_toml()), off);
        assert!(Settings::parse("").measure_in_background);
    }

    #[test]
    fn settings_save_uses_unique_temp() {
        let dir = tempfile::tempdir().unwrap();
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            for _ in 0..2 {
                s.spawn(|| {
                    barrier.wait();
                    for _ in 0..50 {
                        changed().save(dir.path()).unwrap();
                    }
                });
            }
        });
        assert_eq!(Settings::load(dir.path()), changed());
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, [FILE_NAME]);
    }

    #[test]
    fn broken_settings_are_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), "mode = 3 =").unwrap();
        let (s, status) = Settings::load_with_status(dir.path());
        assert_eq!(s, Settings::default());
        let ConfigStatus::SetAside(aside) = status else {
            panic!("not set aside: {status:?}")
        };
        assert!(
            aside
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("settings.toml.broken-")
        );
        assert_eq!(std::fs::read_to_string(&aside).unwrap(), "mode = 3 =");
        assert!(!dir.path().join(FILE_NAME).exists());
        // Loading again finds nothing to set aside.
        assert_eq!(Settings::load_with_status(dir.path()).1, ConfigStatus::Ok);
    }

    #[test]
    fn unreadable_settings_are_not_renamed() {
        let dir = tempfile::tempdir().unwrap();
        // A directory in the file's place: reading fails, parsing never runs.
        std::fs::create_dir(dir.path().join(FILE_NAME)).unwrap();
        let (s, status) = Settings::load_with_status(dir.path());
        assert_eq!(s, Settings::default());
        // Not saved over either (#154).
        assert_eq!(status, ConfigStatus::Unreadable);
        assert!(status.keeps_file());
        assert!(dir.path().join(FILE_NAME).is_dir());
    }

    #[test]
    fn non_utf8_settings_are_set_aside() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"mode = \"\xff\xfe\"\n";
        std::fs::write(dir.path().join(FILE_NAME), bytes).unwrap();
        let (s, status) = Settings::load_with_status(dir.path());
        assert_eq!(s, Settings::default());
        let ConfigStatus::SetAside(aside) = status else {
            panic!("not set aside: {status:?}")
        };
        assert_eq!(std::fs::read(aside).unwrap(), bytes);
    }

    #[test]
    fn failed_set_aside_is_reported_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(FILE_NAME), "mode = 3 =").unwrap();
        let (s, status) = Settings::load_with_status_using(dir.path(), |_| None);
        assert_eq!(s, Settings::default());
        assert_eq!(status, ConfigStatus::BrokenKept);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(FILE_NAME)).unwrap(),
            "mode = 3 ="
        );
    }

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().unwrap();
        changed().save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()), changed());
    }

    #[test]
    fn settings_tolerate_bad_values() {
        let text = r#"
            color-theme = "neon"
            mode = 3
            view = "list"
            reduce-motion = "yes"
            sort = "recently-added"
            cache-limit-mb = 777
        "#;
        let s = Settings::parse(text);
        assert_eq!(s.color_theme, ColorTheme::Graphite);
        assert_eq!(s.mode, ThemeMode::System);
        assert_eq!(s.view, ViewMode::List);
        assert!(!s.reduce_motion);
        assert_eq!(s.sort, SortOrder::RecentlyAdded);
        assert_eq!(s.cache_mb, DEFAULT_CACHE_MB, "only offered limits");
        // Truncated file: defaults.
        assert_eq!(Settings::parse("color-theme = \"sea"), Settings::default());
    }

    #[test]
    fn save_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        Settings::default().save(dir.path()).unwrap();
        changed().save(dir.path()).unwrap();
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec![FILE_NAME.to_owned()]);
        assert_eq!(Settings::load(dir.path()), changed());
    }

    #[test]
    fn settings_parse_never_panics() {
        use super::fuzz_support::mutate;
        let mut rng = fastrand::Rng::with_seed(29);
        let good = changed().to_toml();
        let dir = tempfile::tempdir().unwrap();
        let (mut parsed, mut failed) = (0, 0);
        for i in 0..2000 {
            let text = mutate(&mut rng, &good, i);
            std::fs::write(dir.path().join(FILE_NAME), &text).unwrap();
            let (s, status) = Settings::load_with_status_using(dir.path(), |_| None);
            if text.parse::<toml::Table>().is_ok() {
                parsed += 1;
                assert_eq!(status, ConfigStatus::Ok);
                assert_eq!(Settings::parse(&s.to_toml()), s);
            } else {
                failed += 1;
                assert_eq!(status, ConfigStatus::BrokenKept);
                assert_eq!(s, Settings::default());
            }
        }
        assert!(parsed > 0 && failed > 0, "parsed {parsed}, failed {failed}");
    }

    #[test]
    fn settings_deep_nesting_is_rejected_by_the_depth_limit() {
        let dir = tempfile::tempdir().unwrap();
        for text in super::fuzz_support::deep_texts("") {
            super::fuzz_support::assert_depth_error(text.clone());
            std::fs::write(dir.path().join(FILE_NAME), &text).unwrap();
            let p = dir.path().to_path_buf();
            let (s, status) = super::fuzz_support::on_small_stack(move || {
                Settings::load_with_status_using(&p, |_| None)
            });
            assert_eq!(status, ConfigStatus::BrokenKept);
            assert_eq!(s, Settings::default());
        }
    }
}
