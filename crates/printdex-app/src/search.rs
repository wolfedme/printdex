//! Search sequencing: typing starts a query once the keys rest for
//! [`SEARCH_DEBOUNCE`], and results of an older query never replace those
//! of a newer one.

use printdex_core::{Grouping, ModelHit, Scope, SearchFilter, SortOrder};

use crate::sections::{Section, split};

/// Maximum results per query; the status bar says when a result is capped.
pub const SEARCH_LIMIT: u32 = 5_000;

/// How long typing rests before the query runs: each keystroke of a
/// 5,000-row search cost 90-500 ms at 333k models.
pub const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(120);

/// Everything that decides which models are shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Query {
    pub text: String,
    pub scope: Scope,
    pub filter: SearchFilter,
    pub sort: SortOrder,
    pub grouping: Grouping,
}

/// Identifies one query run. Carried by the async task and handed back with
/// its results.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub generation: u64,
    pub query: Query,
}

/// Current query and its latest accepted results.
#[derive(Debug, Default)]
pub struct SearchState {
    pub query: Query,
    generation: u64,
    /// Typed text waiting for [`SEARCH_DEBOUNCE`] to pass.
    debounced: Option<Ticket>,
    pub hits: Vec<ModelHit>,
    /// Folder sections of `hits`; empty when the query isn't grouped.
    pub sections: Vec<Section>,
    pub total: u64,
    pub loading: bool,
    /// Whether results have ever arrived (distinguishes "loading" from "empty").
    pub loaded: bool,
}

impl SearchState {
    /// Replaces the query; returns a ticket when it changed.
    pub fn begin(&mut self, query: Query) -> Option<Ticket> {
        if self.loaded && query == self.query {
            return None;
        }
        self.query = query;
        Some(self.refresh())
    }

    /// Changes the query with `f`; returns a ticket when it changed.
    pub fn update(&mut self, f: impl FnOnce(&mut Query)) -> Option<Ticket> {
        let mut q = self.query.clone();
        f(&mut q);
        self.begin(q)
    }

    /// Re-runs the current query (after a scan, for example).
    pub fn refresh(&mut self) -> Ticket {
        self.generation += 1;
        // A run now covers what was typed.
        self.debounced = None;
        self.loading = true;
        Ticket {
            generation: self.generation,
            query: self.query.clone(),
        }
    }

    /// The current query run's number (tests).
    #[cfg(test)]
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Holds `ticket` (from typing) until [`SearchState::settle`].
    pub fn debounce(&mut self, ticket: Ticket) {
        self.debounced = Some(ticket);
    }

    /// The held ticket, when the timer started for run `generation` is
    /// still the current one; `None` once typing went on (a later timer
    /// runs it) or something else ran the query.
    pub fn settle(&mut self, generation: u64) -> Option<Ticket> {
        if generation != self.generation {
            return None;
        }
        self.debounced.take_if(|t| t.generation == generation)
    }

    /// Whether `ticket` is the latest query run.
    pub fn is_current(&self, ticket: &Ticket) -> bool {
        ticket.generation == self.generation
    }

    /// Stores results for `ticket` unless a newer query has started.
    pub fn accept(&mut self, ticket: &Ticket, hits: Vec<ModelHit>, total: u64) -> bool {
        if !self.is_current(ticket) {
            return false;
        }
        self.sections = match ticket.query.grouping {
            Grouping::Folder => split(&hits, &ticket.query.scope),
            Grouping::Flat => Vec::new(),
        };
        self.hits = hits;
        self.total = total;
        self.loading = false;
        self.loaded = true;
        true
    }

    /// Whether more models match than were returned.
    pub fn capped(&self) -> bool {
        self.total > self.hits.len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use printdex_core::{LibraryId, ModelId, ModelKind};

    fn hit(name: &str) -> ModelHit {
        ModelHit {
            id: ModelId::new(),
            library_id: LibraryId::new(),
            name: name.into(),
            rel_path: name.into(),
            kind: ModelKind::Folder,
            number: None,
            part_count: 1,
            missing: false,
            created_at: 0,
            material: None,
            preview_material: Default::default(),
            recipe: None,
            last_print: None,
            favourite: false,
            queue_place: None,
        }
    }

    #[test]
    fn stale_results_are_dropped() {
        let mut s = SearchState::default();
        let t1 = s.update(|q| q.text = "d".into()).unwrap();
        let t2 = s.update(|q| q.text = "dr".into()).unwrap();
        assert!(!s.accept(&t1, vec![hit("Dog"), hit("Dragon")], 2));
        assert!(s.hits.is_empty());
        assert!(s.loading);
        assert!(s.accept(&t2, vec![hit("Dragon")], 1));
        assert_eq!(s.hits.len(), 1);
        assert!(!s.loading);
    }

    #[test]
    fn same_text_does_not_restart() {
        let mut s = SearchState::default();
        let t = s.update(|q| q.text = "dragon".into()).unwrap();
        s.accept(&t, vec![], 0);
        assert_eq!(s.update(|q| q.text = "dragon".into()), None);
        assert!(
            s.update(|q| q.scope = Scope::Library(LibraryId::new()))
                .is_some()
        );
        assert!(s.update(|q| q.sort = SortOrder::RecentlyAdded).is_some());
    }

    #[test]
    fn refresh_keeps_text_and_scope() {
        let mut s = SearchState::default();
        let lib = LibraryId::new();
        let t1 = s
            .update(|q| {
                q.text = "orc".into();
                q.scope = Scope::Library(lib);
            })
            .unwrap();
        let t2 = s.refresh();
        assert_eq!(
            (t2.query.text.as_str(), &t2.query.scope),
            ("orc", &Scope::Library(lib))
        );
        assert!(t2.generation > t1.generation);
    }

    #[test]
    fn capped_when_total_exceeds_hits() {
        let mut s = SearchState::default();
        let t = s.refresh();
        s.accept(&t, vec![hit("a")], 7);
        assert!(s.capped());
    }
}
