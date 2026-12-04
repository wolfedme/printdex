//! Queueing and starring (print queue design §7.1-§7.3): the card buttons,
//! the model page's header and "In the queue" pane, Q / Shift+Q / F, the
//! selection bar's bulk actions, the toast with Undo, and the entry
//! popover's state (its view is in `view/queue_popover.rs`).

use std::sync::Arc;

use iced::Task;
use printdex_core::{AttemptResult, CoreError, ModelId, Place, QueueItem, QueueOptions};

use crate::app::{App, Message, ModelView, Screen};
use crate::i18n::{Arg, t, t_args};
use crate::prints::Pr;

/// Most prints one entry asks for (constraints: amount 1–99).
pub const MAX_AMOUNT: u32 = 99;

/// The queue state the library shows: the popover and the toast.
#[derive(Default)]
pub struct QueueUi {
    pub popover: Option<QueuePopover>,
    pub toast: Option<QueueToast>,
    /// A quick add finished: its toast waits for results that show the
    /// model's new place ("Added to queue · #6").
    pending: Option<ModelId>,
    /// The open model's entry, for its header button and side pane.
    pub page: Option<PageEntry>,
}

impl QueueUi {
    /// The results a quick add's toast waited for failed: no toast.
    pub fn forget_pending(&mut self) {
        self.pending = None;
    }
}

/// The open model's place in the queue, as last read.
#[derive(Clone, Debug, PartialEq)]
pub struct PageEntry {
    pub model: ModelId,
    /// `None` when it isn't queued.
    pub item: Option<QueueItem>,
}

/// "Added to queue · #6" with Undo, in the undo toast's place.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueToast {
    pub text: String,
    pub undo: Option<QueueUndo>,
    /// Shares the file toast's counter: a newer file toast hides it.
    pub seq: u64,
}

/// What the popover hangs from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    /// The Queue button of a card or list row.
    Card,
    /// The model page's "Add to queue" split button.
    Header,
}

/// The "Add to print queue" / entry popover.
#[derive(Clone, Debug, PartialEq)]
pub struct QueuePopover {
    pub model: ModelId,
    pub opts: QueueOptions,
    /// The model was queued when it opened: Save updates, Remove shows.
    pub existing: bool,
    pub anchor: Anchor,
    /// The entry as it was when the popover opened, once read (Undo puts
    /// it back).
    pub before: Option<QueueOptions>,
    /// The other active entries, next up first, with their names (for
    /// "After…"); `None` until the queue has been read.
    pub queued: Option<Vec<(ModelId, String)>>,
    /// The model's parts by file name (one per part, whatever its
    /// formats); `None` until read.
    pub parts: Option<Vec<String>>,
    /// The "After…" list is open.
    pub after_open: bool,
}

impl QueuePopover {
    fn new(model: ModelId, existing: bool, anchor: Anchor) -> QueuePopover {
        QueuePopover {
            model,
            opts: QueueOptions::default(),
            existing,
            anchor,
            before: None,
            queued: None,
            parts: None,
            after_open: false,
        }
    }

    /// The entries "After…" offers: every other active one.
    pub fn after_choices(&self) -> &[(ModelId, String)] {
        self.queued.as_deref().unwrap_or_default()
    }

    /// The name of the entry it goes after, when "After…" is picked.
    pub fn after_name(&self) -> Option<String> {
        let Place::After(m) = self.opts.place else {
            return None;
        };
        self.after_choices()
            .iter()
            .find(|(id, _)| *id == m)
            .map(|(_, name)| name.clone())
    }

    /// Parts get checkboxes only when there is more than one.
    pub fn shows_parts(&self) -> bool {
        self.parts.as_ref().is_some_and(|p| p.len() > 1)
    }

    /// Whether `part` is to be printed (no parts listed: all of them).
    pub fn part_on(&self, part: &str) -> bool {
        self.opts.parts.is_empty() || self.opts.parts.iter().any(|p| p == part)
    }

    /// Applies a change to the options. Save, Remove and Close are the
    /// app's.
    pub fn pick(&mut self, msg: PopMsg) {
        match msg {
            PopMsg::Amount(n) => self.opts.wanted = n.clamp(1, MAX_AMOUNT),
            PopMsg::Place(place) => {
                self.opts.place = place;
                self.after_open = false;
            }
            PopMsg::AfterList(open) => {
                // Picking "After…" starts at the end: after the last one.
                if open
                    && !matches!(self.opts.place, Place::After(_))
                    && let Some((last, _)) = self.after_choices().last()
                {
                    self.opts.place = Place::After(*last);
                }
                self.after_open = open && !self.after_choices().is_empty();
            }
            PopMsg::Part(name, on) => self.set_part(&name, on),
            PopMsg::Note(note) => self.opts.note = note,
            PopMsg::Save | PopMsg::Remove | PopMsg::Close => {}
        }
    }

    fn set_part(&mut self, name: &str, on: bool) {
        let Some(all) = &self.parts else {
            return;
        };
        let mut chosen: Vec<String> = all
            .iter()
            .filter(|p| if *p == name { on } else { self.part_on(p) })
            .cloned()
            .collect();
        // At least one part stays on.
        if chosen.is_empty() {
            return;
        }
        // All of them is the whole model.
        if chosen.len() == all.len() {
            chosen.clear();
        }
        self.opts.parts = chosen;
    }

    /// Fills in the entry's current options and the queue order from the
    /// active queue (read once, when the popover opens).
    pub fn loaded(&mut self, items: &[QueueItem]) {
        let mut previous = None;
        let mut others = Vec::new();
        for item in items {
            let id = item.entry.model;
            if id == self.model {
                let opts = QueueOptions {
                    wanted: item.entry.wanted.clamp(1, MAX_AMOUNT),
                    // Its current place, so saving doesn't move it.
                    place: previous.map_or(Place::Next, Place::After),
                    parts: item.entry.parts.clone(),
                    note: item.entry.note.clone(),
                };
                // Queued after all (what the screen showed was older): it
                // edits the entry, from the entry unless already changed.
                if self.existing || self.opts == QueueOptions::default() {
                    self.opts = opts.clone();
                }
                self.existing = true;
                self.before = Some(opts);
            } else {
                others.push((id, item.hit.name.clone()));
            }
            previous = Some(id);
        }
        self.queued = Some(others);
    }

    /// Whether Save can go: an existing entry needs its place read first,
    /// or saving would move it.
    pub fn ready(&self) -> bool {
        !self.existing || self.before.is_some()
    }

    /// What Save does, and how Undo takes it back.
    pub fn save_plan(&self) -> (Step, QueueUndo) {
        match (&self.before, self.existing) {
            (Some(before), true) => (
                Step::Update(self.model, self.opts.clone()),
                QueueUndo::Edited(self.model, before.clone()),
            ),
            _ => (
                Step::Add(self.model, self.opts.clone()),
                QueueUndo::Added(self.model),
            ),
        }
    }
}

/// How to take back a queue change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QueueUndo {
    /// A model that wasn't queued was added: take it off.
    Added(ModelId),
    /// An entry was edited: put these options (and its place) back.
    Edited(ModelId, QueueOptions),
    /// An entry was removed: queue it again as it was.
    Removed(ModelId, QueueOptions),
}

impl QueueUndo {
    /// The engine call that undoes it.
    pub fn step(&self) -> Step {
        match self {
            QueueUndo::Added(m) => Step::Remove(*m),
            QueueUndo::Edited(m, opts) => Step::Update(*m, opts.clone()),
            QueueUndo::Removed(m, opts) => Step::Add(*m, opts.clone()),
        }
    }
}

/// One engine queue write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Add(ModelId, QueueOptions),
    Update(ModelId, QueueOptions),
    Remove(ModelId),
}

/// A key the queue handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QKey {
    /// Q: queue, or open the popover when queued.
    Queue,
    /// Shift+Q: the options popover.
    Options,
    /// F: favourite (Failed while the log form is open).
    Favourite,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PopMsg {
    Amount(u32),
    Place(Place),
    /// Open or close the "After…" list.
    AfterList(bool),
    Part(String, bool),
    Note(String),
    Save,
    Remove,
    Close,
}

/// A finished queue write.
#[derive(Clone, Debug)]
pub enum Done {
    /// One model added from its card: the toast waits for its place.
    Quick(ModelId),
    /// Saved or removed from the popover; the toast's text and its undo.
    Changed(String, QueueUndo),
    /// "Add N to queue": how many were added of how many asked.
    Many { added: u32, asked: u32 },
    /// An undo or a favourite: nothing to say.
    Quiet,
}

#[derive(Clone, Debug)]
pub enum Qu {
    /// Add one at the end, or open the popover when queued.
    Quick(ModelId),
    /// The options popover.
    Options(ModelId),
    ToggleFavourite(ModelId),
    /// "Add N to queue" on the selection bar.
    AddPicked,
    /// "Favourite" on the selection bar.
    FavouritePicked,
    /// Undo the change in the toast.
    Undo,
    Pop(PopMsg),
    Key(QKey),
    /// The active queue, read for the popover of this model.
    Loaded(ModelId, Result<Vec<QueueItem>, Arc<CoreError>>),
    /// The model's part names, read for its popover.
    Parts(ModelId, Vec<String>),
    /// The active queue, read for the model page of this model.
    PageLoaded(ModelId, Result<Vec<QueueItem>, Arc<CoreError>>),
    /// A star didn't save: these models go back to `was`.
    FavouriteFailed(Vec<ModelId>, bool, Arc<CoreError>),
    Done(Result<Done, Arc<CoreError>>),
    HideToast(u64),
}

impl From<Qu> for Message {
    fn from(q: Qu) -> Message {
        Message::Queue(q)
    }
}

/// The popover's confirm button for a new entry: "Add to queue", "Add 3
/// prints to queue" (prints of this one model).
pub fn add_label(n: u32) -> String {
    t_args(
        "queue-pop-add",
        &[
            ("count", Arg::count(u64::from(n))),
            ("n", Arg::str(crate::format::group(u64::from(n)))),
        ],
    )
}

/// Part names of a model, one per part: the file name of each group's
/// first format (as the model page's part tiles group them).
pub fn part_names(detail: &printdex_core::ModelDetail) -> Vec<String> {
    crate::view::part_groups(&detail.parts)
        .iter()
        .filter_map(|g| g.first().and_then(|&i| detail.parts.get(i)))
        .map(|pt| crate::format::file_name(&pt.rel_path).to_owned())
        .collect()
}

/// "Added 3 to queue", "2 were already queued", or both.
pub fn many_text(added: u32, asked: u32) -> String {
    let already = asked.saturating_sub(added);
    let count = |key: &str, n: u32| {
        t_args(
            key,
            &[
                ("count", Arg::count(u64::from(n))),
                ("n", Arg::str(crate::format::group(u64::from(n)))),
            ],
        )
    };
    match (added, already) {
        (_, 0) => count("queue-added-many", added),
        (0, _) => count("queue-already", already),
        _ => t_args(
            "queue-added-and-already",
            &[
                ("added", Arg::str(count("queue-added-many", added))),
                ("already", Arg::str(count("queue-already", already))),
            ],
        ),
    }
}

impl App {
    /// Whether `id` is starred, as far as the screen knows.
    fn is_favourite(&self, id: ModelId) -> bool {
        if let Some(h) = self.search.hits.iter().find(|h| h.id == id) {
            return h.favourite;
        }
        match &self.org.data {
            Some((m, d)) if *m == id => d.favourite,
            _ => false,
        }
    }

    /// Whether every picked model is starred, in one pass over the
    /// results (a picked model not among them counts as unstarred).
    pub fn picked_all_favourite(&self) -> bool {
        let picked = &self.files.picked;
        let starred = self
            .search
            .hits
            .iter()
            .filter(|h| h.favourite && picked.contains(&h.id))
            .count();
        !picked.is_empty() && starred == picked.len()
    }

    /// The open model's entry, once read; `None` when it isn't queued.
    pub fn page_entry(&self) -> Option<&QueueItem> {
        let page = self.queue.page.as_ref()?;
        match self.screen {
            Screen::Model(id) if id == page.model => page.item.as_ref(),
            _ => None,
        }
    }

    /// Reads the open model's entry.
    pub(crate) fn load_page_entry(&self, id: ModelId) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move { engine.queue_order().await.map_err(Arc::new) },
            move |r| Message::Queue(Qu::PageLoaded(id, r)),
        )
    }

    /// `id`'s place in the queue: the model page's read, else the results.
    fn queue_place(&self, id: ModelId) -> Option<u32> {
        if let Some(page) = &self.queue.page
            && page.model == id
            && self.screen == Screen::Model(id)
        {
            return page.item.as_ref().map(|i| i.place);
        }
        self.search
            .hits
            .iter()
            .find(|h| h.id == id)
            .and_then(|h| h.queue_place)
    }

    /// Shows the star at once; the engine's change confirms it.
    fn show_favourite(&mut self, ids: &[ModelId], on: bool) {
        for h in self.search.hits.iter_mut().filter(|h| ids.contains(&h.id)) {
            h.favourite = on;
        }
        if let Some((m, d)) = &mut self.org.data
            && ids.contains(m)
        {
            d.favourite = on;
        }
    }

    /// The message for a queue key, given what is on screen.
    pub fn route_key(&self, key: QKey) -> Option<Message> {
        // While logging, F picks Failed (S, P, F).
        if key == QKey::Favourite && self.prints.form.is_some() {
            return Some(Message::Prints(Pr::Outcome(AttemptResult::Failed)));
        }
        let several = self.screen == Screen::Library && self.files.picked.len() >= 2;
        match key {
            QKey::Favourite if several => Some(Qu::FavouritePicked.into()),
            QKey::Favourite => self
                .action_targets()
                .first()
                .map(|&id| Qu::ToggleFavourite(id).into()),
            // The model page: its header's split button.
            QKey::Queue | QKey::Options if matches!(self.model, Some(ModelView::Loaded { .. })) => {
                let Screen::Model(id) = self.screen else {
                    return None;
                };
                Some(match key {
                    QKey::Queue => Qu::Quick(id).into(),
                    _ => Qu::Options(id).into(),
                })
            }
            _ if self.screen != Screen::Library => None,
            QKey::Queue if several => Some(Qu::AddPicked.into()),
            QKey::Queue => self.selected.map(|id| Qu::Quick(id).into()),
            QKey::Options => self.selected.map(|id| Qu::Options(id).into()),
        }
    }

    /// Shows a queue toast in the undo toast's place.
    fn queue_toast(&mut self, text: String, undo: Option<QueueUndo>) -> Task<Message> {
        self.files.toast = None;
        self.files.note = None;
        self.files.info = None;
        self.files.toast_seq += 1;
        let seq = self.files.toast_seq;
        self.queue.toast = Some(QueueToast { text, undo, seq });
        // The timer starts when the task first runs (it needs the runtime).
        Task::perform(
            async { tokio::time::sleep(crate::files::TOAST).await },
            move |()| Message::Queue(Qu::HideToast(seq)),
        )
    }

    /// The queue toast, unless a newer file toast or note took its place.
    pub fn visible_queue_toast(&self) -> Option<&QueueToast> {
        self.queue.toast.as_ref().filter(|q| {
            q.seq == self.files.toast_seq
                && self.files.toast.is_none()
                && self.files.note.is_none()
                && self.files.info.is_none()
        })
    }

    /// New results arrived: a quick add waiting for its place gets its
    /// toast. Only results asked for after the add finished get here. On
    /// the model page the page's own read says it instead.
    pub(crate) fn queue_results(&mut self) -> Task<Message> {
        let Some(id) = self
            .queue
            .pending
            .filter(|id| self.screen != Screen::Model(*id))
        else {
            return Task::none();
        };
        self.queue.pending = None;
        self.added_toast(id)
    }

    /// "Added to queue · #6" with Undo.
    fn added_toast(&mut self, id: ModelId) -> Task<Message> {
        let text = match self.queue_place(id) {
            Some(place) => t_args("queue-added", &[("place", Arg::str(place.to_string()))]),
            None => t("queue-added-plain"),
        };
        self.queue_toast(text, Some(QueueUndo::Added(id)))
    }

    fn open_popover(&mut self, id: ModelId) -> Task<Message> {
        let existing = self.queue_place(id).is_some();
        let anchor = if self.screen == Screen::Model(id) {
            Anchor::Header
        } else {
            Anchor::Card
        };
        let mut pop = QueuePopover::new(id, existing, anchor);
        let detail = match &self.model {
            Some(ModelView::Loaded { detail, .. }) if detail.id == id => Some(detail),
            _ => None,
        };
        pop.parts = detail.map(part_names);
        let read_parts = pop.parts.is_none();
        self.queue.popover = Some(pop);
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        // Read once, when it opens, so the place it shows stays put.
        let queue = {
            let engine = engine.clone();
            Task::perform(
                async move { engine.queue_order().await.map_err(Arc::new) },
                move |r| Message::Queue(Qu::Loaded(id, r)),
            )
        };
        let parts = if read_parts {
            Task::perform(
                async move {
                    match engine.model(id).await {
                        Ok(Some(d)) => part_names(&d),
                        _ => Vec::new(),
                    }
                },
                move |names| Message::Queue(Qu::Parts(id, names)),
            )
        } else {
            Task::none()
        };
        Task::batch([queue, parts])
    }

    fn run_step(&self, step: Step, done: Done) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                match step {
                    Step::Add(m, opts) => engine.queue_add(m, &opts).await,
                    Step::Update(m, opts) => engine.queue_update(m, &opts).await,
                    Step::Remove(m) => engine.queue_remove(m).await,
                }
                .map(|()| done)
                .map_err(Arc::new)
            },
            |r| Message::Queue(Qu::Done(r)),
        )
    }

    fn set_favourites(&mut self, ids: Vec<ModelId>, on: bool) -> Task<Message> {
        self.show_favourite(&ids, on);
        let Some(engine) = self.engine.clone().filter(|_| !ids.is_empty()) else {
            return Task::none();
        };
        Task::perform(
            async move {
                let r = match ids.as_slice() {
                    [one] => engine.set_favourite(*one, on).await,
                    _ => engine.set_favourites(&ids, on).await.map(|_| ()),
                };
                (ids, r)
            },
            move |(ids, r)| match r {
                Ok(()) => Message::Queue(Qu::Done(Ok(Done::Quiet))),
                // Nothing was written: the stars go back.
                Err(e) => Message::Queue(Qu::FavouriteFailed(ids, !on, Arc::new(e))),
            },
        )
    }

    pub fn on_queue(&mut self, q: Qu) -> Task<Message> {
        match q {
            Qu::Key(key) => match self.route_key(key) {
                Some(msg) => self.update(msg),
                None => Task::none(),
            },
            Qu::Quick(id) => {
                if self.queue.popover.as_ref().is_some_and(|p| p.model == id) {
                    // The button that opened it closes it.
                    self.queue.popover = None;
                    return Task::none();
                }
                if self.queue_place(id).is_some() {
                    return self.open_popover(id);
                }
                self.run_step(Step::Add(id, QueueOptions::default()), Done::Quick(id))
            }
            Qu::Options(id) => self.open_popover(id),
            Qu::Loaded(id, Ok(items)) => {
                if let Some(p) = &mut self.queue.popover
                    && p.model == id
                {
                    p.loaded(&items);
                }
                Task::none()
            }
            Qu::Loaded(id, Err(e)) => {
                if self.queue.popover.as_ref().is_some_and(|p| p.model == id) {
                    self.queue.popover = None;
                }
                self.show_error(&e);
                Task::none()
            }
            Qu::Parts(id, names) => {
                if let Some(p) = &mut self.queue.popover
                    && p.model == id
                {
                    p.parts = Some(names);
                }
                Task::none()
            }
            Qu::PageLoaded(id, result) => {
                if self.screen != Screen::Model(id) {
                    return Task::none();
                }
                let waiting = self.queue.pending == Some(id);
                match result {
                    Ok(items) => {
                        let item = items.into_iter().find(|i| i.entry.model == id);
                        self.queue.page = Some(PageEntry { model: id, item });
                        if waiting {
                            self.queue.pending = None;
                            return self.added_toast(id);
                        }
                    }
                    Err(e) => {
                        if waiting {
                            self.queue.pending = None;
                        }
                        self.show_error(&e);
                    }
                }
                Task::none()
            }
            Qu::FavouriteFailed(ids, was, e) => {
                self.show_favourite(&ids, was);
                self.show_error(&e);
                Task::none()
            }
            Qu::ToggleFavourite(id) => {
                let on = !self.is_favourite(id);
                self.set_favourites(vec![id], on)
            }
            Qu::FavouritePicked => {
                let ids: Vec<ModelId> = self.files.picked.iter().copied().collect();
                // Star them all, unless they all are already.
                let on = !self.picked_all_favourite();
                self.set_favourites(ids, on)
            }
            Qu::AddPicked => {
                let ids: Vec<ModelId> = self.files.picked.iter().copied().collect();
                let Some(engine) = self.engine.clone().filter(|_| !ids.is_empty()) else {
                    return Task::none();
                };
                let asked = u32::try_from(ids.len()).unwrap_or(u32::MAX);
                Task::perform(
                    async move {
                        engine
                            .queue_add_many(&ids)
                            .await
                            .map(|added| Done::Many { added, asked })
                            .map_err(Arc::new)
                    },
                    |r| Message::Queue(Qu::Done(r)),
                )
            }
            Qu::Undo => {
                let Some(undo) = self.queue.toast.take().and_then(|t| t.undo) else {
                    return Task::none();
                };
                self.run_step(undo.step(), Done::Quiet)
            }
            Qu::HideToast(seq) => {
                if self.queue.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    self.queue.toast = None;
                }
                Task::none()
            }
            Qu::Done(Ok(done)) => match done {
                Done::Quick(id) => {
                    // Ask again so the toast can say where it went.
                    self.queue.pending = Some(id);
                    if self.screen == Screen::Model(id) {
                        return self.load_page_entry(id);
                    }
                    let ticket = self.search.refresh();
                    self.run_search(ticket)
                }
                Done::Changed(text, undo) => self.queue_toast(text, Some(undo)),
                Done::Many { added, asked } => self.queue_toast(many_text(added, asked), None),
                Done::Quiet => Task::none(),
            },
            Qu::Done(Err(e)) => {
                self.show_error(&e);
                Task::none()
            }
            Qu::Pop(msg) => self.on_popover(msg),
        }
    }

    fn on_popover(&mut self, msg: PopMsg) -> Task<Message> {
        let Some(p) = &mut self.queue.popover else {
            return Task::none();
        };
        match msg {
            PopMsg::Amount(_)
            | PopMsg::Place(_)
            | PopMsg::AfterList(_)
            | PopMsg::Part(..)
            | PopMsg::Note(_) => p.pick(msg),
            PopMsg::Close => self.queue.popover = None,
            PopMsg::Save => {
                if !p.ready() {
                    return Task::none();
                }
                let (step, undo) = p.save_plan();
                let done = match undo {
                    // A new entry's toast says where it went.
                    QueueUndo::Added(id) => Done::Quick(id),
                    undo => Done::Changed(t("queue-saved"), undo),
                };
                self.queue.popover = None;
                return self.run_step(step, done);
            }
            PopMsg::Remove => {
                let Some(before) = p.before.clone().filter(|_| p.existing) else {
                    return Task::none();
                };
                let id = p.model;
                self.queue.popover = None;
                return self.run_step(
                    Step::Remove(id),
                    Done::Changed(t("queue-removed"), QueueUndo::Removed(id, before)),
                );
            }
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, deliver, hit, key, model_open};
    use iced::keyboard::Modifiers;

    fn queued(name: &str, place: u32) -> printdex_core::ModelHit {
        printdex_core::ModelHit {
            queue_place: Some(place),
            ..hit(name)
        }
    }

    fn item(h: &printdex_core::ModelHit, wanted: u32, place: u32) -> QueueItem {
        QueueItem {
            entry: printdex_core::QueueEntry {
                model: h.id,
                wanted,
                position: f64::from(place),
                parts: vec![],
                note: "spare".into(),
                added_at: 0,
                done_at: None,
                updated_at: 0,
            },
            place,
            left: wanted,
            counted: 0,
            hit: h.clone(),
            offline: false,
            minutes_per_print: None,
            grams_per_print: None,
        }
    }

    #[test]
    fn quick_on_queued_opens_popover() {
        let mut a = app();
        let free = hit("free");
        let busy = queued("busy", 2);
        let (free_id, busy_id) = (free.id, busy.id);
        deliver(&mut a, vec![free, busy]);
        let _ = a.update(Qu::Quick(busy_id).into());
        let p = a.queue.popover.as_ref().expect("popover open");
        assert_eq!(p.model, busy_id);
        assert!(p.existing);
        assert_eq!(p.anchor, Anchor::Card);
        assert!(!p.ready(), "Save waits for the entry's place");
        // The same button closes it again.
        let _ = a.update(Qu::Quick(busy_id).into());
        assert!(a.queue.popover.is_none());
        // An unqueued model is added, not asked about.
        let _ = a.update(Qu::Quick(free_id).into());
        assert!(a.queue.popover.is_none());
    }

    #[test]
    fn q_keys_route_on_cards() {
        assert!(matches!(
            key("q", Modifiers::empty()),
            Some(Message::Queue(Qu::Key(QKey::Queue)))
        ));
        assert!(matches!(
            key("q", Modifiers::SHIFT),
            Some(Message::Queue(Qu::Key(QKey::Options)))
        ));
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h]);
        assert!(a.route_key(QKey::Queue).is_none(), "nothing selected");
        let _ = a.update(Message::Select(id));
        assert!(matches!(
            a.route_key(QKey::Queue),
            Some(Message::Queue(Qu::Quick(m))) if m == id
        ));
        assert!(matches!(
            a.route_key(QKey::Options),
            Some(Message::Queue(Qu::Options(m))) if m == id
        ));
    }

    #[test]
    fn f_key_is_failed_when_log_form_open() {
        let msg = key("f", Modifiers::empty());
        assert!(matches!(
            msg,
            Some(Message::Queue(Qu::Key(QKey::Favourite)))
        ));
        let mut a = app();
        model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        let _ = a.update(msg.unwrap());
        let f = a.prints.form.as_ref().unwrap();
        assert_eq!(f.outcome, Some(AttemptResult::Failed));
        assert!(!a.org.data.as_ref().unwrap().1.favourite, "not starred");
    }

    #[test]
    fn f_key_favourites_otherwise() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h]);
        let _ = a.update(Message::Select(id));
        assert!(matches!(
            a.route_key(QKey::Favourite),
            Some(Message::Queue(Qu::ToggleFavourite(m))) if m == id
        ));
        let _ = a.update(Qu::Key(QKey::Favourite).into());
        assert!(a.search.hits[0].favourite, "the star shows at once");
        let _ = a.update(Qu::Key(QKey::Favourite).into());
        assert!(!a.search.hits[0].favourite);
        // On the model page (no form) it stars the open model.
        let mut a = app();
        let id = model_open(&mut a);
        assert!(matches!(
            a.route_key(QKey::Favourite),
            Some(Message::Queue(Qu::ToggleFavourite(m))) if m == id
        ));
    }

    #[test]
    fn amount_clamps_1_to_99() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h]);
        let _ = a.update(Qu::Options(id).into());
        let p = a.queue.popover.as_ref().unwrap();
        assert!(!p.existing);
        assert!(p.ready(), "a new entry can be added straight away");
        assert_eq!(p.opts.wanted, 1);
        let amount = |a: &mut App, n| {
            let _ = a.update(Qu::Pop(PopMsg::Amount(n)).into());
            a.queue.popover.as_ref().unwrap().opts.wanted
        };
        assert_eq!(amount(&mut a, 0), 1);
        assert_eq!(amount(&mut a, 3), 3);
        assert_eq!(amount(&mut a, 150), 99);
        let _ = a.update(Qu::Pop(PopMsg::Close).into());
        assert!(a.queue.popover.is_none());
    }

    #[test]
    fn undo_restores_previous_state() {
        // A fresh add: Undo takes it off.
        let mut a = app();
        let first = queued("first", 1);
        let h = hit("new");
        let id = h.id;
        deliver(&mut a, vec![first.clone(), h.clone()]);
        let _ = a.update(Qu::Done(Ok(Done::Quick(id))).into());
        assert!(a.queue.toast.is_none(), "waits for the new place");
        deliver(
            &mut a,
            vec![
                first.clone(),
                printdex_core::ModelHit {
                    queue_place: Some(2),
                    ..h.clone()
                },
            ],
        );
        let toast = a.visible_queue_toast().expect("toast shows").clone();
        assert_eq!(toast.text, "Added to queue · #2");
        assert_eq!(toast.undo, Some(QueueUndo::Added(id)));
        assert_eq!(QueueUndo::Added(id).step(), Step::Remove(id));
        let _ = a.update(Qu::Undo.into());
        assert!(a.queue.toast.is_none(), "the toast goes once undo starts");

        // An edit: Undo puts back the amount, note and place it had.
        let second = queued("second", 2);
        let sid = second.id;
        deliver(&mut a, vec![first.clone(), second.clone()]);
        let _ = a.update(Qu::Options(sid).into());
        let items = vec![item(&first, 1, 1), item(&second, 2, 2)];
        let _ = a.update(Qu::Loaded(sid, Ok(items)).into());
        let p = a.queue.popover.as_ref().unwrap();
        assert!(p.ready());
        let before = QueueOptions {
            wanted: 2,
            place: Place::After(first.id),
            parts: vec![],
            note: "spare".into(),
        };
        assert_eq!(p.opts, before, "starts from the entry as it is");
        assert_eq!(
            p.queued.as_deref(),
            Some(&[(first.id, "first".to_owned())][..])
        );
        let _ = a.update(Qu::Pop(PopMsg::Amount(5)).into());
        let (step, undo) = a.queue.popover.as_ref().unwrap().save_plan();
        assert_eq!(
            step,
            Step::Update(
                sid,
                QueueOptions {
                    wanted: 5,
                    ..before.clone()
                }
            )
        );
        assert_eq!(undo, QueueUndo::Edited(sid, before.clone()));
        assert_eq!(undo.step(), Step::Update(sid, before.clone()));
        // Saved: the toast offers that undo.
        let _ = a.update(Qu::Pop(PopMsg::Save).into());
        assert!(a.queue.popover.is_none());
        let _ = a.update(Qu::Done(Ok(Done::Changed(t("queue-saved"), undo.clone()))).into());
        assert_eq!(a.visible_queue_toast().unwrap().undo, Some(undo));
        // A removal is undone by queueing it again as it was.
        assert_eq!(
            QueueUndo::Removed(sid, before.clone()).step(),
            Step::Add(sid, before)
        );
    }

    #[test]
    fn first_in_queue_keeps_next_place() {
        let first = queued("first", 1);
        let mut p = QueuePopover::new(first.id, true, Anchor::Card);
        p.loaded(&[item(&first, 3, 1)]);
        assert_eq!(p.opts.place, Place::Next);
        assert_eq!(p.opts.wanted, 3);
        assert_eq!(p.queued.as_deref(), Some(&[][..]));
    }

    #[test]
    fn bulk_toast_says_what_was_skipped() {
        assert_eq!(many_text(3, 3), "Added 3 to queue");
        assert_eq!(many_text(0, 2), "2 were already queued");
        assert_eq!(many_text(3, 5), "Added 3 to queue · 2 were already queued");
    }

    #[test]
    fn popover_after_lists_other_entries_only() {
        let first = queued("first", 1);
        let me = queued("me", 2);
        let last = queued("last", 3);
        let items = [item(&first, 1, 1), item(&me, 1, 2), item(&last, 1, 3)];
        let mut p = QueuePopover::new(me.id, true, Anchor::Header);
        p.loaded(&items);
        let names: Vec<&str> = p.after_choices().iter().map(|(_, n)| n.as_str()).collect();
        assert_eq!(names, ["first", "last"], "never after itself");
        assert_eq!(p.opts.place, Place::After(first.id));
        assert_eq!(p.after_name().as_deref(), Some("first"));
        // Picking After… starts at the end and opens the list.
        let mut p = QueuePopover::new(ModelId::new(), false, Anchor::Header);
        assert!(p.after_choices().is_empty(), "nothing to go after yet");
        p.loaded(&items);
        assert_eq!(p.after_choices().len(), 3, "a new entry can go after any");
        p.pick(PopMsg::AfterList(true));
        assert_eq!(p.opts.place, Place::After(last.id));
        assert!(p.after_open);
        p.pick(PopMsg::Place(Place::After(first.id)));
        assert_eq!(p.opts.place, Place::After(first.id));
        assert!(!p.after_open, "a pick closes the list");
    }

    #[test]
    fn popover_finds_an_entry_the_screen_did_not_know() {
        let me = queued("me", 1);
        let mut p = QueuePopover::new(me.id, false, Anchor::Header);
        p.loaded(&[item(&me, 3, 1)]);
        assert!(p.existing, "Save edits it, Remove shows");
        assert_eq!(p.opts.wanted, 3);
        assert_eq!(p.opts.place, Place::Next, "and it stays where it is");
        assert!(matches!(p.save_plan().0, Step::Update(..)));
    }

    #[test]
    fn popover_hides_parts_for_single_part() {
        let mut p = QueuePopover::new(ModelId::new(), false, Anchor::Header);
        assert!(!p.shows_parts(), "unknown until read");
        p.parts = Some(vec!["body.stl".into()]);
        assert!(!p.shows_parts());
        p.parts = Some(vec!["body.stl".into(), "ring.stl".into()]);
        assert!(p.shows_parts());
        // All on by default (empty: the whole model).
        assert!(p.part_on("body.stl") && p.part_on("ring.stl"));
        p.pick(PopMsg::Part("ring.stl".into(), false));
        assert_eq!(p.opts.parts, ["body.stl"]);
        assert!(!p.part_on("ring.stl"));
        // The last part stays on.
        p.pick(PopMsg::Part("body.stl".into(), false));
        assert_eq!(p.opts.parts, ["body.stl"]);
        // All on again is the whole model.
        p.pick(PopMsg::Part("ring.stl".into(), true));
        assert!(p.opts.parts.is_empty());
    }

    #[test]
    fn q_keys_work_on_the_model_page() {
        let mut a = app();
        let id = model_open(&mut a);
        assert!(matches!(
            a.route_key(QKey::Queue),
            Some(Message::Queue(Qu::Quick(m))) if m == id
        ));
        assert!(matches!(
            a.route_key(QKey::Options),
            Some(Message::Queue(Qu::Options(m))) if m == id
        ));
        let _ = a.update(Qu::Options(id).into());
        let p = a.queue.popover.as_ref().expect("popover open");
        assert_eq!(p.anchor, Anchor::Header);
        assert_eq!(p.parts.as_deref(), Some(&["a.stl".to_owned()][..]));
        // The page knows it is queued: Q opens its entry.
        let _ = a.update(Qu::Pop(PopMsg::Close).into());
        let h = queued("open", 4);
        let h = printdex_core::ModelHit { id, ..h };
        let _ = a.update(Qu::PageLoaded(id, Ok(vec![item(&h, 2, 4)])).into());
        assert_eq!(a.page_entry().map(|i| i.place), Some(4));
        let _ = a.update(Qu::Quick(id).into());
        let p = a.queue.popover.as_ref().expect("opens the entry");
        assert!(p.existing);
    }

    #[test]
    fn failed_favourite_puts_the_star_back() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h]);
        let _ = a.update(Qu::ToggleFavourite(id).into());
        assert!(a.search.hits[0].favourite);
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Qu::FavouriteFailed(vec![id], false, e).into());
        assert!(!a.search.hits[0].favourite, "the star goes back");
    }

    #[test]
    fn failed_read_closes_only_its_popover() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h]);
        let _ = a.update(Qu::Options(id).into());
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Qu::Loaded(ModelId::new(), Err(e.clone())).into());
        assert!(a.queue.popover.is_some(), "another model's read");
        let _ = a.update(Qu::Loaded(id, Err(e)).into());
        assert!(a.queue.popover.is_none());
    }

    #[test]
    fn failed_search_drops_the_waiting_toast() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Qu::Done(Ok(Done::Quick(id))).into());
        let ticket = a.search.refresh();
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Message::Results(ticket, Err(e)));
        deliver(&mut a, vec![h]);
        assert!(a.visible_queue_toast().is_none());
    }

    #[test]
    fn save_label_counts_prints() {
        assert_eq!(add_label(1), "Add to queue");
        assert_eq!(add_label(3), "Add 3 prints to queue");
    }
}
