//! The Printers screen (printer maintenance design §9, layout A "Hour
//! rail"): each printer gets a rail of its print hours with a line where
//! it is now and every hour-based job pinned where it comes due, so how
//! much printing is left before each job reads at a glance. Due and
//! coming-up jobs sit under the rail with Done.

use iced::widget::{
    Space, column, container, pin, responsive, row, scrollable, stack, svg, text, text_input,
};
use iced::{Alignment, Color, Element, Length};
use printdex_core::maintenance::{State, presets};
use printdex_core::{HistoryEntry, JobView, LastMaintained, PrinterView, UnaddedPrinter};

use super::focus::button;
use super::widgets::{self, ghost_icon, segmented};
use crate::app::{App, Message};
use crate::format::group;
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::Motion;
use crate::printers_ui::{
    AddForm, Confirm, CounterForm, DoneForm, JobForm, JobInput, Panel, PrintersUi, Px, RenameForm,
    every_text, kg_text, left_text, panel_input_id, state_text,
};
use crate::theme::{self, Palette};

/// Forms stay a readable width on the full-width page.
const PANEL_MAX: f32 = 760.0;
/// One printer's side column: hours, build volume, history.
const SIDE_WIDTH: f32 = 320.0;
/// The side column goes under the jobs when they would get narrower.
const STACK_BELOW: f32 = 620.0;
/// Jobs at least this wide put what to do in its own column.
const TABLE_FROM: f32 = 820.0;
/// Where a job stands: what's left, its bar, when it was last done.
const STATUS_WIDTH: f32 = 148.0;
const RAIL_HEIGHT: f32 = 78.0;
const FIELD_NARROW: f32 = 110.0;
/// Rail labels closer than this share a lane.
const LABEL_GAP: f32 = 96.0;

/// How one printer's page is arranged for a window width.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    /// The side column sits under the jobs instead of beside them.
    stacked: bool,
    /// Each job spreads over columns instead of stacking its text.
    table: bool,
}

fn layout(window_width: f32) -> Layout {
    let content = window_width - theme::SIDEBAR_WIDTH - 1.0 - 2.0 * theme::S7;
    let beside = content - SIDE_WIDTH - theme::S6;
    let stacked = beside < STACK_BELOW;
    let jobs = if stacked { content } else { beside };
    Layout {
        stacked,
        table: jobs >= TABLE_FROM,
    }
}

fn px(m: Px) -> Message {
    Message::Printers(m)
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let ui = &app.printers;
    let mut body = column![].spacing(theme::S6);
    if let Some(e) = &ui.error {
        body = body.push(
            container(text(e.clone()).size(theme::SIZE_BODY))
                .padding([theme::S3, theme::S5])
                .width(Length::Fill)
                .style(move |_| p.error_line()),
        );
    }
    if let Some(el) = ui.panel.as_ref().and_then(|panel| panel_view(ui, p, panel)) {
        body = body.push(el);
    }
    let open = ui.open.and_then(|id| ui.printer(id));
    match open {
        Some(pv) => body = body.push(detail(ui, &app.motion, p, pv, layout(app.window.width))),
        None => {
            for u in &ui.page.unadded {
                body = body.push(unadded_band(p, u));
            }
            if ui.loaded && ui.page.printers.is_empty() && !matches!(ui.panel, Some(Panel::Add(_)))
            {
                body = body.push(empty(p));
            }
            for pv in &ui.page.printers {
                body = body.push(printer_pane(&app.motion, p, pv));
            }
            if !ui.page.archived.is_empty() {
                body = body.push(archived(ui, p));
            }
        }
    }
    // No printers and nothing else to show: centre the empty state in
    // the pane, like the library's empty states.
    let lone = open.is_none()
        && ui.loaded
        && ui.error.is_none()
        && ui.panel.is_none()
        && ui.page.printers.is_empty()
        && ui.page.unadded.is_empty()
        && ui.page.archived.is_empty();
    let content: Element<'_, Message> = if lone {
        widgets::centered_empty(empty(p))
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

fn toolbar<'a>(ui: &'a PrintersUi, p: Palette) -> Element<'a, Message> {
    let mut r = row![].spacing(theme::S6).align_y(Alignment::Center);
    if ui.open.is_some() {
        r = r.push(
            button(
                row![
                    icons::icon(Icon::ChevronLeft, theme::ICON_DENSE, p.n.ink_2),
                    text(t("printers-all")).size(theme::SIZE_CAPTION),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
            )
            .padding([3.0, theme::S3])
            .style(move |_, s| p.button_ghost(s))
            .on_press(px(Px::Open(None))),
        );
    }
    if let Some(pv) = ui.open.and_then(|id| ui.printer(id)) {
        return widgets::page_bar(printer_bar(r, p, pv), p);
    }
    r = r.push(
        text(t("printers-title"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
    );
    let due = ui.due_count();
    if due > 0 && ui.open.is_none() {
        r = r.push(
            text(t_args(
                "printers-due-count",
                &[("n", Arg::count(due as u64))],
            ))
            .size(theme::SIZE_BODY)
            .color(p.status.partial),
        );
    }
    r = r.push(Space::new().width(Length::Fill));
    let empty = ui.loaded && ui.page.printers.is_empty();
    if !empty {
        r = r.push(
            button(
                row![
                    icons::icon(Icon::Plus, theme::ICON, p.t.on_primary),
                    text(t("printers-add")).size(theme::SIZE_BODY),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            )
            .height(theme::CONTROL_HEIGHT)
            .padding([7.0, theme::S5])
            .style(move |_, s| p.button_primary(s))
            .on_press(px(Px::Add(None))),
        );
    }
    super::widgets::page_bar(r, p)
}

/// The bar over one printer: its name, its model and what can be done
/// with the printer itself.
fn printer_bar<'a>(
    bar: iced::widget::Row<'a, Message>,
    p: Palette,
    pv: &'a PrinterView,
) -> iced::widget::Row<'a, Message> {
    let id = pv.printer.id;
    let model = pv.printer.model.as_deref().and_then(presets::get);
    let mut name = row![
        text(pv.printer.name.clone())
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink)
            .wrapping(text::Wrapping::None)
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    let model_name = model.map_or_else(|| t("printers-no-model"), |m| m.name.clone());
    // A printer named after its model doesn't need it said twice.
    if model_name.to_lowercase() != pv.printer.name.trim().to_lowercase() {
        name = name.push(
            text(model_name)
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        );
    }
    let mut actions = row![
        button(
            row![
                icons::icon(Icon::Wrench, theme::ICON_DENSE, p.n.ink),
                text(t("printers-new-job")).size(theme::SIZE_BODY),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        )
        .height(theme::CONTROL_HEIGHT)
        .padding([7.0, theme::S5])
        .style(move |_, s| p.button_secondary(s))
        .on_press(px(Px::NewJob(id))),
        Space::new().width(theme::S3),
        ghost_icon(p, Icon::Rename, t("printers-rename"), px(Px::Rename(id))),
    ]
    .spacing(theme::S1)
    .align_y(Alignment::Center);
    if model.is_some() {
        actions = actions.push(ghost_icon(
            p,
            Icon::Undo,
            t("printers-reset"),
            px(Px::Ask(Confirm::Reset(id))),
        ));
    }
    actions = actions
        .push(ghost_icon(
            p,
            Icon::Backup,
            t("printers-archive"),
            px(Px::Archive(id, true)),
        ))
        .push(ghost_icon(
            p,
            Icon::Remove,
            t("printers-delete"),
            px(Px::Ask(Confirm::DeletePrinter(id))),
        ));
    bar.push(container(name).width(Length::Fill).clip(true))
        .push(actions)
}

/// "“Ender” printed 3 times but isn't added yet."
fn unadded_band<'a>(p: Palette, u: &'a UnaddedPrinter) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::Printer, theme::ICON, p.t.accent_ink),
            text(t_args(
                "printers-unadded",
                &[
                    ("name", Arg::str(u.name.clone())),
                    ("n", Arg::count(u64::from(u.prints))),
                ],
            ))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
            button(
                text(t_args(
                    "printers-add-named",
                    &[("name", Arg::str(u.name.clone()))]
                ))
                .size(theme::SIZE_CAPTION)
            )
            .padding([3.0, theme::S4])
            .style(move |_, s| p.button_secondary(s))
            .on_press(px(Px::Add(Some(u.name.clone())))),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .padding([theme::S4, theme::S5])
    .width(Length::Fill)
    .style(move |_| container::Style {
        background: Some(p.t.accent_soft.into()),
        border: iced::Border {
            radius: theme::RADIUS_CONTROL.into(),
            ..iced::Border::default()
        },
        ..container::Style::default()
    })
    .into()
}

/// No printers yet. "Add printer" stays even when the print log names one
/// (the band above offers that name): it is the only way to add a printer
/// under another name.
fn empty<'a>(p: Palette) -> Element<'a, Message> {
    super::empty::page(
        p,
        super::empty::Picture::Printers,
        t("printers-empty-title"),
        t("printers-empty-body"),
        Some(super::empty::action(
            p,
            Icon::Plus,
            t("printers-add"),
            px(Px::Add(None)),
        )),
    )
}

/// "≈ 412 h" and "3.1 kg · 6 prints estimated".
fn hours_text(pv: &PrinterView) -> (String, String) {
    let hours = pv.total.minutes / 60;
    let approx = pv.total.estimated > 0;
    let big = if approx {
        t_args("printers-hours-approx", &[("h", Arg::str(group(hours)))])
    } else {
        t_args("printers-hours", &[("h", Arg::str(group(hours)))])
    };
    let mut facts: Vec<String> = Vec::new();
    if pv.since_added.grams > 0 {
        facts.push(t_args(
            "printers-kg-since",
            &[(
                "kg",
                Arg::str(kg_text(
                    u32::try_from(pv.since_added.grams).unwrap_or(u32::MAX),
                )),
            )],
        ));
    }
    if approx {
        facts.push(t_args(
            "printers-estimated",
            &[("n", Arg::count(u64::from(pv.total.estimated)))],
        ));
    }
    if let Some(r) = &pv.last_reading {
        facts.push(t_args(
            "printers-from-counter",
            &[("date", Arg::str(widgets::date(r.at)))],
        ));
    }
    (big, facts.join(" · "))
}

/// A printer's hours and where they come from, on one line.
fn odometer<'a>(p: Palette, pv: &PrinterView) -> Element<'a, Message> {
    let (big, facts) = hours_text(pv);
    row![
        text(big)
            .size(theme::SIZE_DISPLAY)
            .font(theme::FONT_DATA)
            .color(p.n.ink),
        text(facts).size(theme::SIZE_CAPTION).color(p.n.ink_3),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center)
    .into()
}

fn pane<'a>(p: Palette, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

fn state_pill<'a>(p: Palette, s: State) -> Element<'a, Message> {
    let (bg, fg) = match s {
        State::Due => (p.status.partial_soft, p.status.partial),
        State::Soon => (p.n.rule_soft, p.n.ink_2),
        State::Ok => (p.status.ok_soft, p.status.ok),
        State::WhenNeeded => (p.n.rule_soft, p.n.ink_2),
    };
    let word = text(state_text(s))
        .size(theme::SIZE_DATA)
        .font(theme::FONT_STRONG)
        .color(fg);
    let mut r = row![].spacing(theme::S2).align_y(Alignment::Center);
    if s == State::Due {
        r = r.push(icons::icon(Icon::Alert, theme::ICON_CHIP, fg));
    }
    container(r.push(word))
        .padding([1.0, theme::S4])
        .style(move |_| container::Style {
            background: Some(bg.into()),
            border: iced::Border {
                radius: theme::RADIUS_CHIP.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// Due is a nudge, not a failure, so it is never red; Soon stays neutral
/// so that Due stands out.
fn state_color(p: Palette, s: State) -> Color {
    match s {
        State::Due => p.status.partial,
        State::Soon => p.n.ink_2,
        State::Ok => p.status.ok,
        State::WhenNeeded => p.n.ink_3,
    }
}

/// The key a job's progress eases under.
fn job_key(id: printdex_core::JobId) -> u64 {
    crate::motion::value_key("job", id)
}

/// How far through its interval job `jv` shows now: after Done, the bar
/// drains back to the start instead of jumping.
fn shown_progress(m: &Motion, jv: &JobView) -> f32 {
    #[expect(clippy::cast_possible_truncation, reason = "a fraction for drawing")]
    let v = m.value(job_key(jv.job.id), jv.status.progress) as f32;
    v
}

/// How far through its interval a job is, as a thin bar.
fn bar<'a>(m: &Motion, p: Palette, jv: &JobView, width: f32) -> Element<'a, Message> {
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to 0..=1000"
    )]
    let on = (shown_progress(m, jv).clamp(0.0, 1.0) * 1000.0).round() as u16;
    let c = state_color(p, jv.status.state);
    let track = p.n.rule;
    let mut r = row![].width(width).height(5);
    if on > 0 {
        r = r.push(
            container(Space::new())
                .width(Length::FillPortion(on))
                .height(5)
                .style(move |_| container::Style {
                    background: Some(c.into()),
                    border: iced::Border {
                        radius: 3.0.into(),
                        ..iced::Border::default()
                    },
                    ..container::Style::default()
                }),
        );
    }
    if on < 1000 {
        r = r.push(Space::new().width(Length::FillPortion(1000 - on)).height(5));
    }
    container(r)
        .style(move |_| container::Style {
            background: Some(track.into()),
            border: iced::Border {
                radius: 3.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

fn done_button<'a>(p: Palette, jv: &JobView) -> Element<'a, Message> {
    button(
        row![
            icons::icon(Icon::Check, theme::ICON_DENSE, p.n.ink),
            text(t("printers-done")).size(theme::SIZE_CAPTION),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    )
    .padding([3.0, theme::S4])
    .style(move |_, s| p.button_secondary(s))
    .on_press(px(Px::Done(jv.job.id)))
    .into()
}

/// One due or coming-up job: state, title, what's left, bar, Done.
fn job_line<'a>(m: &Motion, p: Palette, jv: &'a JobView) -> Element<'a, Message> {
    row![
        container(state_pill(p, jv.status.state)).width(64),
        button(
            text(jv.job.title.clone())
                .size(theme::SIZE_BODY)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink)
        )
        .padding(0)
        .style(move |_, _| p.bare())
        .on_press(px(Px::Open(Some(jv.job.printer))))
        .width(Length::Fill),
        text(left_text(jv.status.left))
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2),
        bar(m, p, jv, 110.0),
        done_button(p, jv),
    ]
    .spacing(theme::S5)
    .align_y(Alignment::Center)
    .into()
}

/// One printer on the overview: name, hours, rail, due jobs, the rest.
fn printer_pane<'a>(m: &Motion, p: Palette, pv: &'a PrinterView) -> Element<'a, Message> {
    let id = pv.printer.id;
    let model = pv
        .printer
        .model
        .as_deref()
        .and_then(presets::get)
        .map(|m| m.name.clone())
        .unwrap_or_default();
    let head = row![
        button(
            text(pv.printer.name.clone())
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink)
        )
        .padding(0)
        .style(move |_, _| p.bare())
        .on_press(px(Px::Open(Some(id)))),
        text(model).size(theme::SIZE_CAPTION).color(p.n.ink_3),
        Space::new().width(Length::Fill),
        odometer(p, pv),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);

    let mut col = column![head].spacing(theme::S4);
    if pv
        .jobs
        .iter()
        .any(|j| j.job.every.hours.is_some() && j.job.scheduled())
    {
        col = col.push(rail(p, pv));
    }
    let urgent: Vec<&JobView> = pv
        .jobs
        .iter()
        .filter(|j| matches!(j.status.state, State::Due | State::Soon))
        .collect();
    if !urgent.is_empty() {
        let mut list = column![].spacing(theme::S3);
        for jv in urgent {
            list = list.push(job_line(m, p, jv));
        }
        col = col.push(widgets::hairline(p)).push(list);
    }
    col = col.push(footer(p, pv));
    pane(p, col)
}

/// Date-only jobs coming next, and how many are fine.
fn footer<'a>(p: Palette, pv: &'a PrinterView) -> Element<'a, Message> {
    let by_date: Vec<String> = pv
        .jobs
        .iter()
        .filter(|j| j.status.state == State::Ok && j.job.every.hours.is_none() && j.job.scheduled())
        .take(2)
        .map(|j| format!("{} {}", j.job.title, left_text(j.status.left)))
        .collect();
    let mut r = row![].spacing(theme::S4).align_y(Alignment::Center);
    if !by_date.is_empty() {
        r = r.push(
            text(t_args(
                "printers-next-by-date",
                &[("jobs", Arg::str(by_date.join(" · ")))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2),
        );
    }
    r = r.push(Space::new().width(Length::Fill));
    r = r.push(
        text(t_args(
            "printers-rest",
            &[
                ("ok", Arg::count(pv.count(State::Ok) as u64)),
                ("needed", Arg::count(pv.count(State::WhenNeeded) as u64)),
            ],
        ))
        .size(theme::SIZE_CAPTION)
        .color(p.n.ink_3),
    );
    r = r.push(
        button(text(t("printers-details")).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S4])
            .style(move |_, s| p.button_ghost(s))
            .on_press(px(Px::Open(Some(pv.printer.id)))),
    );
    r.into()
}

/// A job on the rail.
#[derive(Clone)]
struct Mark {
    title: String,
    /// Print hours until due; negative when overdue.
    left_h: f32,
    color: Color,
}

fn hex(c: Color) -> String {
    let [r, g, b, _] = c.into_rgba8();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// The hour rail: now in the accent, past and future to scale, each
/// hour-based job pinned where it comes due.
fn rail<'a>(p: Palette, pv: &PrinterView) -> Element<'a, Message> {
    let marks: Vec<Mark> = pv
        .jobs
        .iter()
        .filter(|j| j.job.scheduled())
        .filter_map(|j| {
            let h = j.job.every.hours?;
            let left = h as f32 - j.used.minutes as f32 / 60.0;
            Some(Mark {
                title: j.job.title.clone(),
                left_h: left,
                color: state_color(p, j.status.state),
            })
        })
        .collect();
    let now_h = pv.total.minutes / 60;
    // Ahead: enough to show every job, in steps of 50 h; behind: a quarter.
    let ahead = marks
        .iter()
        .map(|m| m.left_h)
        .fold(150.0_f32, f32::max)
        .min(2000.0);
    let ahead = (ahead / 50.0).ceil() * 50.0;
    let behind = (ahead / 4.0 / 10.0).ceil() * 10.0;
    let span = ahead + behind;
    let approx = pv.total.estimated > 0;
    responsive(move |size| {
        let w = size.width.max(200.0);
        let x_of = |h: f32| ((h + behind) / span).clamp(0.0, 1.0) * (w - 16.0) + 8.0;
        let line_y = 44.0;
        let now_x = x_of(0.0);
        let mut svg_s = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{RAIL_HEIGHT}" viewBox="0 0 {w} {RAIL_HEIGHT}">"#
        );
        svg_s += &format!(
            r#"<rect x="8" y="{}" width="{}" height="3" rx="1.5" fill="{}" fill-opacity="{}"/>"#,
            line_y - 1.5,
            w - 16.0,
            hex(p.n.rule),
            p.n.rule.a
        );
        // Overdue stretch behind now.
        let overdue = marks
            .iter()
            .map(|m| m.left_h)
            .fold(0.0_f32, f32::min);
        if overdue < 0.0 {
            let x0 = x_of(overdue);
            svg_s += &format!(
                r#"<rect x="{x0}" y="{}" width="{}" height="3" rx="1.5" fill="{}" fill-opacity="0.55"/>"#,
                line_y - 1.5,
                (now_x - x0).max(0.0),
                hex(p.status.partial)
            );
        }
        svg_s += &format!(
            r#"<rect x="{}" y="10" width="2" height="{}" fill="{}"/>"#,
            now_x - 1.0,
            line_y + 4.0 - 10.0,
            hex(p.t.accent)
        );
        for m in &marks {
            let x = x_of(m.left_h);
            svg_s += &format!(
                r#"<circle cx="{x}" cy="{line_y}" r="7" fill="{}" stroke="{}" stroke-width="2"/>"#,
                hex(m.color),
                hex(p.t.surface)
            );
        }
        svg_s += "</svg>";
        let mut layers = stack![
            svg(svg::Handle::from_memory(svg_s.into_bytes()))
                .width(w)
                .height(RAIL_HEIGHT)
        ];
        // Tick labels every quarter of the span.
        let step = (span / 5.0 / 50.0).ceil().max(1.0) * 50.0;
        let mut h = -((behind / step).floor() * step);
        while h <= ahead {
            if h.abs() > 1.0 {
                let label = if h > 0.0 {
                    format!("+{h:.0} h")
                } else {
                    format!("{h:.0} h")
                };
                layers = layers.push(
                    pin(text(label)
                        .size(theme::SIZE_DATA)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink_3))
                    .x((x_of(h) - 16.0).clamp(0.0, w - 44.0))
                    .y(line_y + 8.0),
                );
            }
            h += step;
        }
        // Now, above the line.
        let now_label = if approx {
            format!("≈ {} h", group(now_h))
        } else {
            format!("{} h", group(now_h))
        };
        layers = layers.push(
            pin(container(
                text(now_label)
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.t.accent_ink),
            )
            .padding([0.0, 5.0])
            .style(move |_| container::Style {
                background: Some(p.t.accent_soft.into()),
                border: iced::Border {
                    radius: 6.0.into(),
                    ..iced::Border::default()
                },
                ..container::Style::default()
            }))
            .x((now_x + 6.0).min(w - 70.0))
            .y(0.0),
        );
        // Job names above their marks, in two lanes so close ones don't
        // collide; a third that would is left to the list below.
        let mut sorted: Vec<&Mark> = marks.iter().collect();
        sorted.sort_by(|a, b| a.left_h.total_cmp(&b.left_h));
        let mut lanes = [f32::MIN, f32::MIN];
        for m in sorted {
            let x = x_of(m.left_h);
            let Some((lane, end)) = lanes
                .iter_mut()
                .enumerate()
                .find(|(_, end)| x - **end >= LABEL_GAP)
            else {
                continue;
            };
            *end = x;
            let label: String = m.title.chars().take(18).collect();
            let label = if m.title.chars().count() > 18 {
                format!("{}…", label.trim_end())
            } else {
                label
            };
            layers = layers.push(
                pin(text(label).size(theme::SIZE_DATA).color(p.n.ink_2))
                    .x((x - 40.0).clamp(0.0, w - 110.0))
                    .y(if lane == 0 { 24.0 } else { 12.0 }),
            );
        }
        container(layers).height(RAIL_HEIGHT).into()
    })
    .height(RAIL_HEIGHT)
    .into()
}

/// One printer in full: its jobs, and beside them (under them in a narrow
/// window) its hours, build volume and history.
fn detail<'a>(
    ui: &'a PrintersUi,
    m: &Motion,
    p: Palette,
    pv: &'a PrinterView,
    l: Layout,
) -> Element<'a, Message> {
    let jobs = pane(p, jobs(m, p, pv, l.table));
    let facts = facts(ui, p, pv, l.stacked);
    let history = pane(p, history(ui, p));
    if l.stacked {
        column![facts, jobs, history].spacing(theme::S6).into()
    } else {
        row![
            jobs,
            column![facts, history].spacing(theme::S6).width(SIDE_WIDTH)
        ]
        .spacing(theme::S6)
        .into()
    }
}

/// A heading inside one of the detail's panes.
fn heading<'a>(p: Palette, s: String) -> iced::widget::Text<'a> {
    text(s)
        .size(theme::SIZE_BODY)
        .font(theme::FONT_STRONG)
        .color(p.n.ink)
}

/// Every job, grouped by where it stands, the most pressing first.
fn jobs<'a>(m: &Motion, p: Palette, pv: &'a PrinterView, table: bool) -> Element<'a, Message> {
    let mut col = column![].spacing(theme::S8);
    if pv.preset_updated {
        col = col.push(
            text(t("printers-preset-updated"))
                .size(theme::SIZE_CAPTION)
                .color(p.t.accent_ink),
        );
    }
    if pv
        .jobs
        .iter()
        .any(|j| j.job.every.hours.is_some() && j.job.scheduled())
    {
        col = col.push(rail(p, pv));
    }
    for state in [State::Due, State::Soon, State::Ok, State::WhenNeeded] {
        let jobs: Vec<&JobView> = pv.jobs.iter().filter(|j| j.status.state == state).collect();
        if jobs.is_empty() {
            continue;
        }
        let dot = state_color(p, state);
        // Due carries the warning triangle, the rest a plain dot.
        let mark: Element<'a, Message> = if state == State::Due {
            icons::icon(Icon::Alert, theme::ICON_DENSE, dot).into()
        } else {
            container(Space::new().width(8).height(8))
                .style(move |_| container::Style {
                    background: Some(dot.into()),
                    border: iced::Border {
                        radius: theme::RADIUS_CHIP.into(),
                        ..iced::Border::default()
                    },
                    ..container::Style::default()
                })
                .into()
        };
        let mut group = column![
            row![
                mark,
                heading(p, state_text(state)),
                text(jobs.len().to_string())
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_3),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
            Space::new().height(theme::S4),
        ];
        for jv in jobs {
            group = group
                .push(widgets::hairline(p))
                .push(job_row(m, p, jv, table));
        }
        col = col.push(group);
    }
    if pv.jobs.is_empty() {
        col = col.push(
            text(t("printers-no-jobs"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2),
        );
    }
    col.into()
}

/// The printer's hours and build volume: one over the other in the side
/// column, next to each other when it is under the jobs.
fn facts<'a>(
    ui: &'a PrintersUi,
    p: Palette,
    pv: &'a PrinterView,
    wide: bool,
) -> Element<'a, Message> {
    let (big, from) = hours_text(pv);
    let mut hours = column![
        row![
            heading(p, t("printers-hours-title")).width(Length::Fill),
            button(
                row![
                    icons::icon(Icon::Clock, theme::ICON_DENSE, p.n.ink_2),
                    text(t("printers-counter")).size(theme::SIZE_CAPTION),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
            )
            .padding([3.0, theme::S4])
            .style(move |_, s| p.button_ghost(s))
            .on_press(px(Px::Counter(pv.printer.id))),
        ]
        .align_y(Alignment::Center),
        text(big)
            .size(theme::SIZE_DISPLAY)
            .font(theme::FONT_DATA)
            .color(p.n.ink),
    ]
    .spacing(theme::S2)
    .width(Length::Fill);
    if !from.is_empty() {
        hours = hours.push(text(from).size(theme::SIZE_CAPTION).color(p.n.ink_3));
    }
    let model = pv.printer.model.as_deref().and_then(presets::get);
    let volume = volume(ui, p, pv, model);
    if wide {
        pane(p, row![hours, volume].spacing(theme::S9))
    } else {
        pane(
            p,
            column![hours, widgets::hairline(p), volume].spacing(theme::S6),
        )
    }
}

/// The build volume: X × Y × Z in mm. Edits stay local until Enter or
/// leaving the printer; wrong values are drawn in the error style.
fn volume<'a>(
    ui: &'a PrintersUi,
    p: Palette,
    pv: &'a PrinterView,
    model: Option<&presets::Preset>,
) -> Element<'a, Message> {
    let draft = ui.volume.as_ref().filter(|d| d.printer == pv.printer.id);
    let vals = draft
        .map(|d| d.text.clone())
        .unwrap_or_else(|| crate::printers_ui::volume_text(pv.printer.build_volume));
    let invalid = draft.map(|d| d.invalid).unwrap_or_default();
    let shown = crate::printers_ui::parse_volume(&vals).ok().flatten();
    let from_preset = shown.is_some() && shown.map(|v| v.0) == model.and_then(|m| m.volume);
    let axes = [
        "printers-volume-x",
        "printers-volume-y",
        "printers-volume-z",
    ];
    let mut head = row![heading(p, t("printers-volume")).width(Length::Fill)]
        .height(theme::CONTROL_SMALL)
        .align_y(Alignment::Center);
    if from_preset {
        head = head.push(
            text(t("printers-volume-from-preset"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    let mut r = row![].spacing(theme::S3).align_y(Alignment::Center);
    for (i, ((key, value), bad)) in axes.into_iter().zip(&vals).zip(invalid).enumerate() {
        if i > 0 {
            r = r.push(text("×").size(theme::SIZE_BODY).color(p.n.ink_3));
        }
        r = r.push(
            text_input(&t(key), value)
                .on_input(move |v| px(Px::VolumeInput(i, v)))
                .on_submit(px(Px::VolumeCommit))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_DATA)
                .padding([6.0, theme::S4])
                .width(Length::Fill)
                .style(move |_, status| {
                    let mut s = p.search_field(status);
                    if bad {
                        s.border.color = p.status.fail;
                        s.border.width = 1.5;
                    }
                    s
                }),
        );
    }
    r = r.push(
        text(t("printers-volume-mm"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
    );
    column![head, r]
        .spacing(theme::S2)
        .width(Length::Fill)
        .into()
}

/// A job in the detail: its name and interval, what to do, where it
/// stands, and Done. `table` gives what to do its own column.
fn job_row<'a>(m: &Motion, p: Palette, jv: &'a JobView, table: bool) -> Element<'a, Message> {
    let j = &jv.job;
    let name = text(j.title.clone())
        .size(theme::SIZE_BODY)
        .font(theme::FONT_MEDIUM)
        .color(p.n.ink);
    // The group's heading already says "When needed".
    let every = j.scheduled().then(|| {
        text(every_text(j))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
    });
    let mut how = column![].spacing(theme::S1);
    if !j.how_to.is_empty() {
        how = how.push(
            text(j.how_to.clone())
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2),
        );
    }
    if let Some(url) = j.source_url.clone() {
        how = how.push(
            button(
                row![
                    text(t("printers-guide"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.t.accent_ink),
                    icons::icon(Icon::ExternalLink, theme::ICON_CHIP, p.t.accent_ink),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
            )
            .padding(0)
            .style(move |_, _| p.bare())
            .on_press(Message::OpenUrl(url)),
        );
    }
    let info: Element<'a, Message> = if table {
        row![
            column![name]
                .push(every)
                .spacing(theme::S1)
                .width(Length::FillPortion(2)),
            how.width(Length::FillPortion(3)),
        ]
        .spacing(theme::S8)
        .width(Length::Fill)
        .into()
    } else {
        column![
            row![name]
                .push(every)
                .spacing(theme::S4)
                .align_y(Alignment::Center),
            how,
        ]
        .spacing(theme::S1)
        .width(Length::Fill)
        .into()
    };
    let last = match jv.last_done {
        Some(at) => t_args(
            "printers-last-done",
            &[("date", Arg::str(widgets::date(at)))],
        ),
        None => t("printers-never-done"),
    };
    let mut status = column![].spacing(theme::S2).width(STATUS_WIDTH);
    if j.scheduled() {
        status = status
            .push(
                text(left_text(jv.status.left))
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink),
            )
            .push(bar(m, p, jv, STATUS_WIDTH));
    }
    status = status.push(text(last).size(theme::SIZE_CAPTION).color(p.n.ink_3));
    let actions = row![
        done_button(p, jv),
        Space::new().width(theme::S2),
        ghost_icon(
            p,
            Icon::Clock,
            t("printers-done-earlier"),
            px(Px::DoneEarlier(j.id)),
        ),
        ghost_icon(
            p,
            Icon::Rename,
            t("printers-edit-job"),
            px(Px::EditJob(j.id)),
        ),
        ghost_icon(
            p,
            Icon::Remove,
            t("printers-remove-job"),
            px(Px::Ask(Confirm::RemoveJob(j.id))),
        ),
    ]
    .spacing(theme::S1)
    .align_y(Alignment::Center);
    container(
        row![info, status, actions]
            .spacing(theme::S8)
            .align_y(Alignment::Center),
    )
    .padding([theme::S5, 0.0])
    .width(Length::Fill)
    .into()
}

fn history<'a>(ui: &'a PrintersUi, p: Palette) -> Element<'a, Message> {
    let mut col = column![heading(p, t("printers-history"))].spacing(theme::S4);
    if ui.history.is_empty() {
        col = col.push(
            text(t("printers-history-empty"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    for e in ui.history.iter().take(50) {
        let (what, remove) = match e {
            HistoryEntry::Done { done, title } => (
                if done.note.is_empty() {
                    t_args("printers-history-done", &[("job", Arg::str(title.clone()))])
                } else {
                    t_args(
                        "printers-history-done-note",
                        &[
                            ("job", Arg::str(title.clone())),
                            ("note", Arg::str(done.note.clone())),
                        ],
                    )
                },
                px(Px::RemoveDone(done.id)),
            ),
            HistoryEntry::Reading(r) => (
                t_args(
                    "printers-history-reading",
                    &[("h", Arg::str(group(r.minutes / 60)))],
                ),
                px(Px::RemoveReading(r.id)),
            ),
        };
        col = col.push(
            row![
                column![
                    text(what).size(theme::SIZE_CAPTION).color(p.n.ink),
                    text(widgets::date(e.at()))
                        .size(theme::SIZE_DATA)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink_3),
                ]
                .spacing(theme::S1)
                .width(Length::Fill),
                ghost_icon(p, Icon::Remove, t("printers-history-remove"), remove),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

fn archived<'a>(ui: &'a PrintersUi, p: Palette) -> Element<'a, Message> {
    let mut r = row![
        text(t("printers-archived"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    for a in &ui.page.archived {
        r = r.push(
            button(
                text(t_args(
                    "printers-unarchive",
                    &[("name", Arg::str(a.name.clone()))],
                ))
                .size(theme::SIZE_CAPTION),
            )
            .padding([3.0, theme::S4])
            .style(move |_, s| p.button_ghost(s))
            .on_press(px(Px::Archive(a.id, false))),
        );
    }
    r.into()
}

// -------------------------------------------------------------------------
// Panels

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
            background: Some(p.t.surface.into()),
            ..container::Style::default()
        })
        .into()
}

fn save_cancel<'a>(p: Palette, save: String) -> Element<'a, Message> {
    row![
        button(text(save).size(theme::SIZE_BODY))
            .padding([5.0, theme::S5])
            .style(move |_, s| p.button_primary(s))
            .on_press(px(Px::Save)),
        button(text(t("printers-cancel")).size(theme::SIZE_BODY))
            .padding([5.0, theme::S5])
            .style(move |_, s| p.button_ghost(s))
            .on_press(px(Px::Cancel)),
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

#[expect(clippy::too_many_arguments, reason = "one labelled field")]
fn field<'a>(
    p: Palette,
    label: String,
    value: &str,
    hint: &str,
    unit: Option<String>,
    error: bool,
    first: bool,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    let mut inp = text_input(hint, value);
    if first {
        inp = inp.id(panel_input_id());
    }
    let inp = inp
        .on_input(on_input)
        .on_submit(px(Px::Save))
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

fn title<'a>(p: Palette, s: String) -> Element<'a, Message> {
    text(s)
        .size(theme::SIZE_SECTION)
        .font(theme::FONT_BOLD)
        .color(p.n.ink)
        .into()
}

fn panel_view<'a>(
    ui: &'a PrintersUi,
    p: Palette,
    panel: &'a Panel,
) -> Option<Element<'a, Message>> {
    Some(match panel {
        Panel::Add(f) => add_panel(p, f),
        Panel::Job(f) => job_panel(p, f),
        Panel::DoneEarlier(f) => done_panel(ui, p, f),
        Panel::Counter(f) => counter_panel(p, f),
        Panel::Rename(f) => rename_panel(ui, p, f),
        Panel::Confirm(c) => confirm_panel(ui, p, *c)?,
    })
}

/// Width of the Model field and its menu of known printers.
const MODEL_FIELD_WIDTH: f32 = 300.0;

/// The Model field: it shows the model the name suggests, and typing in
/// it, or its chevron, drops down the known printers.
fn model_field<'a>(p: Palette, f: &'a AddForm) -> Element<'a, Message> {
    let input = text_input(&t("printers-model-search"), &f.query)
        .on_input(|s| px(Px::AddQuery(s)))
        .on_submit(px(Px::AddMenuClose))
        .size(theme::SIZE_BODY)
        .padding(iced::Padding {
            top: 6.0,
            bottom: 6.0,
            left: theme::S4,
            right: 34.0,
        })
        .style(move |_, status| p.search_field(status));
    let chevron = button(icons::icon(Icon::ChevronDown, theme::ICON_DENSE, p.n.ink_3))
        .padding([5.0, 6.0])
        .style(move |_, s| p.button_ghost(s))
        .on_press(px(Px::AddMenu));
    // The chevron sits inside the field's right edge.
    let anchor = stack![
        input,
        container(chevron)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding([0.0, 3.0])
            .align_x(Alignment::End)
            .align_y(Alignment::Center),
    ];
    let menu = f.menu.then(|| {
        let item = |label: String, on: bool, msg: Px| {
            let mark: Element<'a, Message> = if on {
                icons::icon(Icon::Check, theme::ICON_DENSE, p.t.accent).into()
            } else {
                Space::new().width(theme::ICON_DENSE).into()
            };
            button(
                row![
                    text(label)
                        .size(theme::SIZE_BODY)
                        .color(if on { p.n.ink } else { p.n.ink_2 })
                        .width(Length::Fill),
                    mark,
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding([4.0, theme::S4])
            .style(move |_, status| p.button_ghost(status))
            .on_press(px(msg))
        };
        let mut list = column![].spacing(theme::S1);
        let hits = f.suggestions();
        if hits.is_empty() {
            list = list.push(
                container(
                    text(t("printers-model-no-match"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_3),
                )
                .padding([4.0, theme::S4]),
            );
        }
        for m in hits {
            let on = f.model.as_deref() == Some(m.key.as_str());
            list = list.push(item(m.name.clone(), on, Px::AddModel(Some(m.key.clone()))));
        }
        list = list.push(widgets::hairline(p)).push(item(
            t("printers-model-none"),
            f.model.is_none(),
            Px::AddModel(None),
        ));
        container(list)
            .padding(theme::S2)
            .width(Length::Fill)
            .style(move |_| p.dialog())
            .into()
    });
    let field =
        super::dropdown::dropdown(anchor, menu, MODEL_FIELD_WIDTH).on_dismiss(px(Px::AddMenuClose));
    column![
        text(t("printers-model"))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_2),
        field
    ]
    .spacing(theme::S1)
    .into()
}

fn add_panel<'a>(p: Palette, f: &'a AddForm) -> Element<'a, Message> {
    let jobs_hint = match f.model.as_deref().and_then(presets::get) {
        Some(m) => t_args(
            "printers-model-jobs",
            &[
                ("n", Arg::count(m.jobs.len() as u64)),
                (
                    "source",
                    Arg::str(if m.suggested {
                        t("printers-model-suggested")
                    } else {
                        m.maker.clone()
                    }),
                ),
            ],
        ),
        None => t("printers-model-none-hint"),
    };
    let mut col = column![
        title(p, t("printers-add-title")),
        row![
            container(field(
                p,
                t("printers-name"),
                &f.name,
                "MK4",
                None,
                false,
                true,
                |s| px(Px::AddName(s)),
            ))
            .width(220),
            container(model_field(p, f)).width(MODEL_FIELD_WIDTH),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::End),
        text(jobs_hint).size(theme::SIZE_CAPTION).color(p.n.ink_3),
        row![
            text(t("printers-last-maintained"))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink),
            segmented(
                p,
                &[
                    (LastMaintained::Today, None, Some(t("printers-last-today"))),
                    (
                        LastMaintained::Unknown,
                        None,
                        Some(t("printers-last-unknown"))
                    ),
                ],
                f.last,
                |l| px(Px::AddLast(l)),
            ),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S5);
    if let Some(e) = &f.error {
        col = col.push(error_text(p, e));
    }
    col = col.push(save_cancel(p, t("printers-add-save")));
    panel_box(p, col)
}

fn job_panel<'a>(p: Palette, f: &'a JobForm) -> Element<'a, Message> {
    let err = |x: JobInput| f.error.as_ref().is_some_and(|(e, _)| *e == x);
    let input = |x: JobInput| move |s| px(Px::JobInput(x, s));
    let mut col = column![
        title(
            p,
            if f.id.is_some() {
                t("printers-edit-job-title")
            } else {
                t("printers-new-job-title")
            }
        ),
        field(
            p,
            t("printers-job-title"),
            &f.title,
            &t("printers-job-title-hint"),
            None,
            err(JobInput::Title),
            true,
            input(JobInput::Title),
        ),
        field(
            p,
            t("printers-job-how"),
            &f.how_to,
            &t("printers-job-how-hint"),
            None,
            err(JobInput::HowTo),
            false,
            input(JobInput::HowTo),
        ),
        row![
            text(t("printers-job-kind"))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_MEDIUM)
                .color(p.n.ink),
            segmented(
                p,
                &[
                    (false, None, Some(t("printers-job-scheduled"))),
                    (true, None, Some(t("printers-when-needed"))),
                ],
                f.as_needed,
                |v| px(Px::JobAsNeeded(v)),
            ),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S5);
    if !f.as_needed {
        col = col.push(
            column![
                row![
                    container(field(
                        p,
                        t("printers-job-hours"),
                        &f.hours,
                        "200",
                        Some("h".into()),
                        err(JobInput::Hours),
                        false,
                        input(JobInput::Hours),
                    ))
                    .width(FIELD_NARROW),
                    container(field(
                        p,
                        t("printers-job-days"),
                        &f.days,
                        "90",
                        Some(t("printers-unit-days")),
                        err(JobInput::Days),
                        false,
                        input(JobInput::Days),
                    ))
                    .width(FIELD_NARROW + 24.0),
                    container(field(
                        p,
                        t("printers-job-kg"),
                        &f.kg,
                        "3",
                        Some("kg".into()),
                        err(JobInput::Kg),
                        false,
                        input(JobInput::Kg),
                    ))
                    .width(FIELD_NARROW),
                ]
                .spacing(theme::S5)
                .align_y(Alignment::End),
                text(t("printers-job-any"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_3),
            ]
            .spacing(theme::S2),
        );
    }
    col = col.push(field(
        p,
        t("printers-job-source"),
        &f.source,
        "https://",
        None,
        err(JobInput::Source),
        false,
        input(JobInput::Source),
    ));
    if let Some((_, e)) = &f.error {
        col = col.push(error_text(p, e));
    }
    col = col.push(save_cancel(p, t("printers-save")));
    panel_box(p, col)
}

fn done_panel<'a>(ui: &'a PrintersUi, p: Palette, f: &'a DoneForm) -> Element<'a, Message> {
    let job = ui
        .job(f.job)
        .map(|(_, j)| j.title.clone())
        .unwrap_or_default();
    let mut col = column![
        title(
            p,
            t_args("printers-done-earlier-title", &[("job", Arg::str(job))])
        ),
        row![
            container(field(
                p,
                t("printers-done-date"),
                &f.date,
                "2026-12-05",
                None,
                f.error.is_some(),
                true,
                |s| px(Px::Text(s)),
            ))
            .width(150),
            field(
                p,
                t("printers-done-note"),
                &f.note,
                &t("printers-done-note-hint"),
                None,
                false,
                false,
                |s| px(Px::Note(s)),
            ),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::End),
    ]
    .spacing(theme::S5);
    if let Some(e) = &f.error {
        col = col.push(error_text(p, e));
    }
    col = col.push(save_cancel(p, t("printers-done-save")));
    panel_box(p, col)
}

fn counter_panel<'a>(p: Palette, f: &'a CounterForm) -> Element<'a, Message> {
    let mut col = column![
        title(p, t("printers-counter-title")),
        text(t("printers-counter-body"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2),
        container(field(
            p,
            t("printers-counter-hours"),
            &f.hours,
            "1086",
            Some("h".into()),
            f.error.is_some(),
            true,
            |s| px(Px::Text(s)),
        ))
        .width(FIELD_NARROW + 40.0),
    ]
    .spacing(theme::S4);
    if let Some(e) = &f.error {
        col = col.push(error_text(p, e));
    }
    col = col.push(save_cancel(p, t("printers-save")));
    panel_box(p, col)
}

fn rename_panel<'a>(ui: &'a PrintersUi, p: Palette, f: &'a RenameForm) -> Element<'a, Message> {
    let old = ui
        .printer(f.printer)
        .map(|v| v.printer.name.clone())
        .unwrap_or_default();
    let mut col = column![
        title(p, t("printers-rename-title")),
        container(field(
            p,
            t("printers-name"),
            &f.name,
            "",
            None,
            f.error.is_some(),
            true,
            |s| px(Px::Text(s)),
        ))
        .width(260),
        // Tab-reachable and sized like every other checkbox.
        super::focus::wrap(
            iced::widget::checkbox(f.rewrite)
                .label(t_args("printers-rename-rewrite", &[("old", Arg::str(old))]))
                .on_toggle(|v| px(Px::RenameRewrite(v)))
                .size(theme::ICON)
                .text_size(theme::SIZE_BODY)
                .spacing(theme::S3)
                .style(move |_, s| p.checkbox(s)),
            4.0,
        ),
    ]
    .spacing(theme::S4);
    if let Some(e) = &f.error {
        col = col.push(error_text(p, e));
    }
    col = col.push(save_cancel(p, t("printers-save")));
    panel_box(p, col)
}

fn confirm_panel<'a>(ui: &'a PrintersUi, p: Palette, c: Confirm) -> Option<Element<'a, Message>> {
    let (question, action) = match c {
        Confirm::DeletePrinter(id) => (
            t_args(
                "printers-delete-confirm",
                &[("name", Arg::str(ui.printer(id)?.printer.name.clone()))],
            ),
            t("printers-delete"),
        ),
        Confirm::Reset(id) => (
            t_args(
                "printers-reset-confirm",
                &[("name", Arg::str(ui.printer(id)?.printer.name.clone()))],
            ),
            t("printers-reset"),
        ),
        Confirm::RemoveJob(j) => (
            t_args(
                "printers-remove-job-confirm",
                &[("job", Arg::str(ui.job(j)?.1.title.clone()))],
            ),
            t("printers-remove-job"),
        ),
    };
    let danger = !matches!(c, Confirm::Reset(_));
    Some(panel_box(
        p,
        row![
            text(question)
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
            button(text(action).size(theme::SIZE_BODY))
                .padding([5.0, theme::S5])
                .style(move |_, s| if danger {
                    p.button_danger(s)
                } else {
                    p.button_primary(s)
                })
                .on_press(px(Px::Save)),
            button(text(t("printers-cancel")).size(theme::SIZE_BODY))
                .padding([5.0, theme::S5])
                .style(move |_, s| p.button_ghost(s))
                .on_press(px(Px::Cancel)),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_follows_the_window() {
        let l = |w| {
            let l = layout(w);
            (l.stacked, l.table)
        };
        assert_eq!(l(1920.0), (false, true));
        assert_eq!(l(1280.0), (false, false));
        // Too narrow for two columns: the jobs take the whole width.
        assert_eq!(l(1200.0), (true, true));
        assert_eq!(l(900.0), (true, false));
    }
}
