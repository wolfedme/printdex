//! Model identity across moves and renames: a model that disappeared from
//! one path and appeared at another keeps its id (and with it tags, notes,
//! recipe, print log, catalogue number and thumbnails), matched by the
//! fingerprints of its parts. A folder model that came back after its
//! files were single-file models (a grouping rule change) takes over those
//! models ([`match_absorbed`]).

use std::collections::{HashMap, HashSet};

use crate::grouping::ModelKind;

/// A part's content identity: size and partial-content hash.
pub type Key = (u64, u64);

/// A model that the scan did not find at its old path.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub kind: ModelKind,
    pub keys: Vec<Key>,
}

/// A model the scan found at a path with no model row.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub kind: ModelKind,
    /// `None` for a part that could not be fingerprinted.
    pub keys: Vec<Option<Key>>,
}

/// Share of parts that must match on both sides for a folder model.
const MIN_SHARE: f64 = 0.8;

/// Pairs arrivals with the candidates they are. Returns
/// `arrival index → candidate index`. A pairing is made only when it is
/// unambiguous: one best candidate for the arrival, and no other arrival
/// claiming the same candidate. Duplicate copies therefore never merge.
pub fn match_moves(arrivals: &[Arrival], candidates: &[Candidate]) -> HashMap<usize, usize> {
    match_moves_with(arrivals, candidates, false)
}

/// [`match_moves`], and with `file_to_folder` a single-file candidate may
/// also match a folder arrival holding the same files. That is for the
/// scans before the slicer prefill upgrade's one-time merge: a folder that
/// held a `.gcode.3mf` was split into single-file models, and is one
/// folder model now that the sliced export is no part (spec §5.1).
pub fn match_moves_with(
    arrivals: &[Arrival],
    candidates: &[Candidate],
    file_to_folder: bool,
) -> HashMap<usize, usize> {
    let mut by_key: HashMap<Key, Vec<usize>> = HashMap::new();
    for (c, cand) in candidates.iter().enumerate() {
        for k in &cand.keys {
            let list = by_key.entry(*k).or_default();
            if list.last() != Some(&c) {
                list.push(c);
            }
        }
    }

    // Best candidate per arrival.
    let mut best: HashMap<usize, usize> = HashMap::new();
    for (a, arr) in arrivals.iter().enumerate() {
        if arr.keys.is_empty() || arr.keys.iter().any(Option::is_none) {
            continue;
        }
        let mut hits: HashMap<usize, usize> = HashMap::new();
        for k in arr.keys.iter().flatten() {
            for &c in by_key.get(k).map(Vec::as_slice).unwrap_or_default() {
                *hits.entry(c).or_default() += 1;
            }
        }
        let mut scored: Vec<(usize, f64)> = hits
            .into_iter()
            .filter_map(|(c, n)| {
                let cand = candidates.get(c).filter(|cand| {
                    cand.kind == arr.kind
                        || (cand.kind == ModelKind::Folder && arr.kind == ModelKind::SingleFile)
                        || (file_to_folder
                            && cand.kind == ModelKind::SingleFile
                            && arr.kind == ModelKind::Folder)
                })?;
                let old_share = n as f64 / cand.keys.len() as f64;
                let new_share = n as f64 / arr.keys.len() as f64;
                let ok = match arr.kind {
                    // A folder model that became a project file when the
                    // grouping rule changed (2026-12): the same files, so
                    // the same model. And, before the sliced upgrade's
                    // merge, the other way round.
                    _ if cand.kind != arr.kind => old_share >= MIN_SHARE && new_share >= MIN_SHARE,
                    // One file: the same file. A part in several formats
                    // matches like a folder.
                    ModelKind::SingleFile if cand.keys.len() == 1 && arr.keys.len() == 1 => n == 1,
                    ModelKind::SingleFile => old_share >= MIN_SHARE && new_share >= MIN_SHARE,
                    ModelKind::Folder => old_share >= MIN_SHARE && new_share >= MIN_SHARE,
                };
                ok.then_some((c, old_share.min(new_share)))
            })
            .collect();
        scored.sort_by(|x, y| y.1.total_cmp(&x.1));
        match scored.as_slice() {
            [] => {}
            [(c, _)] => {
                best.insert(a, *c);
            }
            [(c, s1), (_, s2), ..] if s1 > s2 => {
                best.insert(a, *c);
            }
            // Two equally good candidates: leave both alone.
            _ => {}
        }
    }

    // A candidate claimed by two arrivals (a copy next to the move) is
    // ambiguous for both.
    let mut claims: HashMap<usize, usize> = HashMap::new();
    for c in best.values() {
        *claims.entry(*c).or_default() += 1;
    }
    best.retain(|_, c| claims.get(c) == Some(&1));
    best
}

/// Pairs folder arrivals with the single-file candidates whose files they
/// now hold: the files of one model each (a 3MF beside a folder's other
/// parts was split into one card per file by the 2026-12-02 rule; since
/// 2026-12-03 those parts are one folder model again). Returns
/// `arrival index → candidate indices`, ascending. A candidate counts when
/// most of its parts are in the arrival; the arrival must be made up
/// mostly of such candidates' parts. Candidates in `taken` (already
/// matched by [`match_moves`]) and candidates two arrivals want are left
/// alone.
pub fn match_absorbed(
    arrivals: &[Arrival],
    candidates: &[Candidate],
    taken: &HashSet<usize>,
) -> HashMap<usize, Vec<usize>> {
    let mut by_key: HashMap<Key, Vec<usize>> = HashMap::new();
    for (c, cand) in candidates.iter().enumerate() {
        if cand.kind != ModelKind::SingleFile || taken.contains(&c) {
            continue;
        }
        for k in &cand.keys {
            let list = by_key.entry(*k).or_default();
            if list.last() != Some(&c) {
                list.push(c);
            }
        }
    }
    if by_key.is_empty() {
        return HashMap::new();
    }

    let mut wanted: HashMap<usize, Vec<usize>> = HashMap::new();
    for (a, arr) in arrivals.iter().enumerate() {
        if arr.kind != ModelKind::Folder
            || arr.keys.is_empty()
            || arr.keys.iter().any(Option::is_none)
        {
            continue;
        }
        let mut hits: HashMap<usize, usize> = HashMap::new();
        for k in arr.keys.iter().flatten() {
            for &c in by_key.get(k).map(Vec::as_slice).unwrap_or_default() {
                *hits.entry(c).or_default() += 1;
            }
        }
        let mut inside: Vec<usize> = hits
            .into_iter()
            .filter(|&(c, n)| {
                candidates
                    .get(c)
                    .is_some_and(|cand| n as f64 / cand.keys.len() as f64 >= MIN_SHARE)
            })
            .map(|(c, _)| c)
            .collect();
        inside.sort_unstable();
        if !inside.is_empty() {
            wanted.insert(a, inside);
        }
    }

    let mut claims: HashMap<usize, usize> = HashMap::new();
    for c in wanted.values().flatten() {
        *claims.entry(*c).or_default() += 1;
    }
    wanted
        .into_iter()
        .filter_map(|(a, mut cands)| {
            cands.retain(|c| claims.get(c) == Some(&1));
            let arr = arrivals.get(a)?;
            let held: HashSet<Key> = cands
                .iter()
                .filter_map(|&c| candidates.get(c))
                .flat_map(|cand| cand.keys.iter().copied())
                .collect();
            let covered = arr
                .keys
                .iter()
                .flatten()
                .filter(|k| held.contains(k))
                .count();
            (!cands.is_empty() && covered as f64 / arr.keys.len() as f64 >= MIN_SHARE)
                .then_some((a, cands))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(keys: &[u64]) -> Candidate {
        Candidate {
            kind: ModelKind::Folder,
            keys: keys.iter().map(|&k| (k, k)).collect(),
        }
    }

    fn arrival(kind: ModelKind, keys: &[u64]) -> Arrival {
        Arrival {
            kind,
            keys: keys.iter().map(|&k| Some((k, k))).collect(),
        }
    }

    #[test]
    fn exact_folder_match() {
        let m = match_moves(
            &[arrival(ModelKind::Folder, &[1, 2, 3])],
            &[folder(&[9]), folder(&[3, 1, 2])],
        );
        assert_eq!(m.get(&0), Some(&1));
    }

    #[test]
    fn four_of_five_parts_match() {
        let m = match_moves(
            &[arrival(ModelKind::Folder, &[1, 2, 3, 4, 50])],
            &[folder(&[1, 2, 3, 4, 5])],
        );
        assert_eq!(m.get(&0), Some(&0));
    }

    #[test]
    fn three_of_five_is_not_enough() {
        let m = match_moves(
            &[arrival(ModelKind::Folder, &[1, 2, 3, 40, 50])],
            &[folder(&[1, 2, 3, 4, 5])],
        );
        assert!(m.is_empty());
    }

    #[test]
    fn small_model_does_not_swallow_a_big_folder() {
        let m = match_moves(
            &[arrival(ModelKind::Folder, &[1, 2, 3, 4, 5, 6])],
            &[folder(&[1])],
        );
        assert!(m.is_empty());
    }

    #[test]
    fn two_arrivals_for_one_candidate_match_neither() {
        let m = match_moves(
            &[
                arrival(ModelKind::Folder, &[1, 2]),
                arrival(ModelKind::Folder, &[1, 2]),
            ],
            &[folder(&[1, 2])],
        );
        assert!(m.is_empty());
    }

    #[test]
    fn two_equal_candidates_match_neither() {
        let m = match_moves(
            &[arrival(ModelKind::Folder, &[1, 2])],
            &[folder(&[1, 2]), folder(&[1, 2])],
        );
        assert!(m.is_empty());
    }

    #[test]
    fn single_file_needs_same_kind_and_key() {
        let file = Candidate {
            kind: ModelKind::SingleFile,
            keys: vec![(7, 7)],
        };
        let m = match_moves(
            &[
                arrival(ModelKind::Folder, &[7]),
                arrival(ModelKind::SingleFile, &[7]),
            ],
            &[file],
        );
        assert_eq!(m.len(), 1);
        assert_eq!(m.get(&1), Some(&0));
    }

    #[test]
    fn folder_model_becomes_project_file() {
        // Orc/ held orc.3mf and orc.stl; now Orc/orc.3mf is the model.
        let m = match_moves(
            &[arrival(ModelKind::SingleFile, &[1, 2])],
            &[folder(&[1, 2])],
        );
        assert_eq!(m.get(&0), Some(&0));
        // A folder split into several projects keeps none of them.
        let m = match_moves(
            &[
                arrival(ModelKind::SingleFile, &[1]),
                arrival(ModelKind::SingleFile, &[2]),
            ],
            &[folder(&[1, 2])],
        );
        assert!(m.is_empty());
    }

    fn file(keys: &[u64]) -> Candidate {
        Candidate {
            kind: ModelKind::SingleFile,
            keys: keys.iter().map(|&k| (k, k)).collect(),
        }
    }

    #[test]
    fn folder_takes_back_its_split_parts() {
        // Box/b.stl and Box/c.stl were cards of their own; now Box is.
        let arrivals = [arrival(ModelKind::Folder, &[2, 3])];
        let cands = [file(&[1]), file(&[2]), file(&[3])];
        assert!(match_moves(&arrivals, &cands).is_empty());
        let m = match_absorbed(&arrivals, &cands, &HashSet::new());
        assert_eq!(m.get(&0), Some(&vec![1, 2]));
        // One of them already went elsewhere.
        let m = match_absorbed(&arrivals, &cands, &HashSet::from([2]));
        assert!(m.is_empty(), "half the folder is not enough: {m:?}");
    }

    #[test]
    fn absorbing_needs_most_of_the_folder() {
        let m = match_absorbed(
            &[arrival(ModelKind::Folder, &[1, 2, 3, 4, 5])],
            &[file(&[1])],
            &HashSet::new(),
        );
        assert!(m.is_empty());
    }

    #[test]
    fn absorbing_skips_contested_and_other_kinds() {
        let m = match_absorbed(
            &[
                arrival(ModelKind::Folder, &[1]),
                arrival(ModelKind::Folder, &[1]),
                arrival(ModelKind::SingleFile, &[2]),
            ],
            &[file(&[1]), file(&[2]), folder(&[1])],
            &HashSet::new(),
        );
        assert!(m.is_empty());
    }

    #[test]
    fn single_file_becomes_folder_only_for_the_sliced_upgrade() {
        // Boat/ held boat.stl and Boat.gcode.3mf (once a 3MF): boat.stl was
        // a model of its own; now Boat/ is the model.
        let file = || Candidate {
            kind: ModelKind::SingleFile,
            keys: vec![(1, 1)],
        };
        let boat = arrival(ModelKind::Folder, &[1]);
        assert!(match_moves(std::slice::from_ref(&boat), &[file()]).is_empty());
        let m = match_moves_with(std::slice::from_ref(&boat), &[file()], true);
        assert_eq!(m.get(&0), Some(&0));
        // A folder of two such files keeps neither: too small a share.
        let dragon = arrival(ModelKind::Folder, &[1, 2]);
        let head = Candidate {
            kind: ModelKind::SingleFile,
            keys: vec![(2, 2)],
        };
        assert!(match_moves_with(&[dragon], &[file(), head], true).is_empty());
    }

    #[test]
    fn unfingerprinted_arrival_is_skipped() {
        let a = Arrival {
            kind: ModelKind::Folder,
            keys: vec![Some((1, 1)), None],
        };
        assert!(match_moves(&[a], &[folder(&[1])]).is_empty());
    }
}
