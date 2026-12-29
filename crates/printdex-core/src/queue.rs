//! The print queue: what to print next and how many (print queue design).
//!
//! One entry per model. Positions are a global `REAL` sort key so a move
//! rewrites one row.

use crate::ids::{AttemptId, ModelId};

/// How long a finished entry stays before it is deleted, in ms.
pub const DONE_KEEP_MS: i64 = 90 * 24 * 60 * 60 * 1000;

/// A model on the queue.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueEntry {
    pub model: ModelId,
    /// How many to print, 1 to 99.
    pub wanted: u32,
    /// Sort key; the lowest is next up.
    pub position: f64,
    /// File names to print; empty means the whole model.
    pub parts: Vec<String>,
    pub note: String,
    pub added_at: i64,
    /// Set when nothing is left to print.
    pub done_at: Option<i64>,
    pub updated_at: i64,
}

/// How an entry stood right after a change, so its Undo can tell whether
/// anything changed it since (then Undo leaves it alone rather than throw
/// that change away).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueMark {
    pub updated_at: i64,
    pub done: bool,
    /// Prints counted on it.
    pub counted: u32,
}

/// An entry as it was, with the attempts counted on it: what Undo puts
/// back.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueSnapshot {
    pub entry: QueueEntry,
    pub counted: Vec<AttemptId>,
}

/// What queueing a model did.
#[derive(Clone, Debug, PartialEq)]
pub enum Queued {
    /// It wasn't queued: a new entry.
    New,
    /// Its done entry reopened; this is how it was.
    Reopened(QueueSnapshot),
    /// Its active entry took the new options; this is how it was.
    Updated(QueueSnapshot),
    /// Already queued and left as it was (add-if-absent).
    Already,
}

/// What a bulk add did, for its Undo: models newly queued and done
/// entries it reopened (as they were).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QueueBatch {
    pub added: Vec<ModelId>,
    pub reopened: Vec<QueueSnapshot>,
}

impl QueueBatch {
    /// How many models it queued.
    pub fn count(&self) -> u32 {
        u32::try_from(self.added.len() + self.reopened.len()).unwrap_or(u32::MAX)
    }
}

/// Where a model goes in the queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    Next,
    End,
    After(ModelId),
}

/// What the user chose when queueing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueOptions {
    pub wanted: u32,
    pub place: Place,
    pub parts: Vec<String>,
    pub note: String,
}

impl Default for QueueOptions {
    fn default() -> Self {
        Self {
            wanted: 1,
            place: Place::End,
            parts: Vec::new(),
            note: String::new(),
        }
    }
}

/// The position for a new or moved entry. `order` is the other entries,
/// ascending by position. After an unknown model is the end.
pub fn position_for(place: &Place, order: &[(ModelId, f64)]) -> f64 {
    let end = || order.last().map_or(0.0, |&(_, p)| p + 1.0);
    match place {
        Place::Next => order.first().map_or(0.0, |&(_, p)| p - 1.0),
        Place::End => end(),
        Place::After(m) => match order.iter().position(|(id, _)| id == m) {
            Some(i) => match (order.get(i), order.get(i + 1)) {
                (Some(&(_, here)), Some(&(_, next))) => (here + next) / 2.0,
                _ => end(),
            },
            None => end(),
        },
    }
}

/// Whether an attempt's parts cover an entry's. Empty on either side is the
/// whole model.
pub fn covers(entry_parts: &[String], attempt_parts: &[String]) -> bool {
    entry_parts.is_empty()
        || attempt_parts.is_empty()
        || entry_parts.iter().all(|p| attempt_parts.contains(p))
}

/// How many are still to print.
pub fn left(wanted: u32, counted: u32) -> u32 {
    wanted.saturating_sub(counted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(n: usize) -> Vec<(ModelId, f64)> {
        (0..n).map(|i| (ModelId::new(), i as f64 * 2.0)).collect()
    }
    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn next_goes_before_first() {
        assert_eq!(position_for(&Place::Next, &order(3)), -1.0);
    }
    #[test]
    fn end_goes_after_last() {
        assert_eq!(position_for(&Place::End, &order(3)), 5.0);
    }
    #[test]
    fn empty_queue_is_zero() {
        assert_eq!(position_for(&Place::Next, &[]), 0.0);
        assert_eq!(position_for(&Place::End, &[]), 0.0);
    }
    #[test]
    fn after_is_midpoint() {
        let o = order(3);
        assert_eq!(position_for(&Place::After(o[0].0), &o), 1.0);
    }
    #[test]
    fn after_last_is_end() {
        let o = order(3);
        assert_eq!(position_for(&Place::After(o[2].0), &o), 5.0);
    }
    #[test]
    fn after_unknown_is_end() {
        assert_eq!(position_for(&Place::After(ModelId::new()), &order(3)), 5.0);
    }
    #[test]
    fn covers_empty_entry_is_whole_model() {
        assert!(covers(&[], &s(&["a.stl"])));
    }
    #[test]
    fn covers_empty_attempt_prints_all() {
        assert!(covers(&s(&["a.stl"]), &[]));
    }
    #[test]
    fn covers_subset_false() {
        assert!(!covers(&s(&["a.stl", "b.stl"]), &s(&["a.stl"])));
        assert!(covers(&s(&["a.stl"]), &s(&["a.stl", "b.stl"])));
    }
    #[test]
    fn left_saturates() {
        assert_eq!(left(2, 3), 0);
        assert_eq!(left(3, 1), 2);
    }
}
