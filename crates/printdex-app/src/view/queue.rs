//! The print queue page (print queue design §7.4): In order (board 3A),
//! with Up next and a reorderable table, and By material (board 3B), with
//! groups, drawer stock and the "Time I have" filter.

use iced::widget::{Space, column, container, mouse_area, row, scrollable, stack, text};
use iced::{Alignment, Element, Length, Padding};
use printdex_core::{QueueItem, ThumbTarget, format_number};

use super::dropdown::dropdown;
use super::focus::button;
use super::preview::{Look, preview};
use super::statusbar::hint;
use super::widgets::{self, segmented, with_tip};
use crate::app::{App, Message};
use crate::format::parent_path;
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::log_form::format_duration;
use crate::motion::{Cue, DROP, RISE};
use crate::queue_ui::{
    Board, MatGroup, PAGE_ROW_HEIGHT, PageMsg, StockLine, TIME_CAPS, board_id, dimmed, done_text,
    files_ok, finish_text, group_material, group_text, left_text, material_groups, stock_line,
    stock_text, summary, summary_text, time_label,
};
use crate::settings::QueueSort;
use crate::theme::{self, Palette};

const HANDLE_COLUMN: f32 = 20.0;
const PLACE_COLUMN: f32 = 32.0;
const THUMB_COLUMN: f32 = 52.0;
const MATERIAL_COLUMN: f32 = 112.0;
const LEFT_COLUMN: f32 = 88.0;
const TIME_COLUMN: f32 = 64.0;
const ACTIONS_COLUMN: f32 = 96.0;
const HEADER_HEIGHT: f32 = 36.0;
const ROW_PADDING: Padding = Padding {
    top: 0.0,
    right: theme::S5,
    bottom: 0.0,
    left: theme::S3,
};
/// The "printed this week" line under the rows, with its padding.
const FOOTER_HEIGHT: f32 = 48.0;
/// Up next's preview.
const HERO_W: f32 = 200.0;
const HERO_H: f32 = 150.0;
/// A By material pane's preview.
const PANE_THUMB_W: f32 = 64.0;
const PANE_THUMB_H: f32 = 48.0;
/// How strongly the time filter dims what won't fit.
const DIM: f32 = 0.4;
const TIME_MENU_WIDTH: f32 = 180.0;
const TOAST_WIDTH: f32 = 320.0;

fn pm(m: PageMsg) -> Message {
    m.into()
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let b = &app.queue.board;
    let sort = app.settings.queue_sort;
    let body: Element<'_, Message> = if !b.loaded {
        container(
            text(t("queue-loading"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_3),
        )
        .center(Length::Fill)
        .into()
    } else if b.items.is_empty() {
        column![
            super::empty::empty_queue(p),
            container(done_footer(app, p)).padding([theme::S6, theme::S7]),
        ]
        .into()
    } else {
        match sort {
            QueueSort::InOrder => in_order(app, p),
            QueueSort::ByMaterial => by_material(app, p),
        }
    };
    let body = container(body)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| p.ground());

    // "Attempt 4 saved" after logging from here.
    let mut layers = stack![body];
    if let Some(m) = app.prints.toast.as_deref() {
        layers = layers.push(
            container(
                container(super::prints::toast(
                    p.faded(app.motion.appear(Cue::SavedToast)),
                    m,
                ))
                .width(TOAST_WIDTH),
            )
            .padding(Padding {
                bottom: theme::S6 - app.motion.travel(Cue::SavedToast, RISE),
                right: theme::S7,
                ..Padding::ZERO
            })
            .align_bottom(Length::Fill)
            .align_right(Length::Fill),
        );
    }

    let page = column![
        header(app, p),
        widgets::hairline(p),
        layers,
        widgets::hairline(p),
        status(p, sort, b.items.is_empty()),
    ];
    // A drag ends wherever the button goes up.
    if b.drag.is_some() {
        mouse_area(page)
            .on_release(pm(PageMsg::Release))
            .interaction(iced::mouse::Interaction::Grabbing)
            .into()
    } else {
        page.into()
    }
}

fn header<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let sort = app.settings.queue_sort;
    let mut r = row![
        text(t("queue-title"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
    ]
    .spacing(theme::S6)
    .align_y(Alignment::Center);
    if !b.items.is_empty() {
        r = r.push(
            text(summary_text(&summary(&b.items)))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink_3),
        );
    }
    r = r.push(Space::new().width(Length::Fill));
    if sort == QueueSort::ByMaterial && !b.items.is_empty() {
        r = r.push(time_menu(app, p));
    }
    r = r.push(segmented(
        p,
        &[
            (
                QueueSort::InOrder,
                Some(Icon::List),
                Some(t("queue-sort-order")),
            ),
            (
                QueueSort::ByMaterial,
                Some(Icon::Material),
                Some(t("queue-sort-material")),
            ),
        ],
        sort,
        |s| pm(PageMsg::Sort(s)),
    ));
    super::widgets::page_bar(r, p)
}

/// "Time I have": Any, under 1, 2, 4 or 8 hours.
fn time_menu<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let anchor = button(
        row![
            icons::icon(Icon::Clock, theme::ICON, p.n.ink_2),
            text(t("queue-time")).size(theme::SIZE_BODY),
            text(time_label(b.time))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG),
            icons::icon(Icon::ChevronDown, theme::ICON_DENSE, p.n.ink_2),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
    .height(theme::CONTROL_HEIGHT)
    .padding([7.0, theme::S5])
    .style(move |_, s| p.button_secondary(s))
    .on_press(pm(PageMsg::TimeMenu(!b.time_menu)));
    let menu = b.time_menu.then(|| {
        let p = p.faded(app.motion.appear(Cue::Menu));
        let mut menu = column![].spacing(theme::S1);
        for cap in TIME_CAPS {
            let on = b.time == cap;
            menu = menu.push(
                button(
                    row![
                        text(time_label(cap))
                            .size(theme::SIZE_BODY)
                            .width(Length::Fill),
                        if on {
                            Element::from(icons::icon(Icon::Check, theme::ICON_DENSE, p.n.ink_2))
                        } else {
                            Space::new().into()
                        },
                    ]
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([4.0, theme::S4])
                .style(move |_, s| p.button_ghost(s))
                .on_press(pm(PageMsg::Time(cap))),
            );
        }
        container(menu)
            .padding(theme::S2)
            .width(Length::Fill)
            .style(move |_| p.dialog())
            .into()
    });
    dropdown(anchor, menu, TIME_MENU_WIDTH)
        .drop(app.motion.travel(Cue::Menu, DROP))
        .on_dismiss(pm(PageMsg::TimeMenu(false)))
        .into()
}

/// The page's key hints; an empty queue has nothing to move, open, log
/// or remove, so only the way back shows.
fn status<'a>(p: Palette, sort: QueueSort, empty: bool) -> Element<'a, Message> {
    let mut hints = row![].spacing(theme::S6).align_y(Alignment::Center);
    if !empty {
        hints = hints.push(hint(p, "↑↓", t("status-key-move")));
        if sort == QueueSort::InOrder {
            hints = hints.push(hint(p, "Alt ↑↓", t("status-key-reorder")));
        }
        hints = hints
            .push(hint(p, "Enter", t("status-key-open-model")))
            .push(hint(p, "L", t("status-key-log")))
            .push(hint(p, "Del", t("status-key-remove")));
    }
    hints = hints.push(hint(p, "Esc", t("status-key-back")));
    container(row![Space::new().width(Length::Fill), hints].align_y(Alignment::Center))
        .height(theme::STATUSBAR_HEIGHT)
        .padding([0.0, theme::S7])
        .align_y(Alignment::Center)
        .style(move |_| p.bar())
        .into()
}

// ---- In order (3A) ----

fn in_order<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let mut col = column![].spacing(theme::S6).height(Length::Fill);
    if let Some(first) = b.items.first() {
        col = col.push(up_next(app, p, first, b.items.len() > 1));
    }
    col = col.push(table(app, p));
    container(col)
        .padding([theme::S6, theme::S7])
        .height(Length::Fill)
        .into()
}

/// The material well with the model's preview.
pub(super) fn thumb<'a>(
    app: &App,
    p: Palette,
    item: &QueueItem,
    w: f32,
    h: f32,
) -> Element<'a, Message> {
    let material = item.hit.preview_material;
    container(preview(
        app,
        p,
        ThumbTarget::Model(item.entry.model),
        Look::still(w - 2.0 * theme::S2, h - 2.0 * theme::S2),
    ))
    .padding(theme::S2)
    .width(w)
    .height(h)
    .style(move |_| p.material_well(material))
    .into()
}

/// The model's name, a link to its page.
fn name_link<'a>(p: Palette, item: &QueueItem, size: f32) -> Element<'a, Message> {
    mouse_area(
        text(item.hit.name.clone())
            .size(size)
            .font(theme::FONT_BOLD)
            .color(p.n.ink)
            .wrapping(text::Wrapping::None),
    )
    .on_press(pm(PageMsg::Open(item.entry.model)))
    .interaction(iced::mouse::Interaction::Pointer)
    .into()
}

fn number<'a>(p: Palette, item: &QueueItem) -> Option<Element<'a, Message>> {
    item.hit.number.map(|n| {
        text(format_number(n))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .wrapping(text::Wrapping::None)
            .into()
    })
}

/// Offline or missing, in slate with its icon and word.
pub(super) fn reach_badge<'a>(p: Palette, item: &QueueItem) -> Option<Element<'a, Message>> {
    if files_ok(item) {
        return None;
    }
    let word = t(if item.hit.missing {
        "queue-missing"
    } else {
        "queue-offline"
    });
    Some(with_tip(
        p,
        row![
            icons::icon(Icon::Offline, theme::ICON_CHIP, p.status.offline),
            text(word)
                .size(theme::SIZE_DATA)
                .font(theme::FONT_MEDIUM)
                .color(p.status.offline)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
        t("queue-files-off"),
    ))
}

fn up_next<'a>(app: &'a App, p: Palette, item: &'a QueueItem, more: bool) -> Element<'a, Message> {
    let id = item.entry.model;
    let ok = files_ok(item);
    let mut title = row![name_link(p, item, theme::SIZE_SECTION)]
        .spacing(theme::S4)
        .align_y(Alignment::Center);
    if let Some(n) = number(p, item) {
        title = title.push(n);
    }
    let mut meta = vec![left_text(item)];
    if let Some(m) = item.minutes_per_print {
        meta.push(t_args(
            "queue-each",
            &[("time", Arg::str(format_duration(m)))],
        ));
    }
    if !item.entry.note.trim().is_empty() {
        meta.push(item.entry.note.trim().to_owned());
    }
    let mut info = column![
        text(t("queue-up-next").to_uppercase())
            .size(theme::SIZE_GROUP)
            .font(theme::FONT_STRONG)
            .color(p.n.ink_3),
        title,
    ]
    .spacing(theme::S2);
    if let Some(chips) = super::prints::card_chips(p, &item.hit, false) {
        info = info.push(chips);
    }
    let mut meta_row = row![
        text(meta.join(" · "))
            .size(theme::SIZE_BODY)
            .color(p.n.ink_2)
            .wrapping(text::Wrapping::WordOrGlyph)
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if let Some(pips) = pips(p, item) {
        meta_row = meta_row.push(pips);
    }
    if let Some(badge) = reach_badge(p, item) {
        meta_row = meta_row.push(badge);
    }
    info = info.push(meta_row);
    // What "1 h 20 m" means tonight.
    if let Some(words) = item
        .minutes_per_print
        .filter(|_| ok)
        .and_then(|m| finish_text(m, &jiff::ZonedDateTime::now()))
    {
        info = info.push(
            row![
                icons::icon(Icon::Clock, theme::ICON_CHIP, p.n.ink_3),
                text(words).size(theme::SIZE_CAPTION).color(p.n.ink_2),
            ]
            .spacing(theme::S2)
            .align_y(Alignment::Center),
        );
    }

    let mut actions = row![
        {
            // The model page's Open / Open with, for the entry's parts.
            let files = app.up_next_files(id);
            super::model::open_split(
                app,
                p,
                super::model::OpenSplit {
                    label: t("queue-open-slicer"),
                    chosen: files.is_some_and(|f| app.files.apps.get(f.format).is_some()),
                    format: files.map(|f| f.format),
                    open: files.map(|_| pm(PageMsg::OpenFiles(id))),
                    open_default: pm(PageMsg::OpenDefault(id)),
                },
            )
        },
        button(
            row![
                icons::icon(
                    Icon::LogPrint,
                    theme::ICON,
                    if ok { p.t.on_primary } else { p.n.ink_3 }
                ),
                text(t("queue-log")).size(theme::SIZE_BODY),
            ]
            .spacing(theme::ICON_GAP)
            .align_y(Alignment::Center),
        )
        .height(theme::CONTROL_HEIGHT)
        .padding([8.0, theme::S5])
        .style(move |_, s| p.button_primary(s))
        .on_press_maybe(ok.then_some(pm(PageMsg::Log(id)))),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    // Skip only means something with another entry to go first.
    if more {
        actions = actions.push(with_tip(
            p,
            button(
                row![
                    icons::icon(Icon::Skip, theme::ICON, p.n.ink_2),
                    text(t("queue-skip")).size(theme::SIZE_BODY),
                ]
                .spacing(theme::ICON_GAP)
                .align_y(Alignment::Center),
            )
            .height(theme::CONTROL_HEIGHT)
            .padding([8.0, theme::S5])
            .style(move |_, s| p.button_ghost(s))
            .on_press(pm(PageMsg::Skip(id))),
            t("queue-skip-tip"),
        ));
    }
    info = info.push(Space::new().height(theme::S2)).push(actions);

    container(
        row![thumb(app, p, item, HERO_W, HERO_H), info]
            .spacing(theme::S6)
            .align_y(Alignment::Center),
    )
    .padding(theme::S4)
    .width(Length::Fill)
    .style(move |_| p.pane(false, false))
    .into()
}

/// Up to this many copies are drawn as dots; more would be a smear.
const PIPS_MAX: u32 = 10;

/// One dot per copy wanted, the printed ones filled: how far along this
/// entry is, at a glance. None for a single print or a big run.
fn pips<'a>(p: Palette, item: &QueueItem) -> Option<Element<'a, Message>> {
    let wanted = item.entry.wanted;
    if !(2..=PIPS_MAX).contains(&wanted) {
        return None;
    }
    let done = wanted.saturating_sub(item.left);
    let mut r = row![].spacing(3.0).align_y(Alignment::Center);
    for i in 0..wanted {
        let printed = i < done;
        r = r.push(
            container(Space::new().width(6).height(6)).style(move |_| container::Style {
                background: printed.then(|| p.status.ok.into()),
                border: iced::Border {
                    color: if printed { p.status.ok } else { p.n.ink_3 },
                    width: 1.0,
                    radius: theme::RADIUS_CHIP.into(),
                },
                ..container::Style::default()
            }),
        );
    }
    Some(r.into())
}

fn heading<'a>(p: Palette, label: String) -> iced::widget::Text<'a> {
    text(label.to_uppercase())
        .size(theme::SIZE_GROUP)
        .font(theme::FONT_STRONG)
        .color(p.n.ink_3)
}

fn table<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let header = container(
        row![
            Space::new().width(HANDLE_COLUMN),
            heading(p, t("queue-col-place")).width(PLACE_COLUMN),
            Space::new().width(THUMB_COLUMN),
            heading(p, t("queue-col-model")).width(Length::Fill),
            heading(p, t("queue-col-material")).width(MATERIAL_COLUMN),
            heading(p, t("queue-col-left")).width(LEFT_COLUMN),
            heading(p, t("queue-col-time")).width(TIME_COLUMN),
            Space::new().width(ACTIONS_COLUMN),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .height(HEADER_HEIGHT)
    // The rows' own padding, so headings sit over their columns.
    .padding(ROW_PADDING)
    .align_y(Alignment::Center);

    // Only the rows on screen are built; spacers stand in for the rest.
    let visible = b.visible_rows();
    let order = b.order();
    let mut rows =
        column![Space::new().height(visible.start as f32 * PAGE_ROW_HEIGHT)].width(Length::Fill);
    for (i, item) in b
        .items
        .iter()
        .enumerate()
        .skip(visible.start)
        .take(visible.len())
    {
        rows = rows.push(table_row(app, p, b, &order, i, item));
    }
    rows = rows.push(
        Space::new().height(b.items.len().saturating_sub(visible.end) as f32 * PAGE_ROW_HEIGHT),
    );
    let rows: Element<'a, Message> = match b.drag.and_then(|d| d.slot) {
        // Where the row will land: a line in the gap under the pointer.
        Some(slot) => stack![
            rows,
            column![
                Space::new().height((slot as f32 * PAGE_ROW_HEIGHT - 1.0).max(0.0)),
                container(Space::new().width(Length::Fill).height(2)).style(move |_| {
                    container::Style {
                        background: Some(p.n.ink_2.into()),
                        ..container::Style::default()
                    }
                }),
            ]
            .width(Length::Fill),
        ]
        .into(),
        None => rows.into(),
    };
    let footer = b.printed_week > 0 || !b.done.is_empty();
    let content = column![rows]
        .push(footer.then(|| container(done_footer(app, p)).padding([theme::S5, theme::S5])))
        .width(Length::Fill);
    // While a row is dragged, the footer under the rows counts as the
    // gap after the last one (`drop_slot` stops there).
    let content: Element<'a, Message> = if b.drag.is_some() {
        mouse_area(content)
            .on_move(|pt| pm(PageMsg::DragOver(pt.y)))
            .on_exit(pm(PageMsg::DragLeave))
            .into()
    } else {
        content.into()
    };

    let body = scrollable(content)
        .id(board_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .on_scroll(|v| pm(PageMsg::Scrolled(v.absolute_offset().y, v.bounds().height)))
        .direction(super::widgets::slim())
        .style(move |_, s| p.scrollbar(s));
    // Its height from the first frame, so the keyboard can scroll it
    // before anything has scrolled.
    let body = iced::widget::sensor(body)
        .on_show(|size| pm(PageMsg::Viewport(size.height)))
        .on_resize(|size| pm(PageMsg::Viewport(size.height)));

    // A short queue gets a short table, not a tall empty pane; opened,
    // the done list takes what room there is.
    let natural = if b.show_done {
        f32::INFINITY
    } else {
        HEADER_HEIGHT
            + 1.0
            + b.items.len() as f32 * PAGE_ROW_HEIGHT
            + if footer { FOOTER_HEIGHT } else { 0.0 }
    };
    container(
        container(column![header, widgets::hairline(p), body])
            .clip(true)
            .max_height(natural)
            .style(move |_| p.pane(false, false)),
    )
    .height(Length::Fill)
    .into()
}

/// "3 parts", "spare" and the folder under a name.
fn detail_line(item: &QueueItem) -> String {
    let mut bits: Vec<String> = Vec::new();
    let folder = parent_path(&item.hit.rel_path);
    if !folder.is_empty() {
        bits.push(folder.to_owned());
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
    if !item.entry.note.trim().is_empty() {
        bits.push(item.entry.note.trim().to_owned());
    }
    bits.join(" · ")
}

/// A swatch dot and the material's word; "–" when none is known.
fn material_cell<'a>(p: Palette, item: &QueueItem) -> Element<'a, Message> {
    match group_material(&item.hit) {
        Some(m) => {
            let ramp = printdex_core::preview_ramp(Some(m.clone()));
            row![
                container(Space::new())
                    .width(7)
                    .height(7)
                    .style(move |_| p.material_dot(ramp)),
                text(m.label().to_owned())
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_MEDIUM)
                    .color(p.n.ink_2)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center)
            .into()
        }
        None => text(t("queue-time-unknown"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
            .into(),
    }
}

pub(super) fn time_text(item: &QueueItem) -> String {
    item.minutes_per_print
        .map_or_else(|| t("queue-time-unknown"), format_duration)
}

fn table_row<'a>(
    app: &'a App,
    p: Palette,
    b: &Board,
    order: &[printdex_core::ModelId],
    index: usize,
    item: &'a QueueItem,
) -> Element<'a, Message> {
    let id = item.entry.model;
    let dragged = b.drag.is_some_and(|d| d.model == id);
    let p = if dragged { p.faded(0.5) } else { p };
    let cursor = b.cursor == Some(id);
    let hovered = app.hovered == Some(id);

    let handle = with_tip(
        p,
        mouse_area(
            container(icons::icon(Icon::Grip, theme::ICON_DENSE, p.n.ink_3))
                .width(HANDLE_COLUMN)
                .height(PAGE_ROW_HEIGHT - 1.0)
                .align_y(Alignment::Center),
        )
        .on_press(pm(PageMsg::DragStart(id)))
        .interaction(iced::mouse::Interaction::Grab),
        t("queue-drag-tip"),
    );

    let mut name_row = row![name_link(p, item, theme::SIZE_BODY)]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
    if let Some(n) = number(p, item) {
        name_row = name_row.push(n);
    }
    if let Some(badge) = reach_badge(p, item) {
        name_row = name_row.push(badge);
    }
    let mut name_cell = column![name_row].spacing(theme::S1);
    let line = detail_line(item);
    if !line.is_empty() {
        name_cell = name_cell.push(
            text(line)
                .size(theme::SIZE_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        );
    }

    let arrow = |icon: Icon, tip: &str, place: Option<printdex_core::Place>| {
        let fg = if place.is_some() {
            p.n.ink_2
        } else {
            p.n.ink_3
        };
        with_tip(
            p,
            button(icons::icon(icon, theme::ICON_DENSE, fg))
                .padding([5.0, theme::S2])
                .style(move |_, s| p.button_ghost(s))
                .on_press_maybe(place.map(|pl| pm(PageMsg::Move(id, pl)))),
            t(tip),
        )
    };
    let actions = row![
        arrow(
            Icon::ArrowUp,
            "queue-move-up",
            crate::queue_ui::alt_move(order, index, true)
        ),
        arrow(
            Icon::ArrowDown,
            "queue-move-down",
            crate::queue_ui::alt_move(order, index, false)
        ),
        with_tip(
            p,
            button(icons::icon(Icon::Close, theme::ICON_DENSE, p.n.ink_2))
                .padding([5.0, theme::S2])
                .style(move |_, s| p.button_ghost(s))
                .on_press(pm(PageMsg::Remove(id))),
            t("queue-remove"),
        ),
    ]
    .spacing(theme::S1)
    .align_y(Alignment::Center);

    let content = row![
        handle,
        text(item.place.to_string())
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .width(PLACE_COLUMN),
        container(thumb(app, p, item, 40.0, 32.0)).width(THUMB_COLUMN),
        container(name_cell).width(Length::Fill).clip(true),
        container(material_cell(p, item))
            .width(MATERIAL_COLUMN)
            .clip(true),
        column![
            text(left_text(item))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink_2)
                .wrapping(text::Wrapping::None),
        ]
        .push(pips(p, item))
        .spacing(theme::S2)
        .width(LEFT_COLUMN),
        text(time_text(item))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2)
            .width(TIME_COLUMN),
        container(actions)
            .width(ACTIONS_COLUMN)
            .align_right(ACTIONS_COLUMN),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);

    let cell = container(content)
        .height(PAGE_ROW_HEIGHT - 1.0)
        .padding(ROW_PADDING)
        .align_y(Alignment::Center)
        .clip(true)
        .style(move |_| p.list_row_look(f32::from(u8::from(cursor)), 0.0, hovered));
    mouse_area(column![cell, widgets::hairline(p)])
        .on_press(pm(PageMsg::Cursor(id)))
        .on_double_click(pm(PageMsg::Open(id)))
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None))
        .into()
}

/// "3 printed from the queue this week · Show done", and the done list.
fn done_footer<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let week = b.printed_week;
    let mut line = row![].spacing(theme::S3).align_y(Alignment::Center);
    if week > 0 {
        line = line.push(
            text(t_args(
                "queue-week",
                &[
                    ("count", Arg::count(week)),
                    ("n", Arg::str(crate::format::group(week))),
                ],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
        );
    }
    if b.done.is_empty() {
        return line.into();
    }
    // The dot joins the two only when both are there.
    if week > 0 {
        line = line.push(text("·").size(theme::SIZE_CAPTION).color(p.n.ink_3));
    }
    line = line.push(
        button(
            text(t(if b.show_done {
                "queue-hide-done"
            } else {
                "queue-show-done"
            }))
            .size(theme::SIZE_CAPTION),
        )
        .padding([2.0, theme::S3])
        .style(move |_, s| p.button_ghost(s))
        .on_press(pm(PageMsg::ShowDone(!b.show_done))),
    );
    let mut col = column![line].spacing(theme::S3);
    if b.show_done {
        for d in &b.done {
            col = col.push(done_row(app, p, d));
        }
    }
    col.into()
}

fn done_row<'a>(app: &'a App, p: Palette, d: &'a QueueItem) -> Element<'a, Message> {
    let id = d.entry.model;
    let now = crate::format::now_ms();
    let when = d
        .entry
        .done_at
        .map(|at| done_text(at, now))
        .unwrap_or_default();
    row![
        thumb(app, p, d, 40.0, 32.0),
        column![
            name_link(p, d, theme::SIZE_BODY),
            text(when).size(theme::SIZE_DATA).color(p.n.ink_3),
        ]
        .spacing(theme::S1)
        .width(Length::Fill),
        button(text(t("queue-again")).size(theme::SIZE_CAPTION))
            .padding([theme::S2, theme::S4])
            .style(move |_, s| p.button_secondary(s))
            .on_press(pm(PageMsg::Requeue(id))),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center)
    .into()
}

// ---- By material (3B) ----

fn by_material<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let groups = material_groups(&b.items);
    // Two columns, each group going where there is less so far.
    let (mut left, mut right) = (column![].spacing(theme::S6), column![].spacing(theme::S6));
    let (mut left_h, mut right_h) = (0_usize, 0_usize);
    for g in &groups {
        let h = b.shown_in(g).len() + 2;
        if right_h < left_h {
            right = right.push(group_pane(app, p, b, g));
            right_h += h;
        } else {
            left = left.push(group_pane(app, p, b, g));
            left_h += h;
        }
    }
    scrollable(
        column![
            row![left.width(Length::Fill), right.width(Length::Fill)].spacing(theme::S6),
            done_footer(app, p),
        ]
        .spacing(theme::S6)
        .padding([theme::S6, theme::S7]),
    )
    .height(Length::Fill)
    .direction(super::widgets::slim())
    .style(move |_, s| p.scrollbar(s))
    .into()
}

fn group_pane<'a>(app: &'a App, p: Palette, b: &'a Board, g: &MatGroup) -> Element<'a, Message> {
    let word = g
        .material
        .as_ref()
        .map_or_else(|| t("queue-no-material"), |m| m.label().to_owned());
    let mut head = row![].spacing(theme::S3).align_y(Alignment::Center);
    if let Some(m) = &g.material {
        let ramp = printdex_core::preview_ramp(Some(m.clone()));
        head = head.push(
            container(Space::new())
                .width(10)
                .height(10)
                .style(move |_| p.material_dot(ramp)),
        );
    }
    head = head
        .push(
            text(word)
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
        )
        .push(Space::new().width(Length::Fill))
        .push(
            text(group_text(g))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink_3),
        );
    let mut col = column![head].spacing(theme::S3);
    // Stock only means something for a known material.
    if let Some(m) = &g.material {
        let stock = b.stock.iter().find(|s| &s.material == m);
        col = col.push(stock_row(p, &stock_line(g.grams, stock)));
    }
    let mut panes = column![].spacing(theme::S3);
    for &i in b.shown_in(g) {
        if let Some(item) = b.items.get(i) {
            let shown = if dimmed(item, b.time) {
                p.faded(DIM)
            } else {
                p
            };
            panes = panes.push(model_pane(app, shown, b, item));
        }
    }
    let hidden = g.items.len() - b.shown_in(g).len();
    if hidden > 0 {
        let n = g.items.len() as u64;
        panes = panes.push(
            button(
                text(t_args(
                    "queue-group-show-all",
                    &[
                        ("count", Arg::count(n)),
                        ("n", Arg::str(crate::format::group(n))),
                    ],
                ))
                .size(theme::SIZE_CAPTION),
            )
            .padding([theme::S2, theme::S4])
            .style(move |_, s| p.button_ghost(s))
            .on_press(pm(PageMsg::ShowGroup(g.material.clone()))),
        );
    }
    col.push(Space::new().height(theme::S1)).push(panes).into()
}

fn stock_row<'a>(p: Palette, line: &StockLine) -> Element<'a, Message> {
    let (icon, color) = match line {
        // Partial's colour always with its triangle.
        StockLine::Low { .. } => (Icon::Alert, p.status.partial),
        StockLine::Have { .. } => (Icon::Spool, p.n.ink_2),
        StockLine::Empty => (Icon::Spool, p.n.ink_3),
    };
    row![
        icons::icon(icon, theme::ICON_DENSE, color),
        text(stock_text(line))
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM)
            .color(color),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center)
    .into()
}

fn model_pane<'a>(
    app: &'a App,
    p: Palette,
    b: &Board,
    item: &'a QueueItem,
) -> Element<'a, Message> {
    let id = item.entry.model;
    let mut title = row![
        container(name_link(p, item, theme::SIZE_BODY))
            .width(Length::Fill)
            .clip(true),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(badge) = reach_badge(p, item) {
        title = title.push(badge);
    }
    title = title.push(place_pill(p, item.place));
    let mut meta = vec![left_text(item)];
    if let Some(m) = item.minutes_per_print {
        meta.push(t_args(
            "queue-each",
            &[("time", Arg::str(format_duration(m)))],
        ));
    }
    let mut info = column![title].spacing(theme::S1).width(Length::Fill);
    if let Some(n) = number(p, item) {
        info = info.push(n);
    }
    info = info.push(
        text(meta.join(" · "))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2)
            .wrapping(text::Wrapping::None),
    );
    let selected = b.cursor == Some(id);
    let hovered = app.hovered == Some(id);
    mouse_area(
        container(
            row![thumb(app, p, item, PANE_THUMB_W, PANE_THUMB_H), info]
                .spacing(theme::S4)
                .align_y(Alignment::Center),
        )
        .padding(theme::S4)
        .width(Length::Fill)
        .style(move |_| p.pane(selected, hovered)),
    )
    .on_press(pm(PageMsg::Cursor(id)))
    .on_double_click(pm(PageMsg::Open(id)))
    .on_enter(Message::Hover(Some(id)))
    .on_exit(Message::Hover(None))
    .into()
}

/// "#2": the In order place, kept on By material.
fn place_pill<'a>(p: Palette, place: u32) -> Element<'a, Message> {
    container(
        text(super::queue_popover::place_text(place))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2),
    )
    .padding([1.0, 7.0])
    .style(move |_| p.chip())
    .into()
}
