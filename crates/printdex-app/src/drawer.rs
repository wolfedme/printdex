//! The print queue drawer (issue #224, mockup board 3C): the queue as a
//! side drawer beside the library's grid or list, and dragging a card
//! from the library into it. Its view is in `view/drawer.rs`.
//!
//! The drawer shows the queue page's [`Board`](crate::queue_ui::Board):
//! the same entries, In order / By material switch and row drags. Only
//! its scroll and the card drag are its own.

use iced::{Point, Task};
use printdex_core::{ModelId, Place, QueueOptions};

use crate::app::{App, Message, Screen};
use crate::i18n::{Arg, t_args};
use crate::log_form::format_duration;
use crate::prints::Pr;
use crate::queue_ui::{
    After, PAGE_ROW_HEIGHT, PageMsg, Qu, Step, drop_index_to_place, drop_slot, files_ok, left_text,
    material_groups,
};
use crate::settings::{QueueSort, Settings};

/// The drawer's width (board 3C).
pub const DRAWER_WIDTH: f32 = 340.0;
/// An entry's row; the same as the page's, so drops share `drop_slot`.
pub const ROW_HEIGHT: f32 = PAGE_ROW_HEIGHT;
/// A material's heading By material.
pub const HEADING_HEIGHT: f32 = 32.0;
/// How far the pointer moves with the button held before a press on a
/// card becomes a drag (a plain click must stay a click).
pub const DRAG_THRESHOLD: f32 = 6.0;
/// Lines built above and below the visible ones.
const OVERSCAN: usize = 4;

/// The drawer's own state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drawer {
    /// The list's scroll offset and height; height 0 until laid out.
    pub scroll: (f32, f32),
    /// A card pressed in the library (it may become a drag).
    pub card: Option<CardDrag>,
    /// Counts card presses, for [`CardDrag::token`].
    pub tokens: u64,
}

/// A card pressed in the grid or list while the drawer shows.
#[derive(Clone, Debug, PartialEq)]
pub struct CardDrag {
    pub model: ModelId,
    /// Which press this is: the window's pointer events name it.
    pub token: u64,
    /// The pointer when it first moved after the press.
    pub origin: Option<Point>,
    /// The pointer now, in window coordinates (the ghost follows it).
    pub at: Point,
    /// Moved past [`DRAG_THRESHOLD`]: a drag, not a click.
    pub active: bool,
    /// The pointer is over the drawer.
    pub over: bool,
    /// The gap between rows under the pointer, In order.
    pub slot: Option<usize>,
    /// Picked models it carries (it was one of several picked): they
    /// all go to the end of the queue.
    pub picked: usize,
}

/// What the window's pointer did while a card was pressed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CardPointer {
    Moved(Point),
    /// The left button went up, anywhere in the window.
    Up,
    /// Another button went down: the release happened outside.
    Down,
}

/// The window's pointer while a card is pressed (see
/// [`App::subscription`]).
pub fn card_event(
    event: iced::Event,
    _status: iced::event::Status,
    _window: iced::window::Id,
) -> Option<CardPointer> {
    use iced::mouse::{Button, Event as M};
    match event {
        iced::Event::Mouse(M::CursorMoved { position }) => Some(CardPointer::Moved(position)),
        iced::Event::Mouse(M::ButtonReleased(Button::Left)) => Some(CardPointer::Up),
        iced::Event::Mouse(M::ButtonPressed(_)) => Some(CardPointer::Down),
        _ => None,
    }
}

/// One line of the drawer's list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// A material's heading By material: the group's index.
    Heading(usize),
    /// An entry: its index in the board's items.
    Item(usize),
}

impl Line {
    pub fn height(&self) -> f32 {
        match self {
            Line::Heading(_) => HEADING_HEIGHT,
            Line::Item(_) => ROW_HEIGHT,
        }
    }
}

/// The drawer's lines: every entry In order; By material, each group's
/// heading and then its entries.
pub fn lines(items: &[printdex_core::QueueItem], sort: QueueSort) -> Vec<Line> {
    match sort {
        QueueSort::InOrder => (0..items.len()).map(Line::Item).collect(),
        QueueSort::ByMaterial => material_groups(items)
            .iter()
            .enumerate()
            .flat_map(|(g, group)| {
                std::iter::once(Line::Heading(g)).chain(group.items.iter().copied().map(Line::Item))
            })
            .collect(),
    }
}

/// The lines to build for a scroll at `offset` showing `height`, and the
/// space above the first of them.
pub fn visible_lines(lines: &[Line], offset: f32, height: f32) -> (std::ops::Range<usize>, f32) {
    // Until the list reports its size, build a tall window's worth.
    let height = if height > 0.0 { height } else { 1600.0 };
    let mut top = 0.0;
    let mut first = None;
    let mut last = lines.len();
    for (i, line) in lines.iter().enumerate() {
        let bottom = top + line.height();
        if first.is_none() && bottom > offset {
            first = Some(i);
        }
        if top >= offset + height {
            last = i;
            break;
        }
        top = bottom;
    }
    let first = first.unwrap_or(lines.len());
    let start = first.saturating_sub(OVERSCAN);
    let end = (last + OVERSCAN).min(lines.len()).max(start);
    let above = lines
        .get(..start)
        .unwrap_or_default()
        .iter()
        .map(Line::height)
        .sum();
    (start..end, above)
}

/// The total height of `lines`.
pub fn lines_height(lines: &[Line]) -> f32 {
    lines.iter().map(Line::height).sum()
}

/// "2 of 4 left · 30 m each · 3 parts".
pub fn sub_line(item: &printdex_core::QueueItem) -> String {
    let mut bits = vec![left_text(item)];
    if let Some(m) = item.minutes_per_print {
        bits.push(t_args(
            "queue-each",
            &[("time", Arg::str(format_duration(m)))],
        ));
    }
    if !item.entry.parts.is_empty() {
        let n = item.entry.parts.len() as u64;
        bits.push(t_args(
            "queue-parts",
            &[
                ("count", Arg::count(n)),
                ("n", Arg::str(crate::format::group(n))),
            ],
        ));
    }
    bits.join(" · ")
}

/// What dropping a card on the drawer does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DropAction {
    /// It carries several picked models: they all go to the end.
    Picked,
    /// Not over a gap: the end, or "Already in the queue".
    Quick(ModelId),
    /// Queued already: dropped in another gap, it moves there.
    Move(ModelId, Place),
    /// Not queued: one print, in the gap it was dropped in.
    Add(ModelId, Place),
    /// Dropped where it already is.
    Nothing,
}

/// What dropping `c` on the drawer showing `b` does.
pub fn drop_action(b: &crate::queue_ui::Board, c: &CardDrag) -> DropAction {
    if c.picked > 0 {
        return DropAction::Picked;
    }
    let id = c.model;
    let Some(slot) = c.slot else {
        return DropAction::Quick(id);
    };
    let order = b.order();
    match b.index(id) {
        Some(from) => match drop_index_to_place(&order, from, slot) {
            Some(place) => DropAction::Move(id, place),
            None => DropAction::Nothing,
        },
        None => DropAction::Add(
            id,
            match slot.checked_sub(1) {
                None => Place::Next,
                Some(above) => order.get(above).map_or(Place::End, |m| Place::After(*m)),
            },
        ),
    }
}

#[derive(Clone, Debug)]
pub enum DrawerMsg {
    /// Show (true) or hide the drawer.
    Show(bool),
    Scrolled(f32, f32),
    /// The pointer moved over the rows, `y` from their top.
    Over(f32),
    /// The pointer left the rows.
    LeaveRows,
    /// The pointer came over (true) or left the drawer.
    Hover(bool),
    /// The window's pointer during card press `token`.
    Card(u64, CardPointer),
    /// Log a print for the entry up next.
    LogFirst,
    /// "Open full page".
    OpenPage,
}

impl From<DrawerMsg> for Message {
    fn from(m: DrawerMsg) -> Message {
        Message::Queue(Qu::Drawer(m))
    }
}

impl App {
    /// Whether the drawer shows now: it is on and the library is shown.
    pub fn drawer_shown(&self) -> bool {
        self.settings.queue_drawer && self.screen == Screen::Library
    }

    /// The grid's width loses the drawer's while it shows.
    pub fn drawer_width(&self) -> f32 {
        if self.drawer_shown() {
            DRAWER_WIDTH + 1.0
        } else {
            0.0
        }
    }

    /// A card was pressed in the library: it may become a drag into the
    /// drawer.
    pub(crate) fn card_pressed(&mut self, id: ModelId) {
        if !self.drawer_shown() {
            return;
        }
        // Several picked, this one among them: the drag carries them all.
        let picked = if self.files.picked.len() >= 2 && self.picked(id) {
            self.files.picked.len()
        } else {
            0
        };
        let d = &mut self.queue.drawer;
        d.tokens += 1;
        d.card = Some(CardDrag {
            model: id,
            token: d.tokens,
            origin: None,
            at: Point::ORIGIN,
            active: false,
            over: false,
            slot: None,
            picked,
        });
    }

    /// The drawer's previews: the entries it shows.
    pub(crate) fn drawer_thumbnails(&self) -> Vec<printdex_core::ThumbTarget> {
        let b = &self.queue.board;
        let lines = lines(&b.items, self.settings.queue_sort);
        let (range, _) = visible_lines(
            &lines,
            self.queue.drawer.scroll.0,
            self.queue.drawer.scroll.1,
        );
        lines
            .get(range)
            .unwrap_or_default()
            .iter()
            .filter_map(|l| match l {
                Line::Item(i) => b.items.get(*i),
                Line::Heading(_) => None,
            })
            .map(|i| printdex_core::ThumbTarget::Model(i.entry.model))
            .collect()
    }

    pub(crate) fn on_drawer(&mut self, msg: DrawerMsg) -> Task<Message> {
        match msg {
            DrawerMsg::Show(on) => {
                self.queue.drawer.card = None;
                self.queue.board.drag = None;
                let settings = Settings {
                    queue_drawer: on,
                    ..self.settings
                };
                let save = self.update(Message::SettingsChanged(settings));
                if on {
                    self.queue.drawer.scroll = (0.0, 0.0);
                    return Task::batch([save, self.load_board()]);
                }
                return save;
            }
            DrawerMsg::Scrolled(offset, height) => self.queue.drawer.scroll = (offset, height),
            DrawerMsg::Over(y) => {
                let rows = self.queue.board.items.len();
                let in_order = self.settings.queue_sort == QueueSort::InOrder;
                if let Some(d) = &mut self.queue.board.drag {
                    d.slot = in_order.then(|| drop_slot(y, rows));
                }
                if let Some(c) = &mut self.queue.drawer.card
                    && c.active
                {
                    c.over = true;
                    // A drag carrying several picked goes to the end.
                    c.slot = (in_order && c.picked == 0).then(|| drop_slot(y, rows));
                }
            }
            DrawerMsg::LeaveRows => {
                if let Some(d) = &mut self.queue.board.drag {
                    d.slot = None;
                }
                if let Some(c) = &mut self.queue.drawer.card {
                    c.slot = None;
                }
            }
            DrawerMsg::Hover(over) => {
                if let Some(c) = &mut self.queue.drawer.card {
                    c.over = over && c.active;
                    if !over {
                        c.slot = None;
                    }
                }
            }
            DrawerMsg::Card(token, pointer) => return self.card_pointer(token, pointer),
            DrawerMsg::LogFirst => {
                let b = &self.queue.board;
                if let Some(first) = b.items.first().filter(|i| files_ok(i)) {
                    let id = first.entry.model;
                    return self.update(Message::Prints(Pr::LogFrom(id, Screen::Library)));
                }
            }
            DrawerMsg::OpenPage => return self.open_queue(),
        }
        Task::none()
    }

    fn card_pointer(&mut self, token: u64, pointer: CardPointer) -> Task<Message> {
        let Some(c) = self.queue.drawer.card.as_mut().filter(|c| c.token == token) else {
            return Task::none();
        };
        match pointer {
            CardPointer::Moved(at) => {
                c.at = at;
                match c.origin {
                    None => c.origin = Some(at),
                    Some(o) if !c.active => {
                        if (at.x - o.x).hypot(at.y - o.y) >= DRAG_THRESHOLD {
                            c.active = true;
                            self.files.press = None;
                        }
                    }
                    Some(_) => {}
                }
            }
            CardPointer::Down => self.queue.drawer.card = None,
            CardPointer::Up => {
                let Some(c) = self.queue.drawer.card.take() else {
                    return Task::none();
                };
                if c.active && c.over {
                    return self.card_dropped(&c);
                }
            }
        }
        Task::none()
    }

    /// A card was dropped on the drawer: queue it there.
    fn card_dropped(&mut self, c: &CardDrag) -> Task<Message> {
        match drop_action(&self.queue.board, c) {
            DropAction::Picked => self.on_queue(Qu::AddPicked),
            DropAction::Quick(id) => self.run_step(Step::Quick(id), After::Queued(id)),
            DropAction::Move(id, place) => self.update(PageMsg::Move(id, place).into()),
            DropAction::Add(id, place) => {
                let opts = QueueOptions {
                    place,
                    ..QueueOptions::default()
                };
                self.run_step(Step::Add(id, opts), After::Queued(id))
            }
            DropAction::Nothing => Task::none(),
        }
    }

    /// Esc while a card is dragged: drop nothing.
    pub(crate) fn cancel_card_drag(&mut self) -> bool {
        let active = self.queue.drawer.card.as_ref().is_some_and(|c| c.active);
        if active {
            self.queue.drawer.card = None;
        }
        active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, deliver, hit};
    use crate::queue_ui::Board;

    fn item(h: &printdex_core::ModelHit, place: u32) -> printdex_core::QueueItem {
        printdex_core::QueueItem {
            entry: printdex_core::QueueEntry {
                model: h.id,
                wanted: 1,
                position: f64::from(place),
                parts: vec![],
                note: String::new(),
                added_at: 0,
                done_at: None,
                updated_at: 0,
            },
            place,
            left: 1,
            counted: 0,
            hit: h.clone(),
            offline: false,
            minutes_per_print: None,
            grams_per_print: None,
        }
    }

    fn board(names: &[&str]) -> (Board, Vec<ModelId>) {
        let hits: Vec<_> = names.iter().map(|n| hit(n)).collect();
        let b = Board {
            items: hits
                .iter()
                .zip(1..)
                .map(|(h, place)| item(h, place))
                .collect(),
            loaded: true,
            ..Board::default()
        };
        (b, hits.iter().map(|h| h.id).collect())
    }

    fn drag(model: ModelId, slot: Option<usize>) -> CardDrag {
        CardDrag {
            model,
            token: 1,
            origin: Some(Point::ORIGIN),
            at: Point::new(500.0, 300.0),
            active: true,
            over: true,
            slot,
            picked: 0,
        }
    }

    #[test]
    fn dropping_a_new_card_queues_it_in_the_gap() {
        let (b, ids) = board(&["a", "b", "c"]);
        let new = hit("new").id;
        assert_eq!(
            drop_action(&b, &drag(new, Some(0))),
            DropAction::Add(new, Place::Next)
        );
        assert_eq!(
            drop_action(&b, &drag(new, Some(2))),
            DropAction::Add(new, Place::After(ids[1]))
        );
        assert_eq!(
            drop_action(&b, &drag(new, Some(3))),
            DropAction::Add(new, Place::After(ids[2]))
        );
        // Over the drawer but not a gap (By material, the header).
        assert_eq!(drop_action(&b, &drag(new, None)), DropAction::Quick(new));
    }

    #[test]
    fn dropping_a_queued_card_moves_it() {
        let (b, ids) = board(&["a", "b", "c"]);
        assert_eq!(
            drop_action(&b, &drag(ids[2], Some(0))),
            DropAction::Move(ids[2], Place::Next)
        );
        // Its own gaps: nothing to do.
        assert_eq!(drop_action(&b, &drag(ids[1], Some(1))), DropAction::Nothing);
        assert_eq!(drop_action(&b, &drag(ids[1], Some(2))), DropAction::Nothing);
        assert_eq!(
            drop_action(&b, &drag(ids[1], None)),
            DropAction::Quick(ids[1])
        );
    }

    #[test]
    fn a_drag_of_several_picked_queues_them_all() {
        let (b, ids) = board(&["a"]);
        let c = CardDrag {
            picked: 3,
            ..drag(ids[0], Some(0))
        };
        assert_eq!(drop_action(&b, &c), DropAction::Picked);
    }

    fn library_with_drawer() -> (App, Vec<ModelId>) {
        let mut a = app();
        let hits = vec![hit("one"), hit("two")];
        let ids = hits.iter().map(|h| h.id).collect();
        deliver(&mut a, hits);
        a.settings.queue_drawer = true;
        (a, ids)
    }

    #[test]
    fn a_press_becomes_a_drag_only_past_the_threshold() {
        let (mut a, ids) = library_with_drawer();
        let _ = a.update(Message::Select(ids[0]));
        let token = a.queue.drawer.card.as_ref().unwrap().token;
        let mv = |x: f32| DrawerMsg::Card(token, CardPointer::Moved(Point::new(x, 100.0)));
        let _ = a.update(mv(100.0).into());
        let _ = a.update(mv(103.0).into());
        assert!(
            !a.queue.drawer.card.as_ref().unwrap().active,
            "still a click"
        );
        // Over the drawer before it is a drag: not a drop target.
        let _ = a.update(DrawerMsg::Over(10.0).into());
        assert!(!a.queue.drawer.card.as_ref().unwrap().over);
        let _ = a.update(mv(120.0).into());
        assert!(a.queue.drawer.card.as_ref().unwrap().active);
        let _ = a.update(Message::Released(ids[0]));
        assert_eq!(a.screen, Screen::Library, "a drag is not a click");
        let _ = a.update(DrawerMsg::Hover(true).into());
        let _ = a.update(DrawerMsg::Over(ROW_HEIGHT * 0.2).into());
        let c = a.queue.drawer.card.clone().unwrap();
        assert!(c.over);
        assert_eq!(c.slot, Some(0), "empty queue: the only gap");
        // Leaving the drawer forgets the gap.
        let _ = a.update(DrawerMsg::Hover(false).into());
        let c = a.queue.drawer.card.clone().unwrap();
        assert!(!c.over && c.slot.is_none());
        // Let go off the drawer: nothing happens, the press is over.
        let _ = a.update(DrawerMsg::Card(token, CardPointer::Up).into());
        assert!(a.queue.drawer.card.is_none());
    }

    #[test]
    fn presses_do_nothing_without_the_drawer() {
        let (mut a, ids) = library_with_drawer();
        a.settings.queue_drawer = false;
        let _ = a.update(Message::Select(ids[0]));
        assert!(a.queue.drawer.card.is_none());
    }

    #[test]
    fn escape_cancels_a_drag_and_old_presses_are_ignored() {
        let (mut a, ids) = library_with_drawer();
        let _ = a.update(Message::Select(ids[0]));
        let old = a.queue.drawer.card.as_ref().unwrap().token;
        let _ = a.update(Message::Select(ids[1]));
        let token = a.queue.drawer.card.as_ref().unwrap().token;
        assert_ne!(old, token);
        // The older press's release doesn't end the newer one.
        let _ = a.update(DrawerMsg::Card(old, CardPointer::Up).into());
        assert!(a.queue.drawer.card.is_some());
        for x in [0.0, 50.0] {
            let at = Point::new(x, 0.0);
            let _ = a.update(DrawerMsg::Card(token, CardPointer::Moved(at)).into());
        }
        let _ = a.update(Message::Escape);
        assert!(a.queue.drawer.card.is_none());
        assert_eq!(a.selected, Some(ids[1]), "Esc only dropped the drag");
    }

    #[test]
    fn the_drawer_narrows_the_grid() {
        let (mut a, _) = library_with_drawer();
        let with = a.metrics();
        a.settings.queue_drawer = false;
        let without = a.metrics();
        assert!(with.columns <= without.columns);
        assert!(a.drawer_width() < 1.0);
        a.settings.queue_drawer = true;
        assert!((a.drawer_width() - DRAWER_WIDTH - 1.0).abs() < 0.01);
        // Only on the library.
        a.screen = Screen::Queue;
        assert!(!a.drawer_shown());
    }

    #[test]
    fn card_events_follow_the_pointer() {
        let w = iced::window::Id::unique();
        let s = iced::event::Status::Ignored;
        let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved {
            position: Point::new(3.0, 4.0),
        });
        assert_eq!(
            card_event(moved, s, w),
            Some(CardPointer::Moved(Point::new(3.0, 4.0)))
        );
        let up = iced::Event::Mouse(iced::mouse::Event::ButtonReleased(
            iced::mouse::Button::Left,
        ));
        assert_eq!(card_event(up, s, w), Some(CardPointer::Up));
    }

    #[test]
    fn by_material_lines_have_headings() {
        let (b, _) = board(&["a", "b"]);
        let l = lines(&b.items, QueueSort::ByMaterial);
        assert!(matches!(l.first(), Some(Line::Heading(0))));
        assert_eq!(l.iter().filter(|l| matches!(l, Line::Item(_))).count(), 2);
        assert_eq!(
            lines(&b.items, QueueSort::InOrder),
            vec![Line::Item(0), Line::Item(1)]
        );
    }

    #[test]
    fn visible_lines_skips_what_is_scrolled_past() {
        let lines: Vec<Line> = (0..100).map(Line::Item).collect();
        let (r, above) = visible_lines(&lines, ROW_HEIGHT * 20.0, ROW_HEIGHT * 5.0);
        assert_eq!(r, 16..29);
        assert!((above - ROW_HEIGHT * 16.0).abs() < 0.01);
        let (r, above) = visible_lines(&lines, 0.0, ROW_HEIGHT * 3.0);
        assert_eq!(r.start, 0);
        assert!(above.abs() < 0.01);
        assert!((lines_height(&lines) - ROW_HEIGHT * 100.0).abs() < 0.01);
    }

    #[test]
    fn sub_line_joins_left_time_and_parts() {
        let h = crate::app::tests::hit("a");
        let item = printdex_core::QueueItem {
            entry: printdex_core::QueueEntry {
                model: h.id,
                wanted: 2,
                position: 1.0,
                parts: vec!["a.stl".into(), "b.stl".into()],
                note: String::new(),
                added_at: 0,
                done_at: None,
                updated_at: 0,
            },
            place: 1,
            left: 2,
            counted: 0,
            hit: h,
            offline: false,
            minutes_per_print: Some(30),
            grams_per_print: None,
        };
        assert_eq!(sub_line(&item), "2 of 2 left · 30 m each · 2 parts");
    }

    #[test]
    fn visible_lines_of_nothing() {
        let (r, above) = visible_lines(&[], 0.0, 400.0);
        assert_eq!(r, 0..0);
        assert!(above.abs() < 0.01);
    }

    #[test]
    fn mixed_heights_count_headings() {
        let lines = vec![
            Line::Heading(0),
            Line::Item(0),
            Line::Item(1),
            Line::Heading(1),
            Line::Item(2),
        ];
        assert!((lines_height(&lines) - (2.0 * HEADING_HEIGHT + 3.0 * ROW_HEIGHT)).abs() < 0.01);
    }
}
