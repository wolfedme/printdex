//! List mode: one pane, a fixed header and virtualized 44px rows.

use iced::widget::{Space, column, container, mouse_area, row, scrollable, text};
use iced::{Alignment, Element, Length};
use printdex_core::{ModelHit, ModelId, ThumbTarget, format_number};

use super::preview::{Look, preview};
use super::widgets::date;
use crate::app::{App, GRID_PAD_X, GRID_PAD_Y, GridViewport, Message, grid_id};
use crate::format::{group, parent_path};
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::list::{HEADER_HEIGHT, ROW_HEIGHT};
use crate::sections::LayoutRow;
use crate::theme::{self, Palette};

const THUMB_COLUMN: f32 = 64.0;
const PARTS_COLUMN: f32 = 72.0;
const NUMBER_COLUMN: f32 = 64.0;
/// Wide enough for the star and Queue buttons that show here on hover.
const ADDED_COLUMN: f32 = super::queue_popover::ACTIONS_WIDTH;
const STATUS_COLUMN: f32 = 200.0;

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let layout = app.layout();
    let vp = app.grid_viewport();
    let visible = layout.visible(vp.offset, vp.height);

    let mut rows = column![Space::new().height(layout.top(visible.start))];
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
            rows = rows.push(Space::new().height(gap));
        }
        match r {
            LayoutRow::Heading(s) => {
                if let Some(section) = app.search.sections.get(*s) {
                    let folded = app.folded.contains(&section.key);
                    rows = rows.push(
                        container(super::section_heading::view(app, p, section, folded))
                            .padding([0.0, theme::S5]),
                    );
                }
            }
            LayoutRow::Items { section, items } => {
                for i in items.clone() {
                    let row = match (app.search.card(i), app.search.id(i)) {
                        (Some(hit), _) => list_row(app, p, hit),
                        (None, Some(id)) => placeholder_row(app, p, id),
                        (None, None) => continue,
                    };
                    rows = rows.push(super::grid::unfolding(app, p, *section, i, 1, row));
                }
            }
        }
    }
    rows = rows.push(Space::new().height(layout.height() - layout.top(visible.end)));

    let header = container(
        row![
            Space::new().width(THUMB_COLUMN - theme::S5),
            heading(p, t("list-name")).width(Length::FillPortion(3)),
            heading(p, "№".to_owned()).width(NUMBER_COLUMN),
            heading(p, t("list-folder")).width(Length::FillPortion(3)),
            heading(p, t("list-parts")).width(PARTS_COLUMN),
            heading(p, t("list-last-print")).width(STATUS_COLUMN),
            heading(p, t("list-added")).width(ADDED_COLUMN),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::Center),
    )
    .height(HEADER_HEIGHT)
    .padding([0.0, theme::S5])
    .align_y(Alignment::Center);

    let body = scrollable(rows.width(Length::Fill))
        .id(grid_id())
        .width(Length::Fill)
        .height(Length::Fill)
        .on_scroll(|v| {
            Message::Scrolled(GridViewport {
                offset: v.absolute_offset().y,
                height: v.bounds().height,
            })
        })
        .direction(super::widgets::slim())
        .style(move |_, status| p.scrollbar(status));

    container(
        container(column![header, super::widgets::hairline(p), body])
            .clip(true)
            .style(move |_| p.pane(false, false)),
    )
    .padding([GRID_PAD_Y, GRID_PAD_X])
    .into()
}

fn heading<'a>(p: Palette, label: String) -> iced::widget::Text<'a> {
    text(label.to_uppercase())
        .size(theme::SIZE_GROUP)
        .font(theme::FONT_STRONG)
        .color(p.n.ink_3)
}

fn list_row<'a>(app: &'a App, p: Palette, hit: &ModelHit) -> Element<'a, Message> {
    // Same split as the grid: wash and check for picked rows, the ring
    // alone for the keyboard cursor while several are picked.
    let picking = !app.files.picked.is_empty();
    let picked = picking && app.picked(hit.id);
    let (wash, ring) = if picking {
        (
            f32::from(u8::from(picked)),
            f32::from(u8::from(app.selected == Some(hit.id))),
        )
    } else {
        (app.motion.selection(hit.id, app.selected), 0.0)
    };
    let hovered = app.hovered == Some(hit.id);
    let id = hit.id;
    let material = hit.preview_material;
    let well = container(preview(
        app,
        p,
        ThumbTarget::Model(hit.id),
        Look::still(40.0 - 2.0 * theme::S2, 32.0 - 2.0 * theme::S2),
    ))
    .padding(theme::S2)
    .width(40)
    .height(32)
    .style(move |_| p.material_well(material));
    let mut thumb = iced::widget::stack![well];
    // The checkbox covers the thumbnail, so only picked rows and the one
    // hovered or under the cursor show it.
    let check = if picked {
        1.0
    } else {
        super::queue_popover::actions_shown(app, id)
    };
    thumb = thumb.push(if check > 0.0 {
        container(
            super::widgets::pick_box(p.faded(check), id, picked)
                .width(40)
                .height(32)
                .padding([6, 10]),
        )
    } else {
        container(Space::new())
    });
    let thumb = container(thumb).width(THUMB_COLUMN - theme::S5);
    let content = row![
        thumb,
        name_cell(p, hit),
        text(hit.number.map(format_number).unwrap_or_default())
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .wrapping(text::Wrapping::None)
            .width(NUMBER_COLUMN),
        container({
            // The folder opens in the library; root models have none.
            let folder = parent_path(&hit.rel_path);
            let label = text(folder.to_owned())
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None);
            let cell: iced::Element<'_, Message> = if folder.is_empty() {
                label.into()
            } else {
                mouse_area(label)
                    .on_press(Message::SelectScope(printdex_core::Scope::Folder(
                        hit.library_id,
                        folder.to_owned(),
                    )))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .into()
            };
            cell
        })
        .clip(true)
        .width(Length::FillPortion(3)),
        text(group(u64::from(hit.part_count)))
            .size(theme::SIZE_BODY)
            .font(theme::FONT_MEDIUM)
            .width(PARTS_COLUMN),
        container(super::prints::status_line(p, hit.last_print.as_ref()))
            .width(STATUS_COLUMN)
            .clip(true),
        // While hovered or under the cursor: the star and Queue buttons.
        {
            let shown = super::queue_popover::actions_shown(app, hit.id);
            let cell: Element<'a, Message> = if shown > 0.0 {
                super::queue_popover::actions(app, p.faded(shown), hit)
            } else {
                text(date(hit.created_at))
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink_2)
                    .into()
            };
            container(cell).width(ADDED_COLUMN)
        },
    ]
    .spacing(theme::S5)
    .align_y(Alignment::Center);

    let cell = container(content)
        .height(ROW_HEIGHT - 1.0)
        .padding([0.0, theme::S5])
        .align_y(Alignment::Center)
        .clip(true)
        .style(move |_| p.list_row_look(wash, ring, hovered));

    // As on the grid's cards: a click opens the model when it is let go.
    mouse_area(column![cell, super::widgets::hairline(p)])
        .on_press(Message::Select(id))
        .on_release(Message::Released(id))
        .interaction(iced::mouse::Interaction::Pointer)
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None))
        .into()
}

/// A row whose facts are still being read: its thumbnail only.
fn placeholder_row<'a>(app: &'a App, p: Palette, id: ModelId) -> Element<'a, Message> {
    let picking = !app.files.picked.is_empty();
    let (wash, ring) = if picking {
        (
            f32::from(u8::from(app.picked(id))),
            f32::from(u8::from(app.selected == Some(id))),
        )
    } else {
        (app.motion.selection(id, app.selected), 0.0)
    };
    let hovered = app.hovered == Some(id);
    let well = container(preview(
        app,
        p,
        ThumbTarget::Model(id),
        Look::still(40.0 - 2.0 * theme::S2, 32.0 - 2.0 * theme::S2),
    ))
    .padding(theme::S2)
    .width(40)
    .height(32)
    .style(move |_| p.material_well(printdex_render::Material::Unknown));
    let cell = container(row![container(well).width(THUMB_COLUMN - theme::S5)])
        .height(ROW_HEIGHT - 1.0)
        .width(Length::Fill)
        .padding([0.0, theme::S5])
        .align_y(Alignment::Center)
        .clip(true)
        .style(move |_| p.list_row_look(wash, ring, hovered));
    mouse_area(column![cell, super::widgets::hairline(p)])
        .on_press(Message::Select(id))
        .on_release(Message::Released(id))
        .interaction(iced::mouse::Interaction::Pointer)
        .on_enter(Message::Hover(Some(id)))
        .on_exit(Message::Hover(None))
        .into()
}

/// The name, then the queue badge (list icon and place) and a favourite's
/// star. The badge sits after the name so names line up whether queued or
/// not. The star and Queue buttons show in the Added column instead, so
/// hovering never cuts the name shorter.
fn name_cell<'a>(p: Palette, hit: &ModelHit) -> Element<'a, Message> {
    let mut r = row![
        container(
            text(hit.name.clone())
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG)
                .wrapping(text::Wrapping::None),
        )
        .clip(true)
        .width(Length::Fill)
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(place) = hit.queue_place {
        r = r.push(
            row![
                icons::icon(Icon::List, theme::ICON_DENSE, p.n.ink_2),
                text(super::queue_popover::place_text(place))
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_2)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(theme::S2)
            .align_y(Alignment::Center),
        );
    }
    if hit.favourite {
        r = r.push(super::queue_popover::rest_star(p, theme::ICON_DENSE));
    }
    container(r).width(Length::FillPortion(3)).into()
}
