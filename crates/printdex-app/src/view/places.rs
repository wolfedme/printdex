//! Settings › Backup & sync: one card per place with its two switches, the
//! forms that add and edit places, and the sidebar line with its popover.

use super::focus::{button, toggler};
use iced::widget::{Space, column, container, row, text};
use iced::{Alignment, Element, Length};
use printdex_core::backup::Target;
use printdex_core::places::{Found, PlaceAt, PlaceInfo};

use super::backup::{check, error_banner_with, estimate, input, kind_label, library_name};
use super::backup::{sub_heading, target_fields, when};
use super::settings::{heading, setting, small_button};
use super::sync::confirm;
use super::widgets::{self, icon_button, segmented};
use crate::app::{App, Message};
use crate::backup_ui::{Bx, Field, Kind, needs_secret, target_kinds};
use crate::format::size;
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::{Cue, DROP};
use crate::places_ui::{Job, Lx, PlaceForm, Probe, StartBackup, missing_key, synced_with};
use crate::sync_ui::{Sx, Tone};
use crate::theme::{self, Palette};

/// Width of the sidebar popover.
const POPOVER_WIDTH: f32 = 232.0;
/// Width of the row icons, so titles line up.
const ICON_COLUMN: f32 = 20.0;

fn lx(m: Lx) -> Message {
    Message::Places(m)
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

fn pane<'a>(p: Palette, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

fn caption<'a>(s: String, color: iced::Color) -> iced::widget::Text<'a> {
    text(s).size(theme::SIZE_CAPTION).color(color)
}

/// What a place is called: its folder, bucket or server.
pub fn short_name(target: &Target) -> String {
    match target {
        Target::Folder { path } => path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        Target::S3 { bucket, .. } => bucket.clone(),
        Target::WebDav { url, .. } => url
            .split("://")
            .last()
            .and_then(|u| u.split('/').next())
            .unwrap_or(url)
            .to_owned(),
        Target::Sftp { host, .. } | Target::Ftps { host, .. } => host.clone(),
    }
}

/// "FTPS · /printdex": the kind, and where in the place.
fn address(target: &Target) -> String {
    let (kind, path) = match target {
        Target::Folder { path } => (Kind::Folder, path.display().to_string()),
        Target::S3 {
            endpoint, prefix, ..
        } => (
            Kind::S3,
            if prefix.is_empty() {
                endpoint.clone()
            } else {
                format!("{endpoint} · {prefix}")
            },
        ),
        Target::WebDav { url, .. } => (Kind::WebDav, url.clone()),
        Target::Sftp { path, .. } => (Kind::Sftp, path.clone()),
        Target::Ftps { path, .. } => (
            Kind::Ftps,
            if path.is_empty() {
                t("place-home-folder")
            } else {
                path.clone()
            },
        ),
    };
    format!("{} · {path}", kind_label(kind))
}

/// The sidebar footer line and its popover, while there are places.
pub fn status<'a>(app: &'a App, p: Palette) -> Option<Element<'a, Message>> {
    let now = now_ms();
    let (label, tone) = crate::places_ui::status(app, now)?;
    let (color, icon) = match tone {
        Tone::Quiet => (p.n.on_rail_2, Icon::Backup),
        Tone::Busy => (p.n.on_rail, Icon::Refresh),
        Tone::Attention => (p.status.fail, Icon::Alert),
    };
    let line = button(
        row![
            icons::icon(icon, theme::ICON_DENSE, color),
            caption(label, color).width(Length::Fill),
        ]
        .spacing(theme::ICON_GAP)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([4, 8])
    .style(move |_, status| p.rail_item(false, status))
    .on_press(Message::Sync(Sx::TogglePopover));
    let menu = app
        .sync
        .popover
        .then(|| popover(app, p.faded(app.motion.appear(Cue::Menu)), now));
    Some(
        super::dropdown::dropdown(line, menu, POPOVER_WIDTH)
            .drop(app.motion.travel(Cue::Menu, DROP))
            .on_dismiss(Message::Sync(Sx::ClosePopover))
            .into(),
    )
}

fn popover<'a>(app: &'a App, p: Palette, now: i64) -> Element<'a, Message> {
    let mut col = column![].spacing(theme::S4);
    for place in &app.places.list {
        let mut lines = column![
            text(place.name.clone())
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_STRONG)
                .color(p.n.ink)
        ]
        .spacing(2);
        if place.missing.any() {
            lines = lines.push(caption(t(missing_key(place.missing)), p.status.fail));
        } else {
            for (job, on) in [(Job::Backup, place.backup), (Job::Sync, place.sync)] {
                if on {
                    let (state, color) = row_state(app, p, place, job, now);
                    lines = lines.push(caption(state, color));
                }
            }
            if !place.backup && !place.sync {
                lines = lines.push(caption(t("place-off"), p.n.ink_2));
            }
        }
        col = col.push(lines);
    }
    let syncs = app.places.syncs();
    if syncs {
        let queued = app.sync.queued as u64;
        col = col.push(caption(
            t_args(
                "sync-pop-queued",
                &[
                    ("count", Arg::count(queued)),
                    ("n", Arg::str(queued.to_string())),
                ],
            ),
            p.n.ink_2,
        ));
    }
    let mut actions = row![].spacing(theme::S2).align_y(Alignment::Center);
    if let Some(place) = app.places.backup_place() {
        actions = actions.push(now_button(p, app, place, Job::Backup));
    }
    if syncs && let Some(place) = app.places.list.iter().find(|pl| pl.sync) {
        actions = actions.push(now_button(p, app, place, Job::Sync));
    }
    actions = actions
        .push(Space::new().width(Length::Fill))
        .push(widgets::ghost_icon(
            p,
            Icon::Settings,
            t("sync-pop-settings"),
            lx(Lx::Open),
        ));
    container(col.push(widgets::hairline(p)).push(actions))
        .padding([theme::S4, theme::S5])
        .width(Length::Fill)
        .style(move |_| p.dialog())
        .into()
}

/// "Back up now" or "Sync now".
fn now_button<'a>(p: Palette, app: &App, place: &PlaceInfo, job: Job) -> Element<'a, Message> {
    let (label, msg, can) = match job {
        Job::Backup => (
            "backup-now",
            Message::Backup(Bx::BackUpNow),
            !app.backup.busy(),
        ),
        Job::Sync => (
            "sync-now",
            Message::Sync(Sx::SyncNow),
            app.sync.running.is_empty(),
        ),
    };
    button(text(t(label)).size(theme::SIZE_CAPTION))
        .padding([4.0, theme::S4])
        .style(move |_, status| p.button_secondary(status))
        .on_press_maybe((can && !place.missing.any()).then_some(msg))
        .into()
}

/// One line on how a job in a place is doing.
fn row_state(
    app: &App,
    p: Palette,
    place: &PlaceInfo,
    job: Job,
    now: i64,
) -> (String, iced::Color) {
    let quiet = p.n.ink_2;
    match job {
        Job::Backup => {
            if app.backup.busy() {
                return (t("backup-status-starting"), p.t.accent_ink);
            }
            if let Some(a) = super::backup::attention(app).into_iter().next() {
                return (a, p.status.fail);
            }
            match place.last_backup {
                Some(at) => (
                    t_args("backup-last", &[("time", Arg::str(when(at)))]),
                    quiet,
                ),
                None => (t("backup-never"), quiet),
            }
        }
        Job::Sync => {
            let space = place.space.as_ref();
            if space.is_some_and(|s| app.sync.running.contains(&s.id)) {
                return (t("sync-syncing"), p.t.accent_ink);
            }
            if let Some(e) = space.and_then(|s| s.last_error.as_ref())
                && !place.missing.any()
            {
                return (
                    t_args("sync-last-error", &[("error", Arg::str(e.clone()))]),
                    p.status.fail,
                );
            }
            (synced_with(place, app.sync.me, now), quiet)
        }
    }
}

/// Settings › Backup & sync.
pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let s = &app.places;
    let mut col = column![heading(p, t("settings-backup"), t("place-body"))].spacing(theme::S6);
    for (e, dismiss) in [
        (&s.error, lx(Lx::DismissError)),
        (&app.backup.error, Message::Backup(Bx::DismissError)),
        (&app.sync.error, Message::Sync(Sx::DismissError)),
    ] {
        if let Some(e) = e {
            col = col.push(error_banner_with(p, e.clone(), dismiss));
        }
    }
    // Without a credential store the forms already say so.
    if s.not_remembered && app.backup.persistent {
        col = col.push(error_banner_with(
            p,
            t("place-not-remembered"),
            lx(Lx::DismissNote),
        ));
    }
    if app.restore.wizard.is_some() {
        return col.push(super::restore::wizard(app, p)).into();
    }
    if let Some(r) = &app.restore.replaced {
        col = col.push(super::restore::replaced_card(
            p,
            r,
            app.restore.confirm_discard,
        ));
    }
    if !s.loaded {
        return col
            .push(
                text(t("backup-loading"))
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink_2),
            )
            .into();
    }
    if let Some(start) = &s.start {
        return col.push(start_backup(app, p, start)).into();
    }
    if let Some(f) = &s.form {
        return col.push(form(app, p, f)).into();
    }
    if let Some(d) = &app.sync.link {
        return col.push(super::sync::link_dialog(app, p, d)).into();
    }
    if s.list.is_empty() {
        return col.push(empty(p)).into();
    }
    let now = now_ms();
    for place in &s.list {
        col = col.push(card(app, p, place, now));
    }
    col = col.push(
        row![
            icon_button(
                p,
                Icon::Plus,
                t("place-add"),
                Palette::button_primary,
                Some(lx(Lx::Add)),
            ),
            restore_button(p),
        ]
        .spacing(theme::S3),
    );
    if s.syncs() {
        col = col.push(super::sync::device_name(app, p));
    }
    if s.backup_place().is_some() {
        col = col.push(super::backup::details(app, p));
    }
    col.into()
}

fn restore_button<'a>(p: Palette) -> Element<'a, Message> {
    icon_button(
        p,
        Icon::Undo,
        t("restore-start"),
        Palette::button_secondary,
        Some(Message::Restore(crate::restore_ui::Rx::Start)),
    )
}

/// What the two jobs are for, and how to start.
fn empty<'a>(p: Palette) -> Element<'a, Message> {
    let job = |icon, title: &str, body: &str| {
        row![
            container(icons::icon(icon, theme::ICON, p.n.ink_2)).width(ICON_COLUMN),
            titled(p, t(title), caption(t(body), p.n.ink_2).into()),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center)
    };
    container(
        column![
            text(t("place-empty-title"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            text(t("place-empty-body"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2),
            job(Icon::Backup, "place-job-backup", "place-backup-body"),
            job(Icon::Sync, "place-job-sync", "place-sync-body"),
            row![
                icon_button(
                    p,
                    Icon::Plus,
                    t("place-add"),
                    Palette::button_primary,
                    Some(lx(Lx::Add)),
                ),
                restore_button(p),
            ]
            .spacing(theme::S3),
        ]
        .spacing(theme::S5),
    )
    .padding(theme::S7)
    .width(Length::Fill)
    .style(move |_| p.pane(false, false))
    .into()
}

fn titled<'a>(p: Palette, title: String, body: Element<'a, Message>) -> Element<'a, Message> {
    column![
        text(title)
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink),
        body,
    ]
    .spacing(theme::S1)
    .width(Length::Fill)
    .into()
}

fn card<'a>(app: &'a App, p: Palette, place: &'a PlaceInfo, now: i64) -> Element<'a, Message> {
    let (icon, title, mut line) = match &place.at {
        PlaceAt::Target(target) => (
            if target.is_folder() {
                Icon::Folder
            } else {
                Icon::Server
            },
            place.name.clone(),
            address(target),
        ),
        PlaceAt::Library(_) => (
            Icon::Library,
            t_args(
                "place-inside-name",
                &[("library", Arg::str(place.name.clone()))],
            ),
            place.location.clone(),
        ),
    };
    if place.encrypted {
        line = format!("{line} · {}", t("backup-encrypted"));
    }
    let used = app
        .backup
        .size
        .filter(|_| place.backup)
        .map(|bytes| t_args("backup-size", &[("size", Arg::str(size(bytes)))]))
        .unwrap_or_default();
    let mut col = column![
        row![
            container(icons::icon(icon, theme::ICON, p.n.ink_2)).width(ICON_COLUMN),
            column![
                text(title)
                    .size(theme::SIZE_SECTION)
                    .font(theme::FONT_BOLD)
                    .color(p.n.ink),
                text(line)
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_2),
            ]
            .spacing(theme::S1)
            .width(Length::Fill),
            caption(used, p.n.ink_2),
            small_button(p, t("place-edit"), lx(Lx::Edit(place.id))),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
        widgets::hairline(p),
    ]
    .spacing(theme::S5);
    if place.missing.any() {
        col = col.push(prompt(app, p, place)).push(widgets::hairline(p));
    }
    // One message when neither job reaches the place.
    let offline = place.backup
        && place.sync
        && app
            .backup
            .attention
            .contains(&printdex_core::backup::Attention::TargetUnreachable)
        && place.space.as_ref().is_some_and(|s| s.last_error.is_some());
    if offline {
        col = col.push(
            row![
                icons::icon(Icon::Offline, theme::ICON, p.status.fail),
                text(t("place-unreachable"))
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink)
                    .width(Length::Fill),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
    }
    col = col.push(backup_row(app, p, place, offline));
    col = col.push(sync_row(app, p, place, now, offline));
    pane(p, col)
}

fn job_switch<'a>(app: &App, p: Palette, place: &PlaceInfo, job: Job) -> Element<'a, Message> {
    let id = place.id;
    let on = app.places.switch(place, job);
    let inside = job == Job::Backup && matches!(place.at, PlaceAt::Library(_));
    // A switch can always go off; going on needs the secrets.
    let can = app.places.switching.is_none() && !inside && (on || !place.missing.any());
    if can {
        toggler(on)
            .size(20)
            .style(move |_, status| p.toggler(status))
            .on_toggle(move |on| lx(Lx::Switch(id, job, on)))
            .into()
    } else {
        off_limits(p, on)
    }
}

/// A switch that can't be changed now.
fn off_limits<'a>(p: Palette, on: bool) -> Element<'a, Message> {
    iced::widget::toggler(on)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .into()
}

fn job_row<'a>(
    p: Palette,
    icon: Icon,
    title: &str,
    body: Element<'a, Message>,
    action: Option<Element<'a, Message>>,
    switch: Element<'a, Message>,
) -> Element<'a, Message> {
    row![
        container(icons::icon(icon, theme::ICON, p.n.ink_2)).width(ICON_COLUMN),
        titled(p, t(title), body),
    ]
    .push(action)
    .push(switch)
    .spacing(theme::S4)
    .align_y(Alignment::Center)
    .into()
}

fn switching_text(app: &App, place: &PlaceInfo, job: Job) -> Option<String> {
    match app.places.switching {
        Some((id, j, on)) if id == place.id && j == job => Some(t(if on {
            "place-switching-on"
        } else {
            "place-switching-off"
        })),
        _ => None,
    }
}

fn backup_row<'a>(
    app: &'a App,
    p: Palette,
    place: &'a PlaceInfo,
    offline: bool,
) -> Element<'a, Message> {
    let inside = matches!(place.at, PlaceAt::Library(_));
    let mut lines = column![].spacing(theme::S1);
    if let Some(s) = switching_text(app, place, Job::Backup) {
        lines = lines.push(caption(s, p.n.ink_2));
    } else if inside {
        lines = lines.push(caption(t("place-backup-inside"), p.n.ink_2));
    } else if !place.backup {
        lines = lines.push(caption(t("place-backup-body"), p.n.ink_2));
    } else {
        lines = lines.push(caption(
            match place.last_backup {
                Some(at) => t_args("backup-last", &[("time", Arg::str(when(at)))]),
                None => t("backup-never"),
            },
            p.n.ink_2,
        ));
        if !offline {
            for a in super::backup::attention(app) {
                lines = lines.push(caption(a, p.status.fail));
            }
        }
    }
    let running = place
        .backup
        .then(|| super::backup::progress(app, p))
        .flatten();
    let action =
        (place.backup && running.is_none()).then(|| now_button(p, app, place, Job::Backup));
    let head = job_row(
        p,
        Icon::Backup,
        "place-job-backup",
        lines.into(),
        action,
        job_switch(app, p, place, Job::Backup),
    );
    let Some(running) = running else {
        return head;
    };
    column![head, indented(running)].spacing(theme::S4).into()
}

/// Under a row, in line with its title.
fn indented(content: Element<'_, Message>) -> Element<'_, Message> {
    row![Space::new().width(ICON_COLUMN), content]
        .spacing(theme::S4)
        .into()
}

fn sync_row<'a>(
    app: &'a App,
    p: Palette,
    place: &'a PlaceInfo,
    now: i64,
    offline: bool,
) -> Element<'a, Message> {
    let space = place.space.as_ref().filter(|_| place.sync);
    let inside = matches!(place.at, PlaceAt::Library(_));
    let (line, color) = if let Some(s) = switching_text(app, place, Job::Sync) {
        (s, p.n.ink_2)
    } else if !place.sync {
        (
            t(if inside {
                "place-sync-inside"
            } else {
                "place-sync-body"
            }),
            p.n.ink_2,
        )
    } else if offline {
        (synced_with(place, app.sync.me, now), p.n.ink_2)
    } else {
        row_state(app, p, place, Job::Sync, now)
    };
    let mut lines = column![caption(line, color)].spacing(theme::S1);
    let open = space.is_some_and(|s| app.sync.expanded.contains(&s.id));
    if let Some(s) = space {
        if s.libraries.is_empty() {
            lines = lines.push(caption(t("sync-libraries-none"), p.status.fail));
        }
        // Libraries, devices and waiting models.
        lines = lines.push(
            button(
                row![
                    icons::icon(
                        if open {
                            Icon::ChevronDown
                        } else {
                            Icon::Chevron
                        },
                        theme::ICON_DENSE,
                        p.n.ink_2
                    ),
                    caption(t("place-sync-details"), p.n.ink_2),
                ]
                .spacing(theme::S2)
                .align_y(Alignment::Center),
            )
            .padding([2.0, 0.0])
            .style(move |_, status| p.button_ghost(status))
            .on_press(Message::Sync(Sx::Expand(s.id))),
        );
    }
    let action = place.sync.then(|| now_button(p, app, place, Job::Sync));
    let head = job_row(
        p,
        Icon::Sync,
        "place-job-sync",
        lines.into(),
        action,
        job_switch(app, p, place, Job::Sync),
    );
    match space.filter(|_| open) {
        Some(s) => column![head, indented(super::sync::space_body(app, p, s, now))]
            .spacing(theme::S4)
            .into(),
        None => head,
    }
}

/// Asks for the password, the passphrase or both, whatever is missing.
fn prompt<'a>(app: &'a App, p: Palette, place: &'a PlaceInfo) -> Element<'a, Message> {
    let id = place.id;
    let pr = app.places.prompts.get(&id).cloned().unwrap_or_default();
    let (title, body) = match (place.missing.login, place.missing.passphrase) {
        (true, true) => ("place-prompt-both", "place-prompt-both-body"),
        (true, false) => ("place-prompt-login", "place-prompt-login-body"),
        _ => ("place-prompt-passphrase", "place-prompt-passphrase-body"),
    };
    let mut col = column![sub_heading(p, t(title), t(body))].spacing(theme::S4);
    let s3 = matches!(&place.at, PlaceAt::Target(Target::S3 { .. }));
    if place.missing.login {
        col = col.push(input(
            p,
            t(if s3 {
                "backup-field-secret-key"
            } else {
                "backup-field-password"
            }),
            "",
            &pr.login,
            move |v| lx(Lx::Prompt(id, Field::Secret, v)),
            true,
        ));
    }
    if place.missing.passphrase {
        col = col.push(input(
            p,
            t("backup-field-passphrase"),
            "",
            &pr.passphrase,
            move |v| lx(Lx::Prompt(id, Field::Passphrase, v)),
            true,
        ));
    }
    col = col.push(check(p, t("backup-remember"), pr.remember, move |on| {
        lx(Lx::PromptRemember(id, on))
    }));
    if !app.backup.persistent {
        col = col.push(caption(t("backup-no-keyring"), p.n.ink_3));
    }
    let (hint, color) = match &pr.error {
        Some(e) => (e.clone(), p.status.fail),
        None if pr.busy => (t("backup-testing"), p.n.ink_2),
        None => (String::new(), p.n.ink_2),
    };
    col.push(
        row![
            caption(hint, color).width(Length::Fill),
            icon_button(
                p,
                Icon::Check,
                t("backup-unlock"),
                Palette::button_primary,
                pr.ready(place.missing).then_some(lx(Lx::Unlock(id))),
            ),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .into()
}

/// What a test found, in words.
fn probe_text(p: Palette, f: &PlaceForm) -> (String, iced::Color) {
    let c = match &f.probe {
        Probe::None => return (String::new(), p.n.ink_2),
        Probe::Testing => return (t("backup-testing"), p.n.ink_2),
        Probe::Failed(e) => return (e.clone(), p.status.fail),
        Probe::Ok(c) => c,
    };
    if c.backup == Found::Nothing && c.sync == Found::Nothing {
        return (t("place-test-nothing"), p.status.ok);
    }
    let what = match (c.backup != Found::Nothing, c.sync != Found::Nothing) {
        (true, false) => t("place-test-backup"),
        (false, _) => t_args(
            "place-test-sync",
            &[("count", Arg::count(c.computers as u64))],
        ),
        (true, true) => t_args(
            "place-test-both",
            &[("count", Arg::count(c.computers as u64))],
        ),
    };
    if [c.backup, c.sync].contains(&Found::Locked) {
        let more = if f.form.passphrase.is_empty() {
            t("place-test-locked")
        } else {
            t("place-test-wrong")
        };
        return (format!("{what} {more}"), p.status.partial);
    }
    (what, p.status.ok)
}

fn form<'a>(app: &'a App, p: Palette, f: &'a PlaceForm) -> Element<'a, Message> {
    let editing = f.edit.and_then(|id| app.places.place(id));
    let mut col = column![].spacing(theme::S6);

    // The address. An edited place inside a library has none to change.
    if !(f.inside && editing.is_some()) {
        col = col.push(address_part(app, p, f));
    }
    if let Some(place) = editing {
        col = col.push(edit_part(app, p, f, place));
    } else {
        col = col.push(widgets::hairline(p)).push(use_part(p, f));
        col = col.push(widgets::hairline(p)).push(lock_part(app, p, f));
    }
    if let Some(e) = &f.error {
        col = col.push(
            row![
                icons::icon(Icon::Alert, theme::ICON_DENSE, p.status.fail),
                caption(e.clone(), p.status.fail).width(Length::Fill),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        );
    }
    if f.ask_fresh {
        col = col.push(confirm(
            p,
            t("place-fresh-body"),
            t("place-fresh-yes"),
            lx(Lx::CloseForm),
            lx(Lx::SaveFresh),
        ));
    }

    let waits = editing.is_some_and(|pl| pl.backup) && app.backup.busy();
    let hint = if waits {
        t("place-edit-busy")
    } else {
        f.save_blocker().unwrap_or_default()
    };
    let mut actions = row![
        caption(hint, p.n.ink_3).width(Length::Fill),
        icon_button(
            p,
            Icon::Close,
            t(if f.inside && editing.is_some() {
                "place-close"
            } else {
                "settings-cancel"
            }),
            Palette::button_secondary,
            Some(lx(Lx::CloseForm)),
        ),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    if !(f.inside && editing.is_some()) {
        actions = actions.push(icon_button(
            p,
            Icon::Check,
            t(match (f.saving, editing.is_some()) {
                (true, _) => "backup-saving",
                (false, true) => "backup-save",
                (false, false) => "place-save",
            }),
            Palette::button_primary,
            (f.can_save() && !waits && !f.ask_fresh).then_some(lx(Lx::Save)),
        ));
    }
    container(col.push(actions))
        .padding(theme::S7)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

/// The kinds of place offered: servers and folders, and for a new place
/// "Inside a library".
fn address_part<'a>(app: &'a App, p: Palette, f: &'a PlaceForm) -> Element<'a, Message> {
    let mut kinds: Vec<_> = target_kinds(cfg!(windows))
        .into_iter()
        .map(|k| (Some(k), None, Some(kind_label(k))))
        .collect();
    if f.edit.is_none() && !app.libraries.is_empty() {
        kinds.push((None, None, Some(t("sync-kind-library"))));
    }
    let picked = (!f.inside).then(|| f.form.kind.unwrap_or(Kind::Folder));
    let hint = match picked {
        None => t("sync-kind-library-body"),
        Some(Kind::Folder) => t("backup-where-body"),
        Some(_) => t("place-where-server"),
    };
    let mut col = column![
        sub_heading(p, t("place-where"), hint),
        segmented(p, &kinds, picked, |k| lx(match k {
            Some(k) => Lx::Kind(k),
            None => Lx::Inside,
        })),
    ]
    .spacing(theme::S4);
    if f.inside {
        let libs: Vec<_> = app
            .libraries
            .iter()
            .map(|l| (l.id, None, Some(l.display_name.clone())))
            .collect();
        if let Some(sel) = f.library {
            col = col.push(
                row![
                    text(t("sync-library"))
                        .size(theme::SIZE_BODY)
                        .color(p.n.ink_2)
                        .width(160),
                    segmented(p, &libs, sel, |l| lx(Lx::Library(l))),
                ]
                .spacing(theme::S4)
                .align_y(Alignment::Center),
            );
        }
    } else {
        col = col.push(target_fields(
            p,
            &f.form,
            |f, v| lx(Lx::Input(f, v)),
            lx(Lx::PickFolder),
            lx(Lx::PickKeyFile),
            "/media/backup/printdex",
        ));
        if f.edit.is_some() {
            if f.form.target().is_some_and(|t| needs_secret(&t)) {
                col = col.push(caption(t("place-edit-login"), p.n.ink_3));
                // Only a newly typed password is stored.
                if !f.form.secret.is_empty() {
                    col = col.push(check(p, t("backup-remember"), f.form.remember, |on| {
                        lx(Lx::Remember(on))
                    }));
                }
            }
            return col.into();
        }
    }
    let (found, color) = probe_text(p, f);
    let can_test = f.test_blocker().is_none() && f.probe != Probe::Testing && !f.saving;
    col.push(
        row![
            icon_button(
                p,
                Icon::Server,
                t("backup-test"),
                Palette::button_secondary,
                can_test.then_some(lx(Lx::Test)),
            ),
            caption(found, color).width(Length::Fill),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .into()
}

fn use_part<'a>(p: Palette, f: &PlaceForm) -> Element<'a, Message> {
    let switch = |job, on: bool, can: bool| -> Element<'a, Message> {
        if can {
            toggler(on)
                .size(20)
                .style(move |_, status| p.toggler(status))
                .on_toggle(move |on| lx(Lx::Use(job, on)))
                .into()
        } else {
            off_limits(p, on)
        }
    };
    column![
        text(t("place-use"))
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        job_row(
            p,
            Icon::Backup,
            "place-job-backup",
            caption(
                t(if f.inside {
                    "place-backup-inside"
                } else {
                    "place-backup-body"
                }),
                p.n.ink_2
            )
            .into(),
            None,
            switch(Job::Backup, f.backup, !f.inside),
        ),
        job_row(
            p,
            Icon::Sync,
            "place-job-sync",
            caption(t("place-sync-body"), p.n.ink_2).into(),
            None,
            switch(Job::Sync, f.sync, !f.inside),
        ),
    ]
    .spacing(theme::S5)
    .into()
}

fn lock_part<'a>(app: &'a App, p: Palette, f: &'a PlaceForm) -> Element<'a, Message> {
    let field = |label: &str, value: &str, fld: Field| {
        input(p, t(label), "", value, move |v| lx(Lx::Input(fld, v)), true)
    };
    let joining = f.joining();
    let body = if joining {
        "place-encrypt-existing"
    } else if f.inside {
        "sync-encrypt-body-library"
    } else if f.form.kind == Some(Kind::Folder) {
        "backup-encrypt-body-folder"
    } else {
        "backup-encrypt-body-remote"
    };
    let switch = toggler(f.form.encrypted)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(|on| lx(Lx::Encrypted(on)));
    let mut col = column![job_row(
        p,
        Icon::Lock,
        "place-encrypt",
        caption(t(body), p.n.ink_2).into(),
        None,
        switch.into(),
    )]
    .spacing(theme::S4);
    if f.form.encrypted {
        col = col.push(field(
            "backup-field-passphrase",
            &f.form.passphrase,
            Field::Passphrase,
        ));
        if !joining {
            col = col
                .push(field(
                    "backup-field-passphrase2",
                    &f.form.passphrase2,
                    Field::Passphrase2,
                ))
                .push(check(p, t("backup-ack"), f.form.ack, |on| lx(Lx::Ack(on))));
        }
    }
    let login = !f.inside && f.form.target().is_some_and(|t| needs_secret(&t));
    if f.form.encrypted || login {
        col = col.push(check(p, t("backup-remember"), f.form.remember, |on| {
            lx(Lx::Remember(on))
        }));
        if !app.backup.persistent {
            col = col.push(caption(t("backup-no-keyring"), p.n.ink_3));
        }
    }
    col.into()
}

/// The passphrase and "Remove place" of an edited place.
fn edit_part<'a>(
    app: &'a App,
    p: Palette,
    f: &'a PlaceForm,
    place: &'a PlaceInfo,
) -> Element<'a, Message> {
    let busy = place.backup && app.backup.busy();
    let mut col = column![widgets::hairline(p)].spacing(theme::S5);
    let passphrase: Element<'a, Message> = match &app.backup.passphrase {
        Some(pf) if pf.target == place.id => {
            super::passphrase::form(p, pf, place.encrypted, busy, app.backup.persistent)
        }
        _ => job_row(
            p,
            Icon::Lock,
            "backup-field-passphrase",
            caption(
                t(if place.encrypted {
                    "place-passphrase-on"
                } else {
                    "place-passphrase-off"
                }),
                p.n.ink_2,
            )
            .into(),
            None,
            if place.missing.any() {
                Space::new().into()
            } else {
                super::passphrase::open_button(p, place.id, place.encrypted)
            },
        ),
    };
    col = col.push(passphrase).push(widgets::hairline(p));
    col.push(if f.confirm_remove {
        confirm(
            p,
            t("place-remove-confirm"),
            t("place-remove"),
            lx(Lx::AskRemove(false)),
            lx(Lx::Remove),
        )
    } else {
        job_row(
            p,
            Icon::Remove,
            "place-remove",
            caption(t("place-remove-body"), p.n.ink_2).into(),
            None,
            small_button(p, t("place-remove"), lx(Lx::AskRemove(true))),
        )
    })
    .into()
}

/// Before the first upload: what goes out, and where backups went before.
fn start_backup<'a>(app: &'a App, p: Palette, s: &'a StartBackup) -> Element<'a, Message> {
    let name = || ("place", Arg::str(s.name.clone()));
    let (title, body) = match &s.from {
        Some(from) => (
            t_args("place-move-title", &[name()]),
            t_args("place-move-body", &[("from", Arg::str(from.clone()))]),
        ),
        None => (
            t_args("place-start-title", &[name()]),
            t("backup-models-body"),
        ),
    };
    let mut col = column![sub_heading(p, title, body), widgets::hairline(p)].spacing(theme::S5);
    for (id, on) in &s.models {
        let id = *id;
        col = col.push(setting(
            p,
            t_args(
                "backup-run-models",
                &[("library", Arg::str(library_name(app, id)))],
            ),
            estimate(app, id),
            toggler(*on)
                .size(20)
                .style(move |_, status| p.toggler(status))
                .on_toggle(move |on| lx(Lx::StartModels(id, on)))
                .into(),
        ));
    }
    let bytes: u64 = s
        .models
        .iter()
        .filter(|(_, on)| *on)
        .filter_map(|(id, _)| app.backup.estimates.get(id))
        .sum();
    let upload = if s.models.iter().any(|(_, on)| *on) {
        t_args("backup-models-confirm", &[("size", Arg::str(size(bytes)))])
    } else {
        t("place-start-data")
    };
    let busy = app.places.switching.is_some()
        || (s.place.is_none() && app.places.form.as_ref().is_some_and(|f| f.saving));
    col = col.push(
        row![
            caption(upload, p.n.ink_2).width(Length::Fill),
            icon_button(
                p,
                Icon::Undo,
                t("backup-back"),
                Palette::button_secondary,
                (!busy).then_some(lx(Lx::StartBack)),
            ),
            icon_button(
                p,
                Icon::Backup,
                t(if busy {
                    "backup-saving"
                } else if s.from.is_some() {
                    "place-move-yes"
                } else {
                    "place-start-yes"
                }),
                Palette::button_primary,
                (!busy).then_some(lx(Lx::StartConfirm)),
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

/// Places already set up, to restore from without typing them again.
pub(super) fn saved<'a>(app: &App, p: Palette) -> Element<'a, Message> {
    let mut list = column![].spacing(theme::S2);
    let mut any = false;
    for place in &app.places.list {
        let PlaceAt::Target(target) = &place.at else {
            continue;
        };
        any = true;
        list = list.push(
            row![
                container(icons::icon(
                    if target.is_folder() {
                        Icon::Folder
                    } else {
                        Icon::Server
                    },
                    theme::ICON,
                    p.n.ink_2
                ))
                .width(ICON_COLUMN),
                titled(
                    p,
                    place.name.clone(),
                    caption(address(target), p.n.ink_2).into()
                ),
                small_button(
                    p,
                    t("restore-find"),
                    Message::Restore(crate::restore_ui::Rx::Place(place.id)),
                ),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
    }
    if !any {
        return Space::new().into();
    }
    column![
        list,
        widgets::hairline(p),
        caption(t("place-restore-other"), p.n.ink_2)
    ]
    .spacing(theme::S4)
    .into()
}
