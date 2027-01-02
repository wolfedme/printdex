//! The form that adds or changes a backup target's passphrase.

use iced::widget::{column, row, text};
use iced::{Alignment, Element, Length};

use super::backup::{check, input};
use super::settings::small_button;
use super::widgets::icon_button;
use crate::app::Message;
use crate::i18n::t;
use crate::icons::Icon;
use crate::passphrase::{PassphraseForm, Px};
use crate::theme::{self, Palette};

/// The button that opens the form for target `id`.
pub(super) fn open_button<'a>(p: Palette, id: i64, encrypted: bool) -> Element<'a, Message> {
    let label = if encrypted {
        "backup-passphrase-change"
    } else {
        "backup-passphrase-add"
    };
    small_button(p, t(label), Message::Passphrase(Px::Open(id)))
}

/// The form. `encrypted`: the target has a passphrase already. `busy`: a
/// backup runs, so saving has to wait.
pub(super) fn form<'a>(
    p: Palette,
    f: &'a PassphraseForm,
    encrypted: bool,
    busy: bool,
    persistent: bool,
) -> Element<'a, Message> {
    let body = if encrypted {
        "backup-passphrase-change-body"
    } else {
        "backup-passphrase-add-body"
    };
    if f.removing && !f.saving {
        return super::sync::confirm(
            p,
            t("place-passphrase-remove-confirm"),
            t("place-passphrase-remove"),
            Message::Passphrase(Px::AskRemove(false)),
            Message::Passphrase(Px::Remove),
        );
    }
    let note = |s: String| text(s).size(theme::SIZE_CAPTION).color(p.n.ink_2);
    let mut col = column![
        note(t(body)),
        input(
            p,
            t("backup-field-passphrase"),
            "",
            &f.passphrase,
            |v| Message::Passphrase(Px::Input(v)),
            true,
        ),
        input(
            p,
            t("backup-field-passphrase2"),
            "",
            &f.repeat,
            |v| Message::Passphrase(Px::Repeat(v)),
            true,
        ),
        check(p, t("backup-ack"), f.ack, |on| Message::Passphrase(
            Px::Ack(on)
        )),
        check(p, t("backup-remember"), f.remember, |on| {
            Message::Passphrase(Px::Remember(on))
        }),
    ]
    .spacing(theme::S4);
    if !persistent {
        col = col.push(note(t("backup-no-keyring")));
    }
    let (hint, color) = match (&f.error, f.blocker()) {
        (Some(e), _) => (e.clone(), p.status.fail),
        _ if f.saving => (t("backup-passphrase-saving"), p.n.ink_2),
        _ if busy => (t("backup-passphrase-busy"), p.n.ink_2),
        // Nothing typed yet needs no reminder.
        (None, Some(b)) if !f.passphrase.is_empty() => (b, p.n.ink_2),
        _ => (String::new(), p.n.ink_2),
    };
    let mut actions = row![
        text(hint)
            .size(theme::SIZE_CAPTION)
            .color(color)
            .width(Length::Fill)
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if encrypted && !f.saving && !busy {
        actions = actions.push(small_button(
            p,
            t("place-passphrase-remove"),
            Message::Passphrase(Px::AskRemove(true)),
        ));
    }
    if !f.saving {
        actions = actions.push(small_button(
            p,
            t("settings-cancel"),
            Message::Passphrase(Px::Close),
        ));
    }
    actions = actions.push(icon_button(
        p,
        Icon::Check,
        t("backup-passphrase-save"),
        Palette::button_primary,
        (!f.saving && !busy && f.blocker().is_none()).then_some(Message::Passphrase(Px::Save)),
    ));
    col.push(actions).into()
}
