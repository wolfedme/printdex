//! The virtualized model grid: only visible rows get widgets.

use iced::widget::{Space, column, container, mouse_area, row, scrollable, stack, text};
use iced::{Alignment, Element, Length};
use printdex_core::{ModelHit, ModelId, ThumbTarget, format_number};

use crate::app::{App, GRID_PAD_X, GRID_PAD_Y, GridViewport, Message, grid_id};
use crate::format::{group, parent_path};
use crate::grid::{
    CHIP_LINE, COLUMN_GAP, GridMetrics, NAME_BLOCK, NAME_LINE, PANE_PADDING, ROW_GAP, STATUS_LINE,
};
use crate::i18n::{Arg, t_args};
use crate::icons::{self, Icon};
use crate::sections::LayoutRow;
use crate::theme::{self, Palette};

use super::preview::{Look, preview};
use super::widgets::{ellipsize, text_width};

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let m = app.metrics();
    let layout = app.layout();
    let vp = app.grid_viewport();
    let visible = layout.visible(vp.offset - GRID_PAD_Y, vp.height);

    let mut col = column![Space::new().height(GRID_PAD_Y + layout.top(visible.start))];
    for (n, r) in layout
        .rows()
        .get(visible.clone())
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        // The space before a later section (the first row's is in the
        // spacer above).
        let gap = layout.gap_before(visible.start + n);
        if n > 0 && gap > 0.0 {
            col = col.push(Space::new().height(gap));
        }
        match r {
            LayoutRow::Heading(s) => {
                if let Some(section) = app.search.sections.get(*s) {
                    let folded = app.folded.contains(&section.key);
                    col = col.push(super::section_heading::view(app, p, section, folded));
                }
            }
            LayoutRow::Items { section, items } => {
                let mut panes = row![].spacing(COLUMN_GAP);
                for i in items.clone() {
                    panes = panes.push(match app.search.card(i) {
                        Some(hit) => pane(app, p, &m, hit),
                        None => match app.search.id(i) {
                            Some(id) => placeholder(app, p, &m, id),
                            None => Space::new().into(),
                        },
                    });
                }
                let panes = container(panes)
                    .height(m.stride())
                    .align_y(Alignment::Start);
                col = col.push(unfolding(app, p, *section, items.start, m.columns, panes));
            }
        }
    }
    let below = layout.height() - layout.top(visible.end);
    col = col.push(Space::new().height((below - ROW_GAP).max(0.0) + GRID_PAD_Y));

    scrollable(
        container(col)
            .padding([0.0, GRID_PAD_X])
            .width(Length::Fill),
    )
    .id(grid_id())
    .width(Length::Fill)
    .height(Length::Fill)
    .on_scroll(|v| {
        Message::Scrolled(GridViewport {
            offset: v.absolute_offset().y,
            height: v.bounds().height,
        })
    })
    .style(move |_, status| p.scrollbar(status))
    .into()
}

/// The card's preview well and the layers over it. Every layer is always
/// there (empty or faded out), so the layers keep their place in the stack
/// and their widget state whatever shows.
fn well<'a>(
    app: &'a App,
    p: Palette,
    m: &GridMetrics,
    hit: &ModelHit,
    picked: bool,
) -> iced::widget::Stack<'a, Message> {
    let motion = &app.motion;
    let material = hit.preview_material;
    let inner_w = (m.pane_width - 2.0 * PANE_PADDING - 2.0 * theme::S5).max(0.0);
    let inner_h = (m.well_height - 2.0 * theme::S5).max(0.0);

    let mut well = stack![
        container(preview(
            app,
            p,
            ThumbTarget::Model(hit.id),
            Look {
                lift: motion.lift(hit.id),
                shadow: motion.shadow_scale(hit.id),
                ..Look::still(inner_w, inner_h).labelled()
            },
        ))
        .padding(theme::S5)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| p.material_well(material)),
    ]
    .width(Length::Fill)
    .height(m.well_height);
    let shown = super::queue_popover::actions_shown(app, hit.id);
    // Top left: the checkbox, while hovered, under the cursor, or while
    // anything is picked. It shares its middle line with the buttons.
    let check = if app.files.picked.is_empty() {
        shown
    } else {
        1.0
    };
    well = well.push(if check > 0.0 {
        container(
            super::widgets::pick_box(p.faded(check), hit.id, picked)
                .width(theme::CONTROL_SMALL)
                .height(theme::CONTROL_SMALL),
        )
        .padding(theme::S3)
    } else {
        container(Space::new())
    });
    // Bottom left: the queue pill, then the parts count.
    let mut tags = row![].spacing(theme::S2).align_y(Alignment::Center);
    if let Some(place) = hit.queue_place {
        tags = tags.push(super::queue_popover::pill(p, place));
    }
    if hit.part_count > 1 {
        let n = u64::from(hit.part_count);
        tags = tags.push(
            container(
                row![
                    icons::icon(Icon::Layers, theme::ICON_CHIP, p.n.ink_2),
                    text(t_args(
                        "pane-parts",
                        &[("count", Arg::count(n)), ("n", Arg::str(group(n)))],
                    ))
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_MEDIUM)
                    .wrapping(text::Wrapping::None),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
            )
            .padding([1.0, 7.0])
            .style(move |_| p.chip()),
        );
    }
    well = well.push(
        container(tags)
            .padding(theme::S3)
            .height(Length::Fill)
            .align_y(Alignment::End),
    );
    // Top right: a favourite's star at rest; the star and Queue buttons
    // fade in over it while hovered or under the cursor. The card keeps
    // its size either way.
    let top_right = |e: Element<'a, Message>| {
        container(e)
            .padding(theme::S3)
            .width(Length::Fill)
            .align_x(Alignment::End)
    };
    well = well.push(if hit.favourite {
        top_right(
            container(super::queue_popover::rest_star(
                p.faded((1.0 - shown).max(0.0)),
                theme::ICON,
            ))
            .center(theme::CONTROL_SMALL)
            .into(),
        )
    } else {
        top_right(Space::new().into())
    });
    // Always a layer, so the ones above keep their place in the stack.
    well = well.push(if shown > 0.0 {
        top_right(super::queue_popover::actions(app, p.faded(shown), hit))
    } else {
        top_right(Space::new().into())
    });

    well
}

fn pane<'a>(app: &'a App, p: Palette, m: &GridMetrics, hit: &ModelHit) -> Element<'a, Message> {
    let hovered = app.hovered == Some(hit.id);
    let motion = &app.motion;
    // One model selected: wash and ring together. Several picked: the
    // wash and a check mark show what's picked, the ring alone shows the
    // keyboard cursor (DESIGN.md "Model pane").
    let picking = !app.files.picked.is_empty();
    let picked = picking && app.picked(hit.id);
    let (wash, ring) = if picking {
        (
            f32::from(u8::from(picked)),
            f32::from(u8::from(app.selected == Some(hit.id))),
        )
    } else {
        let s = motion.selection(hit.id, app.selected);
        (s, s)
    };
    let well = well(app, p, m, hit, picked);

    // The name on top, the last print under it, and a bottom line that
    // sits at the same height on every card: chips or folder on the left,
    // the number on the right. The number stays off the name's line, where
    // long names ran into it.
    let inner = m.pane_width - 2.0 * PANE_PADDING;
    let folder = parent_path(&hit.rel_path);
    let named = |name: String| {
        text(name)
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .line_height(text::LineHeight::Absolute(NAME_LINE.into()))
            .width(Length::Fill)
    };
    let head: Element<'a, Message> = if let Some(last) = &hit.last_print {
        // One line over the last print: a longer name is cut, and shows
        // whole in its tip.
        let short = ellipsize(&hit.name, theme::SIZE_BODY, theme::FONT_STRONG, inner);
        let cut = short != hit.name;
        let line = named(short).wrapping(text::Wrapping::None);
        let line: Element<'a, Message> = if cut {
            super::widgets::with_tip(p, line, hit.name.clone())
        } else {
            line.into()
        };
        column![
            line,
            container(super::prints::status_line(p, Some(last)))
                .height(STATUS_LINE)
                .align_y(Alignment::Center)
                .clip(true),
        ]
        .spacing(theme::S2)
        .into()
    } else {
        // Names without spaces break inside the word when they must.
        container(named(hit.name.clone()).wrapping(text::Wrapping::WordOrGlyph))
            .max_height(2.0 * NAME_LINE)
            .clip(true)
            .into()
    };
    let number = hit.number.map(format_number).unwrap_or_default();
    let number_w = text_width(&number, theme::SIZE_DATA, theme::FONT_DATA);
    let meta = super::prints::card_chips(p, hit, !app.search.query.filter.fits_on.is_empty())
        .unwrap_or_else(|| {
            // A folder is a word, not measured data: Figtree, not mono.
            // Models at the library root have no folder to show.
            if folder.is_empty() {
                return Space::new().into();
            }
            let room = inner - number_w - theme::S3 - theme::ICON_CHIP - theme::S2;
            // The folder opens in the library: the press goes to it, not
            // the card.
            mouse_area(
                row![
                    icons::icon(Icon::Folder, theme::ICON_CHIP, p.n.ink_3),
                    text(ellipsize(
                        folder,
                        theme::SIZE_CAPTION,
                        theme::FONT_BODY,
                        room
                    ))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_3)
                    .wrapping(text::Wrapping::None),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
            )
            .on_press(Message::SelectScope(printdex_core::Scope::Folder(
                hit.library_id,
                folder.to_owned(),
            )))
            .interaction(iced::mouse::Interaction::Pointer)
            .into()
        });
    let foot = row![
        container(meta).width(Length::Fill).clip(true),
        text(number)
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .wrapping(text::Wrapping::None),
    ]
    .spacing(theme::S3)
    .height(CHIP_LINE)
    .align_y(Alignment::Center);
    let body = column![
        well,
        column![container(head).height(NAME_BLOCK), foot].spacing(theme::S2)
    ]
    .spacing(theme::S4);

    let id = hit.id;
    let card = container(body)
        .padding(theme::S4)
        .width(m.pane_width)
        .height(m.row_height)
        .clip(true)
        .style(move |_| p.pane_look(wash, ring, hovered));
    let card = container(card).padding(iced::Padding {
        top: motion.sink(id),
        ..iced::Padding::ZERO
    });

    // Buttons inside take their own presses; any other click opens the
    // model when it is let go, so a press can still become a drag.
    mouse_area(card)
        .on_press(Message::Select(id))
        .on_release(Message::Released(id))
        .interaction(iced::mouse::Interaction::Pointer)
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None))
        .into()
}

/// A card whose facts are still being read (see `search::PAGE`): the
/// pane and its preview, no text yet. Selects and opens like a card.
fn placeholder<'a>(app: &'a App, p: Palette, m: &GridMetrics, id: ModelId) -> Element<'a, Message> {
    let picking = !app.files.picked.is_empty();
    let (wash, ring) = if picking {
        (
            f32::from(u8::from(app.picked(id))),
            f32::from(u8::from(app.selected == Some(id))),
        )
    } else {
        let s = app.motion.selection(id, app.selected);
        (s, s)
    };
    let hovered = app.hovered == Some(id);
    let inner_w = (m.pane_width - 2.0 * PANE_PADDING - 2.0 * theme::S5).max(0.0);
    let inner_h = (m.well_height - 2.0 * theme::S5).max(0.0);
    let well = container(preview(
        app,
        p,
        ThumbTarget::Model(id),
        Look::still(inner_w, inner_h),
    ))
    .padding(theme::S5)
    .width(Length::Fill)
    .height(m.well_height)
    .style(move |_| p.material_well(printdex_render::Material::Unknown));
    let card = container(column![well])
        .padding(theme::S4)
        .width(m.pane_width)
        .height(m.row_height)
        .clip(true)
        .style(move |_| p.pane_look(wash, ring, hovered));
    mouse_area(card)
        .on_press(Message::Select(id))
        .on_release(Message::Released(id))
        .interaction(iced::mouse::Interaction::Pointer)
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None))
        .into()
}

/// A row of section `section` whose first hit is `first`: when the section
/// was just unfolded, its rows come up out of the ground one after another.
pub(super) fn unfolding<'a>(
    app: &'a App,
    p: Palette,
    section: usize,
    first: usize,
    per_row: usize,
    row: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    let Some(s) = app.search.sections.get(section) else {
        return row.into();
    };
    let n = first.saturating_sub(s.start) / per_row.max(1);
    let shown = app.motion.unfolded_row(&s.key, n);
    if shown >= 1.0 {
        row.into()
    } else {
        super::anim::veil(row, p.t.ground, 1.0 - shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{app, deliver, hit};
    use crate::queue_ui::Qu;
    use iced::advanced::Widget;

    /// How many layers a card's well has.
    fn layers(a: &App, hit: &ModelHit, picked: bool) -> usize {
        let m = GridMetrics::for_width(1008.0);
        let p = a.palette();
        let w = well(a, p, &m, hit, picked);
        Widget::<Message, iced::Theme, iced::Renderer>::children(&w).len()
    }

    #[test]
    fn card_layers_stay_put_whatever_shows() {
        let mut a = app();
        let mut h = hit("a");
        h.favourite = true;
        h.queue_place = Some(2);
        let id = h.id;
        deliver(&mut a, vec![h.clone()]);
        let idle = layers(&a, &h, false);
        // Picked, and with its buttons and popover showing.
        assert_eq!(layers(&a, &h, true), idle);
        let _ = a.update(Qu::Options(id).into());
        assert!(a.queue.popover.is_some());
        assert_eq!(layers(&a, &h, true), idle);
        let plain = hit("b");
        assert_eq!(layers(&a, &plain, false), idle);
    }
}
