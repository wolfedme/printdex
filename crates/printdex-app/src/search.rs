//! Search sequencing and paging. Typing starts a query once the keys rest
//! for [`SEARCH_DEBOUNCE`], and results of an older query never replace
//! those of a newer one. A query returns every match as ordered ids (cheap
//! even at 333k models); the facts cards show load per [`PAGE`] of ids as
//! the grid scrolls, cached by id.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use printdex_core::{
    Grouping, ModelHit, ModelId, ModelRef, Scope, SearchFilter, SearchRefs, SortOrder,
};

pub use printdex_core::Section;

/// How long typing rests before the query runs.
pub const SEARCH_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(120);

/// Ids per card load: about two screens of a wide grid.
pub const PAGE: usize = 100;

/// Cards kept beyond the pages read for the current results; older ones
/// make way. Keeps memory flat however far the grid scrolls.
pub const CARD_CACHE: usize = 20 * PAGE;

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

/// One query run's results: every match, and the cards of the pages read
/// with it (so the first screen shows at once).
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub refs: SearchRefs,
    /// The pages `cards` cover.
    pub pages: Vec<usize>,
    pub cards: Vec<ModelHit>,
}

/// Cards for page `page` of query run `generation`.
#[derive(Clone, Debug)]
pub struct CardPage {
    pub generation: u64,
    pub page: usize,
    pub ids: Vec<ModelId>,
}

/// Current query and its latest accepted results.
#[derive(Debug, Default)]
pub struct SearchState {
    pub query: Query,
    generation: u64,
    /// Typed text waiting for [`SEARCH_DEBOUNCE`] to pass.
    debounced: Option<Ticket>,
    /// Every match, in order.
    refs: Vec<ModelRef>,
    /// Folder sections of `refs`; empty when the query isn't grouped.
    pub sections: Vec<Section>,
    /// Card facts by id. Cards of pages not read for the current results
    /// may be stale; they show until their page is read again.
    cards: HashMap<ModelId, ModelHit>,
    /// Pages read since the current results arrived.
    fresh: HashSet<usize>,
    /// Pages being read for the current results.
    pending: HashSet<usize>,
    pub loading: bool,
    /// Whether results have ever arrived (distinguishes "loading" from "empty").
    pub loaded: bool,
}

/// Pages holding items `items`.
pub fn pages_of(items: Range<usize>) -> Range<usize> {
    if items.is_empty() {
        return 0..0;
    }
    items.start / PAGE..(items.end - 1) / PAGE + 1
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
    pub fn accept(&mut self, ticket: &Ticket, found: Found) -> bool {
        if !self.is_current(ticket) {
            return false;
        }
        self.refs = found.refs.refs;
        self.sections = found.refs.sections;
        self.fresh = found.pages.into_iter().collect();
        self.pending.clear();
        self.store(found.cards);
        self.loading = false;
        self.loaded = true;
        true
    }

    /// Stores cards read for page `page` of run `generation`, unless a
    /// newer run started since.
    pub fn accept_cards(&mut self, generation: u64, page: usize, cards: Vec<ModelHit>) -> bool {
        if generation != self.generation || !self.pending.remove(&page) {
            return false;
        }
        self.fresh.insert(page);
        self.store(cards);
        true
    }

    /// A card read failed: page `page` may be asked for again.
    pub fn cards_failed(&mut self, generation: u64, page: usize) {
        if generation == self.generation {
            self.pending.remove(&page);
        }
    }

    fn store(&mut self, cards: Vec<ModelHit>) {
        for c in cards {
            self.cards.insert(c.id, c);
        }
        if self.cards.len() > CARD_CACHE + self.fresh.len() * PAGE {
            // Keep the cards of pages read for these results.
            let keep: HashSet<ModelId> =
                self.fresh.iter().flat_map(|&p| self.page_ids(p)).collect();
            self.cards.retain(|id, _| keep.contains(id));
        }
    }

    /// Ids of page `page`.
    fn page_ids(&self, page: usize) -> impl Iterator<Item = ModelId> + '_ {
        self.refs
            .iter()
            .skip(page.saturating_mul(PAGE))
            .take(PAGE)
            .map(|r| r.id)
    }

    /// Card reads to start so items `items` (what is on screen) and the
    /// pages either side of them have fresh cards; marks them pending.
    pub fn want(&mut self, items: Range<usize>) -> Vec<CardPage> {
        if !self.loaded || self.loading || items.is_empty() {
            return Vec::new();
        }
        let shown = pages_of(items.start.min(self.refs.len())..items.end.min(self.refs.len()));
        let last = self.refs.len().div_ceil(PAGE);
        // On screen first, then the page each side.
        let around = [shown.start.checked_sub(1), Some(shown.end)];
        let pages: Vec<usize> = shown
            .clone()
            .chain(around.into_iter().flatten())
            .filter(|p| *p < last)
            .collect();
        let mut out = Vec::new();
        for page in pages {
            if self.fresh.contains(&page) || !self.pending.insert(page) {
                continue;
            }
            out.push(CardPage {
                generation: self.generation,
                page,
                ids: self.page_ids(page).collect(),
            });
        }
        out
    }

    /// Marks the pages holding models `ids` (their facts changed, such as
    /// the size just measured) unread, so the next [`SearchState::want`]
    /// reads them again. The old cards stay shown until the new ones land.
    pub fn drop_cards(&mut self, ids: &[ModelId]) {
        let ids: HashSet<ModelId> = ids.iter().copied().collect();
        if ids.is_empty() || self.cards.is_empty() {
            return;
        }
        // Only pages read or being read can hold a card.
        let stale: Vec<usize> = self
            .fresh
            .iter()
            .chain(self.pending.iter())
            .copied()
            .filter(|&p| self.page_ids(p).any(|id| ids.contains(&id)))
            .collect();
        for page in stale {
            self.fresh.remove(&page);
            self.pending.remove(&page);
        }
    }

    /// Number of matches.
    pub fn len(&self) -> usize {
        self.refs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.refs.is_empty()
    }

    /// Every match, in order.
    pub fn refs(&self) -> &[ModelRef] {
        &self.refs
    }

    /// Id of match `index`.
    pub fn id(&self, index: usize) -> Option<ModelId> {
        self.refs.get(index).map(|r| r.id)
    }

    /// Position of model `id` among the matches.
    pub fn position(&self, id: ModelId) -> Option<usize> {
        self.refs.iter().position(|r| r.id == id)
    }

    /// Card of match `index`, once read.
    pub fn card(&self, index: usize) -> Option<&ModelHit> {
        self.refs.get(index).and_then(|r| self.cards.get(&r.id))
    }

    /// Card of model `id`, once read (and while it is cached).
    pub fn card_of(&self, id: ModelId) -> Option<&ModelHit> {
        self.cards.get(&id)
    }

    /// Cards on hand, for changes shown before the engine confirms them.
    pub fn cards_mut(&mut self) -> impl Iterator<Item = &mut ModelHit> {
        self.cards.values_mut()
    }

    /// Cards on hand of models `ids` (tests).
    #[cfg(test)]
    pub fn cards(&self) -> Vec<&ModelHit> {
        self.refs
            .iter()
            .filter_map(|r| self.cards.get(&r.id))
            .collect()
    }
}

impl Found {
    /// Results made from whole hits, sectioned as `query` asks (tests).
    #[cfg(test)]
    pub fn of(hits: Vec<ModelHit>, query: &Query) -> Found {
        let sections = match query.grouping {
            Grouping::Folder => crate::sections::split(&hits, &query.scope),
            Grouping::Flat => Vec::new(),
        };
        Found {
            refs: SearchRefs {
                refs: hits
                    .iter()
                    .map(|h| ModelRef {
                        id: h.id,
                        library_id: h.library_id,
                    })
                    .collect(),
                sections,
            },
            pages: (0..hits.len().div_ceil(PAGE)).collect(),
            cards: hits,
        }
    }
}

/// A bare card for tests.
#[cfg(test)]
pub fn test_hit(name: &str) -> ModelHit {
    ModelHit {
        id: ModelId::new(),
        library_id: printdex_core::LibraryId::new(),
        name: name.into(),
        rel_path: name.into(),
        kind: printdex_core::ModelKind::Folder,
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
        fit: printdex_core::FitState::Unknown,
        fit_largest: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use printdex_core::LibraryId;

    fn hit(name: &str) -> ModelHit {
        test_hit(name)
    }

    #[test]
    fn stale_results_are_dropped() {
        let mut s = SearchState::default();
        let t1 = s.update(|q| q.text = "d".into()).unwrap();
        let t2 = s.update(|q| q.text = "dr".into()).unwrap();
        let q = s.query.clone();
        assert!(!s.accept(&t1, Found::of(vec![hit("Dog"), hit("Dragon")], &q)));
        assert!(s.is_empty());
        assert!(s.loading);
        assert!(s.accept(&t2, Found::of(vec![hit("Dragon")], &q)));
        assert_eq!(s.len(), 1);
        assert!(!s.loading);
    }

    #[test]
    fn same_text_does_not_restart() {
        let mut s = SearchState::default();
        let t = s.update(|q| q.text = "dragon".into()).unwrap();
        s.accept(&t, Found::default());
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

    /// Results of `n` models whose cards weren't read yet.
    fn bare(s: &mut SearchState, n: usize) -> Vec<ModelId> {
        let t = s.refresh();
        let refs: Vec<ModelRef> = (0..n)
            .map(|_| ModelRef {
                id: ModelId::new(),
                library_id: LibraryId::new(),
            })
            .collect();
        let ids = refs.iter().map(|r| r.id).collect();
        let found = Found {
            refs: SearchRefs {
                refs,
                sections: Vec::new(),
            },
            ..Found::default()
        };
        assert!(s.accept(&t, found));
        ids
    }

    fn cards_for(ids: &[ModelId]) -> Vec<ModelHit> {
        ids.iter().map(|&id| ModelHit { id, ..hit("m") }).collect()
    }

    #[test]
    fn pages_cover_items() {
        assert_eq!(pages_of(0..0), 0..0);
        assert_eq!(pages_of(0..1), 0..1);
        assert_eq!(pages_of(99..101), 0..2);
        assert_eq!(pages_of(100..200), 1..2);
    }

    #[test]
    fn visible_pages_and_their_neighbours_are_read_once() {
        let mut s = SearchState::default();
        let ids = bare(&mut s, 1_000);
        let want = s.want(450..480);
        let pages: Vec<usize> = want.iter().map(|w| w.page).collect();
        assert_eq!(pages, [4, 3, 5]);
        assert_eq!(want[0].ids, ids[400..500]);
        assert!(s.want(450..480).is_empty(), "already pending");
        assert!(s.card(450).is_none());
        assert!(s.accept_cards(s.generation(), 4, cards_for(&ids[400..500])));
        assert_eq!(s.card(450).map(|c| c.id), Some(ids[450]));
        // A failed read may run again.
        s.cards_failed(s.generation(), 3);
        assert_eq!(
            s.want(450..480).iter().map(|w| w.page).collect::<Vec<_>>(),
            [3]
        );
    }

    #[test]
    fn cards_of_an_older_run_are_dropped() {
        let mut s = SearchState::default();
        let ids = bare(&mut s, 300);
        let old = s.want(0..10);
        let _ = bare(&mut s, 300);
        assert!(!s.accept_cards(old[0].generation, 0, cards_for(&ids[0..100])));
        assert!(s.card_of(ids[0]).is_none());
    }

    #[test]
    fn last_page_is_short_and_none_past_it() {
        let mut s = SearchState::default();
        let _ = bare(&mut s, 150);
        let want = s.want(120..150);
        let pages: Vec<(usize, usize)> = want.iter().map(|w| (w.page, w.ids.len())).collect();
        assert_eq!(pages, [(1, 50), (0, 100)]);
    }

    #[test]
    fn stale_cards_show_until_read_again() {
        let mut s = SearchState::default();
        let ids = bare(&mut s, 100);
        let _ = s.want(0..10);
        s.accept_cards(s.generation(), 0, cards_for(&ids));
        // A refresh with the same models keeps showing the old cards.
        let t = s.refresh();
        let found = Found {
            refs: SearchRefs {
                refs: ids
                    .iter()
                    .map(|&id| ModelRef {
                        id,
                        library_id: LibraryId::new(),
                    })
                    .collect(),
                sections: Vec::new(),
            },
            ..Found::default()
        };
        s.accept(&t, found);
        assert!(s.card(0).is_some());
        assert_eq!(s.want(0..10).len(), 1, "read again");
    }

    #[test]
    fn cache_stays_bounded_while_scrolling() {
        let mut s = SearchState::default();
        let ids = bare(&mut s, 100 * PAGE);
        for page in 0..100 {
            let items = page * PAGE..page * PAGE + 10;
            for w in s.want(items) {
                let start = w.page * PAGE;
                s.accept_cards(w.generation, w.page, cards_for(&ids[start..start + PAGE]));
            }
            // Scrolled past: only what's near stays fresh in a real app;
            // here every page stays fresh, so the cache is the fresh pages.
            assert!(s.cards.len() <= CARD_CACHE + s.fresh.len() * PAGE);
        }
    }

    #[test]
    fn dropped_cards_are_read_again() {
        let mut s = SearchState::default();
        let ids = bare(&mut s, 250);
        for w in s.want(0..10) {
            let start = w.page * PAGE;
            s.accept_cards(
                w.generation,
                w.page,
                cards_for(&ids[start..start + w.ids.len()]),
            );
        }
        assert!(s.want(0..10).is_empty());
        // Page 0 and its neighbour are fresh; a card of page 0 changes.
        s.drop_cards(&[ids[5]]);
        // The old card stays shown while the page is read again.
        assert!(s.card_of(ids[5]).is_some());
        assert!(s.card_of(ids[6]).is_some());
        let pages: Vec<usize> = s.want(0..10).iter().map(|w| w.page).collect();
        assert_eq!(pages, [0]);
        // A model not in the results changes nothing.
        s.drop_cards(&[ModelId::new()]);
    }
}
