//! Recipe card, print log and the "Log a print" form (DESIGN.md "Recipe
//! card and print log").

use super::anim::{Indicator, Slide};
use super::focus::button;
use iced::widget::{
    Space, column, container, image, mouse_area, row, text, text_editor, text_input,
};
use iced::{Alignment, Color, Element, Length, Padding, keyboard};
use printdex_core::{
    Adhesion, Attempt, AttemptResult, Material, ModelData, PrintSettings, SlicedChoice, SourcePath,
    Supports,
};

use super::widgets::{self, date, ghost_icon, segmented};
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::log_form::{Field, FormMode, LogForm, REQUIRABLE, format_duration};
use crate::prints::{
    Input, Pr, SHOWN_ATTEMPTS, Suggestion, has_error, note_input_id, printer_input_id,
};
use crate::theme::{self, Palette};

const PHOTO: f32 = 56.0;
const NOTES_HEIGHT: f32 = 84.0;

fn pr(m: Pr) -> Message {
    Message::Prints(m)
}

/// Icon, word and colour for an outcome.
pub fn outcome(p: Palette, r: AttemptResult) -> (Icon, String, Color) {
    match r {
        AttemptResult::Success => (Icon::Success, t("outcome-success"), p.status.ok),
        AttemptResult::Partial => (Icon::Alert, t("outcome-partial"), p.status.partial),
        AttemptResult::Failed => (Icon::Failed, t("outcome-failed"), p.status.fail),
    }
}

/// "0.20 mm" for a layer height.
pub fn layer_text(v: f32) -> String {
    format!("{v:.2} mm")
}

fn supports_text(s: Supports) -> String {
    match s {
        Supports::None => t("supports-none"),
        Supports::Normal => t("supports-normal"),
        Supports::Tree => t("supports-tree"),
    }
}

fn adhesion_text(a: Adhesion) -> String {
    match a {
        Adhesion::None => t("adhesion-none"),
        Adhesion::Skirt => t("adhesion-skirt"),
        Adhesion::Brim => t("adhesion-brim"),
        Adhesion::Raft => t("adhesion-raft"),
    }
}

/// A small data chip: words in Figtree, numbers in mono.
pub fn chip<'a>(p: Palette, s: String, mono: bool) -> Element<'a, Message> {
    container(
        text(s)
            .size(theme::SIZE_DATA)
            .font(if mono {
                theme::FONT_DATA
            } else {
                theme::FONT_MEDIUM
            })
            .color(p.n.ink_2)
            .wrapping(text::Wrapping::None),
    )
    .padding([1.0, 6.0])
    .style(move |_| p.chip())
    .into()
}

/// A material chip: the material's swatch dot, then its name, so the
/// chip names the colour the previews are drawn in.
pub fn material_chip<'a>(p: Palette, m: &Material) -> Element<'a, Message> {
    let ramp = printdex_core::preview_ramp(Some(m.clone()));
    container(
        row![
            container(Space::new())
                .width(7)
                .height(7)
                .style(move |_| p.material_dot(ramp)),
            text(m.label().to_owned())
                .size(theme::SIZE_DATA)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink_2)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(5)
        .align_y(Alignment::Center),
    )
    .padding([1.0, 7.0])
    .style(move |_| p.chip())
    .into()
}

/// Chips for the settings of an attempt.
fn setting_chips<'a>(p: Palette, s: &PrintSettings, duration: Option<u32>) -> Element<'a, Message> {
    let mut r = row![].spacing(theme::S2);
    if let Some(m) = &s.material {
        r = r.push(material_chip(p, m));
    }
    if let Some(l) = s.layer_mm {
        r = r.push(chip(p, layer_text(l), true));
    }
    match (s.bed_temp, s.nozzle_temp) {
        (Some(b), Some(h)) => r = r.push(chip(p, format!("{b} / {h} °C"), true)),
        (Some(b), None) => r = r.push(chip(p, format!("{b} °C"), true)),
        (None, Some(h)) => r = r.push(chip(p, format!("{h} °C"), true)),
        (None, None) => {}
    }
    if let Some(sup) = s.supports {
        // On its own the word needs its subject: "None" says nothing.
        let key = match sup {
            Supports::None => "chip-supports-none",
            Supports::Normal => "chip-supports-normal",
            Supports::Tree => "chip-supports-tree",
        };
        r = r.push(chip(p, t(key), false));
    }
    if let Some(d) = duration {
        r = r.push(chip(p, format_duration(d), true));
    }
    r.wrap().vertical_spacing(theme::S2).into()
}

/// The recipe values shown as a grid: (label, value, value is a number).
pub(super) fn recipe_rows(s: &PrintSettings) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let mut push = |label: &str, v: Option<String>, mono: bool| {
        if let Some(v) = v {
            out.push((t(label), v, mono));
        }
    };
    push(
        "form-material",
        s.material.as_ref().map(|m| m.label().to_owned()),
        false,
    );
    push("form-nozzle", s.nozzle_mm.map(|v| format!("{v} mm")), true);
    push("form-layer", s.layer_mm.map(layer_text), true);
    push("form-bed", s.bed_temp.map(|v| format!("{v} °C")), true);
    push(
        "form-hotend",
        s.nozzle_temp.map(|v| format!("{v} °C")),
        true,
    );
    push("form-infill", s.infill_pct.map(|v| format!("{v} %")), true);
    push("form-walls", s.walls.map(|v| v.to_string()), true);
    push("form-supports", s.supports.map(supports_text), false);
    push("form-adhesion", s.adhesion.map(adhesion_text), false);
    push("form-filament", s.filament.clone(), false);
    push("form-printer", s.printer.clone(), false);
    push("recipe-orientation", s.orientation.clone(), false);
    out
}

pub(super) fn section_head<'a>(
    p: Palette,
    icon: Icon,
    title: String,
    caption: Option<String>,
) -> iced::widget::Row<'a, Message> {
    let mut r = row![
        icons::icon(icon, theme::ICON, p.n.ink_2),
        text(title)
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(c) = caption {
        r = r.push(text(c).size(theme::SIZE_CAPTION).color(p.n.ink_3));
    }
    r.push(Space::new().width(Length::Fill))
}

pub(super) fn pane<'a>(
    p: Palette,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(content)
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

/// The recipe card at the top of the side column.
pub fn recipe_card<'a>(
    p: Palette,
    data: &'a ModelData,
    suggestion: Option<&'a Suggestion>,
) -> Element<'a, Message> {
    if let Some(s) = suggestion
        && data.recipe.as_ref().is_none_or(|r| r.settings.is_empty())
    {
        return suggestion_card(p, data, s);
    }
    let Some(r) = &data.recipe else {
        return pane(
            p,
            column![
                section_head(p, Icon::Notes, t("recipe-title"), None),
                text(t("recipe-empty"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2),
                row![widgets::icon_button(
                    p,
                    Icon::Rename,
                    t("recipe-write"),
                    Palette::button_secondary,
                    Some(pr(Pr::OpenRecipe)),
                )],
            ]
            .spacing(theme::S4),
        );
    };
    let from = r
        .from_attempt
        .and_then(|a| data.attempts.iter().find(|x| x.id == a));
    let caption = from.map(|a| {
        t_args(
            "recipe-from",
            &[
                ("n", Arg::str(a.number.to_string())),
                ("date", Arg::str(date(a.printed_at))),
            ],
        )
    });
    let head = section_head(p, Icon::Notes, t("recipe-title"), caption).push(ghost_icon(
        p,
        Icon::Rename,
        t("recipe-edit"),
        pr(Pr::OpenRecipe),
    ));

    let rows = recipe_rows(&r.settings);
    let grid = settings_grid(p, &rows);
    let mut col = column![head].spacing(theme::S5);
    if !rows.is_empty() {
        col = col.push(grid);
    }
    recipe_extras(p, r, col)
}

/// The recipe card while the recipe has no settings but a sliced file
/// does: its settings, where they come from, and one click to keep them
/// (recipe autofill spec, goal 1). Nothing is saved until then.
fn suggestion_card<'a>(p: Palette, data: &'a ModelData, s: &'a Suggestion) -> Element<'a, Message> {
    let caption = t_args("recipe-suggest-from", &[("file", Arg::str(s.file.clone()))]);
    let rows = recipe_rows(&s.settings);
    let col = column![
        section_head(p, Icon::Notes, t("recipe-title"), Some(caption)),
        text(t("recipe-suggest-body"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2),
        settings_grid(p, &rows),
        row![
            button(
                row![
                    icons::icon(Icon::Check, theme::ICON, p.t.on_primary),
                    text(t("recipe-suggest-use")).size(theme::SIZE_BODY),
                ]
                .spacing(theme::ICON_GAP)
                .align_y(Alignment::Center),
            )
            .height(theme::CONTROL_HEIGHT)
            .padding([8.0, theme::S5])
            .style(move |_, status| p.button_primary(status))
            .on_press(pr(Pr::UseSuggestion)),
            widgets::icon_button(
                p,
                Icon::Rename,
                t("recipe-write"),
                Palette::button_secondary,
                Some(pr(Pr::OpenRecipe)),
            ),
        ]
        .spacing(theme::S3),
    ]
    .spacing(theme::S5);
    match &data.recipe {
        Some(r) => recipe_extras(p, r, col),
        None => pane(p, col),
    }
}

/// Recipe settings in rows of three: label over value.
fn settings_grid<'a>(p: Palette, rows: &[(String, String, bool)]) -> Element<'a, Message> {
    let mut grid = column![].spacing(theme::S4);
    for chunk in rows.chunks(3) {
        let mut line = row![].spacing(theme::S4);
        for (label, value, mono) in chunk {
            line = line.push(
                column![
                    text(label.clone()).size(theme::SIZE_DATA).color(p.n.ink_3),
                    text(value.clone())
                        .size(theme::SIZE_BODY)
                        .font(if *mono {
                            theme::FONT_DATA
                        } else {
                            theme::FONT_MEDIUM
                        })
                        .color(p.n.ink),
                ]
                .spacing(1)
                .width(Length::FillPortion(1)),
            );
        }
        for _ in chunk.len()..3 {
            line = line.push(Space::new().width(Length::FillPortion(1)));
        }
        grid = grid.push(line);
    }
    grid.into()
}

/// The rest of a recipe card under its settings: required fields, notes
/// and part settings.
fn recipe_extras<'a>(
    p: Palette,
    r: &'a printdex_core::Recipe,
    mut col: iced::widget::Column<'a, Message>,
) -> Element<'a, Message> {
    if !r.required.is_empty() {
        let names: Vec<String> = REQUIRABLE
            .iter()
            .filter(|(k, _)| r.required.contains(*k))
            .map(|(_, label)| t(label))
            .collect();
        col = col.push(
            text(t_args(
                "recipe-required",
                &[("fields", Arg::str(names.join(", ")))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2),
        );
    }
    for note in &r.notes {
        let (icon, body) = match &note.material {
            Some(m) => (Icon::Tip, format!("{}: {}", m.label(), note.text)),
            None => (Icon::Info, note.text.clone()),
        };
        col = col.push(
            row![
                icons::icon(icon, theme::ICON_DENSE, p.n.ink_2),
                text(body)
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink)
                    .width(Length::Fill),
            ]
            .spacing(theme::S3),
        );
    }
    for part in &r.parts {
        let vals: Vec<String> = recipe_rows(&part.settings)
            .into_iter()
            .map(|(l, v, _)| format!("{l} {v}"))
            .collect();
        col = col.push(
            button(
                row![
                    text(part.part.clone())
                        .size(theme::SIZE_CAPTION)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink),
                    text(vals.join(", "))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2)
                        .width(Length::Fill),
                ]
                .spacing(theme::S3),
            )
            .width(Length::Fill)
            .padding([2.0, theme::S2])
            .style(move |_, status| p.button_ghost(status))
            .on_press(pr(Pr::OpenRecipePart(part.part.clone()))),
        );
    }
    pane(p, col)
}

/// The print log under the organize pane.
pub fn print_log<'a>(app: &'a App, p: Palette, data: &'a ModelData) -> Element<'a, Message> {
    let n = data.attempts.len() as u64;
    // Effort worth acknowledging: the print time logged, when any was.
    let logged: u32 = data.attempts.iter().filter_map(|a| a.duration_min).sum();
    let caption = (n > 0).then(|| {
        let count = t_args(
            "log-count",
            &[("count", Arg::count(n)), ("n", Arg::str(n.to_string()))],
        );
        if logged == 0 {
            return count;
        }
        t_args(
            "log-count-time",
            &[
                ("attempts", Arg::str(count)),
                ("time", Arg::str(crate::log_form::format_duration(logged))),
            ],
        )
    });
    let head = section_head(p, Icon::LogPrint, t("log-title"), caption).push(
        button(
            row![
                icons::icon(Icon::LogPrint, theme::ICON_CHIP, p.n.ink_2),
                text(t("log-a-print")).size(theme::SIZE_CAPTION),
            ]
            .spacing(theme::S2)
            .align_y(Alignment::Center),
        )
        .padding([3.0, theme::S4])
        .style(move |_, status| p.button_secondary(status))
        .on_press(pr(Pr::OpenLog)),
    );
    let mut col = column![head].spacing(theme::S4);
    if data.attempts.is_empty() {
        col = col.push(
            text(t("log-empty"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2),
        );
        return pane(p, col);
    }
    let shown = if app.prints.show_all {
        data.attempts.len()
    } else {
        SHOWN_ATTEMPTS.min(data.attempts.len())
    };
    for (i, a) in data.attempts.iter().take(shown).enumerate() {
        if i > 0 {
            col = col.push(widgets::hairline(p));
        }
        col = col.push(entry(app, p, data, a));
    }
    let hidden = data.attempts.len().saturating_sub(shown);
    if hidden > 0 || app.prints.show_all && data.attempts.len() > SHOWN_ATTEMPTS {
        let (label, all) = if hidden > 0 {
            (
                t_args(
                    "log-show-earlier",
                    &[
                        ("count", Arg::count(hidden as u64)),
                        ("n", Arg::str(hidden.to_string())),
                    ],
                ),
                true,
            )
        } else {
            (t("log-show-fewer"), false)
        };
        col = col.push(
            button(text(label).size(theme::SIZE_CAPTION))
                .padding([3.0, theme::S4])
                .style(move |_, status| p.button_ghost(status))
                .on_press(pr(Pr::ShowAll(all))),
        );
    }
    pane(p, col)
}

fn small<'a>(p: Palette, label: String, msg: Message) -> Element<'a, Message> {
    button(text(label).size(theme::SIZE_CAPTION))
        .padding([3.0, theme::S4])
        .style(move |_, status| p.button_ghost(status))
        .on_press(msg)
        .into()
}

fn entry<'a>(
    app: &'a App,
    p: Palette,
    data: &'a ModelData,
    a: &'a Attempt,
) -> Element<'a, Message> {
    let (icon, word, color) = outcome(p, a.result);
    let mut meta = vec![date(a.printed_at)];
    if let Some(printer) = &a.settings.printer {
        meta.push(printer.clone());
    }

    // A print that came off the queue: the queue's list icon, quiet.
    let queued: Element<'a, Message> = if a.from_queue {
        super::widgets::with_tip(
            p,
            icons::icon(Icon::List, theme::ICON_DENSE, p.n.ink_3),
            t("log-from-queue"),
        )
    } else {
        Space::new().into()
    };
    let head = row![
        icons::icon(icon, theme::ICON_DENSE, color),
        text(word)
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(color),
        text(format!("· {}", meta.join(" · ")))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2)
            .wrapping(text::Wrapping::None)
            .width(Length::Fill),
        queued,
        text(t_args(
            "log-attempt",
            &[("n", Arg::str(a.number.to_string()))]
        ))
        .size(theme::SIZE_CAPTION)
        .color(p.n.ink_3),
        // Edit and delete sit on the heading line instead of a row of
        // their own under every attempt.
        row![
            ghost_icon(p, Icon::Rename, t("log-edit"), pr(Pr::OpenEdit(a.id))),
            ghost_icon(p, Icon::Remove, t("log-delete"), pr(Pr::AskDelete(a.id))),
        ]
        .spacing(theme::S1),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    let mut col = column![head].spacing(theme::S3);
    let device = super::sync::attempt_device(app, a.id);
    if !a.settings.is_empty() || a.duration_min.is_some() || device.is_some() {
        let mut chips = row![setting_chips(p, &a.settings, a.duration_min)]
            .spacing(theme::S3)
            .align_y(Alignment::Center);
        if let Some(d) = device {
            // Logged or last changed on another computer.
            chips = chips.push(text(d).size(theme::SIZE_CAPTION).color(p.n.ink_3));
        }
        col = col.push(chips);
    }
    if let Some(spools) = super::filament::attempt_spools(app, p, a) {
        col = col.push(spools);
    }
    if !a.notes.trim().is_empty() {
        col = col.push(
            text(a.notes.clone())
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink),
        );
    }
    let is_recipe = data
        .recipe
        .as_ref()
        .is_some_and(|r| r.from_attempt == Some(a.id));
    if is_recipe {
        col = col.push(
            text(t("log-recipe-from-this"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    if !a.photos.is_empty() {
        let mut photos = row![].spacing(theme::S3);
        for ph in &a.photos {
            photos = photos.push(
                mouse_area(photo_box(p, app.prints.shown_photo(&ph.path)))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .on_press(pr(Pr::OpenPhoto(ph.path.clone()))),
            );
        }
        col = col.push(photos.wrap().vertical_spacing(theme::S3));
    }

    // Inline prompts, then actions.
    match (&app.prints.note_for, app.prints.confirm_delete) {
        (Some((id, note)), _) if *id == a.id => {
            col = col.push(
                column![
                    text_input(&t("log-note-placeholder"), note)
                        .id(note_input_id())
                        .on_input(|s| pr(Pr::NoteInput(s)))
                        .on_submit(pr(Pr::CommitNote))
                        .size(theme::SIZE_BODY)
                        .padding([5.0, theme::S4])
                        .style(move |_, status| p.search_field(status)),
                    row![
                        text(t_args(
                            "log-note-hint",
                            &[(
                                "material",
                                Arg::str(
                                    a.settings
                                        .material
                                        .as_ref()
                                        .map(|m| m.label().to_owned())
                                        .unwrap_or_else(|| "none".to_owned())
                                )
                            )]
                        ))
                        .size(theme::SIZE_DATA)
                        .color(p.n.ink_3)
                        .width(Length::Fill),
                        small(p, t("action-cancel"), Message::Escape),
                        button(text(t("log-add-note")).size(theme::SIZE_CAPTION))
                            .padding([3.0, theme::S4])
                            .style(move |_, status| p.button_primary(status))
                            .on_press(pr(Pr::CommitNote)),
                    ]
                    .spacing(theme::S3)
                    .align_y(Alignment::Center),
                ]
                .spacing(theme::S3),
            );
        }
        (_, Some(id)) if id == a.id => {
            col = col.push(
                row![
                    text(t("log-delete-confirm"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2)
                        .width(Length::Fill),
                    small(p, t("action-cancel"), Message::Escape),
                    button(text(t("log-delete")).size(theme::SIZE_CAPTION))
                        .padding([3.0, theme::S4])
                        .style(move |_, status| p.button_danger(status))
                        .on_press(pr(Pr::ConfirmDelete(a.id))),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            );
        }
        _ => {
            // One text action at most: "Save as recipe" only on the newest
            // success (older ones are rarely what you want to keep), "Add as
            // note" on failures that say what went wrong.
            let newest_success = data
                .attempts
                .iter()
                .filter(|x| x.result == AttemptResult::Success)
                .max_by_key(|x| (x.printed_at, x.number))
                .map(|x| x.id);
            let action = match a.result {
                AttemptResult::Success if !is_recipe && newest_success == Some(a.id) => {
                    Some(small(p, t("log-save-recipe"), pr(Pr::SaveAsRecipe(a.id))))
                }
                AttemptResult::Failed | AttemptResult::Partial if !a.notes.trim().is_empty() => {
                    Some(small(p, t("log-add-as-note"), pr(Pr::StartNote(a.id))))
                }
                _ => None,
            };
            let ask = app
                .open_model_id()
                .and_then(|id| super::ai::after_failure_button(app, p, id, a));
            match (action, ask) {
                (Some(action), Some(ask)) => col = col.push(row![action, ask].spacing(theme::S3)),
                (Some(one), None) | (None, Some(one)) => col = col.push(row![one]),
                (None, None) => {}
            }
        }
    }
    if let Some(panel) = app
        .open_model_id()
        .and_then(|id| super::ai::after_failure_panel(app, p, id, data, a.id))
    {
        col = col.push(panel);
    }
    let fresh = app.prints.fresh == Some(a.id);
    // The new entry wears the accent ring while it lands, then the ring
    // fades and it settles in with the others.
    let ring = if fresh {
        app.motion.ring() * app.motion.entry_fade()
    } else {
        0.0
    };
    // The ring's inset goes with it, so the entry eases into line with
    // the others instead of jumping.
    let entry = container(col).padding(theme::S3 * ring).style(move |_| {
        if ring > 0.0 {
            p.faded(ring).pane(true, false)
        } else {
            container::Style::default()
        }
    });
    if !fresh {
        return entry.into();
    }
    // The slot opens at the top (280ms), then the entry comes up out of
    // the ground.
    let veil = 1.0 - app.motion.entry_fade();
    super::anim::grow(
        super::anim::veil(entry, p.t.ground, veil),
        app.motion.slot(),
    )
}

/// A labelled field.
fn field<'a>(
    p: Palette,
    label: String,
    input: Input,
    value: &'a str,
    hint: &str,
    unit: Option<&'static str>,
    error: bool,
) -> Element<'a, Message> {
    let mut inp = text_input(hint, value)
        .on_input(move |s| pr(Pr::Input(input, s)))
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
        });
    if input == Input::Printer {
        inp = inp.id(printer_input_id());
    }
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
        .width(Length::Fill)
        .into()
}

fn suggestion_row<'a>(
    p: Palette,
    items: Vec<String>,
    on: impl Fn(String) -> Message,
) -> Element<'a, Message> {
    let mut r = row![].spacing(theme::S3);
    for s in items {
        r = r.push(
            // Pills like the material quick filters, so they read as
            // choices to click rather than loose text under the field.
            button(text(s.clone()).size(theme::SIZE_CAPTION))
                .padding([2.0, theme::S4])
                .style(move |_, status| p.quick_filter(false, status))
                .on_press(on(s)),
        );
    }
    r.wrap().vertical_spacing(theme::S3).into()
}

/// Recipe editor: whether the fields are for the whole model or one part.
fn part_picker<'a>(p: Palette, f: &'a LogForm) -> Element<'a, Message> {
    let chip = |label: String, scope: Option<String>, marked: bool| {
        let on = f.scope == scope;
        let mut content = row![].spacing(theme::S2).align_y(Alignment::Center);
        if marked {
            // A part with settings of its own.
            content = content.push(icons::icon(Icon::Rename, theme::ICON_CHIP, p.t.accent_ink));
        }
        let mono = scope.is_some();
        content = content.push(text(label).size(theme::SIZE_CAPTION).font(if mono {
            theme::FONT_DATA
        } else {
            theme::FONT_MEDIUM
        }));
        button(content)
            .padding([3.0, theme::S4])
            .style(move |_, status| {
                if on {
                    p.segment(true, status)
                } else {
                    p.button_secondary(status)
                }
            })
            .on_press(pr(Pr::Scope(scope)))
    };
    let mut chips = row![chip(t("recipe-whole-model"), None, false)].spacing(theme::S2);
    for part in &f.parts {
        chips = chips.push(chip(
            part.clone(),
            Some(part.clone()),
            f.part_has_settings(part),
        ));
    }
    let caption = match &f.scope {
        None => t("recipe-parts-caption"),
        Some(part) => t_args("recipe-part-caption", &[("part", Arg::str(part.clone()))]),
    };
    column![
        text(t("recipe-applies-to"))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_2),
        chips.wrap().vertical_spacing(theme::S2),
        text(caption).size(theme::SIZE_CAPTION).color(p.n.ink_3),
    ]
    .spacing(theme::S2)
    .into()
}

/// The "Log a print" form (or the attempt and recipe editors), replacing
/// the side column.
pub fn form<'a>(app: &'a App, p: Palette, f: &'a LogForm) -> Element<'a, Message> {
    let (title, icon) = match f.mode {
        FormMode::Log => (t("log-a-print"), Icon::LogPrint),
        FormMode::Edit(_) => (t("log-edit-title"), Icon::LogPrint),
        FormMode::Recipe => (t("recipe-edit"), Icon::Notes),
    };
    let head = section_head(p, icon, title, None).push(ghost_icon(
        p,
        Icon::Close,
        t("action-close"),
        pr(Pr::Close),
    ));
    let mut body = column![head].spacing(theme::S5);
    let is_recipe = f.mode == FormMode::Recipe;
    let is_log = f.mode == FormMode::Log;
    // "recipe says X" for fields the sliced file filled.
    let hints: Vec<(Field, String, bool)> = if is_log {
        app.org
            .data
            .as_ref()
            .and_then(|(_, d)| d.recipe.as_ref())
            .map(|r| f.recipe_hints(r))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    // While a part is shown, the fields are the part's: a sliced file
    // only ever filled the whole model's.
    let whole = !(is_recipe && f.scope.is_some());
    let mark = |field: Field| {
        if whole {
            slicer_mark(p, f, field, &hints)
        } else {
            None
        }
    };

    if is_log && !f.sliced.is_empty() {
        body = body.push(sliced_row(p, f));
    }

    if is_recipe && f.has_part_choice() {
        body = body.push(part_picker(p, f));
    }
    if is_recipe && whole && !f.sliced.is_empty() {
        body = body.push(sliced_row(p, f));
    }

    if !is_recipe {
        let outcomes = [
            AttemptResult::Success,
            AttemptResult::Partial,
            AttemptResult::Failed,
        ];
        let chosen = f
            .outcome
            .and_then(|o| outcomes.iter().position(|x| *x == o));
        let indicator = match f.outcome {
            Some(o) => {
                let (_, _, color) = outcome(p, o);
                let wash = match o {
                    AttemptResult::Success => p.status.ok_soft,
                    AttemptResult::Partial => p.status.partial_soft,
                    AttemptResult::Failed => p.status.fail_soft,
                };
                Indicator {
                    fill: wash,
                    edge: color,
                    edge_width: 1.5,
                    radius: theme::RADIUS_CONTROL - 3.0,
                }
            }
            None => p.segment_indicator(),
        };
        let mut seg = row![].spacing(theme::S1);
        for o in outcomes {
            let (icon, word, color) = outcome(p, o);
            let on = f.outcome == Some(o);
            seg = seg.push(
                button(
                    container(
                        row![
                            icons::icon(
                                icon,
                                theme::ICON_DENSE,
                                if on { color } else { p.n.ink_3 }
                            ),
                            text(word).size(theme::SIZE_BODY),
                        ]
                        .spacing(theme::S3)
                        .align_y(Alignment::Center),
                    )
                    .center_x(Length::Fill),
                )
                .width(Length::Fill)
                .padding([4.0, theme::S4])
                .style(move |_, status| {
                    // The chosen outcome takes its status colour (DESIGN.md
                    // "Outcome picker"), never the accent; its wash and
                    // edge are the indicator sliding underneath.
                    let mut s = p.segment(false, status);
                    if on {
                        s.background = None;
                        s.text_color = color;
                    }
                    s
                })
                .radius(theme::RADIUS_CONTROL - 3.0)
                .on_press(pr(Pr::Outcome(o))),
            );
        }
        let missing = has_error(f, Field::Outcome);
        body = body.push(
            column![
                row![
                    text(t("form-outcome"))
                        .size(theme::SIZE_DATA)
                        .color(p.n.ink_2),
                    Space::new().width(Length::Fill),
                    text(t("form-outcome-keys"))
                        .size(theme::SIZE_DATA)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink_3),
                ]
                .align_y(Alignment::Center),
                container(Slide::new(seg, chosen, indicator))
                    .padding(2)
                    .style(move |_| {
                        let mut s = p.segmented();
                        if missing {
                            s.border.color = p.status.fail;
                            s.border.width = 1.5;
                        }
                        s
                    }),
            ]
            .spacing(theme::S1),
        );
        if let Some(line) = f.queue {
            body = body.push(queue_line(p, f, line));
        }
        if f.recipe_tick_shown() {
            body = body.push(recipe_tick(p, f));
        }
        if f.prefilled && !f.settings_folded() {
            let note = if f.from_slicer.is_empty() {
                t("form-prefilled")
            } else {
                t("form-prefilled-slicer")
            };
            body = body.push(
                row![
                    icons::icon(Icon::Sparkle, theme::ICON_DENSE, p.t.accent_ink),
                    text(note).size(theme::SIZE_CAPTION).color(p.n.ink_2),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            );
        }
    }

    // Printer (+ date).
    let printer = marked(
        field(
            p,
            t("form-printer"),
            Input::Printer,
            &f.printer,
            &f.hint(Input::Printer),
            None,
            false,
        ),
        mark(Field::Printer),
    );
    if is_recipe {
        body = body.push(printer);
    } else {
        body = body.push(
            row![
                printer,
                field(
                    p,
                    t("form-date"),
                    Input::Date,
                    &f.date,
                    &f.hint(Input::Date),
                    None,
                    has_error(f, Field::Date)
                ),
            ]
            .spacing(theme::S4),
        );
    }
    if is_log && let Some(name) = &f.slicer_printer_hint {
        body = body.push(note_line(
            Icon::Info,
            p.n.ink_2,
            t_args("form-sliced-for", &[("printer", Arg::str(name.clone()))]),
        ));
    }
    let printers = app.prints.printer_suggestions(&f.printer);
    if !printers.is_empty() && !f.printer.is_empty() || f.printer.is_empty() && !printers.is_empty()
    {
        body = body.push(suggestion_row(p, printers, |s| {
            pr(Pr::Input(Input::Printer, s))
        }));
    }

    // Material and the numbers. A log filled in from the recipe folds
    // them into one summary line: most prints follow the recipe, and the
    // outcome and notes are what the user came to write.
    if f.settings_folded() {
        body = body.push(folded_settings(p, f, &hints));
    } else {
        let mut settings = column![].spacing(theme::S5);
        // Material.
        settings = settings.push(
            row![
                marked(
                    field(
                        p,
                        t("form-material"),
                        Input::Material,
                        &f.material,
                        &f.hint(Input::Material),
                        None,
                        false
                    ),
                    mark(Field::Material),
                ),
                marked(
                    field(
                        p,
                        t("form-filament"),
                        Input::Filament,
                        &f.filament,
                        &f.hint(Input::Filament),
                        None,
                        false
                    ),
                    mark(Field::Filament),
                ),
            ]
            .spacing(theme::S4),
        );
        let known: Vec<String> = Material::KNOWN
            .iter()
            .map(|m| m.label().to_owned())
            .filter(|m| !m.eq_ignore_ascii_case(f.material.trim()))
            .collect();
        settings = settings.push(suggestion_row(p, known, |s| {
            pr(Pr::Input(Input::Material, s))
        }));

        // Numbers.
        settings = settings.push(
            row![
                marked(
                    field(
                        p,
                        t("form-layer"),
                        Input::Layer,
                        &f.layer,
                        &f.hint(Input::Layer),
                        Some("mm"),
                        has_error(f, Field::Layer)
                    ),
                    mark(Field::Layer),
                ),
                marked(
                    field(
                        p,
                        t("form-nozzle"),
                        Input::Nozzle,
                        &f.nozzle,
                        &f.hint(Input::Nozzle),
                        Some("mm"),
                        has_error(f, Field::Nozzle)
                    ),
                    mark(Field::Nozzle),
                ),
                marked(
                    field(
                        p,
                        t("form-infill"),
                        Input::Infill,
                        &f.infill,
                        &f.hint(Input::Infill),
                        Some("%"),
                        has_error(f, Field::Infill)
                    ),
                    mark(Field::Infill),
                ),
            ]
            .spacing(theme::S4),
        );
        settings = settings.push(
            row![
                marked(
                    field(
                        p,
                        t("form-bed"),
                        Input::Bed,
                        &f.bed,
                        &f.hint(Input::Bed),
                        Some("°C"),
                        has_error(f, Field::Bed)
                    ),
                    mark(Field::Bed),
                ),
                marked(
                    field(
                        p,
                        t("form-hotend"),
                        Input::Hotend,
                        &f.hotend,
                        &f.hint(Input::Hotend),
                        Some("°C"),
                        has_error(f, Field::Hotend)
                    ),
                    mark(Field::Hotend),
                ),
                marked(
                    field(
                        p,
                        t("form-walls"),
                        Input::Walls,
                        &f.walls,
                        &f.hint(Input::Walls),
                        None,
                        has_error(f, Field::Walls)
                    ),
                    mark(Field::Walls),
                ),
            ]
            .spacing(theme::S4),
        );
        let supports = f.supports;
        // On a part, "not set" means "as the whole model".
        let unset = if f.scope.is_some() {
            t("form-as-model")
        } else {
            t("form-unset")
        };
        settings = settings.push(
            column![
                label_with_mark(p, t("form-supports"), mark(Field::Supports)),
                segmented(
                    p,
                    &[
                        (None, None, Some(unset.clone())),
                        (Some(Supports::None), None, Some(t("supports-none"))),
                        (Some(Supports::Normal), None, Some(t("supports-normal"))),
                        (Some(Supports::Tree), None, Some(t("supports-tree"))),
                    ],
                    supports,
                    |s| pr(Pr::Supports(s)),
                ),
            ]
            .spacing(theme::S1),
        );
        settings = settings.push(
            column![
                label_with_mark(p, t("form-adhesion"), mark(Field::Adhesion)),
                segmented(
                    p,
                    &[
                        (None, None, Some(unset.clone())),
                        (Some(Adhesion::Skirt), None, Some(t("adhesion-skirt"))),
                        (Some(Adhesion::Brim), None, Some(t("adhesion-brim"))),
                        (Some(Adhesion::Raft), None, Some(t("adhesion-raft"))),
                    ],
                    f.adhesion,
                    |a| pr(Pr::Adhesion(a)),
                ),
            ]
            .spacing(theme::S1),
        );
        body = body.push(settings);
    }

    if !is_recipe {
        if let Some(rows) = super::filament::spool_rows(app, p, f) {
            body = body.push(rows);
        }
    } else if f.scope.is_none()
        && let Some(pick) = super::filament::recipe_filament(app, p, f)
    {
        body = body.push(pick);
    }

    if is_recipe && f.scope.is_some() {
        body = body.push(row![widgets::icon_button(
            p,
            Icon::Undo,
            t("recipe-part-clear"),
            Palette::button_secondary,
            Some(pr(Pr::ClearPart)),
        )]);
    } else if is_recipe {
        // Required flags and notes.
        let mut req = row![].spacing(theme::S2);
        for (key, label) in REQUIRABLE {
            let on = f.required.contains(key);
            let mut content = row![].spacing(theme::S2).align_y(Alignment::Center);
            if on {
                content = content.push(icons::icon(Icon::Check, theme::ICON_CHIP, p.t.accent_ink));
            }
            content = content.push(text(t(label)).size(theme::SIZE_CAPTION));
            req = req.push(
                button(content)
                    .padding([3.0, theme::S4])
                    .style(move |_, status| {
                        if on {
                            p.segment(true, status)
                        } else {
                            p.button_secondary(status)
                        }
                    })
                    .on_press(pr(Pr::ToggleRequired(key))),
            );
        }
        body = body.push(
            column![
                text(t("form-required"))
                    .size(theme::SIZE_DATA)
                    .color(p.n.ink_2),
                req.wrap().vertical_spacing(theme::S2),
            ]
            .spacing(theme::S1),
        );
        let mut notes = column![
            text(t("form-recipe-notes"))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_2)
        ]
        .spacing(theme::S2);
        for (i, note) in f.recipe_notes.iter().enumerate() {
            let body_text = match &note.material {
                Some(m) => format!("{}: {}", m.label(), note.text),
                None => note.text.clone(),
            };
            notes = notes.push(
                row![
                    text(body_text)
                        .size(theme::SIZE_CAPTION)
                        .width(Length::Fill),
                    ghost_icon(
                        p,
                        Icon::Close,
                        t("form-remove-note"),
                        pr(Pr::RemoveRecipeNote(i))
                    ),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            );
        }
        notes = notes.push(
            text_input(&t("form-new-note"), &f.new_note)
                .on_input(|s| pr(Pr::Input(Input::NewNote, s)))
                .on_submit(pr(Pr::Save))
                .size(theme::SIZE_BODY)
                .padding([5.0, theme::S4])
                .style(move |_, status| p.search_field(status)),
        );
        body = body.push(notes);
    } else {
        body = body.push(
            row![field(
                p,
                t("form-duration"),
                Input::Duration,
                &f.duration,
                &t("form-duration-hint"),
                None,
                has_error(f, Field::Duration)
            )]
            .push(
                container(match f.duration_from {
                    Some(from) => Element::from(
                        text(match from {
                            printdex_core::DurationSource::Slicer => t("form-duration-from-slicer"),
                            printdex_core::DurationSource::LastPrint => {
                                t("form-duration-from-last")
                            }
                        })
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_3),
                    ),
                    None => Space::new().into(),
                })
                .width(Length::FillPortion(1))
                .padding(iced::Padding {
                    bottom: 7.0,
                    ..iced::Padding::ZERO
                }),
            )
            // Bottom-aligned, so the note sits on the input's line. A
            // `Fill` height here would stretch the row to the scrollable's
            // unbounded height and blank the whole form.
            .align_y(Alignment::End)
            .spacing(theme::S5),
        );
        let label = match f.outcome {
            Some(AttemptResult::Partial | AttemptResult::Failed) => t("form-what-went-wrong"),
            _ => t("form-notes"),
        };
        body = body.push(
            column![
                text(label).size(theme::SIZE_DATA).color(p.n.ink_2),
                text_editor(&f.notes)
                    .on_action(|a| pr(Pr::Notes(a)))
                    .size(theme::SIZE_BODY)
                    .padding(theme::S4)
                    .height(NOTES_HEIGHT)
                    .key_binding(|kp| {
                        if kp.key == keyboard::Key::Named(keyboard::key::Named::Enter)
                            && kp.modifiers.command()
                        {
                            Some(text_editor::Binding::Custom(pr(Pr::Save)))
                        } else {
                            text_editor::Binding::from_key_press(kp)
                        }
                    })
                    .style(move |_, status| super::organize::editor_style(p, status)),
            ]
            .spacing(theme::S1),
        );
        // Photos: existing (edit) and to be added.
        let existing = match f.mode {
            FormMode::Edit(id) => app
                .org
                .data
                .as_ref()
                .and_then(|(_, d)| d.attempts.iter().find(|a| a.id == id))
                .map(|a| a.photos.clone())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let mut photos = row![].spacing(theme::S3);
        for ph in existing {
            photos = photos.push(photo_tile(
                p,
                app.prints.shown_photo(&ph.path),
                pr(Pr::RemovePhoto(ph.id)),
            ));
        }
        for (i, path) in f.photos.iter().enumerate() {
            photos = photos.push(photo_tile(
                p,
                app.prints.shown_photo(path),
                pr(Pr::RemovePendingPhoto(i)),
            ));
        }
        body = body.push(photos.wrap().vertical_spacing(theme::S3));
        body = body.push(
            button(
                row![
                    icons::icon(Icon::AddPhoto, theme::ICON, p.n.ink_2),
                    text(t("form-photo-add"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([theme::S5, theme::S5])
            .style(move |_, status| {
                let mut s = p.button_ghost(status);
                s.border.color = p.n.rule;
                s.border.width = 1.0;
                s
            })
            .on_press(pr(Pr::PickPhotos)),
        );
    }

    if let Some((_, msg)) = &f.error {
        body = body.push(
            row![
                icons::icon(Icon::Failed, theme::ICON_DENSE, p.status.fail),
                text(msg.clone())
                    .size(theme::SIZE_CAPTION)
                    .color(p.status.fail),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        );
    }

    let (offset, alpha) = app.motion.panel();
    container(
        container(body)
            .padding(theme::S6)
            .width(Length::Fill)
            .style(move |_| {
                let mut s = p.pane(false, false);
                if let Some(iced::Background::Color(c)) = s.background {
                    s.background = Some(
                        Color {
                            a: c.a * alpha,
                            ..c
                        }
                        .into(),
                    );
                }
                s
            }),
    )
    .padding(Padding {
        left: offset,
        ..Padding::ZERO
    })
    .into()
}

/// A photo square: the bounded display file once loaded, an empty well
/// while it loads or when it can't be shown.
fn photo_box<'a>(p: Palette, shown: Option<&std::path::Path>) -> Element<'a, Message> {
    let inner: Element<'a, Message> = match shown {
        Some(path) => image(image::Handle::from_path(path))
            .width(PHOTO)
            .height(PHOTO)
            .content_fit(iced::ContentFit::Cover)
            .into(),
        None => Space::new().into(),
    };
    container(inner)
        .width(PHOTO)
        .height(PHOTO)
        .clip(true)
        .style(move |_| p.well())
        .into()
}

fn photo_tile<'a>(
    p: Palette,
    shown: Option<&std::path::Path>,
    remove: Message,
) -> Element<'a, Message> {
    iced::widget::stack![
        photo_box(p, shown),
        container(
            button(icons::icon(Icon::Close, theme::ICON_CHIP, p.n.ink))
                .padding(2)
                .style(move |_, status| p.button_secondary(status))
                .on_press(remove),
        )
        .width(PHOTO)
        .align_right(PHOTO),
    ]
    .into()
}

/// "Attempt 4 saved".
pub fn toast<'a>(p: Palette, msg: &str) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::Success, theme::ICON_DENSE, p.status.ok),
            text(msg.to_owned()).size(theme::SIZE_CAPTION),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
    .padding([theme::S4, theme::S5])
    .width(Length::Fill)
    .style(move |_| container::Style {
        shadow: iced::Shadow {
            // Fades with the toast (the palette carries its opacity).
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.18 * p.fade),
            offset: iced::Vector::new(0.0, 4.0),
            blur_radius: 16.0,
        },
        ..p.tooltip()
    })
    .into()
}

/// The fit chip of a card, if it has one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FitChip {
    /// No part fits any printer; the model's longest side in mm.
    TooBig(Option<f32>),
    /// Some parts fit, some don't (shown with a "Fits on" filter only).
    Partly,
}

/// Which fit chip `hit` shows. "Too big" always (it is only judged for
/// models measured end to end); "Partly fits" only while a fits filter is
/// active, as the filter also keeps those.
pub fn fit_chip(hit: &printdex_core::ModelHit, fits_filter: bool) -> Option<FitChip> {
    match hit.fit {
        printdex_core::FitState::TooBig => Some(FitChip::TooBig(hit.fit_largest)),
        printdex_core::FitState::Partly if fits_filter => Some(FitChip::Partly),
        _ => None,
    }
}

/// A chip in the warning tone.
fn warning_chip<'a>(p: Palette, s: String) -> Element<'a, Message> {
    container(
        text(s)
            .size(theme::SIZE_DATA)
            .font(theme::FONT_MEDIUM)
            .color(p.status.partial)
            .wrapping(text::Wrapping::None),
    )
    .padding([1.0, 6.0])
    .style(move |_| container::Style {
        background: Some(p.status.partial_soft.into()),
        ..p.chip()
    })
    .into()
}

fn fit_chip_element<'a>(p: Palette, chip: FitChip) -> Element<'a, Message> {
    match chip {
        FitChip::Partly => self::chip(p, t("card-partly-fits"), false),
        FitChip::TooBig(mm) => {
            let label = warning_chip(p, t("card-too-big"));
            let Some(mm) = mm else {
                return label;
            };
            iced::widget::tooltip(
                label,
                container(
                    text(t_args(
                        "card-too-big-tip",
                        &[("mm", Arg::str(format!("{mm:.0}")))],
                    ))
                    .size(theme::SIZE_CAPTION),
                )
                .padding([3.0, theme::S3])
                .style(move |_| p.tooltip()),
                iced::widget::tooltip::Position::Bottom,
            )
            .into()
        }
    }
}

/// Card chips, at most two: "Too big" or "Partly fits" when `hit` has
/// one (see [`fit_chip`]), the recipe material, then "Supports" when the
/// recipe needs supports, else the layer height. Models without a recipe
/// still get the fit chip.
pub fn card_chips<'a>(
    p: Palette,
    hit: &printdex_core::ModelHit,
    fits_filter: bool,
) -> Option<Element<'a, Message>> {
    let mut chips: Vec<Element<'a, Message>> = Vec::new();
    if let Some(f) = fit_chip(hit, fits_filter) {
        chips.push(fit_chip_element(p, f));
    }
    if let Some(r) = &hit.recipe {
        if let Some(m) = &r.material {
            chips.push(material_chip(p, m));
        }
        match (r.supports, r.layer_mm) {
            (Some(Supports::Normal | Supports::Tree), _) => {
                chips.push(chip(p, t("card-supports"), false));
            }
            (_, Some(l)) => chips.push(chip(p, layer_text(l), true)),
            _ => {}
        }
    }
    chips.truncate(2);
    if chips.is_empty() {
        return None;
    }
    Some(
        iced::widget::Row::with_children(chips)
            .spacing(theme::S2)
            .into(),
    )
}

/// "Printed 3× · 16 Nov 2026", "Failed · …" or "Never printed".
pub fn status_line<'a>(
    p: Palette,
    last: Option<&printdex_core::LastPrint>,
) -> Element<'a, Message> {
    // Never printed is the common case and an absence, so it shows
    // nothing; the "Never printed" smart filter finds those models.
    let (icon, word, color, when) = match last {
        None => return Space::new().into(),
        Some(l) => {
            let (icon, word, color) = match l.result {
                AttemptResult::Success => (
                    Icon::Success,
                    t_args("card-printed", &[("n", Arg::str(l.successes.to_string()))]),
                    p.status.ok,
                ),
                r => outcome(p, r),
            };
            (icon, word, color, Some(date(l.at)))
        }
    };
    let mut r = row![
        icons::icon(icon, theme::ICON_CHIP, color),
        text(word)
            .size(theme::SIZE_DATA)
            .font(theme::FONT_MEDIUM)
            .color(color)
            .wrapping(text::Wrapping::None),
    ]
    .spacing(theme::S2)
    .align_y(Alignment::Center);
    if let Some(d) = when {
        r = r.push(
            text(format!("· {d}"))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        );
    }
    r.into()
}

/// The form's Save and Cancel row. The model view pins it to the bottom
/// of the window, so Save never scrolls out of reach.
pub fn form_foot<'a>(app: &'a App, p: Palette, f: &'a LogForm) -> Element<'a, Message> {
    let save_label = match f.mode {
        FormMode::Log => t("form-save-attempt"),
        _ => t("action-save"),
    };
    let mut save = button(
        row![
            icons::icon(Icon::Check, theme::ICON_DENSE, p.t.on_primary),
            text(save_label).size(theme::SIZE_BODY),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    )
    .padding([6.0, theme::S5])
    .style(move |_, status| p.button_primary(status));
    if !app.prints.saving {
        save = save.on_press(pr(Pr::Save));
    }
    let foot = row![
        super::statusbar::hint(p, "Ctrl Enter", t("form-key-save")),
        Space::new().width(Length::Fill),
        button(text(t("action-cancel")).size(theme::SIZE_BODY))
            .padding([6.0, theme::S5])
            .style(move |_, status| p.button_ghost(status))
            .on_press(pr(Pr::Close)),
        save,
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);

    let (offset, alpha) = app.motion.panel();
    container(
        container(foot)
            .padding([theme::S4, theme::S6])
            .width(Length::Fill)
            .style(move |_| {
                let mut s = p.pane(false, false);
                s.background = Some(
                    Color {
                        a: alpha,
                        ..p.t.surface
                    }
                    .into(),
                );
                s
            }),
    )
    .padding(Padding {
        left: offset,
        ..Padding::ZERO
    })
    .into()
}

/// A small icon and caption: a mark or hint under a field.
fn note_line<'a>(icon: Icon, color: Color, words: String) -> Element<'a, Message> {
    row![
        icons::icon(icon, theme::ICON_CHIP, color),
        text(words).size(theme::SIZE_DATA).color(color),
    ]
    .spacing(theme::S2)
    .align_y(Alignment::Center)
    .into()
}

/// "recipe says 0.20 mm" (warning colour when the recipe requires the
/// field) or "from slicer", for a field the sliced file filled.
fn slicer_mark<'a>(
    p: Palette,
    f: &LogForm,
    field: Field,
    hints: &[(Field, String, bool)],
) -> Option<Element<'a, Message>> {
    if let Some((_, value, required)) = hints.iter().find(|h| h.0 == field) {
        let (icon, color) = if *required {
            (Icon::Alert, p.status.partial)
        } else {
            (Icon::Info, p.n.ink_2)
        };
        let words = t_args("form-recipe-says", &[("value", Arg::str(value.clone()))]);
        return Some(note_line(icon, color, words));
    }
    f.from_slicer
        .contains(&field)
        .then(|| note_line(Icon::Layers, p.n.ink_3, t("form-from-slicer")))
}

/// A field with its mark under it.
fn marked<'a>(
    field: Element<'a, Message>,
    mark: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    match mark {
        Some(m) => column![field, m]
            .spacing(theme::S1)
            .width(Length::Fill)
            .into(),
        None => field,
    }
}

/// A field label with its mark at the end of the line.
fn label_with_mark<'a>(
    p: Palette,
    label: String,
    mark: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut r = row![
        text(label)
            .size(theme::SIZE_DATA)
            .color(p.n.ink_2)
            .width(Length::Fill)
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(m) = mark {
        r = r.push(m);
    }
    r.into()
}

/// The translated name of a settings field.
fn field_name(field: Field) -> String {
    t(match field {
        Field::Printer => "form-printer",
        Field::Material => "form-material",
        Field::Filament => "form-filament",
        Field::Layer => "form-layer",
        Field::Nozzle => "form-nozzle",
        Field::Bed => "form-bed",
        Field::Hotend => "form-hotend",
        Field::Infill => "form-infill",
        Field::Walls => "form-walls",
        Field::Supports => "form-supports",
        Field::Adhesion => "form-adhesion",
        _ => "form-notes",
    })
}

/// A choice in the Sliced file pick.
#[derive(Clone, Debug, PartialEq)]
enum SlicedPick {
    /// A file, with its label ("Benchy.gcode.3mf · 2 days ago").
    File(SourcePath, String),
    Choose,
    /// No file: "None (use recipe)" in a log, "None" in the recipe editor.
    Off(bool),
}

impl std::fmt::Display for SlicedPick {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SlicedPick::File(_, label) => out.write_str(label),
            SlicedPick::Choose => out.write_str(&t("form-sliced-choose")),
            SlicedPick::Off(false) => out.write_str(&t("form-sliced-none")),
            SlicedPick::Off(true) => out.write_str(&t("recipe-fill-none")),
        }
    }
}

/// A plate in the Plate pick: its number, and its name when it has one.
#[derive(Clone, Debug, PartialEq)]
struct PlatePick(u32, String);

impl std::fmt::Display for PlatePick {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str(&self.1)
    }
}

/// `name` cut to at most `max` characters by dropping the middle, so the
/// start and the extension stay (a pick list cannot ellipsize by itself).
fn shorten_middle(name: &str, max: usize) -> String {
    let chars: Vec<char> = name.chars().collect();
    if chars.len() <= max {
        return name.to_string();
    }
    let tail = max / 2;
    let head = max.saturating_sub(tail).saturating_sub(1);
    let start: String = chars.iter().take(head).collect();
    let end: String = chars
        .iter()
        .skip(chars.len().saturating_sub(tail))
        .collect();
    format!("{start}…{end}")
}

/// The Sliced file row at the top of a new log: the file (and plate)
/// the settings, time and grams come from, and what it says.
fn sliced_row<'a>(p: Palette, f: &'a LogForm) -> Element<'a, Message> {
    let now = crate::format::now_ms();
    let in_recipe = f.mode == FormMode::Recipe;
    let mut picks: Vec<SlicedPick> = f
        .sliced
        .iter()
        .map(|s| {
            let label = match s.path {
                SourcePath::Library(..) => {
                    format!(
                        "{} · {}",
                        shorten_middle(&s.file_name, 18),
                        crate::sync_ui::ago(s.mtime_ms, now)
                    )
                }
                SourcePath::External(_) => shorten_middle(&s.file_name, 40),
            };
            SlicedPick::File(s.path.clone(), label)
        })
        .collect();
    let selected = match &f.choice {
        Some(c) => picks
            .iter()
            .find(|x| matches!(x, SlicedPick::File(path, _) if *path == c.source))
            .cloned(),
        None => Some(SlicedPick::Off(in_recipe)),
    };
    picks.push(SlicedPick::Choose);
    picks.push(SlicedPick::Off(in_recipe));
    let file_pick = widgets::pick(
        p,
        picks,
        selected,
        (theme::CONTROL_SMALL + 2.0, Length::Fill),
        None,
        |x| match x {
            SlicedPick::File(source, _) => pr(Pr::PickSliced(Some(SlicedChoice {
                source,
                plate: None,
            }))),
            SlicedPick::Choose => pr(Pr::ChooseSlicedFile),
            SlicedPick::Off(_) => pr(Pr::PickSliced(None)),
        },
    );
    let mut line = row![
        column![
            text(t(if in_recipe {
                "recipe-fill-from"
            } else {
                "form-sliced-file"
            }))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_2),
            file_pick,
        ]
        .spacing(theme::S1)
        .width(Length::Fill)
    ]
    .spacing(theme::S4);
    if let (Some(read), Some(c)) = (&f.sliced_read, &f.choice)
        && read.plates.len() > 1
    {
        let plates: Vec<PlatePick> = read
            .plates
            .iter()
            .map(|pl| {
                let label = match pl.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                    Some(name) => format!("{} · {name}", pl.index),
                    None => pl.index.to_string(),
                };
                PlatePick(pl.index, label)
            })
            .collect();
        let shown = crate::log_form::chosen_plate(read).map(|pl| pl.index);
        let selected = plates.iter().find(|x| Some(x.0) == shown).cloned();
        let source = c.source.clone();
        line = line.push(
            column![
                text(t("form-sliced-plate"))
                    .size(theme::SIZE_DATA)
                    .color(p.n.ink_2),
                widgets::pick(
                    p,
                    plates,
                    selected,
                    (theme::CONTROL_SMALL + 2.0, Length::Fill),
                    None,
                    move |x: PlatePick| {
                        pr(Pr::PickSliced(Some(SlicedChoice {
                            source: source.clone(),
                            plate: Some(x.0),
                        })))
                    }
                ),
            ]
            .spacing(theme::S1)
            .width(112),
        );
    }
    let mut col = column![line].spacing(theme::S1);
    if f.choice.is_some() {
        let caption = if f.sliced_failed {
            Some(t("form-sliced-unreadable"))
        } else {
            f.sliced_read.as_ref().map(crate::log_form::sliced_summary)
        };
        if let Some(c) = caption {
            col = col.push(text(c).size(theme::SIZE_CAPTION).color(p.n.ink_3));
        }
        if !in_recipe && let Some(at) = f.sliced_stale() {
            col = col.push(note_line(
                Icon::Recent,
                p.n.ink_2,
                t_args("form-sliced-stale", &[("date", Arg::str(date(at)))]),
            ));
        }
    }
    if in_recipe && f.choice.is_none() {
        col = col.push(
            text(t("recipe-fill-caption"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    col.into()
}

/// One line standing in for the settings of a log filled in from the
/// recipe or a sliced file: what will be saved, where it came from, how
/// it differs from the recipe, and a way to change it.
fn folded_settings<'a>(
    p: Palette,
    f: &'a LogForm,
    hints: &[(Field, String, bool)],
) -> Element<'a, Message> {
    let summary = f
        .settings()
        .map(|s| setting_chips(p, &s, None))
        .unwrap_or_else(|_| Space::new().into());
    let heading = if f.from_slicer.is_empty() {
        t("form-settings-folded")
    } else {
        t("form-settings-folded-slicer")
    };
    let mut marks = row![].spacing(theme::S4);
    if !f.from_slicer.is_empty() {
        marks = marks.push(note_line(Icon::Layers, p.n.ink_3, t("form-from-slicer")));
    }
    for (field, value, required) in hints {
        let (icon, color) = if *required {
            (Icon::Alert, p.status.partial)
        } else {
            (Icon::Info, p.n.ink_2)
        };
        marks = marks.push(note_line(
            icon,
            color,
            t_args(
                "form-recipe-says-field",
                &[
                    ("field", Arg::str(field_name(*field))),
                    ("value", Arg::str(value.clone())),
                ],
            ),
        ));
    }
    let mut inner = column![
        row![
            icons::icon(Icon::Sparkle, theme::ICON_DENSE, p.t.accent_ink),
            text(heading)
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2)
                .width(Length::Fill),
            text(t("form-settings-change"))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink),
            icons::icon(Icon::ChevronDown, theme::ICON_DENSE, p.n.ink_2),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
        summary,
    ]
    .spacing(theme::S3);
    if !f.from_slicer.is_empty() || !hints.is_empty() {
        inner = inner.push(marks.wrap().vertical_spacing(theme::S2));
    }
    button(inner)
        .width(Length::Fill)
        .padding([theme::S4, theme::S4])
        .style(move |_, status| p.button_secondary(status))
        .on_press(pr(Pr::ShowSettings))
        .into()
}

/// "Takes one off the queue (2 of 4 left)" with its switch: on for a
/// success that covers the entry, off for the other outcomes (only a
/// success counts, so the switch only moves then).
fn queue_line<'a>(p: Palette, f: &LogForm, line: printdex_core::QueueLine) -> Element<'a, Message> {
    let switchable = f.queue_switchable();
    let label = t_args(
        "log-queue-line",
        &[
            ("left", Arg::str(line.left.to_string())),
            ("wanted", Arg::str(line.wanted.to_string())),
        ],
    );
    let switch = super::focus::toggler(f.queue_on)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle_maybe(switchable.then_some(|on| pr(Pr::QueueOn(on))));
    let mut col = column![
        row![
            icons::icon(Icon::List, theme::ICON_DENSE, p.n.ink_2),
            text(label)
                .size(theme::SIZE_CAPTION)
                .color(if switchable { p.n.ink } else { p.n.ink_2 })
                .width(Length::Fill),
            switch,
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S1);
    if f.outcome.is_some() && !switchable {
        col = col.push(
            text(t("log-queue-only-success"))
                .size(theme::SIZE_DATA)
                .color(p.n.ink_3),
        );
    }
    col.into()
}

/// "Save as recipe" in a new log of a success, while the model's recipe
/// has no settings (recipe autofill spec, goal 2).
fn recipe_tick<'a>(p: Palette, f: &LogForm) -> Element<'a, Message> {
    let switch = super::focus::toggler(f.save_recipe)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(|on| pr(Pr::SaveRecipeTick(on)));
    column![
        row![
            icons::icon(Icon::Notes, theme::ICON_DENSE, p.n.ink_2),
            text(t("log-recipe-tick"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink)
                .width(Length::Fill),
            switch,
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
        text(t("log-recipe-tick-caption"))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_3),
    ]
    .spacing(theme::S1)
    .into()
}

#[cfg(test)]
mod tests {
    use super::{FitChip, card_chips, fit_chip, shorten_middle};
    use crate::theme::{ColorTheme, Mode, Palette, Surface};
    use printdex_core::{FitState, ModelHit};

    fn hit(fit: FitState) -> ModelHit {
        let mut h = crate::search::test_hit("Big");
        h.fit = fit;
        h.fit_largest = Some(412.0);
        h
    }

    #[test]
    fn card_shows_too_big_without_recipe() {
        let p = Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid);
        let big = hit(FitState::TooBig);
        assert!(big.recipe.is_none());
        assert_eq!(fit_chip(&big, false), Some(FitChip::TooBig(Some(412.0))));
        assert!(card_chips(p, &big, false).is_some());
        assert!(card_chips(p, &hit(FitState::Fits), false).is_none());
        assert!(card_chips(p, &hit(FitState::Unknown), true).is_none());
    }

    #[test]
    fn partly_chip_only_with_fits_filter() {
        let partly = hit(FitState::Partly);
        assert_eq!(fit_chip(&partly, false), None);
        assert_eq!(fit_chip(&partly, true), Some(FitChip::Partly));
    }

    #[test]
    fn long_names_lose_their_middle_and_keep_the_extension() {
        assert_eq!(shorten_middle("Clip.gcode", 18), "Clip.gcode");
        let s = shorten_middle("Benchy_PLA_0.2mm.gcode.3mf", 18);
        assert_eq!(s.chars().count(), 18);
        assert!(s.starts_with("Benchy_") && s.ends_with("gcode.3mf") && s.contains('…'));
    }
}
