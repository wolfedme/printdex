//! "What's new": the release notes since the last version the user ran, in
//! a dialog over the app.

use super::focus::button;
use iced::widget::{Space, column, container, mouse_area, opaque, row, scrollable, text};
use iced::{Alignment, Element, Length};

use super::widgets::icon_button;
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::{Cue, RISE};
use crate::theme::{self, Palette};
use crate::whats_new::{Release, Version, Wx};

const DIALOG_WIDTH: f32 = 520.0;
/// Share of the window height the notes may take before they scroll.
const NOTES_HEIGHT: f32 = 0.62;

pub fn dialog(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    let notes = app.whats_new.as_ref()?;
    let current = Version::current();
    let title = t_args(
        "whats-new-title",
        &[("version", Arg::str(current.to_string()))],
    );
    let several = notes.len() > 1;
    let mut body = column![].spacing(theme::S7);
    if notes.is_empty() {
        body = body.push(
            text(t("whats-new-none"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2),
        );
    }
    for r in notes {
        body = body.push(release(p, r, several));
    }
    let close = button(
        text(t("whats-new-close"))
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_STRONG),
    )
    .padding([5.0, theme::S5])
    .style(move |_, status| p.button_primary(status))
    .on_press(Message::WhatsNew(Wx::Close));
    let col = column![
        row![
            icons::icon(Icon::Sparkle, theme::ICON, p.t.accent),
            text(title)
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
        container(
            scrollable(container(body).padding(iced::Padding {
                right: theme::S6,
                ..iced::Padding::ZERO
            }))
            .height(Length::Shrink)
            .direction(super::widgets::slim())
            .style(move |_, status| p.scrollbar(status)),
        )
        .max_height(app.window.height * NOTES_HEIGHT),
        row![
            icon_button(
                p,
                Icon::ExternalLink,
                t("whats-new-all"),
                Palette::button_ghost,
                Some(Message::WhatsNew(Wx::AllNotes)),
            ),
            Space::new().width(Length::Fill),
            close,
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S6);
    let card = container(col)
        .padding(theme::S7)
        .width(DIALOG_WIDTH)
        .style(move |_| p.dialog());
    Some(opaque(
        mouse_area(
            container(opaque(card))
                .center(Length::Fill)
                .padding(iced::Padding {
                    top: 2.0 * app.motion.travel(Cue::Dialog, RISE),
                    ..iced::Padding::ZERO
                })
                .style(move |_| p.scrim()),
        )
        .on_press(Message::WhatsNew(Wx::Close)),
    ))
}

/// One release: its version line (when several are shown) and its groups.
fn release<'a>(p: Palette, r: &Release, several: bool) -> Element<'a, Message> {
    let mut col = column![].spacing(theme::S5);
    if several {
        let mut head = row![
            text(r.version.to_string())
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG)
                .color(p.n.ink),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center);
        if let Some(date) = &r.date {
            head = head.push(
                text(date.clone())
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_3),
            );
        }
        col = col.push(head);
    }
    for g in &r.groups {
        let mut items = column![].spacing(theme::S3);
        for item in &g.items {
            items = items.push(
                row![
                    text("•").size(theme::SIZE_BODY).color(p.t.accent),
                    text(item.clone())
                        .size(theme::SIZE_BODY)
                        .color(p.n.ink_2)
                        .width(Length::Fill),
                ]
                .spacing(theme::S4),
            );
        }
        col = col.push(
            column![
                text(t(g.kind.label_key()).to_uppercase())
                    .size(theme::SIZE_GROUP)
                    .font(theme::FONT_STRONG)
                    .color(p.n.ink_3),
                items,
            ]
            .spacing(theme::S3),
        );
    }
    col.into()
}
