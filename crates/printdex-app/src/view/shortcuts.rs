//! The keyboard shortcuts sheet: every key the app answers to, by where
//! it works. Opened with "?" or from a page's status bar.

use super::focus::button;
use iced::widget::{Space, column, container, mouse_area, opaque, row, text};
use iced::{Alignment, Element, Length};

use super::widgets;
use crate::app::{App, Message};
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::motion::{Cue, RISE};
use crate::theme::{self, Palette};

const DIALOG_WIDTH: f32 = 620.0;
const KEYS_WIDTH: f32 = 92.0;

/// Keys pressed together, and what they do.
type Line = (&'static [&'static str], &'static str);

const LIBRARY: &[Line] = &[
    (&["/"], "keys-search"),
    (&["←", "→", "↑", "↓"], "keys-move"),
    (&["Enter"], "keys-open"),
    (&["Ctrl", "A"], "keys-select-all"),
    (&["F2"], "keys-rename"),
    (&["Del"], "keys-trash"),
    (&["Ctrl", "Z"], "keys-undo"),
];
const MODEL: &[Line] = &[
    (&["Q"], "keys-queue"),
    (&["Shift", "Q"], "keys-queue-options"),
    (&["F"], "keys-favourite"),
    (&["L"], "keys-log"),
    (&["O"], "keys-open-file"),
    (&["T"], "keys-tag"),
    (&["N"], "keys-notes"),
];
const LOG: &[Line] = &[
    (&["S", "P", "F"], "keys-outcome"),
    (&["Ctrl", "Enter"], "keys-save"),
];
const QUEUE: &[Line] = &[(&["Alt", "↑", "↓"], "keys-reorder")];
const ANYWHERE: &[Line] = &[
    (&["Esc"], "keys-back"),
    (&["Tab"], "keys-tab"),
    (&["Ctrl", ","], "keys-settings"),
    (&["?"], "keys-this"),
];

pub fn dialog(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    if !app.shortcuts {
        return None;
    }
    let left = column![
        group(p, "keys-in-library", LIBRARY),
        group(p, "keys-in-log", LOG)
    ]
    .spacing(theme::S7)
    .width(Length::Fill);
    let right = column![
        group(p, "keys-in-model", MODEL),
        group(p, "keys-in-queue", QUEUE),
    ]
    .spacing(theme::S7)
    .width(Length::Fill);
    let col = column![
        row![
            text(t("keys-title"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink)
                .width(Length::Fill),
            button(icons::icon(Icon::Close, theme::ICON_DENSE, p.n.ink_2))
                .padding(5.0)
                .style(move |_, status| p.button_ghost(status))
                .on_press(Message::Shortcuts(false)),
        ]
        .align_y(Alignment::Center),
        row![left, right].spacing(theme::S9),
        widgets::hairline(p),
        anywhere(p),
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
        .on_press(Message::Shortcuts(false)),
    ))
}

fn group<'a>(p: Palette, title: &str, lines: &[Line]) -> Element<'a, Message> {
    let mut col = column![
        text(t(title))
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink),
    ]
    .spacing(theme::S3);
    for (keys, label) in lines {
        col = col.push(
            row![
                container(caps(p, keys)).width(KEYS_WIDTH),
                text(t(label)).size(theme::SIZE_BODY).color(p.n.ink_2),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
    }
    col.into()
}

/// The keys that work on every screen, in one row along the bottom.
fn anywhere<'a>(p: Palette) -> Element<'a, Message> {
    let mut r = row![].align_y(Alignment::Center);
    for (i, (keys, label)) in ANYWHERE.iter().enumerate() {
        if i > 0 {
            r = r.push(Space::new().width(Length::Fill));
        }
        r = r.push(
            row![
                caps(p, keys),
                text(t(label)).size(theme::SIZE_CAPTION).color(p.n.ink_2),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        );
    }
    r.into()
}

fn caps<'a>(p: Palette, keys: &[&'static str]) -> Element<'a, Message> {
    let mut r = row![].spacing(3.0).align_y(Alignment::Center);
    for key in keys {
        r = r.push(widgets::key(p, key));
    }
    r.into()
}
