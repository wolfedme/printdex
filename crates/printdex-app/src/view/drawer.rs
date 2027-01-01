//! The print queue drawer beside the library (issue #224, mockup board
//! 3C): the queue in order or by material, reorderable by its handles,
//! and a drop target for cards dragged out of the grid or list.

use iced::widget::{Space, column, container, mouse_area, pin, row, scrollable, stack, text};
use iced::{Alignment, Border, Color, Element, Length, Padding};
use printdex_core::{QueueItem, format_number};

use super::focus::button;
use super::widgets::{self, segmented, with_tip};
use crate::app::{App, Message};
use crate::drawer::{
    DRAWER_WIDTH, DrawerMsg, HEADING_HEIGHT, Line, ROW_HEIGHT, lines, lines_height, visible_lines,
};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::queue_ui::{PageMsg, files_ok, group_text, material_groups, summary, summary_text};
use crate::settings::QueueSort;
use crate::theme::{self, Palette};

const HANDLE_W: f32 = 16.0;
const PLACE_W: f32 = 22.0;
const THUMB_W: f32 = 44.0;
const THUMB_H: f32 = 34.0;
const PAD_X: f32 = theme::S6;

fn dm(m: DrawerMsg) -> Message {
    m.into()
}

/// A drag is going on that the drawer can take: a row being reordered or
/// a card from the library.
fn dragging(app: &App) -> bool {
    app.queue.board.drag.is_some() || app.queue.drawer.card.as_ref().is_some_and(|c| c.active)
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let b = &app.queue.board;
    let card = app.queue.drawer.card.as_ref().filter(|c| c.active);

    let mut head = row![
        text(t("queue-title"))
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if !b.items.is_empty() {
        head = head.push(
            container(
                text(summary_text(&summary(&b.items)))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_3)
                    .wrapping(text::Wrapping::None),
            )
            .width(Length::Fill)
            .clip(true),
        );
    } else {
        head = head.push(Space::new().width(Length::Fill));
    }
    head = head.push(with_tip(
        p,
        button(icons::icon(Icon::Close, theme::ICON_DENSE, p.n.ink_2))
            .padding([5.0, theme::S2])
            .style(move |_, s| p.button_ghost(s))
            .on_press(dm(DrawerMsg::Show(false))),
        t("drawer-close"),
    ));
    let head = container(head).padding(Padding {
        top: theme::S5,
        bottom: theme::S4,
        left: PAD_X,
        right: theme::S4,
    });

    let sort = app.settings.queue_sort;
    let switch = container(segmented(
        p,
        &[
            (QueueSort::InOrder, None, Some(t("queue-sort-order"))),
            (QueueSort::ByMaterial, None, Some(t("queue-sort-material"))),
        ],
        sort,
        |s| PageMsg::Sort(s).into(),
    ))
    .padding(Padding {
        bottom: theme::S4,
        left: PAD_X,
        right: PAD_X,
        ..Padding::ZERO
    });

    let body: Element<'_, Message> = if !b.loaded {
        container(
            text(t("queue-loading"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        )
        .center(Length::Fill)
        .into()
    } else if b.items.is_empty() {
        empty(p, card.is_some())
    } else {
        list(app, p)
    };

    let mut col = column![head, switch, widgets::hairline(p), body];
    col = col.push(widgets::hairline(p)).push(footer(app, p));

    // A card on its way lights the drawer up; over it, more so.
    let target = card.map(|c| if c.over { 1.0 } else { 0.5 });
    let drawer = container(col)
        .width(DRAWER_WIDTH)
        .height(Length::Fill)
        .style(move |_| {
            let mut s = p.bar();
            if let Some(strength) = target {
                s.background = Some(theme::mix(p.t.surface, p.t.accent, 0.06 * strength).into());
                s.border = Border {
                    color: Color {
                        a: strength,
                        ..p.t.accent
                    },
                    width: 2.0,
                    radius: 0.0.into(),
                };
            }
            s
        });
    if card.is_some() {
        mouse_area(drawer)
            .on_enter(dm(DrawerMsg::Hover(true)))
            .on_move(|_| dm(DrawerMsg::Hover(true)))
            .on_exit(dm(DrawerMsg::Hover(false)))
            .into()
    } else {
        drawer.into()
    }
}

/// No entries: what the drawer is for.
fn empty<'a>(p: Palette, dropping: bool) -> Element<'a, Message> {
    container(
        column![
            icons::icon(Icon::ListPlus, theme::ICON, p.n.ink_3),
            text(t("queue-empty-title"))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG)
                .color(p.n.ink),
            text(t(if dropping {
                "drawer-drop-here"
            } else {
                "drawer-empty-body"
            }))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
            .align_x(Alignment::Center),
        ]
        .spacing(theme::S3)
        .align_x(Alignment::Center),
    )
    .padding(theme::S7)
    .center(Length::Fill)
    .into()
}

fn list<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let b = &app.queue.board;
    let sort = app.settings.queue_sort;
    let lines = lines(&b.items, sort);
    let groups = match sort {
        QueueSort::ByMaterial => material_groups(&b.items),
        QueueSort::InOrder => Vec::new(),
    };
    let (scroll_y, height) = app.queue.drawer.scroll;
    let (range, above) = visible_lines(&lines, scroll_y, height);
    let below = lines_height(lines.get(range.end..).unwrap_or_default());

    let mut rows = column![Space::new().height(above)].width(Length::Fill);
    for line in lines.get(range).unwrap_or_default() {
        rows = rows.push(match line {
            Line::Heading(g) => match groups.get(*g) {
                Some(group) => heading(p, group),
                None => Space::new().height(HEADING_HEIGHT).into(),
            },
            Line::Item(i) => match b.items.get(*i) {
                Some(item) => entry(app, p, item, sort),
                None => Space::new().height(ROW_HEIGHT).into(),
            },
        });
    }
    rows = rows.push(Space::new().height(below));

    // Where a row or card will land: a line in the gap.
    let slot = b
        .drag
        .and_then(|d| d.slot)
        .or_else(|| app.queue.drawer.card.as_ref().and_then(|c| c.slot));
    let rows: Element<'a, Message> = match slot {
        Some(slot) => stack![
            rows,
            column![
                Space::new().height((slot as f32 * ROW_HEIGHT - 1.0).max(0.0)),
                container(Space::new().width(Length::Fill).height(2)).style(move |_| {
                    container::Style {
                        background: Some(p.t.accent.into()),
                        ..container::Style::default()
                    }
                }),
            ]
            .width(Length::Fill),
        ]
        .into(),
        None => rows.into(),
    };
    let rows: Element<'a, Message> = if dragging(app) {
        mouse_area(rows)
            .on_move(|pt| dm(DrawerMsg::Over(pt.y)))
            .on_exit(dm(DrawerMsg::LeaveRows))
            .into()
    } else {
        rows
    };

    let hint = container(
        text(t("drawer-hint"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
    )
    .padding([theme::S5, PAD_X]);

    let body = scrollable(column![rows, hint].width(Length::Fill))
        .width(Length::Fill)
        .height(Length::Fill)
        .on_scroll(|v| {
            dm(DrawerMsg::Scrolled(
                v.absolute_offset().y,
                v.bounds().height,
            ))
        })
        .direction(super::widgets::slim())
        .style(move |_, s| p.scrollbar(s));
    iced::widget::sensor(body)
        .on_show(|size| dm(DrawerMsg::Scrolled(0.0, size.height)))
        .on_resize(|size| dm(DrawerMsg::Scrolled(0.0, size.height)))
        .into()
}

/// A material's heading By material: its dot, name and totals.
fn heading<'a>(p: Palette, g: &crate::queue_ui::MatGroup) -> Element<'a, Message> {
    let name = g
        .material
        .as_ref()
        .map_or_else(|| t("queue-no-material"), |m| m.label().to_owned());
    let ramp = printdex_core::preview_ramp(g.material.clone());
    container(
        row![
            container(Space::new())
                .width(7)
                .height(7)
                .style(move |_| p.material_dot(ramp)),
            text(name)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_STRONG)
                .color(p.n.ink),
            text(group_text(g))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
    .height(HEADING_HEIGHT)
    .padding([0.0, PAD_X])
    .align_y(Alignment::End)
    .clip(true)
    .into()
}

fn entry<'a>(
    app: &'a App,
    p: Palette,
    item: &'a QueueItem,
    sort: QueueSort,
) -> Element<'a, Message> {
    let id = item.entry.model;
    let b = &app.queue.board;
    let dragged = b.drag.is_some_and(|d| d.model == id);
    let p = if dragged { p.faded(0.5) } else { p };
    let hovered = app.hovered == Some(id) && !dragging(app);

    // Only In order has an order to drag.
    let handle: Element<'a, Message> = if sort == QueueSort::InOrder {
        with_tip(
            p,
            mouse_area(
                container(icons::icon(Icon::Grip, theme::ICON_DENSE, p.n.ink_3))
                    .width(HANDLE_W)
                    .height(ROW_HEIGHT - 1.0)
                    .align_y(Alignment::Center),
            )
            .on_press(PageMsg::DragStart(id).into())
            .interaction(iced::mouse::Interaction::Grab),
            t("queue-drag-tip"),
        )
    } else {
        Space::new().width(HANDLE_W).into()
    };

    let mut name_row = row![
        text(item.hit.name.clone())
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink)
            .wrapping(text::Wrapping::None),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(n) = item.hit.number {
        name_row = name_row.push(
            text(format_number(n))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        );
    }
    if let Some(badge) = super::queue::reach_badge(p, item) {
        name_row = name_row.push(badge);
    }
    let name = column![
        container(name_row).clip(true),
        container(
            text(crate::drawer::sub_line(item))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        )
        .clip(true),
    ]
    .spacing(theme::S1)
    .width(Length::Fill);

    let mut content = row![
        handle,
        text(item.place.to_string())
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .width(PLACE_W),
        super::queue::thumb(app, p, item, THUMB_W, THUMB_H),
        name,
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if hovered {
        content = content.push(with_tip(
            p,
            button(icons::icon(Icon::Close, theme::ICON_DENSE, p.n.ink_2))
                .padding([5.0, theme::S2])
                .style(move |_, s| p.button_ghost(s))
                .on_press(PageMsg::Remove(id).into()),
            t("drawer-remove"),
        ));
    }

    let cell = container(content)
        .height(ROW_HEIGHT - 1.0)
        .padding(Padding {
            left: theme::S3,
            right: theme::S4,
            ..Padding::ZERO
        })
        .align_y(Alignment::Center)
        .clip(true);
    // A model just put on the queue: its slot opens, then the row fades
    // in wearing the accent ring for a moment, like a new print-log entry.
    let (slot, fade, ring) = app.motion.arrival(id);
    let ring = ring * fade;
    let cell = cell.style(move |_| p.list_row_look(0.0, ring, hovered));
    let row = mouse_area(column![cell, widgets::hairline(p)])
        .on_double_click(Message::OpenModel(id))
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None));
    if fade < 1.0 {
        // Out of the drawer's own surface, not the window ground.
        super::anim::grow(super::anim::veil(row, p.t.surface, 1.0 - fade), slot)
    } else {
        row.into()
    }
}

/// "Open full page" and "Log #1".
fn footer<'a>(app: &'a App, p: Palette) -> Element<'a, Message> {
    let first = app.queue.board.items.first();
    let can_log = first.is_some_and(files_ok);
    let open = button(
        container(text(t("drawer-open-page")).size(theme::SIZE_BODY)).center_x(Length::Fill),
    )
    .width(Length::Fill)
    .height(theme::CONTROL_HEIGHT)
    .padding([7.0, theme::S4])
    .style(move |_, s| p.button_secondary(s))
    .on_press(dm(DrawerMsg::OpenPage));
    let log = button(
        container(
            row![
                icons::icon(
                    Icon::LogPrint,
                    theme::ICON_DENSE,
                    if can_log { p.t.on_primary } else { p.n.ink_3 }
                ),
                text(t("drawer-log-first")).size(theme::SIZE_BODY),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        )
        .center_x(Length::Fill),
    )
    .width(Length::Fill)
    .height(theme::CONTROL_HEIGHT)
    .padding([7.0, theme::S4])
    .style(move |_, s| p.button_primary(s))
    .on_press_maybe(can_log.then(|| dm(DrawerMsg::LogFirst)));
    let log: Element<'a, Message> = match first {
        Some(item) => with_tip(
            p,
            log,
            t_args(
                "drawer-log-tip",
                &[("name", Arg::str(item.hit.name.clone()))],
            ),
        ),
        None => log.into(),
    };
    container(row![open, log].spacing(theme::S4))
        .padding([theme::S5, PAD_X])
        .into()
}

/// The card being dragged, under the pointer: its name, or how many
/// picked models it carries. Laid over the whole window.
pub fn ghost(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    let c = app.queue.drawer.card.as_ref().filter(|c| c.active)?;
    let label = if c.picked > 0 {
        t_args(
            "drawer-drag-many",
            &[
                ("count", Arg::count(c.picked as u64)),
                ("n", Arg::str(crate::format::group(c.picked as u64))),
            ],
        )
    } else {
        app.search
            .card_of(c.model)
            .map(|h| h.name.clone())
            .unwrap_or_default()
    };
    let icon = if c.over { Icon::ListPlus } else { Icon::Move };
    let chip = container(
        row![
            icons::icon(icon, theme::ICON_DENSE, p.n.ink_2),
            text(label)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_STRONG)
                .color(p.n.ink)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
    .padding([theme::S3, theme::S4])
    .max_width(260)
    .clip(true)
    .style(move |_| p.tooltip());
    Some(
        pin(chip)
            .x(c.at.x + 14.0)
            .y(c.at.y + 14.0)
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
    )
}
