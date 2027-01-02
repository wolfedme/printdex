//! The Filament screen: one shelf per material, each spool drawn side-on
//! as a disc in its own colour whose wound ring shrinks as grams go
//! (filament spools design §7, layout A "Shelf").

use iced::widget::{Space, column, container, row, scrollable, svg, text, text_input};
use iced::{Alignment, Color, Element, Length, Padding};
use printdex_core::filament::{StockRule, format_spool_number};
use printdex_core::{EventKind, FilamentView, Material, SpoolEvent, SpoolView};

use super::focus::button;
use super::widgets::{self, ghost_icon, segmented};
use crate::app::{App, Message};
use crate::filament_ui::{
    AdjustForm, FilamentForm, FilamentInput, FilamentUi, Fx, Panel, RuleKind, SpoolForm, Target,
    WeighForm, panel_input_id,
};
use crate::format::{group, weight};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::Motion;
use crate::theme::{self, Palette};

const DISC: f32 = 76.0;
const SPOOL_WIDTH: f32 = 104.0;
/// Forms stay a readable width on the full-width page.
const PANEL_MAX: f32 = 760.0;
const FIELD_NARROW: f32 = 120.0;

fn fx(m: Fx) -> Message {
    Message::Filament(m)
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let ui = &app.filament;
    let mut body = column![].spacing(theme::S6);
    if let Some(e) = &ui.error {
        body = body.push(
            container(text(e.clone()).size(theme::SIZE_BODY))
                .padding([theme::S3, theme::S5])
                .width(Length::Fill)
                .style(move |_| p.error_line()),
        );
    }
    match &ui.panel {
        Some(Panel::Filament(form)) => {
            body = body.push(filament_form(p, form));
        }
        Some(Panel::ConfirmDelete(Target::Filament(id))) => {
            if let Some(f) = ui.drawer.iter().find(|f| f.filament.id == *id) {
                body = body.push(confirm(
                    p,
                    t_args(
                        "filament-delete-filament-confirm",
                        &[
                            ("name", Arg::str(f.filament.display_name())),
                            ("n", Arg::count(f.spools.len() as u64)),
                        ],
                    ),
                ));
            }
        }
        _ => {}
    }
    let shown = ui.shown();
    let nothing_shown = shown.is_empty();
    if ui.loaded && ui.drawer.is_empty() {
        if !matches!(ui.panel, Some(Panel::Filament(_))) {
            body = body.push(empty_drawer(p));
        }
    } else {
        if ui.low_count() > 0 {
            body = body.push(low_band(ui, p));
        }
        if shown.is_empty() && ui.loaded {
            body = body.push(no_match(p));
        }
        let room = app.window.width - theme::SIDEBAR_WIDTH - 1.0 - 2.0 * theme::S7;
        for line in shelf_lines(shown, room) {
            body = body.push(shelf_line(ui, &app.motion, p, line, room));
        }
        let used_up = ui.used_up_count();
        if used_up > 0 {
            body = body.push(
                button(
                    text(if ui.show_used_up {
                        t("filament-hide-used-up")
                    } else {
                        t_args(
                            "filament-show-used-up",
                            &[("n", Arg::count(used_up as u64))],
                        )
                    })
                    .size(theme::SIZE_CAPTION),
                )
                .padding([4.0, theme::S4])
                .style(move |_, s| p.button_ghost(s))
                .on_press(fx(Fx::ShowUsedUp(!ui.show_used_up))),
            );
        }
    }

    // A screen whose only content is an empty state centres it in the
    // pane, like the library's empty states; anything else scrolls.
    let lone = ui.loaded && ui.error.is_none() && ui.panel.is_none();
    let content: Element<'_, Message> = if lone && ui.drawer.is_empty() {
        widgets::centered_empty(empty_drawer(p))
    } else if lone && nothing_shown && ui.low_count() == 0 && ui.used_up_count() == 0 {
        widgets::centered_empty(no_match(p))
    } else {
        scrollable(container(body).width(Length::Fill).padding(theme::S7))
            .height(Length::Fill)
            .direction(super::widgets::slim())
            .style(move |_, s| p.scrollbar(s))
            .into()
    };

    column![
        toolbar(ui, p),
        widgets::hairline(p),
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| p.ground()),
    ]
    .into()
}

fn toolbar<'a>(ui: &'a FilamentUi, p: Palette) -> Element<'a, Message> {
    let search = container(iced::widget::stack![
        text_input(&t("filament-search"), &ui.query)
            .on_input(|s| fx(Fx::Search(s)))
            .size(theme::SIZE_BODY)
            .padding(Padding {
                top: 7.0,
                bottom: 7.0,
                left: 10.0 + theme::ICON + theme::S4,
                right: 10.0,
            })
            .style(move |_, s| p.search_field(s)),
        container(icons::icon(Icon::Search, theme::ICON, p.n.ink_3))
            .padding(Padding {
                left: 10.0,
                ..Padding::ZERO
            })
            .height(Length::Fill)
            .align_y(Alignment::Center),
    ])
    .width(240);

    let mut chips = row![].spacing(theme::S3).align_y(Alignment::Center);
    let materials = ui.materials();
    if materials.len() > 1 {
        chips = chips.push(material_chip(
            p,
            t("filament-all"),
            None,
            ui.material.is_none(),
        ));
        for m in materials {
            let on = ui.material.as_deref() == Some(m.as_str());
            chips = chips.push(material_chip(p, m.clone(), Some(m), on));
        }
    }

    // The empty drawer has its own button; one is enough.
    let new_button: Element<'a, Message> = if ui.loaded && ui.drawer.is_empty() {
        Space::new().into()
    } else {
        button(
            row![
                icons::icon(Icon::Plus, theme::ICON, p.t.on_primary),
                text(t("filament-new")).size(theme::SIZE_BODY),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        )
        .height(theme::CONTROL_HEIGHT)
        .padding([7.0, theme::S5])
        .style(move |_, s| p.button_primary(s))
        .on_press(fx(Fx::NewFilament))
        .into()
    };
    super::widgets::page_bar(
        row![
            text(t("filament-title"))
                .size(theme::SIZE_TITLE)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            search,
            chips,
            Space::new().width(Length::Fill),
            new_button,
        ]
        .spacing(theme::S6),
        p,
    )
}

fn material_chip<'a>(
    p: Palette,
    label: String,
    material: Option<String>,
    on: bool,
) -> Element<'a, Message> {
    let mut r = row![].spacing(theme::S3).align_y(Alignment::Center);
    if let Some(m) = material.as_deref().and_then(Material::parse) {
        let ramp = printdex_core::preview_ramp(Some(m));
        r = r.push(container(Space::new().width(8).height(8)).style(move |_| p.material_dot(ramp)));
    }
    r = r.push(
        text(label)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM),
    );
    button(r)
        .padding([3.0, 10.0])
        .style(move |_, s| p.quick_filter(on, s))
        .radius(theme::RADIUS_CHIP)
        .on_press(fx(Fx::Material(material)))
        .into()
}

/// "2 to reorder": one line per filament its stock rule flags.
fn low_band<'a>(ui: &'a FilamentUi, p: Palette) -> Element<'a, Message> {
    let mut lines = column![].spacing(theme::S2);
    for f in ui.low() {
        let why = match f.filament.rule {
            Some(StockRule::Grams(n)) => t_args(
                "filament-low-grams",
                &[
                    ("left", Arg::str(group(f.total_g))),
                    ("rule", Arg::str(group(u64::from(n)))),
                ],
            ),
            Some(StockRule::Spares(n)) => {
                let spares = f.on_hand().filter(|s| !s.spool.opened).count();
                t_args(
                    "filament-low-spares",
                    &[
                        ("n", Arg::count(spares as u64)),
                        ("rule", Arg::count(u64::from(n))),
                    ],
                )
            }
            None => String::new(),
        };
        lines = lines.push(
            row![
                swatch(p, f, 10.0),
                text(f.filament.display_name())
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_MEDIUM)
                    .color(p.n.ink),
                text(why)
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink_2)
                    .width(Length::Fill),
                button(text(t("filament-add-spool")).size(theme::SIZE_CAPTION))
                    .padding([3.0, theme::S4])
                    .style(move |_, st| p.button_secondary(st))
                    .on_press(fx(Fx::AddSpool(f.filament.id))),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
    }
    container(
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.partial),
            column![
                text(t_args(
                    "filament-low-title",
                    &[("n", Arg::count(ui.low_count() as u64))]
                ))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG)
                .color(p.status.partial),
                lines,
            ]
            .spacing(theme::S3),
        ]
        .spacing(theme::S4),
    )
    .padding([theme::S5, theme::S6])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(p.status.partial_soft.into()),
        border: iced::Border {
            radius: theme::RADIUS_CONTROL.into(),
            ..iced::Border::default()
        },
        ..container::Style::default()
    })
    .into()
}

type Rows<'a> = [(&'a FilamentView, Vec<&'a SpoolView>)];

/// A material's name and its filaments with their spools.
type Shelf<'a> = (String, Vec<(&'a FilamentView, Vec<&'a SpoolView>)>);

/// Room for a shelf's heading when it holds one spool.
const SHELF_MIN: f32 = 236.0;
/// A last line that fills less than this share of the page keeps its
/// shelves at their own width instead of stretching them.
const STRETCH_FROM: f32 = 0.7;

/// How wide a shelf is with its spools side by side.
fn shelf_width(rows: &Rows<'_>) -> f32 {
    let n: usize = rows.iter().map(|(_, s)| s.len().max(1)).sum();
    (n as f32 * (SPOOL_WIDTH + theme::S4) - theme::S4 + 2.0 * theme::S6).max(SHELF_MIN)
}

/// Shelves side by side, as many to a line as fit in `room`, in order.
fn shelf_lines(shelves: Vec<Shelf<'_>>, room: f32) -> Vec<Vec<Shelf<'_>>> {
    let mut lines: Vec<Vec<Shelf<'_>>> = Vec::new();
    let mut used = f32::INFINITY;
    for s in shelves {
        let w = shelf_width(&s.1);
        match lines.last_mut() {
            Some(line) if used + theme::S6 + w <= room => {
                used += theme::S6 + w;
                line.push(s);
            }
            _ => {
                used = w;
                lines.push(vec![s]);
            }
        }
    }
    lines
}

/// One line of shelves, and under it the selected spool's details, so
/// picking a spool never moves the spools beside it.
fn shelf_line<'a>(
    ui: &'a FilamentUi,
    m: &Motion,
    p: Palette,
    line: Vec<Shelf<'a>>,
    room: f32,
) -> Element<'a, Message> {
    let gaps = theme::S6 * line.len().saturating_sub(1) as f32;
    let natural: f32 = line.iter().map(|(_, r)| shelf_width(r)).sum::<f32>() + gaps;
    let scale = if natural < room * STRETCH_FROM {
        1.0
    } else {
        ((room - gaps) / (natural - gaps)).max(0.0)
    };
    let mut r = row![].spacing(theme::S6);
    let mut selected = None;
    for (material, rows) in line {
        let width = shelf_width(&rows) * scale;
        let (pane, picked) = shelf(ui, m, p, material, &rows);
        selected = selected.or(picked);
        r = r.push(container(pane).width(width.min(room)));
    }
    let mut col = column![r].spacing(theme::S4);
    if let Some((f, s)) = selected {
        col = col.push(detail_bar(p, m, f, s));
        if let Some(panel) = spool_panel(ui, p, s) {
            col = col.push(panel);
        }
    }
    col.into()
}

/// One material: its heading and its spools in a wrapping row, and the
/// selected spool if it is among them.
fn shelf<'a>(
    ui: &'a FilamentUi,
    m: &Motion,
    p: Palette,
    material: String,
    rows: &Rows<'a>,
) -> (
    Element<'a, Message>,
    Option<(&'a FilamentView, &'a SpoolView)>,
) {
    let count: usize = rows.iter().map(|(_, s)| s.len()).sum();
    let grams: u64 = rows
        .iter()
        .flat_map(|(_, s)| s.iter())
        .filter(|s| s.spool.used_up_at.is_none())
        .map(|s| u64::from(s.remaining_g))
        .sum();
    let mut spools = row![].spacing(theme::S4);
    let mut selected = None;
    for (f, ss) in rows {
        if ss.is_empty() {
            spools = spools.push(no_spools(p, f));
        }
        for s in ss {
            let on = ui.selected == Some(s.spool.id);
            if on {
                selected = Some((*f, *s));
            }
            spools = spools.push(spool_item(p, m, f, s, on));
        }
    }
    let ramp = printdex_core::preview_ramp(Material::parse(&material));
    let col = column![
        row![
            container(Space::new().width(8).height(8)).style(move |_| p.material_dot(ramp)),
            text(material)
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            text(t_args(
                "filament-shelf-sum",
                &[
                    ("n", Arg::count(count as u64)),
                    ("weight", Arg::str(weight(grams)))
                ],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
        spools.wrap().vertical_spacing(theme::S4),
    ]
    .spacing(theme::S5);
    let pane = container(col)
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false));
    (pane.into(), selected)
}

fn spool_item<'a>(
    p: Palette,
    m: &Motion,
    f: &'a FilamentView,
    s: &'a SpoolView,
    on: bool,
) -> Element<'a, Message> {
    let used_up = s.spool.used_up_at.is_some();
    // After a weigh-in or a logged print, the spool winds down to its new
    // weight and the grams count along.
    let grams = shown_grams(m, s);
    let frac = fraction_of(s, grams);
    let grams_color = if used_up {
        p.n.ink_3
    } else if f.low {
        p.status.partial
    } else {
        p.n.ink
    };
    let label = if f.filament.name.trim().is_empty() {
        f.filament.display_name()
    } else {
        f.filament.name.clone()
    };
    // Low stock says so with its icon, not colour alone; an empty spool
    // asks whether it is used up.
    let empty = !used_up && s.remaining_g == 0;
    let grams_text = if empty {
        t("filament-empty-q")
    } else {
        format!("{} g", group(grams))
    };
    let mut grams_line = row![].spacing(theme::S1).align_y(Alignment::Center);
    if f.low && !used_up {
        grams_line = grams_line.push(icons::icon(Icon::Alert, theme::ICON_CHIP, p.status.partial));
    }
    let grams_line = grams_line.push(
        text(grams_text)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_DATA)
            .color(grams_color),
    );
    let content = column![
        disc(p, f, if used_up { 0.0 } else { frac }, DISC),
        grams_line,
        row![
            text(format_spool_number(s.spool.number))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3),
            text(label)
                .size(theme::SIZE_CAPTION)
                .color(if used_up { p.n.ink_3 } else { p.n.ink_2 })
                .wrapping(iced::widget::text::Wrapping::None),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S2)
    .align_x(Alignment::Center);
    button(
        container(content)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .clip(true),
    )
    .width(SPOOL_WIDTH)
    .padding([theme::S4, theme::S3])
    .radius(theme::RADIUS_CONTROL)
    .style(move |_, status| tile_style(p, on, status))
    .on_press(fx(Fx::Select(s.spool.id)))
    .into()
}

/// A filament with no spools on hand: a dashed outline to add one.
fn no_spools<'a>(p: Palette, f: &'a FilamentView) -> Element<'a, Message> {
    let content = column![
        container(icons::icon(Icon::Plus, theme::ICON, p.n.ink_3))
            .width(DISC)
            .height(DISC)
            .center(DISC)
            .style(move |_| container::Style {
                border: iced::Border {
                    color: p.n.rule,
                    width: 1.5,
                    radius: theme::RADIUS_CHIP.into(),
                },
                ..container::Style::default()
            }),
        text(t("filament-no-spools"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
        text(f.filament.display_name())
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2)
            .wrapping(iced::widget::text::Wrapping::None),
    ]
    .spacing(theme::S2)
    .align_x(Alignment::Center);
    button(
        container(content)
            .width(Length::Fill)
            .center_x(Length::Fill)
            .clip(true),
    )
    .width(SPOOL_WIDTH)
    .padding([theme::S4, theme::S3])
    .style(move |_, status| tile_style(p, false, status))
    .on_press(fx(Fx::EditFilament(f.filament.id)))
    .into()
}

fn tile_style(
    p: Palette,
    on: bool,
    status: iced::widget::button::Status,
) -> iced::widget::button::Style {
    use iced::widget::button::Status;
    let hovered = matches!(status, Status::Hovered | Status::Pressed);
    let (bg, border) = if on {
        (
            p.t.accent_soft,
            iced::Border {
                color: p.t.accent,
                width: 2.0,
                radius: theme::RADIUS_CONTROL.into(),
            },
        )
    } else {
        (
            if hovered {
                p.n.rule_soft
            } else {
                Color::TRANSPARENT
            },
            iced::Border {
                radius: theme::RADIUS_CONTROL.into(),
                ..iced::Border::default()
            },
        )
    };
    iced::widget::button::Style {
        background: Some(bg.into()),
        text_color: p.n.ink,
        border,
        ..iced::widget::button::Style::default()
    }
}

/// The filament's colour, or its material's when it has none.
fn filament_rgb(f: &FilamentView) -> [u8; 3] {
    f.filament.color.unwrap_or_else(|| {
        printdex_core::preview_ramp(Some(f.filament.material.clone()))
            .ramp()
            .side
    })
}

/// How full a spool is, 0 to 1, for drawing.
/// How full spool `s` looks with `grams` left on it.
fn fraction_of(s: &SpoolView, grams: u64) -> f32 {
    if s.spool.net_g == 0 || s.spool.used_up_at.is_some() {
        return 0.0;
    }
    #[expect(clippy::cast_precision_loss, reason = "a fraction for drawing")]
    let r = grams as f32 / s.spool.net_g as f32;
    r.clamp(0.0, 1.0)
}

/// The grams spool `s` shows now: its weight, or on the way to it.
fn shown_grams(m: &Motion, s: &SpoolView) -> u64 {
    let to = f64::from(s.remaining_g);
    let v = m.value(spool_key(s.spool.id), to).round().max(0.0);
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "between two u32 weights"
    )]
    let g = v as u64;
    g
}

/// The key the spool's grams ease under.
fn spool_key(id: printdex_core::SpoolId) -> u64 {
    crate::motion::value_key("spool", id)
}

fn swatch<'a>(p: Palette, f: &FilamentView, size: f32) -> Element<'a, Message> {
    let [r, g, b] = filament_rgb(f);
    container(Space::new().width(size).height(size))
        .style(move |_| container::Style {
            border: iced::Border {
                radius: theme::RADIUS_CHIP.into(),
                color: p.n.ink_2,
                width: 1.0,
            },
            ..p.swatch(Color::from_rgb8(r, g, b))
        })
        .into()
}

fn hex(c: Color) -> String {
    let [r, g, b, _] = c.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// A spool seen side-on: the flange, the wound filament (its area in
/// proportion to grams left) and the hub.
fn disc<'a>(p: Palette, f: &FilamentView, frac: f32, size: f32) -> Element<'a, Message> {
    let rgb = filament_rgb(f);
    let fill = format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2]);
    // A solid flange, so the selection wash never tints the spool.
    let base = Color {
        a: 1.0,
        ..p.t.surface
    };
    let flange_c = mix(base, Color { a: 1.0, ..p.n.ink }, 0.09);
    let flange = hex(flange_c);
    let fil = Color::from_rgb8(rgb[0], rgb[1], rgb[2]);
    // Filament close to the flange colour gets a strong outline and a gap
    // ring, so a full black spool on dark (or white on light) reads full.
    let low_contrast = contrast(fil, flange_c) < 1.6;
    let edge_c = if low_contrast {
        if p.mode == theme::Mode::Dark {
            p.n.ink_2
        } else {
            p.n.ink_3
        }
    } else if luminance(fil) > luminance(flange_c) {
        mix(fil, Color::BLACK, 0.3)
    } else {
        mix(fil, Color::WHITE, 0.3)
    };
    let edge = hex(Color { a: 1.0, ..edge_c });
    let edge_w = if low_contrast { 2.5 } else { 1.2 };
    let lines = hex(if luminance(fil) > 0.4 {
        mix(fil, Color::BLACK, 0.35)
    } else {
        mix(fil, Color::WHITE, 0.35)
    });
    let rim = hex(Color {
        a: 1.0,
        ..p.n.ink_3
    });
    let ink = hex(Color {
        a: 1.0,
        ..p.n.ink_3
    });
    let hub = 15.0_f32;
    let max = 44.0_f32;
    let wound = (hub * hub + frac * (max * max - hub * hub)).sqrt();
    let mut s = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
<circle cx="50" cy="50" r="47" fill="{flange}" stroke="{rim}" stroke-opacity="0.4" stroke-width="1.5"/>"#
    );
    // The flange's cut-outs, covered while the spool is full: they come
    // into view as it runs down.
    for i in 0..6_u8 {
        let a = f32::from(i) * std::f32::consts::FRAC_PI_3;
        s.push_str(&format!(
            r#"<circle cx="{:.1}" cy="{:.1}" r="6" fill="{}" stroke="{rim}" stroke-opacity="0.35" stroke-width="1"/>"#,
            50.0 + 31.0 * a.sin(),
            50.0 - 31.0 * a.cos(),
            hex(base)
        ));
    }
    if frac > 0.0 {
        if low_contrast {
            s.push_str(&format!(
                r#"<circle cx="50" cy="50" r="{:.2}" fill="{flange}"/>"#,
                wound + 1.5
            ));
        }
        s.push_str(&format!(
            r#"<circle cx="50" cy="50" r="{wound:.2}" fill="{fill}" stroke="{edge}" stroke-width="{edge_w}"/>"#
        ));
        let mut rr = hub + 5.0;
        while rr < wound - 2.5 {
            s.push_str(&format!(
                r#"<circle cx="50" cy="50" r="{rr:.2}" fill="none" stroke="{lines}" stroke-opacity="0.45" stroke-width="0.6"/>"#
            ));
            rr += 5.0;
        }
    }
    s.push_str(&format!(
        r#"<circle cx="50" cy="50" r="{hub}" fill="{flange}" stroke="{ink}" stroke-opacity="0.6" stroke-width="1.2"/>
<circle cx="50" cy="50" r="6" fill="{core}" stroke="{ink}" stroke-opacity="0.6" stroke-width="1.2"/>
</svg>"#,
        core = hex(base)
    ));
    svg(svg::Handle::from_memory(s.into_bytes()))
        .width(size)
        .height(size)
        .into()
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: 1.0,
    }
}

/// Relative luminance (WCAG), from sRGB.
fn luminance(c: Color) -> f32 {
    let lin = |v: f32| {
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

fn contrast(a: Color, b: Color) -> f32 {
    let (x, y) = (luminance(a), luminance(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

fn ago_days(at: i64) -> String {
    let now = crate::format::now_ms();
    if now - at < 86_400_000 {
        return t("filament-today");
    }
    crate::sync_ui::ago(at, now)
}

/// The selected spool: what it is, how much is left, and what to do.
fn detail_bar<'a>(
    p: Palette,
    m: &Motion,
    f: &'a FilamentView,
    s: &'a SpoolView,
) -> Element<'a, Message> {
    let sp = &s.spool;
    let id = sp.id;
    let mut facts: Vec<String> = Vec::new();
    facts.push(match sp.last_dried {
        Some(at) => t_args("filament-dried-ago", &[("ago", Arg::str(ago_days(at)))]),
        None => t("filament-never-dried"),
    });
    if !sp.location.trim().is_empty() {
        facts.push(sp.location.clone());
    }
    facts.push(if sp.used_up_at.is_some() {
        t("filament-used-up")
    } else if sp.opened {
        t("filament-opened")
    } else {
        t("filament-unopened")
    });

    let action = |icon: Icon, label: String, msg: Message| -> Element<'a, Message> {
        button(
            row![
                icons::icon(icon, theme::ICON_DENSE, p.n.ink_2),
                text(label).size(theme::SIZE_CAPTION),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        )
        .padding([5.0, theme::S4])
        .style(move |_, st| p.button_secondary(st))
        .on_press(msg)
        .into()
    };

    let used_up = sp.used_up_at.is_some();
    let mut actions = row![].spacing(theme::S3).align_y(Alignment::Center);
    if !used_up && s.remaining_g == 0 {
        actions = actions.push(action(
            Icon::UsedUp,
            t("filament-mark-used-up"),
            fx(Fx::UsedUp(id, true)),
        ));
    }
    if !used_up {
        actions = actions
            .push(action(Icon::Weigh, t("filament-weigh"), fx(Fx::Weigh(id))))
            .push(action(
                Icon::Dried,
                t("filament-dried-today"),
                fx(Fx::Dried(id)),
            ))
            .push(action(
                Icon::Adjust,
                t("filament-adjust"),
                fx(Fx::Adjust(id)),
            ));
    }
    actions = actions
        .push(action(
            Icon::Recent,
            t("filament-history"),
            fx(Fx::History(id)),
        ))
        .push(Space::new().width(theme::S3))
        .push(ghost_icon(
            p,
            Icon::Rename,
            t("filament-edit-spool"),
            fx(Fx::EditSpool(id)),
        ))
        .push(ghost_icon(
            p,
            Icon::Material,
            t("filament-edit-filament"),
            fx(Fx::EditFilament(f.filament.id)),
        ))
        .push(ghost_icon(
            p,
            Icon::Plus,
            t("filament-add-spool"),
            fx(Fx::AddSpool(f.filament.id)),
        ))
        .push(if used_up {
            ghost_icon(
                p,
                Icon::OnHand,
                t("filament-back-on-hand"),
                fx(Fx::UsedUp(id, false)),
            )
        } else {
            ghost_icon(
                p,
                Icon::UsedUp,
                t("filament-mark-used-up"),
                fx(Fx::UsedUp(id, true)),
            )
        })
        .push(ghost_icon(
            p,
            Icon::Remove,
            t("filament-delete-spool"),
            fx(Fx::AskDelete(Target::Spool(id))),
        ));

    container(
        column![
            row![
                disc(p, f, fraction_of(s, shown_grams(m, s)), 20.0),
                text(format!(
                    "{} {}",
                    format_spool_number(sp.number),
                    f.filament.display_name()
                ))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG)
                .color(p.n.ink),
                text(t_args(
                    "filament-left-of",
                    &[
                        ("left", Arg::str(group(u64::from(s.remaining_g)))),
                        ("net", Arg::str(group(u64::from(sp.net_g)))),
                    ],
                ))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_DATA)
                .color(p.n.ink_2),
                text(facts.join(" · "))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_3),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
            actions.wrap().vertical_spacing(theme::S3),
        ]
        .spacing(theme::S4),
    )
    .padding([theme::S5, theme::S5])
    .width(Length::Fill)
    .style(move |_| p.well())
    .into()
}

fn spool_panel<'a>(
    ui: &'a FilamentUi,
    p: Palette,
    s: &'a SpoolView,
) -> Option<Element<'a, Message>> {
    let id = s.spool.id;
    let el = match ui.panel.as_ref()? {
        Panel::Weigh(w) if w.spool == id => weigh_panel(p, s, w),
        Panel::Adjust(a) if a.spool == id => adjust_panel(p, a),
        Panel::Spool(form) if form.spool.id == id => spool_form(p, form),
        Panel::History(sid, events) if *sid == id => history(p, events),
        Panel::ConfirmDelete(Target::Spool(sid)) if *sid == id => confirm(
            p,
            t_args(
                "filament-delete-spool-confirm",
                &[("spool", Arg::str(format_spool_number(s.spool.number)))],
            ),
        ),
        _ => return None,
    };
    Some(el)
}

fn panel_box<'a>(p: Palette, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(theme::S5)
        .width(Length::Fill)
        .max_width(PANEL_MAX)
        .style(move |_| container::Style {
            border: iced::Border {
                color: p.n.edge,
                width: 1.0,
                radius: theme::RADIUS_CONTROL.into(),
            },
            ..container::Style::default()
        })
        .into()
}

fn save_cancel<'a>(p: Palette, save: String) -> Element<'a, Message> {
    row![
        button(text(save).size(theme::SIZE_BODY))
            .padding([5.0, theme::S5])
            .style(move |_, s| p.button_primary(s))
            .on_press(fx(Fx::Save)),
        button(text(t("filament-cancel")).size(theme::SIZE_BODY))
            .padding([5.0, theme::S5])
            .style(move |_, s| p.button_ghost(s))
            .on_press(fx(Fx::Cancel)),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center)
    .into()
}

fn error_text<'a>(p: Palette, e: &str) -> Element<'a, Message> {
    text(e.to_owned())
        .size(theme::SIZE_CAPTION)
        .color(p.status.fail)
        .into()
}

/// A labelled text field; `unit` follows the input.
fn field<'a>(
    p: Palette,
    label: String,
    value: &str,
    hint: &str,
    unit: Option<&'static str>,
    error: bool,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    field_with(p, label, value, hint, unit, error, on_input, None)
}

/// [`field`] the panel focuses when it opens.
fn first_field<'a>(
    p: Palette,
    label: String,
    value: &str,
    hint: &str,
    unit: Option<&'static str>,
    error: bool,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    field_with(
        p,
        label,
        value,
        hint,
        unit,
        error,
        on_input,
        Some(panel_input_id()),
    )
}

#[expect(clippy::too_many_arguments, reason = "one labelled field")]
fn field_with<'a>(
    p: Palette,
    label: String,
    value: &str,
    hint: &str,
    unit: Option<&'static str>,
    error: bool,
    on_input: impl Fn(String) -> Message + 'a,
    id: Option<iced::widget::Id>,
) -> Element<'a, Message> {
    let mut inp = text_input(hint, value);
    if let Some(id) = id {
        inp = inp.id(id);
    }
    let inp = inp
        .on_input(on_input)
        .on_submit(fx(Fx::Save))
        .size(theme::SIZE_BODY)
        .padding([6.0, theme::S4])
        .style(move |_, status| {
            let mut s = p.search_field(status);
            if error {
                s.border.color = p.status.fail;
                s.border.width = 1.5;
            }
            s
        });
    let mut r = row![inp].spacing(theme::S2).align_y(Alignment::Center);
    if let Some(u) = unit {
        r = r.push(
            text(u)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3),
        );
    }
    column![text(label).size(theme::SIZE_DATA).color(p.n.ink_2), r]
        .spacing(theme::S1)
        .into()
}

fn input(field: FilamentInput) -> impl Fn(String) -> Message {
    move |s| fx(Fx::Input(field, s))
}

fn weigh_panel<'a>(p: Palette, s: &'a SpoolView, w: &'a WeighForm) -> Element<'a, Message> {
    let tare = s.spool.tare_g;
    // The sum as it will be saved: "1,012 g on scale − 193 g spool = 819 g".
    let typed = crate::filament_ui::parse_grams(&w.input);
    let (hint, live) = match (w.scale, tare, typed) {
        (true, None, _) => (t("filament-weigh-needs-tare"), false),
        (true, Some(tare), Some(g)) if g >= tare => (
            t_args(
                "filament-weigh-sum-scale",
                &[
                    ("g", Arg::str(group(u64::from(g)))),
                    ("tare", Arg::str(group(u64::from(tare)))),
                    ("left", Arg::str(group(u64::from(g - tare)))),
                ],
            ),
            true,
        ),
        (true, Some(tare), _) => (
            t_args(
                "filament-weigh-minus-tare",
                &[("g", Arg::str(group(u64::from(tare))))],
            ),
            false,
        ),
        (false, _, Some(g)) => (
            t_args(
                "filament-weigh-sum-left",
                &[
                    ("was", Arg::str(group(u64::from(s.remaining_g)))),
                    ("left", Arg::str(group(u64::from(g)))),
                ],
            ),
            true,
        ),
        (false, _, None) => (t("filament-weigh-left-hint"), false),
    };
    let mut col = column![
        row![
            text(t_args(
                "filament-weigh-title",
                &[("spool", Arg::str(format_spool_number(s.spool.number)))]
            ))
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink),
            Space::new().width(Length::Fill),
            segmented(
                p,
                &[
                    (true, None, Some(t("filament-weigh-scale"))),
                    (false, None, Some(t("filament-weigh-left"))),
                ],
                w.scale,
                |v| fx(Fx::WeighScale(v)),
            ),
        ]
        .align_y(Alignment::Center),
        row![
            container(first_field(
                p,
                if w.scale {
                    t("filament-weigh-scale-label")
                } else {
                    t("filament-weigh-left-label")
                },
                &w.input,
                "",
                Some("g"),
                w.error.is_some(),
                |v| fx(Fx::WeighInput(v)),
            ))
            .width(FIELD_NARROW + 24.0),
            container(if live {
                text(hint)
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink)
            } else {
                text(hint).size(theme::SIZE_CAPTION).color(p.n.ink_3)
            })
            .padding(Padding {
                bottom: 7.0,
                ..Padding::ZERO
            }),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::End),
    ]
    .spacing(theme::S4);
    if let Some(e) = &w.error {
        col = col.push(error_text(p, e));
    }
    panel_box(p, col.push(save_cancel(p, t("filament-save-weight"))))
}

fn adjust_panel<'a>(p: Palette, a: &'a AdjustForm) -> Element<'a, Message> {
    let mut col = column![
        text(t("filament-adjust-title"))
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink),
        row![
            container(first_field(
                p,
                t("filament-adjust-grams"),
                &a.grams,
                "",
                Some("g"),
                a.error.is_some(),
                |v| fx(Fx::AdjustGrams(v)),
            ))
            .width(FIELD_NARROW + 24.0),
            field(
                p,
                t("filament-adjust-note"),
                &a.note,
                &t("filament-adjust-note-hint"),
                None,
                false,
                |v| fx(Fx::AdjustNote(v)),
            ),
        ]
        .spacing(theme::S5),
        text(t("filament-adjust-hint"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
    ]
    .spacing(theme::S4);
    if let Some(e) = &a.error {
        col = col.push(error_text(p, e));
    }
    panel_box(p, col.push(save_cancel(p, t("filament-save"))))
}

fn spool_form<'a>(p: Palette, form: &'a SpoolForm) -> Element<'a, Message> {
    let err = |f: FilamentInput| form.error.as_ref().is_some_and(|(x, _)| *x == f);
    let mut col = column![
        text(t_args(
            "filament-edit-spool-title",
            &[("spool", Arg::str(format_spool_number(form.spool.number)))]
        ))
        .size(theme::SIZE_BODY)
        .font(theme::FONT_STRONG)
        .color(p.n.ink),
        row![
            first_field(
                p,
                t("filament-location"),
                &form.location,
                &t("filament-location-hint"),
                None,
                err(FilamentInput::Location),
                input(FilamentInput::Location),
            ),
            container(field(
                p,
                t("filament-net"),
                &form.net,
                "",
                Some("g"),
                err(FilamentInput::Net),
                input(FilamentInput::Net),
            ))
            .width(FIELD_NARROW + 24.0),
            container(field(
                p,
                t("filament-tare"),
                &form.tare,
                "",
                Some("g"),
                err(FilamentInput::Tare),
                input(FilamentInput::Tare),
            ))
            .width(FIELD_NARROW + 24.0),
        ]
        .spacing(theme::S5),
    ]
    .spacing(theme::S4);
    if let Some((_, e)) = &form.error {
        col = col.push(error_text(p, e));
    }
    panel_box(p, col.push(save_cancel(p, t("filament-save"))))
}

fn event_text(e: &SpoolEvent) -> (String, String) {
    match e.kind {
        EventKind::WeighIn { remaining_g } => (
            t("filament-event-weighed"),
            format!("{} g", group(u64::from(remaining_g))),
        ),
        EventKind::Used { grams, .. } => (
            t("filament-event-used"),
            format!("−{} g", group(u64::from(grams))),
        ),
        EventKind::Adjust { grams } => (
            if e.note.trim().is_empty() {
                t("filament-event-adjusted")
            } else {
                e.note.clone()
            },
            if grams >= 0 {
                format!("−{} g", group(u64::from(grams.unsigned_abs())))
            } else {
                format!("+{} g", group(u64::from(grams.unsigned_abs())))
            },
        ),
        EventKind::Dried => (t("filament-event-dried"), String::new()),
    }
}

fn history<'a>(p: Palette, events: &'a [SpoolEvent]) -> Element<'a, Message> {
    let mut list = column![].spacing(theme::S1);
    if events.is_empty() {
        list = list.push(
            text(t("filament-history-empty"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    for e in events {
        let (what, grams) = event_text(e);
        let mut r = row![
            text(widgets::date(e.at))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3)
                .width(84),
            text(what)
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2)
                .width(220),
            text(grams)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_DATA)
                .color(p.n.ink)
                .width(72)
                .align_x(Alignment::End),
            Space::new().width(Length::Fill),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center)
        .height(26);
        r = r.push(if matches!(e.kind, EventKind::Used { .. }) {
            Element::from(Space::new().width(28))
        } else {
            ghost_icon(
                p,
                Icon::Remove,
                t("filament-event-remove"),
                fx(Fx::DeleteEvent(e.id)),
            )
        });
        list = list.push(r);
    }
    panel_box(
        p,
        column![
            row![
                text(t("filament-history"))
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_STRONG)
                    .color(p.n.ink),
                Space::new().width(Length::Fill),
                ghost_icon(p, Icon::Close, t("filament-close"), fx(Fx::Cancel)),
            ]
            .align_y(Alignment::Center),
            list,
        ]
        .spacing(theme::S3),
    )
}

fn confirm<'a>(p: Palette, question: String) -> Element<'a, Message> {
    panel_box(
        p,
        row![
            text(question)
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
            button(text(t("filament-delete")).size(theme::SIZE_BODY))
                .padding([5.0, theme::S5])
                .style(move |_, s| p.button_danger(s))
                .on_press(fx(Fx::Confirm)),
            button(text(t("filament-cancel")).size(theme::SIZE_BODY))
                .padding([5.0, theme::S5])
                .style(move |_, s| p.button_ghost(s))
                .on_press(fx(Fx::Cancel)),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
}

/// Adds or edits a filament: what it is, its spools' weights, and its
/// stock rule.
fn filament_form<'a>(p: Palette, form: &'a FilamentForm) -> Element<'a, Message> {
    let err = |f: FilamentInput| form.error.as_ref().is_some_and(|(x, _)| *x == f);
    let materials: Vec<String> = Material::KNOWN
        .iter()
        .map(|m| m.label().to_owned())
        .collect();
    let preview: Option<[u8; 3]> = printdex_core::filament::parse_color(&form.color);
    let colour_dot = {
        let c = preview.map_or(Color::TRANSPARENT, |[r, g, b]| Color::from_rgb8(r, g, b));
        container(Space::new().width(22).height(22)).style(move |_| container::Style {
            border: iced::Border {
                radius: theme::RADIUS_CHIP.into(),
                color: p.n.rule,
                width: 1.0,
            },
            ..p.swatch(c)
        })
    };
    let rule_value: Element<'a, Message> = match form.rule {
        RuleKind::Off => text(t("filament-rule-off-hint"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
            .into(),
        RuleKind::Grams => row![
            container(field(
                p,
                t("filament-rule-grams-label"),
                &form.rule_value,
                "300",
                Some("g"),
                err(FilamentInput::RuleValue),
                input(FilamentInput::RuleValue),
            ))
            .width(FIELD_NARROW + 24.0),
            text(t("filament-rule-grams-hint"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::End)
        .into(),
        RuleKind::Spares => row![
            container(field(
                p,
                t("filament-rule-spares-label"),
                &form.rule_value,
                "1",
                None,
                err(FilamentInput::RuleValue),
                input(FilamentInput::RuleValue),
            ))
            .width(FIELD_NARROW),
            text(t("filament-rule-spares-hint"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::End)
        .into(),
    };

    let mut identity = row![
        first_field(
            p,
            t("filament-brand"),
            &form.brand,
            "Prusament",
            None,
            err(FilamentInput::Brand),
            input(FilamentInput::Brand),
        ),
        field(
            p,
            t("filament-name"),
            &form.name,
            "Galaxy Black",
            None,
            err(FilamentInput::Name),
            input(FilamentInput::Name),
        ),
        column![
            text(t("filament-material"))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_2),
            widgets::pick(
                p,
                materials,
                Some(form.material.clone()),
                (theme::CONTROL_SMALL + 4.0, Length::Fill),
                None,
                |m| fx(Fx::Input(FilamentInput::Material, m)),
            ),
        ]
        .spacing(theme::S1)
        .width(FIELD_NARROW),
        container(field(
            p,
            t("filament-color"),
            &form.color,
            "#2a2a30",
            None,
            err(FilamentInput::Color),
            input(FilamentInput::Color),
        ))
        .width(FIELD_NARROW),
    ]
    .spacing(theme::S5)
    .align_y(Alignment::End);
    identity = identity.push(container(colour_dot).padding(Padding {
        bottom: 5.0,
        ..Padding::ZERO
    }));

    let mut weights = row![
        container(field(
            p,
            t("filament-net"),
            &form.net,
            "1000",
            Some("g"),
            err(FilamentInput::Net),
            input(FilamentInput::Net),
        ))
        .width(FIELD_NARROW + 24.0),
        container(field(
            p,
            t("filament-tare"),
            &form.tare,
            "",
            Some("g"),
            err(FilamentInput::Tare),
            input(FilamentInput::Tare),
        ))
        .width(FIELD_NARROW + 24.0),
    ]
    .spacing(theme::S5)
    .align_y(Alignment::End);
    if form.id.is_none() {
        weights = weights.push(
            container(field(
                p,
                t("filament-spools-to-add"),
                &form.spools,
                "1",
                None,
                err(FilamentInput::Spools),
                input(FilamentInput::Spools),
            ))
            .width(FIELD_NARROW),
        );
    }

    let mut col = column![
        text(if form.id.is_some() {
            t("filament-edit-title")
        } else {
            t("filament-new-title")
        })
        .size(theme::SIZE_SECTION)
        .font(theme::FONT_BOLD)
        .color(p.n.ink),
        identity,
        weights,
        column![
            row![
                text(t("filament-rule"))
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_MEDIUM)
                    .color(p.n.ink),
                segmented(
                    p,
                    &[
                        (RuleKind::Off, None, Some(t("filament-rule-off"))),
                        (RuleKind::Grams, None, Some(t("filament-rule-grams"))),
                        (RuleKind::Spares, None, Some(t("filament-rule-spares"))),
                    ],
                    form.rule,
                    |k| fx(Fx::Rule(k)),
                ),
            ]
            .spacing(theme::S5)
            .align_y(Alignment::Center),
            rule_value,
        ]
        .spacing(theme::S4),
        field(
            p,
            t("filament-notes"),
            &form.notes,
            &t("filament-notes-hint"),
            None,
            err(FilamentInput::Notes),
            input(FilamentInput::Notes),
        ),
    ]
    .spacing(theme::S6);
    if let Some((_, e)) = &form.error {
        col = col.push(error_text(p, e));
    }
    let mut foot = row![save_cancel(
        p,
        if form.id.is_some() {
            t("filament-save")
        } else {
            t("filament-add")
        }
    )]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(id) = form.id {
        foot = foot.push(Space::new().width(Length::Fill));
        foot = foot
            .push(widgets::icon_button(
                p,
                Icon::Plus,
                t("filament-add-spool"),
                Palette::button_ghost,
                Some(fx(Fx::AddSpool(id))),
            ))
            .push(widgets::icon_button(
                p,
                Icon::Remove,
                t("filament-delete-filament"),
                Palette::button_ghost,
                Some(fx(Fx::AskDelete(Target::Filament(id)))),
            ));
    }
    container(col.push(foot))
        .padding(theme::S7)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

fn empty_drawer<'a>(p: Palette) -> Element<'a, Message> {
    super::empty::page(
        p,
        super::empty::Picture::Filament,
        t("filament-empty-title"),
        t("filament-empty-body"),
        Some(super::empty::action(
            p,
            Icon::Plus,
            t("filament-new"),
            fx(Fx::NewFilament),
        )),
    )
}

fn no_match<'a>(p: Palette) -> Element<'a, Message> {
    container(
        column![
            text(t("filament-no-match"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            button(text(t("filament-clear-search")).size(theme::SIZE_BODY))
                .padding([5.0, theme::S5])
                .style(move |_, s| p.button_secondary(s))
                .on_press(fx(Fx::ClearSearch)),
        ]
        .spacing(theme::S4)
        .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .center_x(Length::Fill)
    .padding([theme::S9, 0.0])
    .into()
}

/// A spool in Log a print's picker.
#[derive(Clone, Debug, PartialEq)]
struct SpoolChoice {
    id: printdex_core::SpoolId,
    label: String,
}

impl std::fmt::Display for SpoolChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// "#4 Galaxy Black · 640 g": short enough for the picker; the number
/// tells two spools of the same name apart.
fn spool_label(f: &FilamentView, s: &SpoolView) -> String {
    let name = if f.filament.name.trim().is_empty() {
        f.filament.display_name()
    } else {
        f.filament.name.trim().to_owned()
    };
    format!(
        "{} {} · {} g",
        format_spool_number(s.spool.number),
        name,
        group(u64::from(s.remaining_g))
    )
}

/// Grams the attempt being edited already took from `spool`: they come
/// back to it when the edit saves.
fn editing_use(app: &App, form: &crate::log_form::LogForm, spool: printdex_core::SpoolId) -> u32 {
    let crate::log_form::FormMode::Edit(id) = form.mode else {
        return 0;
    };
    app.org
        .data
        .as_ref()
        .and_then(|(_, d)| d.attempts.iter().find(|a| a.id == id))
        .and_then(|a| a.spools.iter().find(|u| u.spool == spool))
        .map_or(0, |u| u.grams)
}

/// Log a print's "Filament used" rows: a spool, the grams, and a warning
/// when the spool has less left. Hidden while the drawer is empty.
pub(super) fn spool_rows<'a>(
    app: &'a App,
    p: Palette,
    form: &'a crate::log_form::LogForm,
) -> Option<Element<'a, Message>> {
    use crate::prints::Pr;
    let drawer = &app.filament.drawer;
    if drawer.is_empty() && form.spools.is_empty() {
        return None;
    }
    let pr = |m: Pr| Message::Prints(m);
    let mut choices: Vec<SpoolChoice> = Vec::new();
    for f in drawer.iter().filter(|f| !f.filament.archived) {
        for s in &f.spools {
            let picked = form.spools.iter().any(|r| r.spool == Some(s.spool.id));
            if s.spool.used_up_at.is_none() || picked {
                choices.push(SpoolChoice {
                    id: s.spool.id,
                    label: spool_label(f, s),
                });
            }
        }
    }
    let blank = [crate::log_form::SpoolRow::blank()];
    let rows: &[crate::log_form::SpoolRow] = if form.spools.is_empty() {
        &blank
    } else {
        &form.spools
    };
    let error = crate::prints::has_error(form, crate::log_form::Field::Spools);
    let mut col = column![
        text(t("form-spools"))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_2)
    ]
    .spacing(theme::S2);
    for (i, r) in rows.iter().enumerate() {
        let selected = r
            .spool
            .and_then(|id| choices.iter().find(|c| c.id == id).cloned());
        let placeholder = match &r.wanted {
            Some((m, _)) => t_args(
                "form-spool-wanted",
                &[(
                    "material",
                    Arg::str(
                        m.as_ref()
                            .map_or_else(String::new, |m| m.label().to_owned()),
                    ),
                )],
            ),
            None => t("form-spool-pick"),
        };
        let dot: Element<'a, Message> = match r.spool.and_then(|id| app.filament.spool(id)) {
            Some((f, s)) => disc(p, f, fraction_of(s, u64::from(s.remaining_g)), 18.0),
            None => match r.wanted {
                Some((_, Some([cr, cg, cb]))) => container(Space::new().width(18).height(18))
                    .style(move |_| container::Style {
                        border: iced::Border {
                            radius: theme::RADIUS_CHIP.into(),
                            color: p.n.rule,
                            width: 1.0,
                        },
                        ..p.swatch(Color::from_rgb8(cr, cg, cb))
                    })
                    .into(),
                // No spool picked: the ring one will fill.
                _ => container(Space::new().width(18).height(18))
                    .style(move |_| container::Style {
                        border: iced::Border {
                            radius: theme::RADIUS_CHIP.into(),
                            color: p.n.rule,
                            width: 1.5,
                        },
                        ..container::Style::default()
                    })
                    .into(),
            },
        };
        let mut line = row![
            dot,
            widgets::pick(
                p,
                choices.clone(),
                selected,
                (theme::CONTROL_SMALL + 2.0, Length::Fill),
                Some(placeholder),
                move |c: SpoolChoice| pr(Pr::SpoolPick(i, c.id)),
            ),
            container(
                row![
                    text_input("", &r.grams)
                        .on_input(move |v| pr(Pr::SpoolGrams(i, v)))
                        .on_submit(pr(Pr::Save))
                        .size(theme::SIZE_BODY)
                        .padding([5.0, theme::S4])
                        .style(move |_, status| {
                            let mut s = p.search_field(status);
                            if error {
                                s.border.color = p.status.fail;
                                s.border.width = 1.5;
                            }
                            s
                        }),
                    text("g")
                        .size(theme::SIZE_CAPTION)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink_3),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center)
            )
            .width(84),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        if rows.len() > 1 || r.spool.is_some() {
            line = line.push(ghost_icon(
                p,
                Icon::Close,
                t("form-spool-remove"),
                pr(Pr::RemoveSpoolRow(i)),
            ));
        }
        col = col.push(line);
        // "Needs 120 g, about 80 g left."
        if let (Some(id), Some(need)) = (r.spool, crate::filament_ui::parse_grams(&r.grams))
            && let Some((_, s)) = app.filament.spool(id)
        {
            let left = s.remaining_g.saturating_add(editing_use(app, form, id));
            if need > left {
                col = col.push(
                    row![
                        icons::icon(Icon::Alert, theme::ICON_CHIP, p.status.partial),
                        text(t_args(
                            "form-spool-short",
                            &[
                                ("need", Arg::str(group(u64::from(need)))),
                                ("left", Arg::str(group(u64::from(left)))),
                            ],
                        ))
                        .size(theme::SIZE_CAPTION)
                        .color(p.status.partial),
                    ]
                    .spacing(theme::S2)
                    .align_y(Alignment::Center)
                    .padding(Padding {
                        left: 10.0 + theme::S3,
                        ..Padding::ZERO
                    }),
                );
            }
        }
    }
    if let Some((crate::log_form::Field::Spools, e)) = &form.error {
        col = col.push(error_text(p, e));
    }
    col = col.push(
        button(
            row![
                icons::icon(Icon::Plus, theme::ICON_CHIP, p.n.ink_2),
                text(t("form-spool-add")).size(theme::SIZE_CAPTION),
            ]
            .spacing(theme::S2)
            .align_y(Alignment::Center),
        )
        .padding([3.0, theme::S3])
        .style(move |_, s| p.button_ghost(s))
        .on_press(pr(Pr::AddSpoolRow)),
    );
    Some(col.into())
}

/// A filament in the recipe editor's picker; `None` for no filament.
#[derive(Clone, Debug, PartialEq)]
struct FilamentChoice {
    id: Option<printdex_core::FilamentId>,
    label: String,
}

impl std::fmt::Display for FilamentChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}

/// The recipe editor's "Printed with": which filament Log a print picks a
/// spool of first. Hidden while the drawer is empty.
pub(super) fn recipe_filament<'a>(
    app: &'a App,
    p: Palette,
    form: &'a crate::log_form::LogForm,
) -> Option<Element<'a, Message>> {
    let drawer = &app.filament.drawer;
    if drawer.is_empty() {
        return None;
    }
    let mut choices = vec![FilamentChoice {
        id: None,
        label: t("form-recipe-filament-none"),
    }];
    for f in drawer
        .iter()
        .filter(|f| !f.filament.archived || Some(f.filament.id) == form.recipe_filament)
    {
        choices.push(FilamentChoice {
            id: Some(f.filament.id),
            label: f.filament.display_name(),
        });
    }
    let selected = choices
        .iter()
        .find(|c| c.id == form.recipe_filament)
        .cloned();
    Some(
        column![
            text(t("form-recipe-filament"))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_2),
            widgets::pick(
                p,
                choices,
                selected,
                (theme::CONTROL_SMALL + 2.0, Length::Fill),
                None,
                |c: FilamentChoice| Message::Prints(crate::prints::Pr::RecipeFilament(c.id)),
            ),
        ]
        .spacing(theme::S1)
        .into(),
    )
}

/// The print log's "#12 Galaxy Black · 84 g" line for an attempt.
pub(super) fn attempt_spools<'a>(
    app: &'a App,
    p: Palette,
    a: &'a printdex_core::Attempt,
) -> Option<Element<'a, Message>> {
    let mut r = row![].spacing(theme::S5).align_y(Alignment::Center);
    let mut any = false;
    for u in &a.spools {
        let Some((f, s)) = app.filament.spool(u.spool) else {
            continue;
        };
        any = true;
        let name = if f.filament.name.trim().is_empty() {
            f.filament.display_name()
        } else {
            f.filament.name.clone()
        };
        r = r.push(
            row![
                swatch(p, f, 8.0),
                text(format_spool_number(s.spool.number))
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_3),
                text(format!("{name} ·"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2),
                text(format!("{} g", group(u64::from(u.grams))))
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_2),
            ]
            .spacing(theme::S2)
            .align_y(Alignment::Center),
        );
    }
    any.then(|| r.wrap().vertical_spacing(theme::S2).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shelves_share_a_line_while_they_fit() {
        let shelf = |n: &str| -> Shelf<'static> { (n.to_owned(), Vec::new()) };
        let names = |room: f32| -> Vec<Vec<String>> {
            shelf_lines(vec![shelf("PLA"), shelf("PETG"), shelf("TPU")], room)
                .into_iter()
                .map(|l| l.into_iter().map(|(n, _)| n).collect())
                .collect()
        };
        let two = 2.0 * SHELF_MIN + theme::S6;
        assert_eq!(names(two), [vec!["PLA", "PETG"], vec!["TPU"]]);
        // Too narrow for one still puts one on each line.
        assert_eq!(names(50.0).len(), 3);
    }
}
