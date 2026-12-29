//! Thinning history, spotting mass deletion and stranded presets, and
//! telling whether a slicer is running.

use std::collections::BTreeSet;

use super::Slicer;

/// Past this many versions, a preset's history is thinned.
pub const THIN_ABOVE: usize = 200;
/// Newest versions always kept when thinning.
pub const KEEP_NEWEST: usize = 50;
/// This many presets of one account deleted in one pass is a mass deletion.
pub const MASS_DELETE: usize = 3;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The versions to drop from one preset's history, given as
/// `(seen_at ms, id)` in any order: nothing up to [`THIN_ABOVE`]; past it,
/// keep the first, the newest [`KEEP_NEWEST`], and the newest of each day
/// before those.
pub fn thin<T: Copy + Eq>(versions: &[(i64, T)]) -> Vec<T> {
    if versions.len() <= THIN_ABOVE {
        return Vec::new();
    }
    let mut sorted: Vec<(i64, T)> = versions.to_vec();
    sorted.sort_by_key(|v| v.0);
    let older_end = sorted.len() - KEEP_NEWEST;
    let mut dropped = Vec::new();
    // Older versions (after the first), newest per day survives.
    let older = sorted.get(1..older_end).unwrap_or_default();
    for (i, (at, id)) in older.iter().enumerate() {
        let next_same_day = older
            .get(i + 1)
            .is_some_and(|(next, _)| next.div_euclid(DAY_MS) == at.div_euclid(DAY_MS));
        if next_same_day {
            dropped.push(*id);
        }
    }
    dropped
}

/// Whether `deleted_in_pass` presets of one account deleted at once is a
/// mass deletion.
pub fn mass_deleted(deleted_in_pass: usize) -> bool {
    deleted_in_pass >= MASS_DELETE
}

/// One account folder of a slicer: its name, the newest file time in it
/// (ms), and the names of its present presets.
pub type AccountPresets = (String, i64, BTreeSet<String>);

/// When the slicer moved to a new account folder (the one changed most
/// recently) and an older one still has presets the new one lacks:
/// `(from, to, how many)`, from the older account with the most such
/// presets.
pub fn left_behind(accounts: &[AccountPresets]) -> Option<(String, String, usize)> {
    let active = accounts.iter().max_by_key(|a| a.1)?;
    accounts
        .iter()
        .filter(|a| a.0 != active.0)
        .map(|a| (a, a.2.difference(&active.2).count()))
        .filter(|(_, n)| *n > 0)
        .max_by_key(|(_, n)| *n)
        .map(|(a, n)| (a.0.clone(), active.0.clone(), n))
}

/// Which slicers are running, from the names of running processes.
pub fn running_slicers(process_names: impl Iterator<Item = String>) -> BTreeSet<Slicer> {
    let mut found = BTreeSet::new();
    for name in process_names {
        let lower = name.to_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        match stem {
            "bambu-studio" | "bambustudio" | "bambu studio" => {
                found.insert(Slicer::BambuStudio);
            }
            "orca-slicer" | "orcaslicer" => {
                found.insert(Slicer::OrcaSlicer);
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_keeps_first_newest_50_and_daily() {
        const HOUR: i64 = 60 * 60 * 1000;
        let few: Vec<(i64, u32)> = (0..200).map(|i| (i64::from(i) * HOUR, i)).collect();
        assert!(thin(&few).is_empty());
        let many: Vec<(i64, u32)> = (0..260).map(|i| (i64::from(i) * HOUR, i)).collect();
        let dropped = thin(&many);
        let kept: Vec<u32> = (0..260).filter(|i| !dropped.contains(i)).collect();
        assert!(kept.contains(&0), "first kept");
        assert!((210..260).all(|i| kept.contains(&i)), "newest 50 kept");
        // Versions 1..210 span hours 1..209: days 0..8, one kept per day
        // (day 0's newest is 23; 0 is kept as first anyway).
        let older: Vec<u32> = kept.iter().copied().filter(|&i| i > 0 && i < 210).collect();
        assert_eq!(older, vec![23, 47, 71, 95, 119, 143, 167, 191, 209]);
    }

    #[test]
    fn mass_deleted_threshold() {
        assert!(!mass_deleted(2));
        assert!(mass_deleted(3));
    }

    #[test]
    fn left_behind_picks_newest_as_active() {
        let set = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<BTreeSet<_>>();
        let accounts = vec![
            ("default".to_owned(), 10, set(&["A", "B"])),
            ("1234".to_owned(), 20, set(&["A"])),
        ];
        assert_eq!(
            left_behind(&accounts),
            Some(("default".into(), "1234".into(), 1))
        );
        let same = vec![
            ("default".to_owned(), 10, set(&["A"])),
            ("1234".to_owned(), 20, set(&["A"])),
        ];
        assert_eq!(left_behind(&same), None);
        assert_eq!(left_behind(&accounts[..1]), None);
    }

    #[test]
    fn running_slicers_matches_names() {
        let names = ["bambu-studio", "OrcaSlicer.exe", "firefox"].map(String::from);
        let found = running_slicers(names.into_iter());
        assert_eq!(
            found,
            BTreeSet::from([Slicer::BambuStudio, Slicer::OrcaSlicer])
        );
        let mac = ["BambuStudio".to_owned()];
        assert_eq!(
            running_slicers(mac.into_iter()),
            BTreeSet::from([Slicer::BambuStudio])
        );
        assert!(running_slicers(["orcashell".to_owned()].into_iter()).is_empty());
    }
}
