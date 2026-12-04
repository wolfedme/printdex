//! Queueing and starring from the library (print queue design §7.1): the
//! card buttons, Q / Shift+Q / F, the selection bar's bulk actions, the
//! toast with Undo, and the entry popover's state (its view is in
//! `view/queue_popover.rs`).

use std::sync::Arc;

use iced::Task;
use printdex_core::{AttemptResult, CoreError, ModelId, Place, QueueItem, QueueOptions};

use crate::app::{App, Message, Screen};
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
        }
    }

    /// Fills in the entry's current options and the queue order from the
    /// active queue (read once, when the popover opens).
    pub fn loaded(&mut self, items: &[QueueItem]) {
        let mut previous = None;
        let mut others = Vec::new();
        for item in items {
            let id = item.entry.model;
            if id == self.model {
                if self.existing {
                    let opts = QueueOptions {
                        wanted: item.entry.wanted.clamp(1, MAX_AMOUNT),
                        // Its current place, so saving doesn't move it.
                        place: previous.map_or(Place::Next, Place::After),
                        parts: item.entry.parts.clone(),
                        note: item.entry.note.clone(),
                    };
                    self.before = Some(opts.clone());
                    self.opts = opts;
                }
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
    Done(Result<Done, Arc<CoreError>>),
    HideToast(u64),
}

impl From<Qu> for Message {
    fn from(q: Qu) -> Message {
        Message::Queue(q)
    }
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

    /// `id`'s place in the queue, from the results.
    fn queue_place(&self, id: ModelId) -> Option<u32> {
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
            // Cards only: the model page has its own queue button.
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
    /// toast. Only results asked for after the add finished get here.
    pub(crate) fn queue_results(&mut self) -> Task<Message> {
        let Some(id) = self.queue.pending.take() else {
            return Task::none();
        };
        let text = match self.queue_place(id) {
            Some(place) => t_args("queue-added", &[("place", Arg::str(place.to_string()))]),
            None => t("queue-added-plain"),
        };
        self.queue_toast(text, Some(QueueUndo::Added(id)))
    }

    fn open_popover(&mut self, id: ModelId) -> Task<Message> {
        let existing = self.queue_place(id).is_some();
        self.queue.popover = Some(QueuePopover::new(id, existing, Anchor::Card));
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        // Read once, when it opens: the queue reads files for its grams.
        Task::perform(
            async move { engine.queue().await.map_err(Arc::new) },
            move |r| Message::Queue(Qu::Loaded(id, r)),
        )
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
                match ids.as_slice() {
                    [one] => engine.set_favourite(*one, on).await,
                    _ => engine.set_favourites(&ids, on).await.map(|_| ()),
                }
                .map(|()| Done::Quiet)
                .map_err(Arc::new)
            },
            |r| Message::Queue(Qu::Done(r)),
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
            Qu::Loaded(_, Err(e)) => {
                self.queue.popover = None;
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
            PopMsg::Amount(n) => p.opts.wanted = n.clamp(1, MAX_AMOUNT),
            PopMsg::Place(place) => p.opts.place = place,
            PopMsg::Part(name, on) => {
                p.opts.parts.retain(|n| *n != name);
                if on {
                    p.opts.parts.push(name);
                }
            }
            PopMsg::Note(note) => p.opts.note = note,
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
}
