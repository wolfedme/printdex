//! "What's new": after an update, the release notes for every version since
//! the one the user last ran.
//!
//! The notes are `CHANGELOG.md`, compiled in. The release commit rewrites
//! it with the new version's section (scripts/release-prepare.sh), so an
//! installed build always carries its own notes and showing them needs no
//! network. The last version the user saw is kept in `settings.toml`.

use std::fmt;

use iced::Task;

use crate::app::{App, Message, launch};

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");

/// Every release's notes, newest first.
pub const ALL_NOTES_URL: &str = "https://github.com/wolfedme/printdex/blob/main/CHANGELOG.md";

/// A release version, `major.minor.patch` (pre-release and build suffixes
/// are ignored).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Version {
    pub fn parse(s: &str) -> Option<Version> {
        let s = s.trim().trim_start_matches('v');
        let core = s.split(['-', '+']).next()?;
        let mut parts = core.split('.').map(|p| p.parse::<u32>().ok());
        let v = Version {
            major: parts.next()??,
            minor: parts.next()??,
            patch: parts.next()??,
        };
        parts.next().is_none().then_some(v)
    }

    /// This build's version.
    pub fn current() -> Version {
        // Cargo guarantees a semver version.
        Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version {
            major: 0,
            minor: 0,
            patch: 0,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// What a group of notes is about. Changelog groups not meant for users
/// (build and release plumbing) are left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    New,
    Fixed,
    Faster,
}

impl Kind {
    fn from_heading(h: &str) -> Option<Kind> {
        match h.trim() {
            "Features" => Some(Kind::New),
            "Fixes" => Some(Kind::Fixed),
            "Performance" => Some(Kind::Faster),
            _ => None,
        }
    }

    /// The i18n key of the group's heading.
    pub fn label_key(self) -> &'static str {
        match self {
            Kind::New => "whats-new-new",
            Kind::Fixed => "whats-new-fixed",
            Kind::Faster => "whats-new-faster",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub kind: Kind,
    pub items: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// As written in the changelog (`2026-12-02`).
    pub date: Option<String>,
    pub groups: Vec<Group>,
}

/// The released versions in a changelog, as written (newest first); the
/// Unreleased section and empty groups are skipped.
pub fn parse(changelog: &str) -> Vec<Release> {
    let mut releases: Vec<Release> = Vec::new();
    // Inside a release section, and the group the items belong to.
    let mut in_release = false;
    let mut kind: Option<Kind> = None;
    for line in changelog.lines() {
        if let Some(h) = line.strip_prefix("## ") {
            kind = None;
            let (v, rest) = h.trim().split_once(' ').unwrap_or((h.trim(), ""));
            in_release = match Version::parse(v) {
                Some(version) => {
                    let date = rest
                        .trim()
                        .strip_prefix('(')
                        .and_then(|d| d.strip_suffix(')'))
                        .map(str::to_owned);
                    releases.push(Release {
                        version,
                        date,
                        groups: Vec::new(),
                    });
                    true
                }
                None => false,
            };
        } else if let Some(h) = line.strip_prefix("### ") {
            kind = in_release.then(|| Kind::from_heading(h)).flatten();
        } else if let (Some(item), Some(k), Some(r)) =
            (line.strip_prefix("- "), kind, releases.last_mut())
        {
            if !in_release {
                continue;
            }
            let item = tidy(item);
            if item.is_empty() {
                continue;
            }
            match r.groups.iter_mut().find(|g| g.kind == k) {
                Some(g) => g.items.push(item),
                None => r.groups.push(Group {
                    kind: k,
                    items: vec![item],
                }),
            }
        }
    }
    releases.retain(|r| !r.groups.is_empty());
    releases
}

/// A changelog line as a user reads it: no `**scope:**` prefix, no
/// trailing PR or issue number, first letter upper case.
fn tidy(item: &str) -> String {
    let mut s = item.trim();
    if let Some(rest) = s.strip_prefix("**")
        && let Some((_, after)) = rest.split_once(":**")
    {
        s = after.trim_start();
    }
    if s.ends_with(')')
        && let Some(open) = s.rfind(" (#")
        && s[open + 3..s.len() - 1].chars().all(|c| c.is_ascii_digit())
    {
        s = s[..open].trim_end();
    }
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The notes for every release after `after` up to and including `upto`,
/// newest first.
pub fn between(releases: &[Release], after: Version, upto: Version) -> Vec<Release> {
    releases
        .iter()
        .filter(|r| r.version > after && r.version <= upto)
        .cloned()
        .collect()
}

/// The notes for one release.
pub fn only(releases: &[Release], version: Version) -> Vec<Release> {
    releases
        .iter()
        .filter(|r| r.version == version)
        .cloned()
        .collect()
}

/// This version's notes or, for a development build that has no section
/// of its own yet, the newest release before it.
pub fn latest(releases: &[Release], current: Version) -> Vec<Release> {
    releases
        .iter()
        .filter(|r| r.version <= current)
        .max_by_key(|r| r.version)
        .cloned()
        .into_iter()
        .collect()
}

/// What to do at launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Same version as last time.
    Nothing,
    /// Remember this version without showing anything (a fresh install, a
    /// downgrade, or an update with no notes for users).
    Remember,
    /// Show these notes; the version is remembered once they're closed.
    Show(Vec<Release>),
}

/// Decides what launch shows. `seen` is the version the user last ran
/// (`None` before this feature existed or on a fresh install);
/// `existing_install` says whether a settings file was already there.
pub fn on_launch(
    releases: &[Release],
    seen: Option<Version>,
    current: Version,
    existing_install: bool,
) -> Launch {
    let notes = match seen {
        Some(s) if s == current => return Launch::Nothing,
        Some(s) if s > current => return Launch::Remember,
        Some(s) => between(releases, s, current),
        // Updated from a build that didn't remember versions yet.
        None if existing_install => only(releases, current),
        None => return Launch::Remember,
    };
    if notes.is_empty() {
        Launch::Remember
    } else {
        Launch::Show(notes)
    }
}

#[derive(Clone, Debug)]
pub enum Wx {
    /// Settings › About › What's new: this version's notes.
    Show,
    /// Got it (or Escape, or a click outside).
    Close,
    /// Every release's notes, on GitHub.
    AllNotes,
}

impl App {
    /// Called once at boot.
    pub fn start_whats_new(&mut self, existing_install: bool) -> Task<Message> {
        if self.settings_kept {
            // Nothing could be remembered: don't show the same notes every
            // launch.
            return Task::none();
        }
        match on_launch(
            &parse(CHANGELOG),
            self.settings.last_version,
            Version::current(),
            existing_install,
        ) {
            Launch::Nothing => Task::none(),
            Launch::Remember => self.remember_version(),
            Launch::Show(notes) => {
                self.whats_new = Some(notes);
                Task::none()
            }
        }
    }

    pub fn on_whats_new(&mut self, msg: Wx) -> Task<Message> {
        match msg {
            Wx::Show => {
                self.whats_new = Some(latest(&parse(CHANGELOG), Version::current()));
                Task::none()
            }
            Wx::Close => {
                self.whats_new = None;
                self.remember_version()
            }
            Wx::AllNotes => launch(|| opener::open_browser(ALL_NOTES_URL)),
        }
    }

    fn remember_version(&mut self) -> Task<Message> {
        let current = Version::current();
        if self.settings.last_version == Some(current) {
            return Task::none();
        }
        self.settings.last_version = Some(current);
        self.save_settings()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap()
    }

    const SAMPLE: &str = "# Changelog

All notable changes.

## Unreleased

### Features

- **app:** Not out yet

## 0.3.0 (2026-12-20)

### Features

- **app:** What's new after updates (#186)
- Catalogue numbers per library (№ 0412)

### Build and releases

- **ci:** Cut releases on release branches

## 0.2.1 (2026-12-10)

### Fixes

- **core:** don't lose tags on rename (#190)

### Performance

- Faster rescans

## 0.2.0 (2026-12-05)

### Build and releases

- Signed feeds only

## 0.1.0 (2026-12-02)

### Features

- **core:** First release
";

    #[test]
    fn versions_parse_and_order() {
        assert_eq!(
            v("1.2.3"),
            Version {
                major: 1,
                minor: 2,
                patch: 3
            }
        );
        assert_eq!(v("v0.2.0"), v("0.2.0"));
        assert_eq!(v("0.2.0-beta.1"), v("0.2.0"));
        assert!(v("0.10.0") > v("0.9.9"));
        assert_eq!(Version::parse("0.2"), None);
        assert_eq!(Version::parse("0.2.0.1"), None);
        assert_eq!(Version::parse("Unreleased"), None);
        assert_eq!(v("0.2.1").to_string(), "0.2.1");
        assert_eq!(
            Version::parse(&Version::current().to_string()),
            Some(Version::current())
        );
    }

    #[test]
    fn changelog_parses_user_facing_notes() {
        let r = parse(SAMPLE);
        // Unreleased and the build-only 0.2.0 are left out.
        let versions: Vec<_> = r.iter().map(|r| r.version.to_string()).collect();
        assert_eq!(versions, ["0.3.0", "0.2.1", "0.1.0"]);
        assert_eq!(r[0].date.as_deref(), Some("2026-12-20"));
        assert_eq!(
            r[0].groups,
            [Group {
                kind: Kind::New,
                items: vec![
                    "What's new after updates".into(),
                    "Catalogue numbers per library (№ 0412)".into()
                ]
            }]
        );
        assert_eq!(
            r[1].groups,
            [
                Group {
                    kind: Kind::Fixed,
                    items: vec!["Don't lose tags on rename".into()]
                },
                Group {
                    kind: Kind::Faster,
                    items: vec!["Faster rescans".into()]
                }
            ]
        );
    }

    #[test]
    fn launch_shows_notes_since_last_seen() {
        let r = parse(SAMPLE);
        let shown = |l: Launch| match l {
            Launch::Show(n) => n.iter().map(|r| r.version.to_string()).collect::<Vec<_>>(),
            other => panic!("nothing shown: {other:?}"),
        };
        // Skipped two releases: both, newest first.
        assert_eq!(
            shown(on_launch(&r, Some(v("0.1.0")), v("0.3.0"), true)),
            ["0.3.0", "0.2.1"]
        );
        assert_eq!(
            shown(on_launch(&r, Some(v("0.2.1")), v("0.3.0"), true)),
            ["0.3.0"]
        );
        // Same version: nothing; downgrade: remember quietly.
        assert_eq!(
            on_launch(&r, Some(v("0.3.0")), v("0.3.0"), true),
            Launch::Nothing
        );
        assert_eq!(
            on_launch(&r, Some(v("0.3.0")), v("0.2.1"), true),
            Launch::Remember
        );
        // An update with nothing for users.
        assert_eq!(
            on_launch(&r, Some(v("0.1.0")), v("0.2.0"), true),
            Launch::Remember
        );
        // Fresh install: no notes.
        assert_eq!(on_launch(&r, None, v("0.3.0"), false), Launch::Remember);
        // Updated from a build that didn't remember versions: this one's.
        assert_eq!(shown(on_launch(&r, None, v("0.3.0"), true)), ["0.3.0"]);
        // A build with no section of its own shows nothing.
        assert_eq!(on_launch(&r, None, v("0.4.0"), true), Launch::Remember);
        // About › What's new falls back to the newest release before it.
        assert_eq!(latest(&r, v("0.4.0"))[0].version, v("0.3.0"));
        assert_eq!(latest(&r, v("0.2.1"))[0].version, v("0.2.1"));
        assert!(latest(&r, v("0.0.1")).is_empty());
    }

    #[test]
    fn real_changelog_parses() {
        // Released sections, if any, all have something to show.
        for r in parse(CHANGELOG) {
            assert!(r.groups.iter().all(|g| !g.items.is_empty()));
        }
    }

    fn app() -> App {
        App::new(crate::app::Options::in_memory(std::path::PathBuf::from(
            "/nonexistent",
        )))
    }

    #[test]
    fn closing_remembers_the_version() {
        let mut a = app();
        a.whats_new = Some(parse(SAMPLE));
        let _ = a.on_whats_new(Wx::Close);
        assert!(a.whats_new.is_none());
        assert_eq!(a.settings.last_version, Some(Version::current()));
        // Saved with the settings.
        let saved = crate::settings::Settings::parse(&a.settings.to_toml());
        assert_eq!(saved.last_version, Some(Version::current()));
    }

    #[test]
    fn fresh_install_shows_nothing_and_remembers() {
        let mut a = app();
        let _ = a.start_whats_new(false);
        assert!(a.whats_new.is_none());
        assert_eq!(a.settings.last_version, Some(Version::current()));
    }
}
