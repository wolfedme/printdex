//! Queueing and starring (print queue design §7.1-§7.3): the card buttons,
//! the model page's header and "In the queue" pane, Q / Shift+Q / F, the
//! selection bar's bulk actions, the toast with Undo, and the entry
//! popover's state (its view is in `view/queue_popover.rs`), and the
//! queue page (§7.4; its view is in `view/queue.rs`).

use std::sync::Arc;

use iced::Task;
use printdex_core::{
    AttemptResult, CoreError, Material, MaterialStock, ModelHit, ModelId, Place, PrintableFormat,
    QueueBatch, QueueItem, QueueMark, QueueOptions, QueueSnapshot, Queued,
};

use crate::app::{App, Message, ModelView, Screen};
use crate::i18n::{Arg, t, t_args};
use crate::log_form::format_duration;
use crate::nav::Move;
use crate::prints::Pr;
use crate::settings::{QueueSort, Settings};

/// Most prints one entry asks for (constraints: amount 1–99).
pub const MAX_AMOUNT: u32 = 99;

/// The queue state the library shows: the popover and the toast.
#[derive(Default)]
pub struct QueueUi {
    pub popover: Option<QueuePopover>,
    pub toast: Option<QueueToast>,
    /// A model was queued: its toast (with this undo) waits for results
    /// that show the model's new place ("Added to queue · #6").
    pending: Option<(ModelId, QueueUndo)>,
    /// The open model's entry, for its header button and side pane.
    pub page: Option<PageEntry>,
    /// The queue page.
    pub board: Board,
    /// Edits of a popover closed by a click outside it: opening that
    /// model's popover again picks them up (Cancel and Esc discard).
    draft: Option<(ModelId, QueueOptions)>,
    /// The side drawer on the library (#224).
    pub drawer: crate::drawer::Drawer,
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
    /// "After…" was picked with nothing else queued: a line says so.
    pub after_none: bool,
    /// Prints already counted off the entry (How many is the total).
    pub printed: u32,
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
            after_none: false,
            printed: 0,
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

    /// "1 printed so far · 3 left" under How many, once a print counted:
    /// How many is the whole amount, not what is left.
    pub fn progress(&self) -> Option<(u32, u32)> {
        (self.existing && self.printed > 0)
            .then(|| (self.printed, self.opts.wanted.saturating_sub(self.printed)))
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
                self.after_none = false;
            }
            PopMsg::AfterList(open) => {
                // Picking "After…" starts at the end: after the last one.
                if open
                    && !matches!(self.opts.place, Place::After(_))
                    && let Some((last, _)) = self.after_choices().last()
                {
                    self.opts.place = Place::After(*last);
                }
                let none = self.queued.as_ref().is_some_and(Vec::is_empty);
                self.after_open = open && !none;
                self.after_none = open && none;
            }
            PopMsg::Part(name, on) => self.set_part(&name, on),
            PopMsg::Note(note) => self.opts.note = note,
            PopMsg::Save | PopMsg::Remove | PopMsg::Close | PopMsg::Dismiss => {}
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
                self.printed = item.entry.wanted.saturating_sub(item.left);
            } else {
                others.push((id, item.hit.name.clone()));
            }
            previous = Some(id);
        }
        // The last of several reads "At the end", not "After <the one
        // before>": the same place, in the words the user would pick.
        let last = items.last().map(|i| i.entry.model);
        // Undo keeps the exact place (`before`).
        if items.len() > 1 && last == Some(self.model) && matches!(self.opts.place, Place::After(_))
        {
            self.opts.place = Place::End;
        }
        self.queued = Some(others);
    }

    /// Whether the options differ from what the popover opened with.
    pub fn changed(&self) -> bool {
        match (&self.before, self.existing) {
            (Some(before), true) => self.opts != *before,
            // Not read yet: nothing the user changed can be told apart.
            (None, true) => false,
            (_, false) => self.opts != QueueOptions::default(),
        }
    }

    /// Takes up `draft`, edits left by a click outside: a place "After" a
    /// model no longer queued falls back to the end, and parts no longer
    /// there are dropped.
    pub fn resume(&mut self, mut draft: QueueOptions) {
        if let Place::After(m) = draft.place
            && !self.after_choices().iter().any(|(id, _)| *id == m)
        {
            draft.place = Place::End;
        }
        if let Some(all) = &self.parts {
            draft.parts.retain(|p| all.contains(p));
        }
        self.opts = draft;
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
                // How Save leaves the entry comes with the engine's answer.
                QueueUndo::Edited(self.model, before.clone(), None),
            ),
            _ => (
                Step::Add(self.model, self.opts.clone()),
                QueueUndo::Added(self.model),
            ),
        }
    }
}

/// How to take back a queue change. Edits and restores carry how the
/// change left the entry: when something changed it since (a print
/// counted, an edit, a sync), Undo leaves it alone instead of throwing
/// that away.
#[derive(Clone, Debug, PartialEq)]
pub enum QueueUndo {
    /// A model that wasn't queued was added: take it off.
    Added(ModelId),
    /// An entry was edited: put these options (and its place) back.
    Edited(ModelId, QueueOptions, Option<QueueMark>),
    /// An entry was removed, or a done one reopened or an active one
    /// changed by an add: put it back exactly as it was, counted prints
    /// and done included.
    Restore(QueueSnapshot, Option<QueueMark>),
    /// A bulk add: take off what it queued, put reopened ones back.
    Batch(QueueBatch),
}

impl QueueUndo {
    /// The engine call that undoes it.
    pub fn step(&self) -> Step {
        match self {
            QueueUndo::Added(m) => Step::Remove(*m),
            QueueUndo::Edited(m, opts, mark) => Step::UpdateIf(*m, opts.clone(), *mark),
            QueueUndo::Restore(s, mark) => Step::RestoreIf(s.clone(), *mark),
            QueueUndo::Batch(b) => Step::TakeBack(b.clone()),
        }
    }
}

/// One engine queue write.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Add(ModelId, QueueOptions),
    /// One at the end, unless it is already queued (Q, the card button).
    Quick(ModelId),
    Update(ModelId, QueueOptions),
    /// Undo of an edit, unless the entry changed since.
    UpdateIf(ModelId, QueueOptions, Option<QueueMark>),
    Remove(ModelId),
    /// Puts an entry back as it was, unless it changed since.
    RestoreIf(QueueSnapshot, Option<QueueMark>),
    Move(ModelId, Place),
    Skip(ModelId),
    /// Undoes a bulk add.
    TakeBack(QueueBatch),
}

/// What an engine write answered.
#[derive(Clone, Debug, PartialEq)]
pub enum StepOut {
    Nothing,
    /// What queueing did, and how it left the entry.
    Queued(Queued, Option<QueueMark>),
    /// How an edit left the entry.
    Updated(Option<QueueMark>),
    /// The entry a remove took off, if there was one.
    Removed(Option<QueueSnapshot>),
    /// Whether an undo went through (not when the entry changed since).
    Undone(bool),
}

/// What to say once a write is done; the undo comes from what the engine
/// answered, so it puts back what was really there.
#[derive(Clone, Debug)]
pub enum After {
    /// A model was queued: the toast waits for its place.
    Queued(ModelId),
    /// Saved: this toast and undo.
    Changed(String, QueueUndo),
    /// Removed: the toast's Undo puts it back.
    /// The model's name, for the toast (empty: unknown).
    Removed(String),
    /// An undo: says so only when it couldn't.
    Undo,
    Quiet,
}

impl After {
    pub fn done(self, out: StepOut) -> Done {
        match (self, out) {
            (After::Queued(id), StepOut::Queued(q, mark)) => match q {
                Queued::New => Done::Quick(id, QueueUndo::Added(id)),
                Queued::Reopened(s) | Queued::Updated(s) => {
                    Done::Quick(id, QueueUndo::Restore(s, mark))
                }
                Queued::Already => Done::Already(id),
            },
            (After::Removed(name), StepOut::Removed(Some(s))) => {
                let text = if name.is_empty() {
                    t("queue-removed")
                } else {
                    t_args("queue-removed-name", &[("name", Arg::str(name))])
                };
                // Gone after the remove: Undo needs it still gone.
                Done::Changed(text, QueueUndo::Restore(s, None))
            }
            (After::Changed(text, QueueUndo::Edited(m, opts, _)), StepOut::Updated(mark)) => {
                Done::Changed(text, QueueUndo::Edited(m, opts, mark))
            }
            (After::Changed(text, undo), _) => Done::Changed(text, undo),
            (After::Undo, StepOut::Undone(false)) => Done::NotUndone,
            _ => Done::Quiet,
        }
    }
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
    /// Alt+↑: on the queue page, moves the cursor's entry up.
    MoveUp,
    /// Alt+↓: on the queue page, moves the cursor's entry down.
    MoveDown,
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
    /// Cancel or Esc: the edits go.
    Close,
    /// A click outside: the edits wait for the popover to open again.
    Dismiss,
}

/// A finished queue write.
#[derive(Clone, Debug)]
pub enum Done {
    /// A model was queued: the toast, with this undo, waits for its place.
    Quick(ModelId, QueueUndo),
    /// A quick add found it already queued: nothing changed.
    Already(ModelId),
    /// Saved or removed from the popover; the toast's text and its undo.
    Changed(String, QueueUndo),
    /// "Add N to queue": how many were added of how many asked.
    Many { batch: QueueBatch, asked: u32 },
    /// An undo or a favourite: nothing to say.
    Quiet,
    /// An undo found the entry changed since and left it alone.
    NotUndone,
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
    /// A star didn't save: one model goes back to `Some(was)`; several
    /// (`None`, they may have differed) are read again.
    FavouriteFailed(Vec<ModelId>, Option<bool>, Arc<CoreError>),
    Done(Result<Done, Arc<CoreError>>),
    HideToast(u64),
    /// The queue page.
    Page(PageMsg),
    /// The side drawer on the library.
    Drawer(crate::drawer::DrawerMsg),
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
        if let Some(h) = self.search.card_of(id) {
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
        // Cards not read yet count as unstarred.
        let starred = picked
            .iter()
            .filter(|&&id| self.search.card_of(id).is_some_and(|h| h.favourite))
            .count();
        !picked.is_empty() && starred == picked.len()
    }

    /// Where Back (and Esc) goes from the model page: the queue page for
    /// a model opened or logged from there, else the library.
    pub fn back_screen(&self) -> Screen {
        self.prints
            .return_to
            .or(self.prints.back_to)
            .unwrap_or(Screen::Library)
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
        self.search.card_of(id).and_then(|h| h.queue_place)
    }

    /// Shows the star at once; the engine's change confirms it.
    fn show_favourite(&mut self, ids: &[ModelId], on: bool) {
        let set: std::collections::HashSet<&ModelId> = ids.iter().collect();
        for h in self.search.cards_mut().filter(|h| set.contains(&h.id)) {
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
        // Alt+↑/↓ reorder on the queue page and move the cursor elsewhere.
        if let QKey::MoveUp | QKey::MoveDown = key {
            let up = key == QKey::MoveUp;
            return Some(if self.screen == Screen::Queue {
                Qu::Page(PageMsg::AltMove(up)).into()
            } else {
                Message::Nav(if up { Move::Up } else { Move::Down })
            });
        }
        // While logging, F picks Failed (S, P, F).
        if key == QKey::Favourite && self.prints.form.is_some() {
            return Some(Message::Prints(Pr::Outcome(AttemptResult::Failed)));
        }
        let several = self.screen == Screen::Library && !self.files.picked.is_empty();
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
            QKey::MoveUp | QKey::MoveDown => None,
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
        let Some((id, undo)) = self
            .queue
            .pending
            .take_if(|(id, _)| self.screen != Screen::Model(*id))
        else {
            return Task::none();
        };
        self.added_toast(id, undo)
    }

    /// The results a quick add's toast waited for failed: "Added to queue",
    /// still with its Undo.
    pub(crate) fn queue_toast_without_place(&mut self) -> Task<Message> {
        match self.queue.pending.take() {
            Some((_, undo)) => self.queue_toast(t("queue-added-plain"), Some(undo)),
            None => Task::none(),
        }
    }

    /// "Added to queue · #6" with Undo.
    fn added_toast(&mut self, id: ModelId, undo: QueueUndo) -> Task<Message> {
        let text = match self.queue_place(id) {
            Some(place) => t_args("queue-added", &[("place", Arg::str(place.to_string()))]),
            None => t("queue-added-plain"),
        };
        self.queue_toast(text, Some(undo))
    }

    /// Reads `id`'s place again: the model page's entry, else the results.
    fn reread_place(&mut self, id: ModelId) -> Task<Message> {
        if self.screen == Screen::Model(id) {
            return self.load_page_entry(id);
        }
        let ticket = self.search.refresh();
        self.run_search(ticket)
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

    pub(crate) fn run_step(&self, step: Step, after: After) -> Task<Message> {
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        Task::perform(
            async move {
                let nothing = |()| StepOut::Nothing;
                match step {
                    Step::Add(m, opts) => match engine.queue_add(m, &opts).await {
                        Ok(q) => engine.queue_mark(m).await.map(|k| StepOut::Queued(q, k)),
                        Err(e) => Err(e),
                    },
                    Step::Quick(m) => match engine.queue_add_if_absent(m).await {
                        Ok(q) => engine.queue_mark(m).await.map(|k| StepOut::Queued(q, k)),
                        Err(e) => Err(e),
                    },
                    Step::Update(m, opts) => match engine.queue_update(m, &opts).await {
                        Ok(()) => engine.queue_mark(m).await.map(StepOut::Updated),
                        Err(e) => Err(e),
                    },
                    Step::UpdateIf(m, opts, mark) => engine
                        .queue_update_if(m, &opts, mark)
                        .await
                        .map(StepOut::Undone),
                    Step::Remove(m) => engine.queue_remove(m).await.map(StepOut::Removed),
                    Step::RestoreIf(s, mark) => {
                        engine.queue_restore_if(&s, mark).await.map(StepOut::Undone)
                    }
                    Step::Move(m, place) => engine.queue_move(m, place).await.map(nothing),
                    Step::Skip(m) => engine.queue_skip(m).await.map(nothing),
                    Step::TakeBack(b) => engine.queue_take_back(&b).await.map(nothing),
                }
                .map_err(Arc::new)
            },
            move |r| Message::Queue(Qu::Done(r.map(|out| after.done(out)))),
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
                Err(e) => {
                    // One model was the other way; several may have been
                    // mixed, so they are read again rather than guessed.
                    let was = (ids.len() == 1).then_some(!on);
                    Message::Queue(Qu::FavouriteFailed(ids, was, Arc::new(e)))
                }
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
                    // The button that opened it closes it, like a click
                    // outside: its edits wait.
                    return self.on_popover(PopMsg::Dismiss);
                }
                if self.queue_place(id).is_some() {
                    return self.open_popover(id);
                }
                // The screen may be behind: the engine adds only when it
                // isn't queued, and says so otherwise.
                self.run_step(Step::Quick(id), After::Queued(id))
            }
            Qu::Options(id) => self.open_popover(id),
            Qu::Loaded(id, Ok(items)) => {
                if let Some(p) = &mut self.queue.popover
                    && p.model == id
                {
                    p.loaded(&items);
                    if let Some((_, draft)) = self.queue.draft.take_if(|(m, _)| *m == id) {
                        p.resume(draft);
                    }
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
                let waiting = self.queue.pending.take_if(|(m, _)| *m == id);
                match result {
                    Ok(items) => {
                        let item = items.into_iter().find(|i| i.entry.model == id);
                        self.queue.page = Some(PageEntry { model: id, item });
                        if let Some((_, undo)) = waiting {
                            return self.added_toast(id, undo);
                        }
                    }
                    Err(e) => self.show_error(&e),
                }
                Task::none()
            }
            Qu::FavouriteFailed(ids, was, e) => {
                self.show_error(&e);
                if let Some(was) = was {
                    self.show_favourite(&ids, was);
                    return Task::none();
                }
                let ticket = self.search.refresh();
                let open = match self.open_model() {
                    Some(m) if ids.contains(&m) => self.load_data(m),
                    _ => Task::none(),
                };
                Task::batch([self.run_search(ticket), open])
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
                            .map(|batch| Done::Many { batch, asked })
                            .map_err(Arc::new)
                    },
                    |r| Message::Queue(Qu::Done(r)),
                )
            }
            Qu::Undo => {
                let Some(undo) = self.queue.toast.take().and_then(|t| t.undo) else {
                    return Task::none();
                };
                self.run_step(undo.step(), After::Undo)
            }
            Qu::HideToast(seq) => {
                if self.queue.toast.as_ref().is_some_and(|t| t.seq == seq) {
                    self.queue.toast = None;
                }
                Task::none()
            }
            Qu::Done(Ok(done)) => match done {
                Done::Quick(id, undo) => {
                    // Ask again so the toast can say where it went.
                    self.queue.pending = Some((id, undo));
                    self.reread_place(id)
                }
                Done::Already(id) => {
                    // The screen was behind: say so, and catch up. Nothing
                    // changed, so there is nothing to undo.
                    let toast = self.queue_toast(t("queue-already-in"), None);
                    Task::batch([toast, self.reread_place(id)])
                }
                Done::Changed(text, undo) => self.queue_toast(text, Some(undo)),
                Done::Many { batch, asked } => {
                    let text = many_text(batch.count(), asked);
                    // Nothing new: nothing to take back.
                    let undo = (batch.count() > 0).then_some(QueueUndo::Batch(batch));
                    self.queue_toast(text, undo)
                }
                Done::Quiet => Task::none(),
                Done::NotUndone => self.queue_toast(t("queue-not-undone"), None),
            },
            Qu::Done(Err(e)) => {
                self.show_error(&e);
                // A move or remove shown ahead of the engine didn't happen.
                if self.screen == Screen::Queue {
                    return self.load_board();
                }
                Task::none()
            }
            Qu::Pop(msg) => self.on_popover(msg),
            Qu::Page(msg) => self.on_board(msg),
            Qu::Drawer(msg) => self.on_drawer(msg),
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
            PopMsg::Close => {
                self.queue.popover = None;
                self.queue.draft = None;
            }
            PopMsg::Dismiss => {
                // Kept only when something changed, and only for this model.
                self.queue.draft = p.changed().then(|| (p.model, p.opts.clone()));
                self.queue.popover = None;
            }
            PopMsg::Save => {
                if !p.ready() {
                    return Task::none();
                }
                let (step, undo) = p.save_plan();
                self.queue.draft = None;
                let after = match undo {
                    // A new entry's toast says where it went; its undo is
                    // what the engine says was there.
                    QueueUndo::Added(id) => After::Queued(id),
                    undo => After::Changed(t("queue-saved"), undo),
                };
                self.queue.popover = None;
                return self.run_step(step, after);
            }
            PopMsg::Remove => {
                if !p.existing {
                    return Task::none();
                }
                let id = p.model;
                self.queue.popover = None;
                self.queue.draft = None;
                let name = self.name_of(id);
                return self.run_step(Step::Remove(id), After::Removed(name));
            }
        }
        Task::none()
    }
}

// ---- The queue page (print queue design §7.4) ----

/// One table row on the queue page, its divider included.
pub const PAGE_ROW_HEIGHT: f32 = 52.0;
/// Done entries read for "Show done" and the week's count.
const DONE_LIMIT: u32 = 100;
/// "This week": the last seven days.
const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// "Time I have": Any, then under 1, 2, 4 and 8 hours (in minutes).
pub const TIME_CAPS: [Option<u32>; 5] = [None, Some(60), Some(120), Some(240), Some(480)];

/// What the page reads when it shows and when the queue changes.
#[derive(Clone, Debug, PartialEq)]
pub struct PageData {
    pub items: Vec<QueueItem>,
    pub stock: Vec<MaterialStock>,
    pub done: Vec<QueueItem>,
    /// Prints counted off the queue in the last seven days.
    pub printed_week: u64,
}

/// A row being dragged by its handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drag {
    pub model: ModelId,
    /// The gap under the pointer (0 is above the first row); `None` while
    /// the pointer is off the table.
    pub slot: Option<usize>,
    /// Which drag this is: a window-level button event names it, so it
    /// never ends a newer one.
    pub token: u64,
}

/// A mouse button the window saw while a row was dragged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DragPointer {
    /// The left button went up, anywhere in the window.
    Up,
    /// A button went down: the drag's release happened where the window
    /// didn't see it (outside it), so the drag is over.
    Down,
}

/// The window's mouse buttons while a row is dragged (see
/// [`App::subscription`]).
pub fn drag_event(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<DragPointer> {
    use iced::mouse::{Button, Event as M};
    match event {
        iced::Event::Mouse(M::ButtonReleased(Button::Left)) => Some(DragPointer::Up),
        iced::Event::Mouse(M::ButtonPressed(_)) => Some(DragPointer::Down),
        _ => None,
    }
}

/// The queue page's state. The In order / By material switch is a
/// setting (`Settings::queue_sort`); the time filter is not kept.
#[derive(Default)]
pub struct Board {
    /// The active queue, next up first, as last read.
    pub items: Vec<QueueItem>,
    pub stock: Vec<MaterialStock>,
    /// Done entries, newest first.
    pub done: Vec<QueueItem>,
    /// Prints counted off the queue in the last seven days ("3 printed
    /// from the queue this week"): prints, not finished entries.
    pub printed_week: u64,
    pub loaded: bool,
    /// The latest read; older answers are dropped.
    pub seq: u64,
    /// A read is running: another change waits for it (`read_again`)
    /// instead of starting a second full read alongside.
    pub reading: bool,
    pub read_again: bool,
    pub show_done: bool,
    /// "Time I have" in minutes; `None` is Any.
    pub time: Option<u32>,
    pub time_menu: bool,
    /// The keyboard cursor's entry.
    pub cursor: Option<ModelId>,
    pub drag: Option<Drag>,
    /// Counts drags, for [`Drag::token`].
    pub drag_tokens: u64,
    /// The table's scroll offset and height, for its visible rows;
    /// height 0 until the table reports it.
    pub scroll: (f32, f32),
    /// Up next's files for Open in slicer, once read.
    pub up_next_files: Option<(ModelId, EntryFiles)>,
    /// By material groups showing every entry ("Show all"), by material
    /// (`None` is "No material set").
    pub expanded: std::collections::HashSet<Option<Material>>,
}

/// The files Open in slicer opens: one per part, and the first one's
/// format (whose chosen app opens them all).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntryFiles {
    pub paths: Vec<std::path::PathBuf>,
    pub format: PrintableFormat,
}

/// The files of `detail` an entry printing `wanted` (file names; empty
/// is the whole model) opens: each part's first format (3MF first), under
/// the library folder `root`. `None` when there is nothing to open.
pub fn entry_files(
    detail: &printdex_core::ModelDetail,
    root: &std::path::Path,
    wanted: &[String],
) -> Option<EntryFiles> {
    let parts: Vec<&printdex_core::PartInfo> = crate::view::part_groups(&detail.parts)
        .iter()
        .filter_map(|g| g.first().and_then(|&i| detail.parts.get(i)))
        .filter(|pt| {
            let name = crate::format::file_name(&pt.rel_path);
            wanted.is_empty() || wanted.iter().any(|w| w == name)
        })
        .collect();
    let format = parts.first()?.format;
    let paths = parts
        .iter()
        .map(|pt| {
            pt.rel_path
                .split('/')
                .fold(root.to_path_buf(), |p, seg| p.join(seg))
        })
        .collect();
    Some(EntryFiles { paths, format })
}

/// Entries a By material group shows until "Show all": the panes aren't
/// virtualized, so a queue of thousands stays quick to draw.
pub const GROUP_SHOWN: usize = 24;

impl Board {
    /// The item indexes `g` shows: the first [`GROUP_SHOWN`], or all once
    /// expanded.
    pub fn shown_in<'g>(&self, g: &'g MatGroup) -> &'g [usize] {
        if self.expanded.contains(&g.material) {
            &g.items
        } else {
            g.items.get(..GROUP_SHOWN).unwrap_or(&g.items)
        }
    }

    /// The active entries' models, next up first.
    pub fn order(&self) -> Vec<ModelId> {
        self.items.iter().map(|i| i.entry.model).collect()
    }

    pub fn index(&self, id: ModelId) -> Option<usize> {
        self.items.iter().position(|i| i.entry.model == id)
    }

    pub fn item(&self, id: ModelId) -> Option<&QueueItem> {
        self.items.iter().find(|i| i.entry.model == id)
    }

    /// The table rows to build for the current scroll.
    pub fn visible_rows(&self) -> std::ops::Range<usize> {
        let (offset, height) = self.scroll;
        // Until the table reports its size, build a tall window's worth.
        let height = if height > 0.0 { height } else { 1600.0 };
        crate::grid::visible_range(offset, height, PAGE_ROW_HEIGHT, self.items.len())
    }

    /// Shows a move at once (the engine's answer confirms it).
    fn apply_move(&mut self, id: ModelId, place: &Place) {
        let Some(from) = self.index(id) else {
            return;
        };
        let item = self.items.remove(from);
        let to = match place {
            Place::Next => 0,
            Place::End => self.items.len(),
            Place::After(m) => self.index(*m).map_or(self.items.len(), |i| i + 1),
        };
        self.items.insert(to, item);
        self.renumber();
    }

    fn take(&mut self, id: ModelId) {
        self.items.retain(|i| i.entry.model != id);
        self.renumber();
    }

    fn renumber(&mut self) {
        for (n, item) in self.items.iter_mut().enumerate() {
            item.place = u32::try_from(n + 1).unwrap_or(u32::MAX);
        }
    }

    /// Moves the keyboard cursor through the table.
    fn step_cursor(&mut self, mv: Move) {
        let n = self.items.len();
        if n == 0 {
            return;
        }
        let at = self.cursor.and_then(|c| self.index(c));
        let to = match (mv, at) {
            (Move::Home, _) | (Move::Down | Move::Right, None) => 0,
            (Move::End, _) | (Move::Up | Move::Left, None) => n - 1,
            (Move::Up | Move::Left, Some(i)) => i.saturating_sub(1),
            (Move::Down | Move::Right, Some(i)) => (i + 1).min(n - 1),
        };
        self.cursor = self.items.get(to).map(|i| i.entry.model).or(self.cursor);
    }
}

/// "5 models · 9 prints · about 11 h", in numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    pub models: u32,
    pub prints: u32,
    /// Time for every print left whose per-print time is known; `None`
    /// when none is.
    pub minutes: Option<u32>,
}

/// Prints left × per-print time over the entries whose time is known.
fn known_minutes<'a>(items: impl Iterator<Item = &'a QueueItem>) -> Option<u32> {
    items
        .filter_map(|i| i.minutes_per_print.map(|m| m.saturating_mul(i.left)))
        .fold(None, |sum: Option<u32>, m| {
            Some(sum.unwrap_or(0).saturating_add(m))
        })
}

pub fn summary(items: &[QueueItem]) -> Summary {
    Summary {
        models: u32::try_from(items.len()).unwrap_or(u32::MAX),
        prints: items.iter().fold(0_u32, |n, i| n.saturating_add(i.left)),
        minutes: known_minutes(items.iter()),
    }
}

fn models_text(n: u32) -> String {
    count_text("queue-models", n)
}

fn prints_text(n: u32) -> String {
    count_text("queue-prints", n)
}

fn count_text(key: &str, n: u32) -> String {
    t_args(
        key,
        &[
            ("count", Arg::count(u64::from(n))),
            ("n", Arg::str(crate::format::group(u64::from(n)))),
        ],
    )
}

/// The header's summary. The total is rough (only known times count), so
/// it says "about" and rounds to the hour past an hour.
pub fn summary_text(s: &Summary) -> String {
    let models = models_text(s.models);
    let prints = prints_text(s.prints);
    match s.minutes {
        Some(m) => {
            let rounded = if m < 60 { m } else { (m + 30) / 60 * 60 };
            t_args(
                "queue-summary-timed",
                &[
                    ("models", Arg::str(models)),
                    ("prints", Arg::str(prints)),
                    ("time", Arg::str(format_duration(rounded))),
                ],
            )
        }
        None => t_args(
            "queue-summary",
            &[("models", Arg::str(models)), ("prints", Arg::str(prints))],
        ),
    }
}

/// The material an entry is grouped under: its recipe's (or latest
/// attempt's), else the one its preview is drawn in.
pub fn group_material(hit: &ModelHit) -> Option<Material> {
    use printdex_render::Material as Ramp;
    hit.material.clone().or(match hit.preview_material {
        Ramp::Petg => Some(Material::Petg),
        Ramp::Pla => Some(Material::Pla),
        Ramp::Tpu => Some(Material::Tpu),
        Ramp::Asa => Some(Material::Asa),
        Ramp::Unknown => None,
    })
}

/// One material's group on By material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatGroup {
    /// `None` is "No material set".
    pub material: Option<Material>,
    /// Indexes into the items, in queue order.
    pub items: Vec<usize>,
    pub prints: u32,
    /// Known per-print time × prints left.
    pub minutes: Option<u32>,
    /// Known grams per print × prints left; entries with unknown grams
    /// don't count. `None` when no entry's grams are known.
    pub grams: Option<u32>,
}

/// Groups by material, each group in queue order. Groups come in the
/// order their first entry does; "No material set" comes last.
pub fn material_groups(items: &[QueueItem]) -> Vec<MatGroup> {
    let mut groups: Vec<MatGroup> = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let m = group_material(&item.hit);
        if !groups.iter().any(|g| g.material == m) {
            groups.push(MatGroup {
                material: m.clone(),
                items: Vec::new(),
                prints: 0,
                minutes: None,
                grams: None,
            });
        }
        let Some(g) = groups.iter_mut().find(|g| g.material == m) else {
            continue;
        };
        g.items.push(i);
        g.prints = g.prints.saturating_add(item.left);
        if let Some(m) = item.minutes_per_print {
            g.minutes = Some(
                g.minutes
                    .unwrap_or(0)
                    .saturating_add(m.saturating_mul(item.left)),
            );
        }
        if let Some(gr) = item.grams_per_print {
            g.grams = Some(
                g.grams
                    .unwrap_or(0)
                    .saturating_add(gr.saturating_mul(item.left)),
            );
        }
    }
    // Stable: the others keep their order.
    groups.sort_by_key(|g| g.material.is_none());
    groups
}

/// "2 models · 5 prints · 8 h 50 m" under a group's material.
pub fn group_text(g: &MatGroup) -> String {
    let models = models_text(u32::try_from(g.items.len()).unwrap_or(u32::MAX));
    let prints = prints_text(g.prints);
    match g.minutes {
        Some(m) => t_args(
            "queue-group-timed",
            &[
                ("models", Arg::str(models)),
                ("prints", Arg::str(prints)),
                ("time", Arg::str(format_duration(m))),
            ],
        ),
        None => t_args(
            "queue-summary",
            &[("models", Arg::str(models)), ("prints", Arg::str(prints))],
        ),
    }
}

/// A material group's line about the drawer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StockLine {
    /// No spools of it that aren't used up, and nothing known to need.
    Empty,
    Have {
        spools: u32,
        grams: u32,
    },
    /// The known grams needed exceed what the drawer holds.
    Low {
        have: u32,
        need: u32,
    },
}

/// Low only when the needed grams are known and exceed the stock.
pub fn stock_line(need: Option<u32>, stock: Option<&MaterialStock>) -> StockLine {
    let have = stock.map_or(0, |s| s.total_g);
    match (need, stock) {
        (Some(need), _) if need > have => StockLine::Low { have, need },
        (_, Some(s)) => StockLine::Have {
            spools: s.spools,
            grams: s.total_g,
        },
        (_, None) => StockLine::Empty,
    }
}

pub fn stock_text(line: &StockLine) -> String {
    let w = |g: u32| crate::format::weight(u64::from(g));
    match *line {
        StockLine::Empty => t("queue-stock-none"),
        StockLine::Have { spools, grams } => t_args(
            "queue-stock",
            &[
                ("count", Arg::count(u64::from(spools))),
                ("n", Arg::str(crate::format::group(u64::from(spools)))),
                ("weight", Arg::str(w(grams))),
            ],
        ),
        StockLine::Low { have, need } => t_args(
            "queue-stock-low",
            &[("have", Arg::str(w(have))), ("need", Arg::str(w(need)))],
        ),
    }
}

/// Whether the time filter dims `item`: only when its per-print time is
/// known and longer than the cap.
pub fn dimmed(item: &QueueItem, cap: Option<u32>) -> bool {
    matches!((cap, item.minutes_per_print), (Some(c), Some(m)) if m > c)
}

/// Whether the entry's files can be reached: Log a print and Open need
/// them.
pub fn files_ok(item: &QueueItem) -> bool {
    !item.offline && !item.hit.missing
}

/// "2 of 4 left".
pub fn left_text(item: &QueueItem) -> String {
    if item.entry.wanted == 1 && item.left == 1 {
        return t("queue-pane-once");
    }
    t_args(
        "queue-pane-left",
        &[
            ("left", Arg::str(item.left.to_string())),
            ("wanted", Arg::str(item.entry.wanted.to_string())),
        ],
    )
}

/// "Start now, done by 18:40": when a print of `minutes` started at `now`
/// is off the plate; the day too once it runs past midnight.
pub fn finish_text(minutes: u32, now: &jiff::ZonedDateTime) -> Option<String> {
    let end = now
        .checked_add(jiff::Span::new().minutes(i64::from(minutes)))
        .ok()?;
    let days = end.date().since(now.date()).ok()?.get_days();
    let time = Arg::str(end.strftime("%H:%M").to_string());
    Some(match days {
        0 => t_args("queue-finish", &[("time", time)]),
        1 => t_args("queue-finish-tomorrow", &[("time", time)]),
        _ => t_args(
            "queue-finish-on",
            &[
                (
                    "date",
                    Arg::str(crate::view::date(end.timestamp().as_millisecond())),
                ),
                ("time", time),
            ],
        ),
    })
}

/// When a done entry was done: "Done today", "Done yesterday", else
/// "Done 4 Dec 2026" (`now` is the time it is shown at).
pub fn done_text(at: i64, now: i64) -> String {
    let day = |ms: i64| ms.div_euclid(86_400_000);
    // The same calendar day as the dates the app shows.
    match day(now) - day(at) {
        0 => t("queue-done-today"),
        1 => t("queue-done-yesterday"),
        _ => t_args(
            "queue-done-on",
            &[("date", Arg::str(crate::view::date(at)))],
        ),
    }
}

/// "Under 2 h", or "Any".
pub fn time_label(cap: Option<u32>) -> String {
    match cap {
        None => t("queue-time-any"),
        Some(m) => t_args(
            "queue-time-under",
            &[("time", Arg::str(format_duration(m)))],
        ),
    }
}

/// The gap a row dropped at `y` (from the top of the rows) goes into:
/// the nearer edge of the row under the pointer.
pub fn drop_slot(y: f32, rows: usize) -> usize {
    let at = (y / PAGE_ROW_HEIGHT + 0.5).floor().max(0.0);
    crate::format::to_u32(at).min(u32::try_from(rows).unwrap_or(u32::MAX)) as usize
}

/// Where a row dragged from `from` and dropped into gap `slot` goes:
/// above the first row is next up, else after the row above the gap.
/// `None` when it lands where it is.
pub fn drop_index_to_place(order: &[ModelId], from: usize, slot: usize) -> Option<Place> {
    if from >= order.len() || slot > order.len() || slot == from || slot == from + 1 {
        return None;
    }
    match slot.checked_sub(1) {
        None => Some(Place::Next),
        Some(above) => order.get(above).map(|m| Place::After(*m)),
    }
}

/// Alt+↑/↓ (and the row's arrows) for the entry at `index`; `None` at
/// the ends.
pub fn alt_move(order: &[ModelId], index: usize, up: bool) -> Option<Place> {
    if index >= order.len() {
        return None;
    }
    if up {
        drop_index_to_place(order, index, index.checked_sub(1)?)
    } else {
        drop_index_to_place(order, index, index + 2)
    }
}

#[derive(Clone, Debug)]
pub enum PageMsg {
    Loaded(u64, Result<PageData, Arc<CoreError>>),
    Sort(QueueSort),
    TimeMenu(bool),
    Time(Option<u32>),
    /// A click on a row: the keyboard cursor goes there.
    Cursor(ModelId),
    /// Open the model (Enter, a double click, the name).
    Open(ModelId),
    /// Log a print, back here after Save.
    Log(ModelId),
    /// Open the entry's parts in the chosen app (Open in slicer).
    OpenFiles(ModelId),
    /// "Open with default app": each part in the system's app.
    OpenDefault(ModelId),
    /// Up next's files were read.
    Files(ModelId, Option<EntryFiles>),
    Skip(ModelId),
    Move(ModelId, Place),
    /// Alt+↑ (true) or Alt+↓ on the cursor's entry.
    AltMove(bool),
    Remove(ModelId),
    ShowDone(bool),
    /// "Queue again" on a done entry.
    Requeue(ModelId),
    DragStart(ModelId),
    /// The pointer moved over the rows, `y` from their top.
    DragOver(f32),
    DragLeave,
    /// The mouse button went up somewhere on the page.
    Release,
    /// The window saw a mouse button during drag `token`.
    DragPointer(u64, DragPointer),
    Scrolled(f32, f32),
    /// The table's height, as soon as it is laid out.
    Viewport(f32),
    /// "Show all" on a By material group.
    ShowGroup(Option<Material>),
}

impl From<PageMsg> for Message {
    fn from(m: PageMsg) -> Message {
        Message::Queue(Qu::Page(m))
    }
}

impl App {
    /// Shows the queue page and reads it.
    pub fn open_queue(&mut self) -> Task<Message> {
        self.screen = Screen::Queue;
        self.queue.popover = None;
        self.files.open_menu = false;
        // A new table starts at the top.
        self.queue.board.scroll = (0.0, 0.0);
        self.load_board()
    }

    /// Reads the queue with grams, the drawer and done entries. Costly
    /// (folder checks and 3MF reads): on show and on queue changes only.
    pub(crate) fn load_board(&mut self) -> Task<Message> {
        let b = &mut self.queue.board;
        let Some(engine) = self.engine.clone() else {
            b.seq += 1;
            return Task::none();
        };
        if b.reading {
            b.read_again = true;
            return Task::none();
        }
        b.reading = true;
        b.seq += 1;
        let seq = b.seq;
        Task::perform(
            async move {
                Ok::<_, CoreError>(PageData {
                    items: engine.queue().await?,
                    stock: engine.queue_stock().await?,
                    done: engine.queue_done(DONE_LIMIT).await?,
                    printed_week: engine
                        .queue_printed_since(crate::format::now_ms() - WEEK_MS)
                        .await?,
                })
            },
            move |r| PageMsg::Loaded(seq, r.map_err(Arc::new)).into(),
        )
    }

    /// The queue page's previews to render: Up next and the table's
    /// visible rows, or every entry By material; done ones when shown.
    pub(crate) fn queue_thumbnails(&self) -> Vec<printdex_core::ThumbTarget> {
        let b = &self.queue.board;
        let (up_next, shown): (Option<&QueueItem>, &[QueueItem]) = match self.settings.queue_sort {
            QueueSort::InOrder => {
                let rows = b.visible_rows();
                // Up next first, unless the table already starts with it.
                let first = (rows.start > 0).then(|| b.items.first()).flatten();
                (first, b.items.get(rows).unwrap_or_default())
            }
            QueueSort::ByMaterial => {
                // Only the panes the groups show.
                let done: &[QueueItem] = if b.show_done { &b.done } else { &[] };
                return material_groups(&b.items)
                    .iter()
                    .flat_map(|g| b.shown_in(g).to_vec())
                    .filter_map(|i| b.items.get(i))
                    .chain(done)
                    .map(|i| printdex_core::ThumbTarget::Model(i.entry.model))
                    .collect();
            }
        };
        let done: &[QueueItem] = if b.show_done { &b.done } else { &[] };
        up_next
            .into_iter()
            .chain(shown)
            .chain(done)
            .map(|i| printdex_core::ThumbTarget::Model(i.entry.model))
            .collect()
    }

    /// The cursor's entry, for the page's keys.
    pub fn board_cursor(&self) -> Option<ModelId> {
        let b = &self.queue.board;
        b.cursor.filter(|c| b.index(*c).is_some())
    }

    /// A move shown at once, then written.
    fn board_move(&mut self, id: ModelId, place: Place) -> Task<Message> {
        let b = &mut self.queue.board;
        b.apply_move(id, &place);
        // An answer already on its way is older than this.
        b.seq += 1;
        self.run_step(Step::Move(id, place), After::Quiet)
    }

    /// The table's Up/Down/Home/End.
    pub(crate) fn board_nav(&mut self, mv: Move) -> Task<Message> {
        if self.settings.queue_sort == QueueSort::InOrder {
            self.queue.board.step_cursor(mv);
            if let Some(i) = self.board_cursor().and_then(|c| self.queue.board.index(c)) {
                return self.scroll_board_to(i);
            }
        }
        Task::none()
    }

    fn scroll_board_to(&self, row: usize) -> Task<Message> {
        let (offset, height) = self.queue.board.scroll;
        // Not laid out yet: nothing is known to be out of view.
        if height <= 0.0 {
            return Task::none();
        }
        match crate::grid::scroll_target(row, offset, height, PAGE_ROW_HEIGHT, PAGE_ROW_HEIGHT) {
            Some(y) => iced::widget::operation::scroll_to(
                board_id(),
                iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
            ),
            None => Task::none(),
        }
    }

    fn on_board(&mut self, msg: PageMsg) -> Task<Message> {
        let b = &mut self.queue.board;
        match msg {
            PageMsg::Loaded(seq, r) => {
                b.reading = false;
                let again = std::mem::take(&mut b.read_again);
                let shown = if seq == b.seq {
                    self.board_loaded(r)
                } else {
                    Task::none()
                };
                // A change came while it read: once more, now.
                let reread = if again {
                    self.load_board()
                } else {
                    Task::none()
                };
                return Task::batch([shown, reread]);
            }
            PageMsg::Sort(sort) => {
                b.drag = None;
                b.time_menu = false;
                // The other layout starts at the top.
                b.scroll = (0.0, 0.0);
                let settings = Settings {
                    queue_sort: sort,
                    ..self.settings
                };
                return self.update(Message::SettingsChanged(settings));
            }
            PageMsg::TimeMenu(open) => b.time_menu = open,
            PageMsg::Time(cap) => {
                b.time = cap;
                b.time_menu = false;
            }
            PageMsg::Cursor(id) => b.cursor = Some(id),
            PageMsg::Open(id) => {
                b.cursor = Some(id);
                let open = self.update(Message::OpenModel(id));
                // Back (and Esc) come back here; a log saved there stays.
                self.prints.back_to = Some(Screen::Queue);
                return open;
            }
            PageMsg::Log(id) => {
                b.cursor = Some(id);
                if b.item(id).is_some_and(files_ok) {
                    return self.update(Message::Prints(Pr::LogFrom(id, Screen::Queue)));
                }
            }
            PageMsg::OpenFiles(id) | PageMsg::OpenDefault(id) => {
                let default = matches!(msg, PageMsg::OpenDefault(_));
                self.files.open_menu = false;
                let Some(files) = self.up_next_files(id).cloned() else {
                    return Task::none();
                };
                let app = if default {
                    None
                } else {
                    self.files
                        .apps
                        .get(files.format)
                        .map(std::path::Path::to_path_buf)
                };
                return crate::files::open_files(app, files.paths);
            }
            PageMsg::Files(id, files) => {
                b.up_next_files = files.map(|f| (id, f));
            }
            PageMsg::Skip(id) => {
                let order = b.order();
                if order.first() == Some(&id)
                    && let Some(&second) = order.get(1)
                {
                    b.apply_move(id, &Place::After(second));
                    b.seq += 1;
                    return self.run_step(Step::Skip(id), After::Quiet);
                }
            }
            PageMsg::Move(id, place) => {
                let order = b.order();
                let Some(from) = b.index(id) else {
                    return Task::none();
                };
                // Already there: nothing to write.
                let there = match &place {
                    Place::Next => from == 0,
                    Place::End => from + 1 == order.len(),
                    Place::After(m) => from.checked_sub(1).and_then(|i| order.get(i)) == Some(m),
                };
                if !there && order.len() > 1 {
                    return self.board_move(id, place);
                }
            }
            PageMsg::AltMove(up) => {
                if self.settings.queue_sort != QueueSort::InOrder {
                    return Task::none();
                }
                let Some(id) = b.cursor else {
                    return Task::none();
                };
                let Some(at) = b.index(id) else {
                    return Task::none();
                };
                if let Some(place) = alt_move(&b.order(), at, up) {
                    let to = if up { at - 1 } else { at + 1 };
                    let scroll = self.scroll_board_to(to);
                    return Task::batch([self.board_move(id, place), scroll]);
                }
            }
            PageMsg::Remove(id) => {
                let Some((at, name)) = b
                    .index(id)
                    .and_then(|at| Some((at, b.items.get(at)?.hit.name.clone())))
                else {
                    return Task::none();
                };
                b.take(id);
                // The cursor stays on the row that took its place.
                if b.cursor == Some(id) {
                    b.cursor = b
                        .items
                        .get(at)
                        .or_else(|| b.items.last())
                        .map(|i| i.entry.model);
                }
                b.seq += 1;
                return self.run_step(Step::Remove(id), After::Removed(name));
            }
            PageMsg::ShowDone(on) => b.show_done = on,
            PageMsg::Requeue(id) => {
                let Some(d) = b.done.iter().find(|d| d.entry.model == id) else {
                    return Task::none();
                };
                let opts = QueueOptions {
                    wanted: d.entry.wanted.clamp(1, MAX_AMOUNT),
                    place: Place::End,
                    parts: d.entry.parts.clone(),
                    note: d.entry.note.clone(),
                };
                // Undo puts it back to done, as it was.
                return self.run_step(Step::Add(id, opts), After::Queued(id));
            }
            PageMsg::DragStart(id) => {
                if self.settings.queue_sort == QueueSort::InOrder && b.index(id).is_some() {
                    b.cursor = Some(id);
                    b.drag_tokens += 1;
                    b.drag = Some(Drag {
                        model: id,
                        slot: None,
                        token: b.drag_tokens,
                    });
                }
            }
            PageMsg::DragOver(y) => {
                let rows = b.items.len();
                if let Some(d) = &mut b.drag {
                    d.slot = Some(drop_slot(y, rows));
                }
            }
            PageMsg::DragLeave => {
                if let Some(d) = &mut b.drag {
                    d.slot = None;
                }
            }
            PageMsg::Release => {
                let Some(Drag {
                    model,
                    slot: Some(slot),
                    ..
                }) = b.drag.take()
                else {
                    return Task::none();
                };
                let Some(from) = b.index(model) else {
                    return Task::none();
                };
                if let Some(place) = drop_index_to_place(&b.order(), from, slot) {
                    return self.board_move(model, place);
                }
            }
            PageMsg::DragPointer(token, pointer) => {
                if b.drag.is_some_and(|d| d.token == token) {
                    match pointer {
                        // Released off the page (the page's own release
                        // didn't see it): drop where the pointer was.
                        DragPointer::Up => return self.on_board(PageMsg::Release),
                        DragPointer::Down => b.drag = None,
                    }
                }
            }
            PageMsg::Scrolled(offset, height) => b.scroll = (offset, height),
            PageMsg::Viewport(height) => b.scroll.1 = height,
            PageMsg::ShowGroup(m) => {
                b.expanded.insert(m);
            }
        }
        Task::none()
    }

    fn board_loaded(&mut self, r: Result<PageData, Arc<CoreError>>) -> Task<Message> {
        let b = &mut self.queue.board;
        let was_loaded = b.loaded;
        b.loaded = true;
        match r {
            Ok(data) => {
                // One model newly on the queue (dropped on the drawer,
                // added from a card) slots in; a whole new list just shows.
                if was_loaded && b.items.len() + 1 == data.items.len() {
                    let new = data
                        .items
                        .iter()
                        .find(|n| !b.items.iter().any(|o| o.entry.model == n.entry.model));
                    if let Some(n) = new {
                        self.motion
                            .queue_arrived(n.entry.model, std::time::Instant::now());
                    }
                }
                b.items = data.items;
                b.stock = data.stock;
                b.done = data.done;
                b.printed_week = data.printed_week;
                if b.cursor.is_some_and(|c| b.index(c).is_none()) {
                    b.cursor = None;
                }
                if b.drag.is_some_and(|d| b.index(d.model).is_none()) {
                    b.drag = None;
                }
                self.load_up_next_files()
            }
            Err(e) => {
                self.show_error(&e);
                Task::none()
            }
        }
    }

    /// Up next's files, when read and still Up next with its files in
    /// reach.
    pub fn up_next_files(&self, id: ModelId) -> Option<&EntryFiles> {
        let b = &self.queue.board;
        let first = b
            .items
            .first()
            .filter(|i| i.entry.model == id && files_ok(i))?;
        b.up_next_files
            .as_ref()
            .filter(|(m, _)| *m == first.entry.model)
            .map(|(_, f)| f)
    }

    /// Reads Up next's parts for Open in slicer (a database read).
    fn load_up_next_files(&mut self) -> Task<Message> {
        let b = &self.queue.board;
        let Some(item) = b.items.first().filter(|i| files_ok(i)) else {
            self.queue.board.up_next_files = None;
            return Task::none();
        };
        let (Some(root), Some(engine)) = (
            self.library(item.hit.library_id).map(|l| l.path.clone()),
            self.engine.clone(),
        ) else {
            return Task::none();
        };
        let id = item.entry.model;
        let wanted = item.entry.parts.clone();
        Task::perform(
            async move {
                let detail = engine.model(id).await.ok().flatten()?;
                entry_files(&detail, &root, &wanted)
            },
            move |files| PageMsg::Files(id, files).into(),
        )
    }
}

/// The queue table's scrollable.
pub fn board_id() -> iced::widget::Id {
    iced::widget::Id::new("queue-board")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, deliver, hit, key, model_open};
    use iced::keyboard::Modifiers;

    #[test]
    fn finish_says_the_day_once_past_midnight() {
        let now = jiff::civil::date(2027, 1, 1)
            .at(16, 0, 0, 0)
            .to_zoned_datetime(jiff::tz::TimeZone::UTC)
            .unwrap();
        let at = |m| finish_text(m, &now).unwrap();
        assert!(at(160).contains("done by") && at(160).contains("18:40"));
        assert!(at(600).contains("tomorrow") && at(600).contains("02:00"));
        assert!(at(60 * 50).contains("3 Jan 2027"), "{}", at(60 * 50));
    }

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
        assert!(a.search.cards()[0].favourite, "the star shows at once");
        let _ = a.update(Qu::Key(QKey::Favourite).into());
        assert!(!a.search.cards()[0].favourite);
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
        let _ = a.update(Qu::Done(Ok(Done::Quick(id, QueueUndo::Added(id)))).into());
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
        // Ctrl+Z takes back the queue action on screen, not a file change.
        a.queue.toast = Some(toast.clone());
        let _ = a.update(Message::Files(crate::files::Fx::UndoLast));
        assert!(a.queue.toast.is_none(), "Ctrl+Z undid the queue toast");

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
        assert_eq!(
            p.opts,
            QueueOptions {
                place: Place::End,
                ..before.clone()
            },
            "starts from the entry as it is (the last reads At the end)"
        );
        assert_eq!(
            p.before.as_ref(),
            Some(&before),
            "Undo keeps its exact place"
        );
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
                    place: Place::End,
                    ..before.clone()
                }
            )
        );
        assert_eq!(undo, QueueUndo::Edited(sid, before.clone(), None));
        assert_eq!(undo.step(), Step::UpdateIf(sid, before.clone(), None));
        // The engine's answer says how Save left the entry; Undo checks it.
        let mark = Some(QueueMark {
            updated_at: 7,
            done: false,
            counted: 0,
        });
        let Done::Changed(_, marked) =
            After::Changed(t("queue-saved"), undo.clone()).done(StepOut::Updated(mark))
        else {
            panic!("a toast");
        };
        assert_eq!(marked.step(), Step::UpdateIf(sid, before.clone(), mark));
        // Saved: the toast offers that undo.
        let _ = a.update(Qu::Pop(PopMsg::Save).into());
        assert!(a.queue.popover.is_none());
        let _ = a.update(Qu::Done(Ok(Done::Changed(t("queue-saved"), undo.clone()))).into());
        assert_eq!(a.visible_queue_toast().unwrap().undo, Some(undo));
    }

    fn snapshot(i: &QueueItem, counted: usize, done_at: Option<i64>) -> QueueSnapshot {
        QueueSnapshot {
            entry: printdex_core::QueueEntry {
                done_at,
                ..i.entry.clone()
            },
            counted: (0..counted)
                .map(|_| printdex_core::AttemptId::new())
                .collect(),
        }
    }

    #[test]
    fn undo_comes_from_what_the_engine_answered() {
        let i = page_item("a", 1, 2, None);
        let id = i.entry.model;
        let s = snapshot(&i, 2, None);
        // A remove: Undo puts the entry back with its counted prints.
        let Done::Changed(text, undo) =
            After::Removed(String::new()).done(StepOut::Removed(Some(s.clone())))
        else {
            panic!("a toast");
        };
        assert_eq!(text, "Removed from queue");
        let Done::Changed(text, _) =
            After::Removed("Hook".into()).done(StepOut::Removed(Some(s.clone())))
        else {
            panic!("a toast");
        };
        assert_eq!(text, "Removed Hook from the queue");
        assert_eq!(undo.step(), Step::RestoreIf(s.clone(), None));
        // Nothing was there: nothing to say.
        assert!(matches!(
            After::Removed(String::new()).done(StepOut::Removed(None)),
            Done::Quiet
        ));
        // Queued: new is taken off, a reopened done entry goes back to done.
        assert!(matches!(
            After::Queued(id).done(StepOut::Queued(Queued::New, None)),
            Done::Quick(m, QueueUndo::Added(n)) if m == id && n == id
        ));
        let done = snapshot(&i, 1, Some(5));
        let mark = Some(QueueMark {
            updated_at: 9,
            done: false,
            counted: 0,
        });
        let Done::Quick(_, undo) =
            After::Queued(id).done(StepOut::Queued(Queued::Reopened(done.clone()), mark))
        else {
            panic!("queued");
        };
        assert_eq!(undo.step(), Step::RestoreIf(done, mark));
        // Already queued: nothing changed, nothing to undo.
        assert!(matches!(
            After::Queued(id).done(StepOut::Queued(Queued::Already, None)),
            Done::Already(m) if m == id
        ));
    }

    #[test]
    fn already_queued_quick_add_says_so_without_undo() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h]);
        let _ = a.update(Qu::Done(Ok(Done::Already(id))).into());
        let toast = a.visible_queue_toast().expect("toast").clone();
        assert_eq!(toast.text, "Already in the queue");
        assert_eq!(toast.undo, None, "Undo must not take it off");
    }

    #[test]
    fn page_remove_then_undo() {
        let mut a = app();
        let mut b = page_item("b", 2, 2, None);
        b.entry.wanted = 4;
        b.counted = 2;
        let id = b.entry.model;
        let items = vec![
            page_item("a", 1, 1, None),
            b.clone(),
            page_item("c", 3, 1, None),
        ];
        open_page(&mut a, items);
        a.queue.board.cursor = Some(id);
        let _ = a.update(PageMsg::Remove(id).into());
        let board = &a.queue.board;
        assert!(board.index(id).is_none(), "gone at once");
        assert_eq!(board.items[1].place, 2, "renumbered");
        assert_eq!(board.cursor, Some(board.items[1].entry.model));
        // The engine answers with the entry as it was: 2 of 4 left.
        let s = snapshot(&b, 2, None);
        let done = After::Removed(String::new()).done(StepOut::Removed(Some(s.clone())));
        let _ = a.update(Qu::Done(Ok(done)).into());
        let toast = a.visible_queue_toast().expect("toast").clone();
        assert_eq!(toast.undo, Some(QueueUndo::Restore(s.clone(), None)));
        assert_eq!(s.entry.wanted, 4);
        assert_eq!(s.counted.len(), 2, "Undo keeps the prints done");
        let _ = a.update(Qu::Undo.into());
        assert!(a.queue.toast.is_none());
    }

    #[tokio::test]
    async fn queue_changes_during_a_read_wait_for_it() {
        let dir = tempfile::tempdir().unwrap();
        let engine = printdex_core::Engine::open(dir.path()).await.unwrap();
        let mut a = app();
        a.engine = Some(engine);
        let _ = a.update(Message::OpenQueue);
        assert!(a.queue.board.reading);
        let seq = a.queue.board.seq;
        // Two changes while it reads: no second read alongside, one after.
        assert_eq!(a.load_board().units(), 0);
        assert_eq!(a.load_board().units(), 0);
        assert!(a.queue.board.read_again);
        let data = PageData {
            items: vec![],
            stock: vec![],
            done: vec![],
            printed_week: 0,
        };
        let next = a.update(Qu::Page(PageMsg::Loaded(seq, Ok(data.clone()))).into());
        assert!(next.units() > 0, "reads once more");
        assert!(a.queue.board.reading && !a.queue.board.read_again);
        assert!(a.queue.board.loaded, "the answer still shows");
        let seq = a.queue.board.seq;
        let _ = a.update(Qu::Page(PageMsg::Loaded(seq, Ok(data))).into());
        assert!(!a.queue.board.reading);
    }

    #[test]
    fn drag_released_outside_the_window_does_not_linger() {
        let mut a = app();
        let items = vec![
            page_item("a", 1, 1, None),
            page_item("b", 2, 1, None),
            page_item("c", 3, 1, None),
        ];
        let ids: Vec<ModelId> = items.iter().map(|i| i.entry.model).collect();
        open_page(&mut a, items);
        let _ = a.update(PageMsg::DragStart(ids[0]).into());
        let _ = a.update(PageMsg::DragOver(PAGE_ROW_HEIGHT * 2.2).into());
        let token = a.queue.board.drag.unwrap().token;
        // Let go outside: the page saw nothing, the next press ends it
        // without a drop.
        let _ = a.update(PageMsg::DragPointer(token, DragPointer::Down).into());
        assert_eq!(a.queue.board.drag, None);
        let _ = a.update(PageMsg::Release.into());
        assert_eq!(a.queue.board.order(), ids, "nothing moved");
        // A window-level release drops where the pointer was.
        let _ = a.update(PageMsg::DragStart(ids[0]).into());
        let _ = a.update(PageMsg::DragOver(PAGE_ROW_HEIGHT * 2.2).into());
        let token = a.queue.board.drag.unwrap().token;
        let _ = a.update(PageMsg::DragPointer(token, DragPointer::Up).into());
        assert_eq!(a.queue.board.drag, None);
        assert_eq!(a.queue.board.order(), [ids[1], ids[0], ids[2]]);
        // An older drag's button never ends a newer one.
        let _ = a.update(PageMsg::DragStart(ids[2]).into());
        let _ = a.update(PageMsg::DragPointer(token, DragPointer::Down).into());
        assert!(a.queue.board.drag.is_some());
        // While dragging, the window listens for the button.
        let window = iced::window::Id::unique();
        let status = iced::event::Status::Ignored;
        let up = iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        ));
        assert_eq!(drag_event(up, status, window), Some(DragPointer::Up));
        let down = iced::Event::Mouse(iced::mouse::Event::ButtonPressed(
            iced::mouse::Button::Right,
        ));
        assert_eq!(drag_event(down, status, window), Some(DragPointer::Down));
    }

    #[test]
    fn page_skip_moves_up_next_to_second() {
        let mut a = app();
        let items = vec![
            page_item("a", 1, 1, None),
            page_item("b", 2, 1, None),
            page_item("c", 3, 1, None),
        ];
        let ids: Vec<ModelId> = items.iter().map(|i| i.entry.model).collect();
        open_page(&mut a, items);
        let seq = a.queue.board.seq;
        let _ = a.update(PageMsg::Skip(ids[0]).into());
        assert_eq!(a.queue.board.order(), [ids[1], ids[0], ids[2]]);
        assert_eq!(a.queue.board.items[1].place, 2);
        assert!(a.queue.board.seq > seq, "a read already running is older");
        // Only Up next skips.
        let _ = a.update(PageMsg::Skip(ids[2]).into());
        assert_eq!(a.queue.board.order(), [ids[1], ids[0], ids[2]]);
    }

    #[test]
    fn page_requeue_undo_returns_to_done() {
        let mut a = app();
        let mut d = page_item("d", 0, 0, None);
        d.entry.done_at = Some(1_000);
        d.counted = 1;
        let id = d.entry.model;
        let _ = a.update(Message::OpenQueue);
        let seq = a.queue.board.seq;
        let data = PageData {
            items: vec![],
            stock: vec![],
            done: vec![d.clone()],
            printed_week: 0,
        };
        let _ = a.update(Qu::Page(PageMsg::Loaded(seq, Ok(data))).into());
        let _ = a.update(PageMsg::Requeue(id).into());
        // The engine reopened it and said how it was.
        let s = snapshot(&d, 1, Some(1_000));
        let done = After::Queued(id).done(StepOut::Queued(Queued::Reopened(s.clone()), None));
        let _ = a.update(Qu::Done(Ok(done)).into());
        deliver(&mut a, vec![]);
        let toast = a.visible_queue_toast().expect("toast").clone();
        assert_eq!(toast.undo, Some(QueueUndo::Restore(s, None)));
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
    fn bulk_add_can_be_undone() {
        let mut a = app();
        let id = ModelId::new();
        let batch = QueueBatch {
            added: vec![id],
            reopened: vec![],
        };
        let _ = a.update(
            Qu::Done(Ok(Done::Many {
                batch: batch.clone(),
                asked: 2,
            }))
            .into(),
        );
        let toast = a.visible_queue_toast().expect("toast shows");
        assert_eq!(toast.undo, Some(QueueUndo::Batch(batch.clone())));
        assert_eq!(
            QueueUndo::Batch(batch).step(),
            Step::TakeBack(QueueBatch {
                added: vec![id],
                reopened: vec![],
            })
        );
        // All already queued: nothing to undo.
        let _ = a.update(
            Qu::Done(Ok(Done::Many {
                batch: QueueBatch::default(),
                asked: 2,
            }))
            .into(),
        );
        assert_eq!(a.visible_queue_toast().unwrap().undo, None);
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
    fn popover_says_how_many_are_printed() {
        let me = queued("me", 1);
        let mut p = QueuePopover::new(me.id, true, Anchor::Header);
        let mut it = item(&me, 4, 1);
        it.left = 3;
        p.loaded(&[it]);
        assert_eq!(p.progress(), Some((1, 3)));
        p.pick(PopMsg::Amount(1));
        assert_eq!(p.progress(), Some((1, 0)), "saving finishes it");
        let mut fresh = QueuePopover::new(me.id, true, Anchor::Header);
        fresh.loaded(&[item(&me, 4, 1)]);
        assert_eq!(fresh.progress(), None, "nothing printed yet");
    }

    #[test]
    fn popover_on_the_last_entry_reads_at_the_end() {
        let first = queued("first", 1);
        let me = queued("me", 2);
        let mut p = QueuePopover::new(me.id, true, Anchor::Header);
        p.loaded(&[item(&first, 1, 1), item(&me, 1, 2)]);
        assert_eq!(p.opts.place, Place::End);
        let (step, _) = p.save_plan();
        assert!(matches!(step, Step::Update(_, ref o) if o.place == Place::End));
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
        assert!(a.search.cards()[0].favourite);
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Qu::FavouriteFailed(vec![id], Some(false), e).into());
        assert!(!a.search.cards()[0].favourite, "the star goes back");
    }

    #[test]
    fn failed_bulk_favourite_reads_the_stars_again() {
        let mut a = app();
        let starred = printdex_core::ModelHit {
            favourite: true,
            ..hit("a")
        };
        let plain = hit("b");
        let ids = vec![starred.id, plain.id];
        deliver(&mut a, vec![starred.clone(), plain.clone()]);
        let _ = a.update(Message::Select(ids[0]));
        let _ = a.update(Message::Files(crate::files::Fx::SelectAll));
        let _ = a.update(Qu::FavouritePicked.into());
        assert!(
            a.search.cards().iter().all(|h| h.favourite),
            "shown at once"
        );
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Qu::FavouriteFailed(ids, None, e).into());
        // Not forced off: the results are read again and say what's true.
        assert!(a.search.cards()[0].favourite, "not guessed");
        deliver(&mut a, vec![starred, plain]);
        let stars: Vec<bool> = a.search.cards().iter().map(|h| h.favourite).collect();
        assert_eq!(stars, [true, false]);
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
    fn failed_search_still_offers_undo() {
        let mut a = app();
        let h = hit("a");
        let id = h.id;
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Qu::Done(Ok(Done::Quick(id, QueueUndo::Added(id)))).into());
        let ticket = a.search.refresh();
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Message::Results(ticket, Err(e)));
        // The add happened: its toast shows, without the place.
        let toast = a.visible_queue_toast().expect("toast shows").clone();
        assert_eq!(toast.text, "Added to queue");
        assert_eq!(toast.undo, Some(QueueUndo::Added(id)));
        // Later results don't show it twice.
        let seq = toast.seq;
        deliver(&mut a, vec![h]);
        assert_eq!(a.visible_queue_toast().map(|t| t.seq), Some(seq));
    }

    #[test]
    fn failed_library_list_keeps_the_waiting_toast() {
        let mut a = app();
        let h = queued("a", 3);
        let id = h.id;
        let _ = a.update(Qu::Done(Ok(Done::Quick(id, QueueUndo::Added(id)))).into());
        let e = Arc::new(CoreError::TextTooLong);
        let _ = a.update(Message::Libraries(Err(e)));
        assert!(a.queue.toast.is_none(), "still waiting for the place");
        deliver(&mut a, vec![h]);
        let toast = a.visible_queue_toast().expect("toast shows");
        assert_eq!(toast.text, "Added to queue · #3");
    }

    #[test]
    fn save_label_counts_prints() {
        assert_eq!(add_label(1), "Add to queue");
        assert_eq!(add_label(3), "Add 3 prints to queue");
    }

    // ---- The queue page (§7.4) ----

    fn page_item(name: &str, place: u32, left: u32, minutes: Option<u32>) -> QueueItem {
        let h = hit(name);
        QueueItem {
            left,
            minutes_per_print: minutes,
            ..item(&h, left, place)
        }
    }

    fn with_material(mut i: QueueItem, m: Option<Material>) -> QueueItem {
        i.hit.material = m;
        i
    }

    #[test]
    fn summary_counts_prints_and_time() {
        let items = vec![
            page_item("a", 1, 2, Some(15)),
            page_item("b", 2, 3, None),
            page_item("c", 3, 4, Some(150)),
        ];
        let s = summary(&items);
        assert_eq!(s.models, 3);
        assert_eq!(s.prints, 9);
        // Unknown times are left out: 2 × 15 + 4 × 150.
        assert_eq!(s.minutes, Some(630));
        assert_eq!(summary_text(&s), "3 models · 9 prints · about 11 h");
        let short = summary(&[page_item("a", 1, 2, Some(20))]);
        assert_eq!(summary_text(&short), "1 model · 2 prints · about 40 m");
        // No time known: no time said.
        let none = summary(&[page_item("a", 1, 1, None)]);
        assert_eq!(none.minutes, None);
        assert_eq!(summary_text(&none), "1 model · 1 print");
    }

    #[test]
    fn group_by_material_keeps_place_order() {
        let mut tpu = page_item("e", 5, 1, None);
        tpu.hit.preview_material = printdex_render::Material::Tpu;
        let items = vec![
            with_material(page_item("a", 1, 1, Some(10)), Some(Material::Petg)),
            with_material(page_item("b", 2, 2, None), Some(Material::Pla)),
            with_material(page_item("c", 3, 3, Some(20)), Some(Material::Petg)),
            page_item("d", 4, 1, None),
            tpu,
        ];
        let groups = material_groups(&items);
        let shape: Vec<(Option<Material>, Vec<usize>)> = groups
            .iter()
            .map(|g| (g.material.clone(), g.items.clone()))
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some(Material::Petg), vec![0, 2]),
                (Some(Material::Pla), vec![1]),
                // Inferred from what the preview is drawn in.
                (Some(Material::Tpu), vec![4]),
                // "No material set" comes last.
                (None, vec![3]),
            ]
        );
        assert_eq!(groups[0].prints, 4);
        assert_eq!(groups[0].minutes, Some(10 + 3 * 20));
        assert_eq!(groups[1].minutes, None);
    }

    #[test]
    fn low_stock_only_when_grams_known() {
        let stock = printdex_core::MaterialStock {
            material: Material::Petg,
            total_g: 180,
            spools: 2,
        };
        // Grams for a group: known grams × prints left; unknown left out.
        let mut known = with_material(page_item("a", 1, 2, None), Some(Material::Petg));
        known.grams_per_print = Some(210);
        let unknown = with_material(page_item("b", 2, 5, None), Some(Material::Petg));
        let groups = material_groups(&[known, unknown.clone()]);
        assert_eq!(groups[0].grams, Some(420));
        assert_eq!(
            stock_line(groups[0].grams, Some(&stock)),
            StockLine::Low {
                have: 180,
                need: 420
            }
        );
        // Nothing known about the grams: never low.
        let groups = material_groups(&[unknown]);
        assert_eq!(groups[0].grams, None);
        assert_eq!(
            stock_line(groups[0].grams, Some(&stock)),
            StockLine::Have {
                spools: 2,
                grams: 180
            }
        );
        assert_eq!(
            stock_line(Some(100), Some(&stock)),
            StockLine::Have {
                spools: 2,
                grams: 180
            }
        );
        assert_eq!(stock_line(None, None), StockLine::Empty);
        assert_eq!(
            stock_line(Some(50), None),
            StockLine::Low { have: 0, need: 50 }
        );
        assert_eq!(
            stock_text(&StockLine::Have {
                spools: 2,
                grams: 1400
            }),
            "2 spools in the drawer · 1.4 kg"
        );
        assert_eq!(
            stock_text(&StockLine::Low {
                have: 180,
                need: 420
            }),
            "Low: 180 g in the drawer, about 420 g needed"
        );
    }

    #[test]
    fn time_filter_dims_known_longer_only() {
        let long = page_item("a", 1, 1, Some(90));
        let short = page_item("b", 2, 1, Some(45));
        let unknown = page_item("c", 3, 1, None);
        assert!(!dimmed(&long, None), "Any dims nothing");
        assert!(dimmed(&long, Some(60)));
        assert!(!dimmed(&short, Some(60)));
        assert!(!dimmed(&unknown, Some(60)), "unknown time is never dimmed");
        assert!(!dimmed(&page_item("d", 4, 1, Some(60)), Some(60)));
    }

    #[test]
    fn drop_index_to_place() {
        let ids: Vec<ModelId> = (0..4).map(|_| ModelId::new()).collect();
        // Dropped above the first row: next up.
        assert_eq!(super::drop_index_to_place(&ids, 2, 0), Some(Place::Next));
        // Between rows: after the row above the gap.
        assert_eq!(
            super::drop_index_to_place(&ids, 0, 3),
            Some(Place::After(ids[2]))
        );
        assert_eq!(
            super::drop_index_to_place(&ids, 3, 1),
            Some(Place::After(ids[0]))
        );
        assert_eq!(
            super::drop_index_to_place(&ids, 1, 4),
            Some(Place::After(ids[3]))
        );
        // Dropped where it already is: nothing to do.
        assert_eq!(super::drop_index_to_place(&ids, 2, 2), None);
        assert_eq!(super::drop_index_to_place(&ids, 2, 3), None);
        assert_eq!(super::drop_index_to_place(&ids, 0, 0), None);
        // Out of range: nothing.
        assert_eq!(super::drop_index_to_place(&ids, 9, 1), None);
        assert_eq!(super::drop_index_to_place(&ids, 1, 9), None);
        // The slot under the pointer, by half rows.
        assert_eq!(drop_slot(0.0, 4), 0);
        assert_eq!(drop_slot(PAGE_ROW_HEIGHT * 0.6, 4), 1);
        assert_eq!(drop_slot(PAGE_ROW_HEIGHT * 99.0, 4), 4);
    }

    #[test]
    fn alt_move_bounds_noop() {
        let ids: Vec<ModelId> = (0..3).map(|_| ModelId::new()).collect();
        assert_eq!(alt_move(&ids, 0, true), None, "first up");
        assert_eq!(alt_move(&ids, 2, false), None, "last down");
        assert_eq!(alt_move(&ids[..1], 0, true), None, "only one");
        assert_eq!(alt_move(&ids[..1], 0, false), None, "only one");
        assert_eq!(alt_move(&ids, 1, true), Some(Place::Next));
        assert_eq!(alt_move(&ids, 2, true), Some(Place::After(ids[0])));
        assert_eq!(alt_move(&ids, 0, false), Some(Place::After(ids[1])));
        assert_eq!(alt_move(&ids, 9, false), None);
        // Through the app: Alt+↑ on the first entry writes nothing.
        let mut a = app();
        let items = vec![page_item("a", 1, 1, None), page_item("b", 2, 1, None)];
        let first = items[0].entry.model;
        open_page(&mut a, items);
        a.queue.board.cursor = Some(first);
        let _ = a.update(Qu::Key(QKey::MoveUp).into());
        assert_eq!(a.queue.board.items[0].entry.model, first, "still first");
        let _ = a.update(Qu::Key(QKey::MoveDown).into());
        assert_eq!(a.queue.board.items[1].entry.model, first, "moved down");
        assert_eq!(a.queue.board.items[1].place, 2);
    }

    fn open_page(a: &mut App, items: Vec<QueueItem>) {
        let _ = a.update(Message::OpenQueue);
        assert_eq!(a.screen, Screen::Queue);
        let seq = a.queue.board.seq;
        let data = PageData {
            items,
            stock: vec![],
            done: vec![],
            printed_week: 0,
        };
        let _ = a.update(Qu::Page(PageMsg::Loaded(seq, Ok(data))).into());
    }

    #[test]
    fn offline_item_disables_log_and_open() {
        let mut offline = page_item("a", 1, 1, None);
        offline.offline = true;
        let mut missing = page_item("b", 2, 1, None);
        missing.hit.missing = true;
        let fine = page_item("c", 3, 1, None);
        assert!(!files_ok(&offline));
        assert!(!files_ok(&missing));
        assert!(files_ok(&fine));
        // L on an offline entry does nothing: no model opens.
        let mut a = app();
        let id = offline.entry.model;
        open_page(&mut a, vec![offline, missing, fine]);
        a.queue.board.cursor = Some(id);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        assert_eq!(a.screen, Screen::Queue, "stays on the queue");
        // It still renders without its files.
        let _ = crate::view::view(&a);
    }

    #[test]
    fn first_down_after_open_does_not_scroll() {
        let mut a = app();
        let items: Vec<QueueItem> = (0..30)
            .map(|i| page_item(&format!("m{i}"), i + 1, 1, None))
            .collect();
        let first = items[0].entry.model;
        open_page(&mut a, items);
        // Not laid out yet: ↓ picks the first row and scrolls nowhere.
        let task = a.update(Message::Nav(Move::Down));
        assert_eq!(a.queue.board.cursor, Some(first));
        assert_eq!(task.units(), 0, "no scroll before the size is known");
        let task = a.update(Qu::Key(QKey::MoveDown).into());
        assert_eq!(a.queue.board.items[1].entry.model, first);
        // Only the write runs (no engine here: nothing), no scroll.
        assert_eq!(task.units(), 0);
        // Laid out: a row below the view scrolls into it.
        let _ = a.update(PageMsg::Scrolled(0.0, 3.0 * PAGE_ROW_HEIGHT).into());
        let _ = a.update(Message::Nav(Move::End));
        assert!(a.update(Message::Nav(Move::End)).units() > 0);
    }

    #[test]
    fn scroll_resets_on_open_return_and_sort() {
        let mut a = app();
        let items = vec![page_item("a", 1, 1, None), page_item("b", 2, 1, None)];
        let id = items[0].entry.model;
        open_page(&mut a, items.clone());
        let deep = (40.0 * PAGE_ROW_HEIGHT, 400.0);
        a.queue.board.scroll = deep;
        let _ = a.update(Message::OpenQueue);
        assert_eq!(a.queue.board.scroll, (0.0, 0.0), "opened again");
        a.queue.board.scroll = deep;
        let _ = a.update(PageMsg::Open(id).into());
        let _ = a.update(Message::Back);
        assert_eq!(a.screen, Screen::Queue, "Back returns to the queue");
        assert_eq!(a.queue.board.scroll, (0.0, 0.0), "came back");
        a.queue.board.scroll = deep;
        let _ = a.update(PageMsg::Sort(QueueSort::ByMaterial).into());
        assert_eq!(a.queue.board.scroll, (0.0, 0.0), "sort switched");
    }

    #[test]
    fn entry_files_subset_or_whole() {
        let id = ModelId::new();
        let mut d = crate::app::tests::detail(id, &["a.stl", "b.stl", "c.stl"]);
        // A part saved twice: the 3MF leads its group.
        d.parts.push(printdex_core::PartInfo {
            id: printdex_core::PartId::new(),
            rel_path: "bins/bin/a.3mf".into(),
            format: PrintableFormat::ThreeMf,
            size: 10,
            dims: None,
            triangles: None,
            material: None,
            fit: None,
            too_big_for: vec![],
        });
        let root = std::path::Path::new("/srv/lib");
        let whole = entry_files(&d, root, &[]).expect("files");
        assert_eq!(whole.paths.len(), 3, "one file per part");
        assert_eq!(whole.format, PrintableFormat::ThreeMf);
        assert_eq!(
            whole.paths[0],
            std::path::PathBuf::from("/srv/lib/bins/bin/a.3mf")
        );
        let some = entry_files(&d, root, &["c.stl".to_owned()]).expect("files");
        assert_eq!(
            some.paths,
            vec![std::path::PathBuf::from("/srv/lib/bins/bin/c.stl")]
        );
        assert_eq!(some.format, PrintableFormat::Stl);
        assert_eq!(entry_files(&d, root, &["gone.stl".to_owned()]), None);
    }

    #[test]
    fn open_in_slicer_needs_up_next_files_in_reach() {
        let mut a = app();
        let first = page_item("a", 1, 1, None);
        let id = first.entry.model;
        let second = page_item("b", 2, 1, None).entry.model;
        open_page(&mut a, vec![first, page_item("b", 2, 1, None)]);
        assert!(a.up_next_files(id).is_none(), "not read yet");
        let files = EntryFiles {
            paths: vec!["/srv/a.stl".into()],
            format: PrintableFormat::Stl,
        };
        let _ = a.update(PageMsg::Files(id, Some(files.clone())).into());
        assert_eq!(a.up_next_files(id), Some(&files));
        assert!(a.up_next_files(second).is_none(), "only Up next's");
        a.queue.board.items[0].offline = true;
        assert!(a.up_next_files(id).is_none(), "offline: Open is off");
    }

    // ---- Polish follow-ups (#234) ----

    #[test]
    fn shift_f_stars_every_picked_model() {
        // Shift is still held from picking: Shift+F is F.
        assert!(matches!(
            key("f", Modifiers::SHIFT),
            Some(Message::Queue(Qu::Key(QKey::Favourite)))
        ));
        let mut a = app();
        let hits: Vec<_> = ["a", "b", "c"].into_iter().map(hit).collect();
        let ids: Vec<ModelId> = hits.iter().map(|h| h.id).collect();
        deliver(&mut a, hits);
        a.files.picked.extend(ids[..2].iter().copied());
        assert!(matches!(
            a.route_key(QKey::Favourite),
            Some(Message::Queue(Qu::FavouritePicked))
        ));
        let _ = a.update(Qu::Key(QKey::Favourite).into());
        let starred: Vec<bool> = a.search.cards().iter().map(|h| h.favourite).collect();
        assert_eq!(starred, [true, true, false]);
    }

    #[test]
    fn page_toast_waits_for_the_model_pages_read() {
        let mut a = app();
        let id = model_open(&mut a);
        let _ = a.update(Qu::Done(Ok(Done::Quick(id, QueueUndo::Added(id)))).into());
        // Results arriving first don't say it: the page's read does.
        deliver(&mut a, vec![]);
        assert!(a.queue.toast.is_none());
        let h = printdex_core::ModelHit {
            id,
            ..queued("open", 4)
        };
        let _ = a.update(Qu::PageLoaded(id, Ok(vec![item(&h, 1, 4)])).into());
        let toast = a.visible_queue_toast().expect("toast").clone();
        assert_eq!(toast.text, "Added to queue · #4");
        assert_eq!(toast.undo, Some(QueueUndo::Added(id)));
    }

    #[test]
    fn esc_closes_after_list_then_popover_then_form() {
        let mut a = app();
        let id = model_open(&mut a);
        let _ = a.update(Message::Prints(Pr::OpenLog));
        assert!(a.prints.form.is_some());
        let _ = a.update(Qu::Options(id).into());
        let other = queued("other", 1);
        let _ = a.update(Qu::Loaded(id, Ok(vec![item(&other, 1, 1)])).into());
        let _ = a.update(Qu::Pop(PopMsg::AfterList(true)).into());
        assert!(a.queue.popover.as_ref().unwrap().after_open);
        let _ = a.update(Message::Escape);
        let p = a.queue.popover.as_ref().expect("popover stays");
        assert!(!p.after_open, "the list closes first");
        let _ = a.update(Message::Escape);
        assert!(a.queue.popover.is_none(), "then the popover");
        assert!(a.prints.form.is_some(), "the form stays");
        let _ = a.update(Message::Escape);
        assert!(a.prints.form.is_none(), "then the form");
        assert_eq!(a.screen, Screen::Model(id));
    }

    #[test]
    fn click_outside_keeps_edits_for_next_open() {
        let mut a = app();
        let h = hit("a");
        let other = queued("other", 1);
        let id = h.id;
        deliver(&mut a, vec![h, other.clone()]);
        let _ = a.update(Qu::Options(id).into());
        let _ = a.update(Qu::Loaded(id, Ok(vec![item(&other, 1, 1)])).into());
        let _ = a.update(Qu::Pop(PopMsg::Amount(3)).into());
        let _ = a.update(Qu::Pop(PopMsg::Note("brim".into())).into());
        let _ = a.update(Qu::Pop(PopMsg::Place(Place::After(other.id))).into());
        // A click outside closes it; the edits wait.
        let _ = a.update(Qu::Pop(PopMsg::Dismiss).into());
        assert!(a.queue.popover.is_none());
        let _ = a.update(Qu::Options(id).into());
        let _ = a.update(Qu::Loaded(id, Ok(vec![item(&other, 1, 1)])).into());
        let p = a.queue.popover.as_ref().unwrap();
        assert_eq!(p.opts.wanted, 3);
        assert_eq!(p.opts.note, "brim");
        assert_eq!(p.opts.place, Place::After(other.id));
        // Cancel drops them.
        let _ = a.update(Qu::Pop(PopMsg::Close).into());
        let _ = a.update(Qu::Options(id).into());
        let _ = a.update(Qu::Loaded(id, Ok(vec![])).into());
        assert_eq!(
            a.queue.popover.as_ref().unwrap().opts,
            QueueOptions::default()
        );
        // Unchanged, nothing is kept; a place after a model no longer
        // queued falls back to the end.
        let mut p = QueuePopover::new(id, false, Anchor::Card);
        p.loaded(&[]);
        p.resume(QueueOptions {
            place: Place::After(other.id),
            ..QueueOptions::default()
        });
        assert_eq!(p.opts.place, Place::End);
        assert!(!p.changed());
    }

    #[test]
    fn after_with_nothing_else_queued_says_so() {
        let h = hit("a");
        let mut p = QueuePopover::new(h.id, false, Anchor::Card);
        p.loaded(&[]);
        p.pick(PopMsg::AfterList(true));
        assert!(!p.after_open);
        assert!(p.after_none);
        assert_eq!(p.opts.place, Place::End, "the place doesn't change");
        p.pick(PopMsg::Place(Place::Next));
        assert!(!p.after_none);
    }

    #[test]
    fn done_reads_today_and_yesterday() {
        let day = 86_400_000;
        let now = 20_000 * day + 15 * 3_600_000;
        assert_eq!(done_text(now - 3_600_000, now), "Done today");
        assert_eq!(done_text(now - day, now), "Done yesterday");
        assert!(done_text(now - 5 * day, now).starts_with("Done "));
        assert_ne!(done_text(now - 5 * day, now), "Done today");
    }

    #[test]
    fn keyboard_scrolls_once_the_table_is_laid_out() {
        let mut a = app();
        let items: Vec<QueueItem> = (0..30)
            .map(|i| page_item(&format!("m{i}"), i + 1, 1, None))
            .collect();
        open_page(&mut a, items);
        // The table reports its height when it shows, before any scroll.
        let _ = a.update(PageMsg::Viewport(3.0 * PAGE_ROW_HEIGHT).into());
        let _ = a.update(Message::Nav(Move::End));
        assert!(a.update(Message::Nav(Move::End)).units() > 0);
    }

    #[test]
    fn model_opened_from_the_queue_goes_back_to_it() {
        let mut a = app();
        let items = vec![page_item("a", 1, 1, None)];
        let id = items[0].entry.model;
        open_page(&mut a, items);
        let _ = a.update(PageMsg::Open(id).into());
        assert_eq!(a.back_screen(), Screen::Queue);
        let _ = a.update(Message::Escape);
        assert_eq!(a.screen, Screen::Queue);
        // From the library it is the library.
        let h = hit("b");
        deliver(&mut a, vec![h.clone()]);
        let _ = a.update(Message::OpenModel(h.id));
        assert_eq!(a.back_screen(), Screen::Library);
    }

    #[test]
    fn by_material_groups_show_a_page_until_show_all() {
        let mut a = app();
        let items: Vec<QueueItem> = (0..3000)
            .map(|i| page_item(&format!("m{i}"), i + 1, 1, None))
            .collect();
        open_page(&mut a, items);
        let _ = a.update(PageMsg::Sort(QueueSort::ByMaterial).into());
        // One group, "No material set": only its first page is drawn.
        assert_eq!(a.queue_thumbnails().len(), GROUP_SHOWN);
        let started = std::time::Instant::now();
        let _ = crate::view::view(&a);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        let _ = a.update(PageMsg::ShowGroup(None).into());
        assert_eq!(a.queue_thumbnails().len(), 3000);
    }

    #[test]
    fn not_undone_says_so_without_undo() {
        let mut a = app();
        assert!(matches!(
            After::Undo.done(StepOut::Undone(false)),
            Done::NotUndone
        ));
        assert!(matches!(
            After::Undo.done(StepOut::Undone(true)),
            Done::Quiet
        ));
        let _ = a.update(Qu::Done(Ok(Done::NotUndone)).into());
        let toast = a.visible_queue_toast().expect("toast");
        assert_eq!(toast.text, "Not undone: the entry changed since");
        assert_eq!(toast.undo, None);
    }
}
