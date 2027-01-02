//! The Presets screen (slicer presets design §10, layout A "List with
//! history panel"): one list grouped slicer › account › kind, with deleted
//! presets struck through, and the open preset's versions in a panel on
//! the right, newest first, each with the settings that changed.

use iced::widget::text::Span;
use iced::widget::{Space, column, container, row, scrollable, span, stack, text, text_input};
use iced::{Alignment, Element, Length, Padding};
use printdex_core::db::presets::{AlertKind, AlertRow, PresetListRow, VersionSource};
use printdex_core::presets::{Change, PresetKind, Slicer};
use printdex_core::presets_api::PresetVersionView;

use super::focus::button;
use super::widgets;
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::presets_ui::{Pm, PresetsUi, account_label, alert_text, changed, kind_label, when};
use crate::theme::{self, Palette};

const PANEL_WIDTH: f32 = 380.0;
const COL_CHANGED: f32 = 110.0;
const COL_VERSIONS: f32 = 76.0;
/// Values longer than this are cut in the change list.
const VALUE_MAX: usize = 36;

fn pm(m: Pm) -> Message {
    Message::Presets(m)
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let ui = &app.presets;
    let filtered =
        ui.slicer.is_some() || ui.kind.is_some() || ui.only_deleted || !ui.query.trim().is_empty();
    let mut body = column![].spacing(theme::S6).height(Length::Fill);
    if let Some(e) = &ui.error {
        body = body.push(
            container(text(e.clone()).size(theme::SIZE_BODY))
                .padding([theme::S3, theme::S5])
                .width(Length::Fill)
                .style(move |_| p.error_line()),
        );
    }
    for a in &ui.alerts {
        body = body.push(alert_band(ui, p, a));
    }
    let content: Element<'_, Message> = if !ui.loaded {
        Space::new().into()
    } else if ui.rows.is_empty() && !filtered {
        widgets::centered_empty(empty(p))
    } else if ui.rows.is_empty() {
        widgets::centered_empty(super::empty::page(
            p,
            super::empty::Picture::Results,
            t("presets-no-match-title"),
            t("presets-no-match-body"),
            None,
        ))
    } else {
        let mut r = row![list(ui, p)].spacing(theme::S6).height(Length::Fill);
        if let Some(row) = ui.open.and_then(|id| ui.row(id)) {
            r = r.push(panel(ui, p, row));
        }
        r.into()
    };
    body = body.push(content);
    column![
        toolbar(ui, p),
        widgets::hairline(p),
        container(body)
            .padding(theme::S7)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| p.ground()),
    ]
    .into()
}

fn chip<'a>(p: Palette, label: String, on: bool, msg: Message) -> Element<'a, Message> {
    button(
        text(label)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM),
    )
    .padding([3.0, 10.0])
    .style(move |_, s| p.quick_filter(on, s))
    .radius(theme::RADIUS_CHIP)
    .on_press(msg)
    .into()
}

fn toolbar<'a>(ui: &'a PresetsUi, p: Palette) -> Element<'a, Message> {
    let mut chips = row![chip(
        p,
        t("presets-all-slicers"),
        ui.slicer.is_none(),
        pm(Pm::Slicer(None))
    )]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    for s in [Slicer::BambuStudio, Slicer::OrcaSlicer] {
        let on = ui.slicer == Some(s);
        chips = chips.push(chip(
            p,
            s.display().to_owned(),
            on,
            pm(Pm::Slicer((!on).then_some(s))),
        ));
    }
    chips = chips.push(Space::new().width(theme::S3));
    for k in [
        PresetKind::Machine,
        PresetKind::Filament,
        PresetKind::Process,
    ] {
        let on = ui.kind == Some(k);
        chips = chips.push(chip(p, kind_label(k), on, pm(Pm::Kind((!on).then_some(k)))));
    }
    chips = chips.push(Space::new().width(theme::S3));
    let deleted = if ui.only_deleted {
        t_args(
            "presets-deleted-n",
            &[("n", Arg::count(ui.rows.len() as u64))],
        )
    } else {
        match ui.deleted_count() {
            0 => t("presets-deleted"),
            n => t_args("presets-deleted-n", &[("n", Arg::count(n as u64))]),
        }
    };
    chips = chips.push(chip(
        p,
        deleted,
        ui.only_deleted,
        pm(Pm::Deleted(!ui.only_deleted)),
    ));

    let search = container(stack![
        text_input(&t("presets-search"), &ui.query)
            .on_input(|s| pm(Pm::Search(s)))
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
    .width(220);

    let r = row![
        text(t("presets-title"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        chips,
        Space::new().width(Length::Fill),
        search,
    ]
    .spacing(theme::S6)
    .align_y(Alignment::Center);
    widgets::page_bar(r, p)
}

/// "12 Bambu Studio presets were deleted" with Restore all and Dismiss.
fn alert_band<'a>(ui: &'a PresetsUi, p: Palette, a: &'a AlertRow) -> Element<'a, Message> {
    let slicer = ui.root_slicer(a.root);
    let (title, body) = alert_text(a, slicer);
    let mut r = row![
        icons::icon(Icon::Alert, theme::ICON, p.status.fail),
        text(title)
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.status.fail),
        text(body)
            .size(theme::SIZE_BODY)
            .color(p.n.ink_2)
            .width(Length::Fill),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if a.kind != AlertKind::RootGone && !a.presets.is_empty() {
        let running = slicer.is_some_and(|s| ui.running.contains(&s));
        let restore = button(
            text(t_args(
                "presets-restore-all",
                &[("n", Arg::count(a.presets.len() as u64))],
            ))
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM),
        )
        .padding([4.0, theme::S5])
        .style(move |_, s| p.button_primary(s))
        .on_press_maybe((!running && !ui.busy).then_some(pm(Pm::RestoreAlert(a.id))));
        r = r.push(match slicer.filter(|_| running) {
            Some(s) => widgets::with_tip(
                p,
                restore,
                t_args("presets-close-slicer", &[("slicer", Arg::str(s.display()))]),
            ),
            None => restore.into(),
        });
    }
    r = r.push(
        button(text(t("presets-dismiss")).size(theme::SIZE_CAPTION))
            .padding([4.0, theme::S5])
            .style(move |_, s| p.button_secondary(s))
            .on_press(pm(Pm::Dismiss(a.id))),
    );
    container(r)
        .padding([theme::S4, theme::S5])
        .width(Length::Fill)
        .style(move |_| container::Style {
            background: Some(p.status.fail_soft.into()),
            border: iced::Border {
                radius: theme::RADIUS_CONTROL.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

fn empty<'a>(p: Palette) -> Element<'a, Message> {
    super::empty::page(
        p,
        super::empty::Picture::Presets,
        t("presets-empty-title"),
        t("presets-empty-body"),
        Some(super::empty::action(
            p,
            Icon::Settings,
            t("presets-empty-action"),
            pm(Pm::OpenSettings),
        )),
    )
}

fn header_cell<'a>(p: Palette, label: String) -> iced::widget::Text<'a> {
    text(label)
        .size(theme::SIZE_CAPTION)
        .font(theme::FONT_MEDIUM)
        .color(p.n.ink_3)
}

/// Group headings: "Bambu Studio · Bambu Cloud account", and the kind.
fn list<'a>(ui: &'a PresetsUi, p: Palette) -> Element<'a, Message> {
    let head = container(
        row![
            header_cell(p, t("presets-col-name")).width(Length::FillPortion(5)),
            header_cell(p, t("presets-col-based-on")).width(Length::FillPortion(5)),
            header_cell(p, t("presets-col-changed")).width(COL_CHANGED),
            header_cell(p, t("presets-col-versions")).width(COL_VERSIONS),
        ]
        .spacing(theme::S5),
    )
    .padding([theme::S4, theme::S5]);

    // Two account folders with the same label in one slicer show their
    // folder names too.
    let label = |r: &PresetListRow| {
        let l = account_label(&r.account);
        let twin = ui.rows.iter().any(|o| {
            o.slicer == r.slicer && o.account != r.account && account_label(&o.account) == l
        });
        if twin && l != r.account {
            format!("{l} ({})", r.account)
        } else {
            l
        }
    };

    let mut rows = column![].spacing(1);
    let mut group: Option<(Slicer, &std::path::Path, &str)> = None;
    let mut kind: Option<PresetKind> = None;
    for r in &ui.rows {
        let g = (r.slicer, r.root_path.as_path(), r.account.as_str());
        if group != Some(g) {
            group = Some(g);
            kind = None;
            rows = rows.push(
                container(
                    text(format!("{} · {}", r.slicer.display(), label(r)))
                        .size(theme::SIZE_BODY)
                        .font(theme::FONT_STRONG)
                        .color(p.n.ink),
                )
                .padding([theme::S3, theme::S5])
                .width(Length::Fill)
                .style(move |_| container::Style {
                    background: Some(p.n.rule_soft.into()),
                    ..container::Style::default()
                }),
            );
        }
        if kind != Some(r.kind) {
            kind = Some(r.kind);
            rows = rows.push(
                container(
                    text(kind_label(r.kind).to_uppercase())
                        .size(theme::SIZE_GROUP)
                        .font(theme::FONT_MEDIUM)
                        .color(p.n.ink_3),
                )
                .padding(Padding {
                    top: theme::S4,
                    bottom: theme::S2,
                    left: theme::S5,
                    right: theme::S5,
                }),
            );
        }
        rows = rows.push(list_row(ui, p, r));
    }
    container(
        column![
            head,
            scrollable(container(rows).padding(Padding {
                bottom: theme::S4,
                left: theme::S3,
                right: theme::S3,
                top: 0.0,
            }))
            .height(Length::Fill)
            .direction(super::widgets::slim())
            .style(move |_, s| p.scrollbar(s)),
        ]
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_| p.pane(false, false))
    .into()
}

fn list_row<'a>(ui: &'a PresetsUi, p: Palette, r: &'a PresetListRow) -> Element<'a, Message> {
    let selected = ui.open == Some(r.id);
    let gone = r.deleted_at.is_some();
    let name: Element<'a, Message> = if gone {
        iced::widget::text::Rich::<(), Message>::from_iter([span(r.name.as_str())
            .strikethrough(true)
            .color(p.n.ink_3)])
        .size(theme::SIZE_BODY)
        .width(Length::FillPortion(5))
        .into()
    } else {
        text(r.name.as_str())
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::FillPortion(5))
            .into()
    };
    let versions: Element<'a, Message> = if gone {
        container(
            text(t("presets-deleted-tag"))
                .size(theme::SIZE_DATA)
                .color(p.status.fail),
        )
        .padding([1.0, theme::S3])
        .style(move |_| container::Style {
            background: Some(p.status.fail_soft.into()),
            border: iced::Border {
                radius: 6.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
        .into()
    } else {
        text(r.versions.to_string())
            .size(theme::SIZE_BODY)
            .font(theme::FONT_DATA)
            .color(p.n.ink)
            .into()
    };
    button(
        row![
            name,
            text(r.inherits.as_deref().unwrap_or(""))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2)
                .width(Length::FillPortion(5)),
            text(changed(r.deleted_at.unwrap_or(r.last_changed)))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_DATA)
                .color(p.n.ink_2)
                .width(COL_CHANGED),
            container(versions).width(COL_VERSIONS),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([theme::S3, theme::S4])
    .style(move |_, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let look = p.list_row_look(if selected { 1.0 } else { 0.0 }, 0.0, hovered);
        iced::widget::button::Style {
            background: look.background,
            text_color: p.n.ink,
            border: look.border,
            ..iced::widget::button::Style::default()
        }
    })
    .on_press(pm(Pm::Select(r.id)))
    .into()
}

/// The open preset: its versions, newest first, with what changed.
fn panel<'a>(ui: &'a PresetsUi, p: Palette, r: &'a PresetListRow) -> Element<'a, Message> {
    let kind = container(
        text(kind_label(r.kind))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_2),
    )
    .padding([1.0, theme::S3])
    .style(move |_| p.chip());
    let mut sub = format!("{} · {}", r.slicer.display(), account_label(&r.account));
    if let Some(base) = &r.inherits {
        sub.push_str(" · ");
        sub.push_str(&t_args(
            "presets-based-on",
            &[("name", Arg::str(base.clone()))],
        ));
    }
    let mut col = column![
        row![
            text(r.name.as_str())
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink)
                .width(Length::Shrink),
            kind,
            Space::new().width(Length::Fill),
            button(icons::icon(Icon::Close, theme::ICON_DENSE, p.n.ink_2))
                .padding(theme::S2)
                .style(move |_, s| p.button_ghost(s))
                .on_press(pm(Pm::Close)),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
        text(sub).size(theme::SIZE_CAPTION).color(p.n.ink_2),
    ]
    .spacing(theme::S3);
    if let Some(at) = r.deleted_at {
        col = col.push(
            text(t_args(
                "presets-deleted-at",
                &[("when", Arg::str(when(at)))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.status.fail),
        );
    }

    let blocking = ui.blocking();
    let can = ui.restorable().is_some() && blocking.is_none() && !ui.busy;
    let mut actions = row![
        button(
            text(t("presets-restore-version"))
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM)
        )
        .padding([5.0, theme::S5])
        .style(move |_, s| p.button_primary(s))
        .on_press_maybe(can.then_some(pm(Pm::Restore))),
        button(text(t("presets-reveal")).size(theme::SIZE_CAPTION))
            .padding([5.0, theme::S5])
            .style(move |_, s| p.button_secondary(s))
            .on_press(pm(Pm::Reveal)),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if ui.busy {
        actions = actions.push(
            text(t("presets-restoring"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    col = col.push(Space::new().height(theme::S2)).push(actions);
    if let Some(s) = blocking {
        col = col.push(
            text(t_args(
                "presets-close-slicer",
                &[("slicer", Arg::str(s.display()))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.status.fail),
        );
    }

    let mut timeline = column![].spacing(theme::S2);
    let newest = ui.history.len().saturating_sub(1);
    for (i, v) in ui.history.iter().enumerate().rev() {
        let tag = if i == newest && r.deleted_at.is_none() {
            Some(t("presets-tag-current"))
        } else if v.source == VersionSource::Restore {
            Some(t("presets-tag-restored"))
        } else if i == 0 {
            Some(t("presets-tag-first"))
        } else {
            None
        };
        timeline = timeline.push(version(p, v, tag, i == 0, ui.version == Some(v.id)));
    }
    col = col.push(Space::new().height(theme::S3)).push(timeline);

    container(
        scrollable(container(col).padding(theme::S6))
            .height(Length::Fill)
            .direction(super::widgets::slim())
            .style(move |_, s| p.scrollbar(s)),
    )
    .width(PANEL_WIDTH)
    .height(Length::Fill)
    .style(move |_| p.pane(false, false))
    .into()
}

fn short(s: &str) -> String {
    if s.chars().count() <= VALUE_MAX {
        s.to_owned()
    } else {
        let mut out: String = s.chars().take(VALUE_MAX - 1).collect();
        out.push('…');
        out
    }
}

/// `nozzle_temperature 245 → 250`, old in red, new in green.
fn change_line<'a>(p: Palette, c: &'a Change) -> Element<'a, Message> {
    let mut spans: Vec<Span<'a, (), iced::Font>> = vec![span(format!("{} ", c.key)).color(p.n.ink)];
    match (&c.old, &c.new) {
        (Some(old), Some(new)) => {
            spans.push(span(short(old)).color(p.status.fail));
            spans.push(span(" → ").color(p.n.ink_3));
            spans.push(span(short(new)).color(p.status.ok));
        }
        (None, Some(new)) => {
            spans.push(span("+ ").color(p.n.ink_3));
            spans.push(span(short(new)).color(p.status.ok));
        }
        (Some(old), None) => {
            spans.push(span("− ").color(p.n.ink_3));
            spans.push(span(short(old)).color(p.status.fail));
        }
        (None, None) => {}
    }
    iced::widget::text::Rich::<(), Message>::from_iter(spans)
        .size(theme::SIZE_DATA + 1.0)
        .font(theme::FONT_DATA)
        .into()
}

fn version<'a>(
    p: Palette,
    v: &'a PresetVersionView,
    tag: Option<String>,
    first: bool,
    picked: bool,
) -> Element<'a, Message> {
    let dot = container(Space::new().width(10).height(10)).style(move |_| container::Style {
        background: picked.then(|| p.t.accent.into()),
        border: iced::Border {
            color: if picked { p.t.accent } else { p.n.ink_3 },
            width: 2.0,
            radius: 999.0.into(),
        },
        ..container::Style::default()
    });
    let mut head = row![
        text(when(v.seen_at))
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink)
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if let Some(tag) = tag {
        head = head.push(
            container(text(tag).size(theme::SIZE_DATA).color(p.n.ink_2))
                .padding([1.0, theme::S3])
                .style(move |_| p.chip()),
        );
    }
    let mut body = column![head].spacing(theme::S2);
    if first {
        body = body.push(
            text(t_args(
                "presets-settings-n",
                &[("n", Arg::count(v.total_changes as u64))],
            ))
            .size(theme::SIZE_DATA + 1.0)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2),
        );
    } else if v.changes.is_empty() {
        body = body.push(
            text(t("presets-no-changes"))
                .size(theme::SIZE_DATA + 1.0)
                .font(theme::FONT_DATA)
                .color(p.n.ink_2),
        );
    } else {
        for c in &v.changes {
            body = body.push(change_line(p, c));
        }
        let more = v.total_changes.saturating_sub(v.changes.len());
        if more > 0 {
            body = body.push(
                text(t_args(
                    "presets-more-changes",
                    &[("n", Arg::count(more as u64))],
                ))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
            );
        }
    }
    button(
        row![
            container(dot).padding(Padding {
                top: 4.0,
                ..Padding::ZERO
            }),
            body
        ]
        .spacing(theme::S4),
    )
    .width(Length::Fill)
    .padding([theme::S3, theme::S3])
    .style(move |_, status| {
        let hovered = matches!(status, iced::widget::button::Status::Hovered);
        let look = p.list_row_look(0.0, 0.0, hovered);
        iced::widget::button::Style {
            background: look.background,
            text_color: p.n.ink,
            border: look.border,
            ..iced::widget::button::Style::default()
        }
    })
    .on_press(pm(Pm::Version(v.id)))
    .into()
}
