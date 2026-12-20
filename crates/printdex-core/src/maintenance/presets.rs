//! Maintenance job lists for common printers, shipped inside the app
//! (printer maintenance design §8). Adding a printer copies its model's
//! list; after that the jobs are the user's own.

use std::sync::OnceLock;

use serde::Deserialize;

use super::{Intervals, Job, name_key};
use crate::ids::PrinterId;

const FILES: &[&str] = &[
    include_str!("../../presets/maintenance/prusa-mk4.toml"),
    include_str!("../../presets/maintenance/prusa-core-one.toml"),
    include_str!("../../presets/maintenance/bambu-x1.toml"),
    include_str!("../../presets/maintenance/bambu-p1.toml"),
    include_str!("../../presets/maintenance/bambu-a1.toml"),
    include_str!("../../presets/maintenance/bambu-a1-mini.toml"),
    include_str!("../../presets/maintenance/bambu-x2d.toml"),
    include_str!("../../presets/maintenance/bambu-p2s.toml"),
    include_str!("../../presets/maintenance/bambu-h2d.toml"),
    include_str!("../../presets/maintenance/bambu-h2s.toml"),
    include_str!("../../presets/maintenance/bambu-h2c.toml"),
    include_str!("../../presets/maintenance/bambu-a2l.toml"),
    include_str!("../../presets/maintenance/bambu-h3c.toml"),
    include_str!("../../presets/maintenance/bambu-p3c.toml"),
    include_str!("../../presets/maintenance/generic.toml"),
];

/// The key of the list for printers without a preset of their own.
pub const GENERIC: &str = "generic";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preset {
    pub key: String,
    pub name: String,
    pub maker: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub revision: u32,
    /// The maker's maintenance guide.
    #[serde(default)]
    pub source: Option<String>,
    /// Intervals are Printdex's suggestions, not the maker's.
    #[serde(default)]
    pub suggested: bool,
    /// Single-nozzle build volume in mm (X, Y, Z).
    #[serde(default)]
    pub volume: Option<[u16; 3]>,
    #[serde(rename = "job")]
    pub jobs: Vec<PresetJob>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresetJob {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub how_to: String,
    /// A guide for this job alone; the preset's otherwise.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub every_hours: Option<u32>,
    #[serde(default)]
    pub every_days: Option<u32>,
    #[serde(default)]
    pub every_grams: Option<u32>,
    #[serde(default)]
    pub as_needed: bool,
}

impl PresetJob {
    pub fn intervals(&self) -> Intervals {
        Intervals {
            hours: self.every_hours,
            days: self.every_days,
            grams: self.every_grams,
        }
    }
}

impl Preset {
    /// The preset's jobs as new jobs of `printer`, counting from `since`.
    pub fn jobs_for(&self, printer: PrinterId, since: i64) -> Vec<Job> {
        self.jobs
            .iter()
            .enumerate()
            .map(|(i, pj)| self.job_for(pj, printer, since, i64::try_from(i).unwrap_or(0)))
            .collect()
    }

    pub fn job_for(&self, pj: &PresetJob, printer: PrinterId, since: i64, position: i64) -> Job {
        let mut j = Job::new(printer, &pj.title, since);
        j.how_to = pj.how_to.clone();
        j.source_url = pj.source.clone().or_else(|| self.source.clone());
        j.every = pj.intervals();
        j.as_needed = pj.as_needed;
        j.position = position;
        j.preset_job = Some(pj.key.clone());
        j
    }

    pub fn job(&self, key: &str) -> Option<&PresetJob> {
        self.jobs.iter().find(|j| j.key == key)
    }
}

/// Every shipped preset, generic last.
pub fn all() -> &'static [Preset] {
    static PRESETS: OnceLock<Vec<Preset>> = OnceLock::new();
    PRESETS.get_or_init(|| {
        FILES
            .iter()
            // The files are checked by a test, so a broken one can't ship.
            .filter_map(|f| toml::from_str(f).ok())
            .collect()
    })
}

pub fn get(key: &str) -> Option<&'static Preset> {
    all().iter().find(|p| p.key == key)
}

/// Presets whose name or an alias contains `query` (ignoring case), best
/// first: exact alias, then name prefix, then anywhere.
pub fn search(query: &str) -> Vec<&'static Preset> {
    let q = name_key(query);
    if q.is_empty() {
        return all().iter().collect();
    }
    let mut hits: Vec<(u8, &Preset)> = all()
        .iter()
        .filter_map(|p| {
            let name = name_key(&p.name);
            let aliases: Vec<String> = p.aliases.iter().map(|a| name_key(a)).collect();
            let rank = if aliases.contains(&q) || p.key == q {
                0
            } else if name.starts_with(&q) || aliases.iter().any(|a| a.starts_with(&q)) {
                1
            } else if name.contains(&q) || aliases.iter().any(|a| a.contains(&q)) {
                2
            } else {
                return None;
            };
            Some((rank, p))
        })
        .collect();
    hits.sort_by_key(|(r, _)| *r);
    hits.into_iter().map(|(_, p)| p).collect()
}

/// The preset a printer named `name` most likely is ("MK4S" → MK4), for
/// prefilling the model when adding a printer from the print log.
pub fn guess(name: &str) -> Option<&'static Preset> {
    let n = name_key(name);
    let named = |p: &&Preset| p.key != GENERIC;
    let exact = all()
        .iter()
        .filter(named)
        .find(|p| p.aliases.iter().any(|a| n == name_key(a)));
    exact.or_else(|| {
        all().iter().filter(named).find(|p| {
            p.aliases
                .iter()
                .any(|a| n.split(' ').any(|w| w == name_key(a)))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_file_parses_and_every_job_is_complete() {
        assert_eq!(all().len(), FILES.len(), "a preset file failed to parse");
        for f in FILES {
            let p: Preset = toml::from_str(f).expect("preset parses");
            assert!(!p.jobs.is_empty(), "{} has no jobs", p.key);
            assert!(
                p.suggested
                    || p.source
                        .as_deref()
                        .is_some_and(|s| s.starts_with("https://")),
                "{} needs a maker source or to be marked suggested",
                p.key
            );
            let mut keys = std::collections::HashSet::new();
            for j in &p.jobs {
                assert!(keys.insert(&j.key), "{}: duplicate job {}", p.key, j.key);
                assert!(!j.title.trim().is_empty());
                assert!(
                    j.as_needed != !j.intervals().is_empty(),
                    "{}/{}: needs an interval or as_needed, not both",
                    p.key,
                    j.key
                );
                let job = p.job_for(j, PrinterId::new(), 0, 0);
                job.validate().expect("job is valid");
            }
        }
        assert_eq!(all().last().map(|p| p.key.as_str()), Some(GENERIC));
    }

    #[test]
    fn presets_have_known_volumes() {
        assert_eq!(get("bambu-p1").unwrap().volume, Some([256, 256, 256]));
        assert_eq!(get("bambu-a1-mini").unwrap().volume, Some([180; 3]));
        assert_eq!(get("prusa-mk4").unwrap().volume, Some([250, 210, 220]));
        assert_eq!(get("bambu-h2s").unwrap().volume, Some([340, 320, 340]));
        assert_eq!(get(GENERIC).unwrap().volume, None);
        for p in all() {
            assert!(
                p.volume
                    .is_none_or(|v| v.iter().all(|s| (1..=2000).contains(s))),
                "{} volume out of range",
                p.key
            );
        }
    }

    #[test]
    fn search_and_guess() {
        assert_eq!(
            search("mk4s").first().map(|p| p.key.as_str()),
            Some("prusa-mk4")
        );
        assert_eq!(search("bambu").len(), 12);
        assert_eq!(
            search("x2d").first().map(|p| p.key.as_str()),
            Some("bambu-x2d")
        );
        assert_eq!(guess("X2D").map(|p| p.key.as_str()), Some("bambu-x2d"));
        assert_eq!(
            guess("Bambu Lab P2S").map(|p| p.key.as_str()),
            Some("bambu-p2s")
        );
        assert_eq!(guess("H2D Pro").map(|p| p.key.as_str()), Some("bambu-h2d"));
        assert_eq!(
            guess("Workshop H2S").map(|p| p.key.as_str()),
            Some("bambu-h2s")
        );
        assert_eq!(guess("MK4S").map(|p| p.key.as_str()), Some("prusa-mk4"));
        assert_eq!(guess("Bambu P1S").map(|p| p.key.as_str()), Some("bambu-p1"));
        assert_eq!(
            guess("A1 mini").map(|p| p.key.as_str()),
            Some("bambu-a1-mini")
        );
        assert!(guess("Ender").is_none());
    }
}
