//! The sync parts of Settings › Backup & sync (a place's libraries, devices
//! and waiting models, linking libraries) and the model view's "Edited elsewhere" list.

use super::focus::button;
use iced::widget::{Space, column, container, row, text, text_input};
use iced::{Alignment, Element, Length};
use printdex_core::ModelId;
use printdex_core::db::SpaceKind;
use printdex_core::sync::SpaceInfo;

use super::backup::{library_name, sub_heading, when};
use super::settings::{setting, small_button};
use super::widgets::{self, icon_button, segmented};
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::sync_ui::{LinkDialog, Sx, ago, can_forget, edit_label, edit_text};
use crate::theme::{self, Palette};

fn sx(m: Sx) -> Message {
    Message::Sync(m)
}

/// How other computers name this one.
pub(super) fn device_name(app: &App, p: Palette) -> Element<'_, Message> {
    let s = &app.sync;
    let changed = s.device.trim() != s.device_saved && !s.device.trim().is_empty();
    let device = row![
        text_input("", &s.device)
            .on_input(|v| sx(Sx::DeviceInput(v)))
            .on_submit(sx(Sx::SaveDevice))
            .size(theme::SIZE_BODY)
            .padding([7.0, theme::S4])
            .width(220)
            .style(move |_, status| p.search_field(status)),
        button(text(t("sync-device-save")).size(theme::SIZE_CAPTION))
            .padding([4.0, theme::S4])
            .style(move |_, status| p.button_secondary(status))
            .on_press_maybe(changed.then_some(sx(Sx::SaveDevice))),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    setting(p, t("sync-device"), t("sync-device-body"), device.into())
}

fn label<'a>(p: Palette, s: String) -> Element<'a, Message> {
    text(s)
        .size(theme::SIZE_CAPTION)
        .font(theme::FONT_STRONG)
        .color(p.n.ink_2)
        .width(90)
        .into()
}

/// Libraries, devices and waiting models of a place's sync.
pub(super) fn space_body<'a>(
    app: &'a App,
    p: Palette,
    space: &'a SpaceInfo,
    now: i64,
) -> Element<'a, Message> {
    let s = &app.sync;
    let id = space.id;
    let mut col = column![].spacing(theme::S4);

    // Libraries.
    let mut libs = column![].spacing(theme::S2);
    if space.libraries.is_empty() {
        libs = libs.push(
            text(t("sync-libraries-none"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    for (lib, _) in &space.libraries {
        let lib = *lib;
        let mut r = row![
            icons::icon(Icon::Folder, theme::ICON_DENSE, p.n.ink_2),
            text(library_name(app, lib))
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        if space.kind == SpaceKind::Target {
            r = r.push(small_button(p, t("sync-unlink"), sx(Sx::Unlink(id, lib))));
        }
        libs = libs.push(r);
    }
    if space.kind == SpaceKind::Target {
        let unlinked = app
            .libraries
            .iter()
            .any(|l| !space.libraries.iter().any(|(id, _)| *id == l.id));
        if unlinked && !space.locked {
            libs = libs.push(
                row![small_button(p, t("sync-link"), sx(Sx::StartLink(id, None)))]
                    .spacing(theme::S3),
            );
        }
    }
    col =
        col.push(row![label(p, t("sync-libraries")), libs.width(Length::Fill)].spacing(theme::S4));

    // Devices.
    let mut devices = column![].spacing(theme::S2);
    let mine = s.me;
    devices = devices.push(
        row![
            icons::icon(Icon::Device, theme::ICON_DENSE, p.t.accent_ink),
            text(t_args(
                "sync-device-this",
                &[("name", Arg::str(s.device_saved.clone()))]
            ))
            .size(theme::SIZE_BODY)
            .color(p.n.ink),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    );
    let mut any_old = false;
    for d in space.devices.iter().filter(|d| Some(d.install) != mine) {
        let forget = can_forget(d, mine, now);
        any_old |= forget;
        let confirming = s.confirm_forget == Some((id, d.install));
        let mut r = row![
            icons::icon(Icon::Device, theme::ICON_DENSE, p.n.ink_2),
            text(t_args(
                "sync-device-seen",
                &[
                    ("name", Arg::str(d.name.clone())),
                    ("ago", Arg::str(ago(d.last_seen, now))),
                ]
            ))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        if forget && !confirming {
            r = r.push(small_button(
                p,
                t("sync-forget"),
                sx(Sx::AskForget(id, d.install)),
            ));
        }
        devices = devices.push(r);
        if confirming {
            devices = devices.push(confirm(
                p,
                t_args("sync-forget-confirm", &[("name", Arg::str(d.name.clone()))]),
                t("sync-forget-yes"),
                sx(Sx::CancelForget),
                sx(Sx::ConfirmForget),
            ));
        }
    }
    if !any_old && space.devices.iter().any(|d| Some(d.install) != mine) {
        devices = devices.push(
            text(t("sync-forget-hint"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    col =
        col.push(row![label(p, t("sync-devices")), devices.width(Length::Fill)].spacing(theme::S4));

    // Models that aren't here.
    if space.parked > 0 {
        let n = space.parked as u64;
        let showing = matches!(&s.parked, Some((sid, _)) if *sid == id);
        let mut parked = column![
            row![
                icons::icon(Icon::Info, theme::ICON_DENSE, p.n.ink_2),
                text(t_args(
                    "sync-parked",
                    &[("count", Arg::count(n)), ("n", Arg::str(n.to_string()))]
                ))
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
                small_button(
                    p,
                    if showing {
                        t("sync-parked-hide")
                    } else {
                        t("sync-parked-show")
                    },
                    if showing {
                        sx(Sx::HideParked)
                    } else {
                        sx(Sx::ShowParked(id))
                    }
                ),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center)
        ]
        .spacing(theme::S2);
        if let Some((_, list)) = s.parked.as_ref().filter(|(sid, _)| *sid == id) {
            parked = parked.push(
                text(t("sync-parked-body"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_3),
            );
            for m in list.iter().take(50) {
                parked = parked.push(
                    row![
                        text(format!("/{}", m.path))
                            .size(theme::SIZE_DATA)
                            .font(theme::FONT_DATA)
                            .color(p.n.ink)
                            .width(Length::Fill),
                        text(t_args(
                            "sync-parked-from",
                            &[("device", Arg::str(m.device.clone()))]
                        ))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2),
                    ]
                    .spacing(theme::S3),
                );
            }
        }
        col = col.push(parked);
    }

    col.into()
}

pub(super) fn confirm<'a>(
    p: Palette,
    question: String,
    yes: String,
    cancel: Message,
    ok: Message,
) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.fail),
            text(question)
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
            button(text(t("settings-cancel")).size(theme::SIZE_CAPTION))
                .padding([5.0, theme::S4])
                .style(move |_, status| p.button_secondary(status))
                .on_press(cancel),
            button(text(yes).size(theme::SIZE_CAPTION).font(theme::FONT_STRONG))
                .padding([5.0, theme::S4])
                .style(move |_, status| p.button_danger(status))
                .on_press(ok),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .padding([theme::S4, theme::S5])
    .style(move |_| p.error_line())
    .into()
}

fn choice_row<'a>(
    p: Palette,
    selected: bool,
    title: String,
    caption: String,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            icons::icon(
                if selected {
                    Icon::Success
                } else {
                    Icon::NeverPrinted
                },
                theme::ICON,
                if selected { p.t.accent_ink } else { p.n.ink_3 }
            ),
            column![
                text(title)
                    .size(theme::SIZE_BODY)
                    .font(if selected {
                        theme::FONT_STRONG
                    } else {
                        theme::FONT_BODY
                    })
                    .color(p.n.ink),
                text(caption).size(theme::SIZE_CAPTION).color(p.n.ink_2),
            ]
            .spacing(2),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([theme::S3, theme::S4])
    .style(move |_, status| p.rail_item(selected, status))
    .on_press(msg)
    .into()
}

pub(super) fn link_dialog<'a>(app: &'a App, p: Palette, d: &'a LinkDialog) -> Element<'a, Message> {
    let space = app.sync.space(d.space);
    let linked: Vec<_> = space
        .map(|s| s.libraries.iter().map(|(l, _)| *l).collect())
        .unwrap_or_default();
    let locals: Vec<_> = app
        .libraries
        .iter()
        .filter(|l| !linked.contains(&l.id))
        .map(|l| (l.id, None, Some(l.display_name.clone())))
        .collect();
    let mut col =
        column![sub_heading(p, t("sync-link-title"), t("sync-link-body"))].spacing(theme::S5);
    if let Some(first) = locals.first().map(|l| l.0) {
        let sel = d.library.unwrap_or(first);
        col = col.push(
            row![
                text(t("sync-link-local"))
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink_2)
                    .width(160),
                segmented(p, &locals, sel, |l| sx(Sx::LinkLibrary(l))),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
        let mut remotes = column![
            text(t("sync-link-remote"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2)
        ]
        .spacing(theme::S2);
        for r in d.open_remotes() {
            let mut caption = t_args(
                "sync-link-from",
                &[("device", Arg::str(r.created_by.clone()))],
            );
            if d.library.is_some() && r.suggested == d.library {
                caption = format!("{caption} · {}", t("sync-link-suggested"));
            }
            remotes = remotes.push(choice_row(
                p,
                d.choice == Some(r.id),
                r.name.clone(),
                caption,
                sx(Sx::LinkChoice(Some(r.id))),
            ));
        }
        remotes = remotes.push(choice_row(
            p,
            d.choice.is_none(),
            t("sync-link-new"),
            String::new(),
            sx(Sx::LinkChoice(None)),
        ));
        col = col.push(remotes);
    } else {
        col = col.push(
            text(t("sync-link-none"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2),
        );
    }
    let can = d.library.is_some() && !d.busy;
    col = col.push(
        row![
            Space::new().width(Length::Fill),
            icon_button(
                p,
                Icon::Close,
                t("settings-cancel"),
                Palette::button_secondary,
                Some(sx(Sx::CancelLink)),
            ),
            icon_button(
                p,
                Icon::Link,
                if d.busy {
                    t("sync-link-linking")
                } else {
                    t("sync-link-confirm")
                },
                Palette::button_primary,
                can.then_some(sx(Sx::ConfirmLink)),
            ),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    );
    container(col)
        .padding(theme::S7)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

/// "Edited elsewhere" under the notes of model `id`, when a concurrent
/// edit lost.
pub fn edited_elsewhere<'a>(app: &'a App, p: Palette, id: ModelId) -> Option<Element<'a, Message>> {
    let m = &app.sync.model;
    if m.id != Some(id) || m.history.is_empty() {
        return None;
    }
    let mut list = column![].spacing(theme::S4);
    for (i, e) in m.history.iter().enumerate() {
        if i > 0 {
            list = list.push(widgets::hairline(p));
        }
        let body = edit_text(e);
        list = list.push(
            column![
                row![
                    text(t_args(
                        "sync-edited-meta",
                        &[
                            ("field", Arg::str(edit_label(&e.key))),
                            ("device", Arg::str(e.device.clone())),
                            ("time", Arg::str(when(e.at))),
                        ]
                    ))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2)
                    .width(Length::Fill),
                    small_button(p, t("sync-edited-restore"), sx(Sx::RestoreEdit(e.id))),
                    small_button(p, t("sync-edited-copy"), sx(Sx::CopyEdit(body.clone()))),
                    small_button(p, t("sync-edited-dismiss"), sx(Sx::DismissEdit(e.id))),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
                text(body).size(theme::SIZE_BODY).color(p.n.ink),
            ]
            .spacing(theme::S2),
        );
    }
    Some(
        column![
            column![
                widgets::section(p, t("sync-edited-title"), None),
                text(t("sync-edited-body"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2),
            ]
            .spacing(theme::S2),
            container(list)
                .padding([theme::S5, theme::S5])
                .width(Length::Fill)
                .style(move |_| p.pane(false, false)),
        ]
        .spacing(theme::S4)
        .into(),
    )
}

/// "on Laptop" for the notes of model `id`.
pub fn notes_device(app: &App, id: ModelId) -> Option<String> {
    let m = &app.sync.model;
    (m.id == Some(id))
        .then(|| m.attribution.notes.clone())
        .flatten()
        .map(|d| t_args("sync-on-device", &[("device", Arg::str(d))]))
}

/// "on Laptop" for an attempt of the open model.
pub fn attempt_device(app: &App, attempt: printdex_core::AttemptId) -> Option<String> {
    app.sync
        .model
        .attribution
        .attempts
        .get(&attempt)
        .map(|d| t_args("sync-on-device", &[("device", Arg::str(d.clone()))]))
}
