//! The backup parts of Settings › Backup & sync: a running job, what is
//! backed up, the schedule and the history, and the address fields that
//! places and the restore wizard share.

use super::focus::button;
use super::focus::toggler;
use iced::widget::{Space, checkbox, column, container, progress_bar, row, text, text_input};
use iced::{Alignment, Element, Length};
use printdex_core::backup::{Attention, ModelSchedule};

use super::settings::{setting, small_button};
use super::widgets::{self, segmented};
use crate::app::{App, Message};
use crate::backup_ui::{Bx, Field, Form, Kind, UPLOAD_LIMITS};
use crate::format::size;
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};

const LABEL_WIDTH: f32 = 160.0;
const WHEN_WIDTH: f32 = 150.0;
const RESULT_WIDTH: f32 = 110.0;
const ADDED_WIDTH: f32 = 90.0;

/// "14:02" today, else "3 Oct 2026, 14:02", in the OS time zone.
pub fn when(ms: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(ms) else {
        return String::new();
    };
    let tz = jiff::tz::TimeZone::system();
    let at = ts.to_zoned_datetime(tz);
    let time = at.strftime("%H:%M").to_string();
    if at.date() == jiff::ZonedDateTime::now().date() {
        time
    } else {
        format!("{}, {time}", widgets::date(ms))
    }
}

/// "3 Oct 2026, 14:02" in the OS time zone.
pub fn when_full(ms: i64) -> String {
    let Ok(ts) = jiff::Timestamp::from_millisecond(ms) else {
        return String::new();
    };
    let at = ts.to_zoned_datetime(jiff::tz::TimeZone::system());
    format!("{}, {}", widgets::date(ms), at.strftime("%H:%M"))
}

pub(super) fn error_banner_with<'a>(
    p: Palette,
    e: String,
    dismiss: Message,
) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.fail),
            text(e)
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
            small_button(p, t("backup-dismiss"), dismiss),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .padding([theme::S4, theme::S5])
    .width(Length::Fill)
    .style(move |_| p.pane(false, false))
    .into()
}

pub(super) fn sub_heading<'a>(p: Palette, title: String, body: String) -> Element<'a, Message> {
    column![
        text(title)
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        text(body).size(theme::SIZE_CAPTION).color(p.n.ink_2),
    ]
    .spacing(theme::S2)
    .into()
}

pub(super) fn kind_label(k: Kind) -> String {
    match k {
        Kind::Folder => t("backup-kind-folder"),
        Kind::S3 => t("backup-kind-s3"),
        Kind::WebDav => t("backup-kind-webdav"),
        Kind::Sftp => t("backup-kind-sftp"),
        Kind::Ftps => t("backup-kind-ftps"),
    }
}

pub(super) fn input<'a>(
    p: Palette,
    label: String,
    placeholder: &str,
    value: &str,
    on_input: impl Fn(String) -> Message + 'a,
    secure: bool,
) -> Element<'a, Message> {
    row![
        text(label)
            .size(theme::SIZE_BODY)
            .color(p.n.ink_2)
            .width(LABEL_WIDTH),
        text_input(placeholder, value)
            .on_input(on_input)
            .secure(secure)
            .size(theme::SIZE_BODY)
            .padding([7.0, theme::S4])
            .style(move |_, status| p.search_field(status)),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center)
    .into()
}

pub(super) fn check<'a>(
    p: Palette,
    label: String,
    on: bool,
    msg: impl Fn(bool) -> Message + 'a,
) -> Element<'a, Message> {
    let check = checkbox(on)
        .label(label)
        .size(theme::ICON)
        .text_size(theme::SIZE_BODY)
        .spacing(theme::S3)
        .style(move |_, status| p.checkbox(status))
        .on_toggle(msg);
    super::focus::wrap(check, 4.0)
}

pub(super) fn library_name(app: &App, id: printdex_core::LibraryId) -> String {
    app.library(id)
        .map(|l| l.display_name.clone())
        .unwrap_or_else(|| t("backup-removed-library"))
}

pub(super) fn estimate(app: &App, id: printdex_core::LibraryId) -> String {
    match app.backup.estimates.get(&id) {
        Some(bytes) => t_args("backup-estimate", &[("size", Arg::str(size(*bytes)))]),
        None => String::new(),
    }
}

/// The fields of a folder, S3, WebDAV, SFTP or FTPS place (backup targets,
/// sync spaces and restore share them).
pub(super) fn target_fields<'a>(
    p: Palette,
    f: &'a Form,
    input: fn(Field, String) -> Message,
    pick_folder: Message,
    pick_key: Message,
    folder_hint: &'a str,
) -> Element<'a, Message> {
    let kind = f.kind.unwrap_or(Kind::Folder);
    let place = column![].spacing(theme::S4);
    let field = |label: String, placeholder: &str, value: &'a str, fld: Field| {
        field_with(p, label, placeholder, value, fld, input)
    };
    match kind {
        Kind::Folder => place.push(
            row![
                container(field(
                    t("backup-field-folder"),
                    folder_hint,
                    &f.path,
                    Field::Path
                ))
                .width(Length::Fill),
                small_button(p, t("backup-choose"), pick_folder),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        ),
        Kind::S3 => place
            .push(field(
                t("backup-field-endpoint"),
                "https://s3.eu-central-1.amazonaws.com",
                &f.endpoint,
                Field::Endpoint,
            ))
            .push(field(
                t("backup-field-bucket"),
                "",
                &f.bucket,
                Field::Bucket,
            ))
            .push(field(
                t("backup-field-region"),
                "auto",
                &f.region,
                Field::Region,
            ))
            .push(field(
                t("backup-field-prefix"),
                "printdex",
                &f.prefix,
                Field::Prefix,
            ))
            .push(field(t("backup-field-key-id"), "", &f.key_id, Field::KeyId))
            .push(field(
                t("backup-field-secret-key"),
                "",
                &f.secret,
                Field::Secret,
            )),
        Kind::WebDav => place
            .push(field(
                t("backup-field-url"),
                "https://cloud.example.com/remote.php/dav/files/me/printdex",
                &f.url,
                Field::Url,
            ))
            .push(field(t("backup-field-user"), "", &f.user, Field::User))
            .push(field(
                t("backup-field-password"),
                "",
                &f.secret,
                Field::Secret,
            )),
        Kind::Sftp => place
            .push(field(
                t("backup-field-host"),
                "nas.local",
                &f.host,
                Field::Host,
            ))
            .push(field(t("backup-field-port"), "22", &f.port, Field::Port))
            .push(field(t("backup-field-user"), "", &f.user, Field::User))
            .push(field(
                t("backup-field-remote-folder"),
                "/volume1/backups/printdex",
                &f.sftp_path,
                Field::SftpPath,
            ))
            .push(
                row![
                    container(field(
                        t("backup-field-key-file"),
                        &t("backup-key-agent"),
                        &f.key_file,
                        Field::KeyFile
                    ))
                    .width(Length::Fill),
                    small_button(p, t("backup-choose"), pick_key),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            ),
        Kind::Ftps => place
            .push(field(
                t("backup-field-host"),
                "ftp.example.com",
                &f.host,
                Field::Host,
            ))
            .push(ftps_fields(p, f, input)),
    }
    .into()
}

/// FTPS: TLS mode, port, login and folder, then the certificate to trust
/// (shown once a test met one the system doesn't trust).
pub(super) fn ftps_fields<'a>(
    p: Palette,
    f: &'a Form,
    input: fn(Field, String) -> Message,
) -> Element<'a, Message> {
    let field = |label: String, placeholder: &str, value: &'a str, fld: Field| {
        field_with(p, label, placeholder, value, fld, input)
    };
    let modes = [
        (false, None, Some(t("backup-ftps-explicit"))),
        (true, None, Some(t("backup-ftps-implicit"))),
    ];
    let mode = column![
        row![
            text(t("backup-ftps-tls"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2)
                .width(LABEL_WIDTH),
            segmented(p, &modes, f.implicit, move |imp| {
                input(
                    Field::FtpsMode,
                    if imp { "implicit" } else { "explicit" }.into(),
                )
            }),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
        row![
            Space::new().width(LABEL_WIDTH),
            text(t("backup-ftps-tls-hint"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        ]
        .spacing(theme::S4),
    ]
    .spacing(theme::S2);
    let port_hint = if f.implicit {
        crate::backup_ui::FTPS_IMPLICIT_PORT
    } else {
        crate::backup_ui::FTPS_PORT
    };
    let mut col = column![
        mode,
        field(t("backup-field-port"), port_hint, &f.port, Field::Port),
        field(t("backup-field-user"), "", &f.user, Field::User),
        field(t("backup-field-password"), "", &f.secret, Field::Secret),
        field(
            t("backup-field-remote-folder"),
            &t("backup-ftps-folder-hint"),
            &f.sftp_path,
            Field::SftpPath,
        ),
    ]
    .spacing(theme::S4);
    // 32 hex pairs don't fit one line: break after the 16th.
    let fp_text = |fp: &str| {
        let pairs: Vec<&str> = fp.split(':').collect();
        let shown = match (pairs.get(..16), pairs.get(16..)) {
            (Some(a), Some(b)) if !b.is_empty() => format!("{}\n{}", a.join(":"), b.join(":")),
            _ => fp.to_owned(),
        };
        text(shown)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_DATA)
            .color(p.n.ink)
    };
    if let Some(fp) = f
        .untrusted
        .as_ref()
        .filter(|fp| f.trusted_cert.as_ref() != Some(*fp))
    {
        col = col.push(
            row![
                Space::new().width(LABEL_WIDTH),
                column![
                    row![
                        icons::icon(Icon::Alert, theme::ICON_DENSE, p.status.partial),
                        text(t("backup-ftps-untrusted"))
                            .size(theme::SIZE_CAPTION)
                            .color(p.n.ink_2)
                            .width(Length::Fill),
                    ]
                    .spacing(theme::S3),
                    fp_text(fp),
                    small_button(
                        p,
                        t("backup-ftps-trust"),
                        input(Field::TrustedCert, fp.clone())
                    ),
                ]
                .spacing(theme::S3)
                .width(Length::Fill),
            ]
            .spacing(theme::S4),
        );
    } else if let Some(fp) = &f.trusted_cert {
        col = col.push(
            row![
                Space::new().width(LABEL_WIDTH),
                column![
                    row![
                        icons::icon(Icon::Check, theme::ICON_DENSE, p.status.ok),
                        text(t("backup-ftps-trusted"))
                            .size(theme::SIZE_CAPTION)
                            .color(p.n.ink_2)
                            .width(Length::Fill),
                        small_button(
                            p,
                            t("backup-ftps-forget"),
                            input(Field::TrustedCert, String::new())
                        ),
                    ]
                    .spacing(theme::S3)
                    .align_y(Alignment::Center),
                    fp_text(fp),
                ]
                .spacing(theme::S2)
                .width(Length::Fill),
            ]
            .spacing(theme::S4),
        );
    }
    col.into()
}

fn field_with<'a>(
    p: Palette,
    label: String,
    placeholder: &str,
    value: &str,
    f: Field,
    input_msg: fn(Field, String) -> Message,
) -> Element<'a, Message> {
    let secure = matches!(f, Field::Secret | Field::Passphrase | Field::Passphrase2);
    input(
        p,
        label,
        placeholder,
        value,
        move |v| input_msg(f, v),
        secure,
    )
}

/// What is wrong with the backup, in words.
fn attention_text(app: &App, a: &Attention) -> String {
    match a {
        Attention::DataStale => t("backup-attn-data-stale"),
        Attention::ModelsStale(id) => t_args(
            "backup-attn-models-stale",
            &[("library", Arg::str(library_name(app, *id)))],
        ),
        Attention::ConnectLibrary(id) => t_args(
            "backup-attn-connect",
            &[("library", Arg::str(library_name(app, *id)))],
        ),
        Attention::TargetUnreachable => t("backup-attn-unreachable"),
        Attention::TargetFull => t("backup-attn-full"),
        Attention::Credentials => t("backup-attn-credentials"),
        Attention::PassphraseNeeded => t("backup-attn-passphrase"),
        Attention::CheckFailed => t("backup-attn-check"),
    }
}

fn run_kind(app: &App, r: &printdex_core::backup::BackupRun) -> String {
    match r.kind.as_str() {
        "data" => t("backup-run-data"),
        "models" => t_args(
            "backup-run-models",
            &[(
                "library",
                Arg::str(
                    r.library_id
                        .map(|id| library_name(app, id))
                        .unwrap_or_default(),
                ),
            )],
        ),
        "prune" => t("backup-run-prune"),
        _ => t("backup-run-check"),
    }
}

/// What needs attention, apart from secrets: the card asks for those.
pub(super) fn attention(app: &App) -> Vec<String> {
    app.backup
        .attention
        .iter()
        .filter(|a| !matches!(a, Attention::PassphraseNeeded | Attention::Credentials))
        .map(|a| attention_text(app, a))
        .collect()
}

/// The running backup with its progress and Cancel.
pub(super) fn progress(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    let b = &app.backup;
    let state: Element<'_, Message> = match b.running {
        Some(r) => {
            #[expect(
                clippy::cast_precision_loss,
                reason = "a progress ratio for display only"
            )]
            let ratio = if r.total == 0 {
                0.0
            } else {
                r.done as f32 / r.total as f32
            };
            let what = match r.kind {
                printdex_core::backup::BackupKind::Data => t("backup-run-data"),
                printdex_core::backup::BackupKind::Models(id) => t_args(
                    "backup-run-models",
                    &[("library", Arg::str(library_name(app, id)))],
                ),
                printdex_core::backup::BackupKind::Prune => t("backup-run-prune"),
                printdex_core::backup::BackupKind::Check => t("backup-run-check"),
            };
            // The files are stored; the snapshot itself comes last.
            let finishing = r.total > 0 && r.done >= r.total;
            // Clean-up and checks are short and run to their end.
            let backs_up = matches!(
                r.kind,
                printdex_core::backup::BackupKind::Data
                    | printdex_core::backup::BackupKind::Models(_)
            );
            let label = if b.cancelling {
                t("backup-cancelling")
            } else {
                match r.kind {
                    printdex_core::backup::BackupKind::Prune => t("backup-running-prune"),
                    printdex_core::backup::BackupKind::Check => t("backup-running-check"),
                    _ if finishing => t_args("backup-finishing", &[("what", Arg::str(what))]),
                    _ => t_args("backup-running", &[("what", Arg::str(what))]),
                }
            };
            let cancel: Element<'_, Message> = if b.cancelling || !backs_up {
                Space::new().into()
            } else {
                small_button(p, t("backup-cancel"), Message::Backup(Bx::Cancel))
            };
            column![
                row![
                    text(label)
                        .size(theme::SIZE_BODY)
                        .color(p.n.ink)
                        .width(Length::Fill),
                    text(if r.total > 0 {
                        format!("{} / {}", size(r.done), size(r.total))
                    } else {
                        String::new()
                    })
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_2),
                    cancel,
                ]
                .spacing(theme::S4)
                .align_y(Alignment::Center),
                progress_bar(0.0..=1.0, ratio)
                    .girth(4)
                    .style(move |_| progress_bar::Style {
                        background: p.n.rule.into(),
                        bar: p.t.accent.into(),
                        border: iced::Border {
                            radius: theme::RADIUS_CHIP.into(),
                            ..iced::Border::default()
                        },
                    }),
            ]
            .spacing(theme::S3)
            .into()
        }
        None if b.requested => text(t("backup-starting"))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .into(),
        None => return None,
    };
    Some(state)
}

/// What is backed up, when, and what ran: shown while a place has backups
/// on.
pub(super) fn details(app: &App, p: Palette) -> Element<'_, Message> {
    let b = &app.backup;
    let config = b.config.as_ref();
    let mut col = column![].spacing(theme::S7);

    // Model files per library.
    let mut models = column![
        sub_heading(p, t("place-what"), t("backup-models-body")),
        widgets::hairline(p),
        setting(
            p,
            t("backup-run-data"),
            t("place-what-data"),
            text(t("place-what-always"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2)
                .into(),
        ),
    ]
    .spacing(theme::S5);
    for lib in &app.libraries {
        let id = lib.id;
        let on = config.is_some_and(|c| c.models_on(id));
        models = models.push(setting(
            p,
            t_args(
                "backup-run-models",
                &[("library", Arg::str(lib.display_name.clone()))],
            ),
            estimate(app, id),
            toggler(on)
                .size(20)
                .style(move |_, status| p.toggler(status))
                .on_toggle(move |on| Message::Backup(Bx::Models(id, on)))
                .into(),
        ));
        if b.confirm_models == Some(id) {
            models = models.push(
                row![
                    icons::icon(Icon::Info, theme::ICON, p.n.ink_2),
                    text(t_args(
                        "backup-models-confirm",
                        &[(
                            "size",
                            Arg::str(size(b.estimates.get(&id).copied().unwrap_or(0)))
                        )],
                    ))
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink)
                    .width(Length::Fill),
                    small_button(p, t("settings-cancel"), Message::Backup(Bx::CancelModels)),
                    button(text(t("backup-models-yes")).size(theme::SIZE_CAPTION))
                        .padding([4.0, theme::S4])
                        .style(move |_, status| p.button_primary(status))
                        .on_press(Message::Backup(Bx::ConfirmModels)),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center),
            );
        }
    }
    col = col.push(models);

    // Schedule.
    let schedule = config.map(|c| c.schedule.clone()).unwrap_or_default();
    let mut sched = column![
        sub_heading(p, t("backup-schedule"), t("backup-schedule-body")),
        widgets::hairline(p),
        setting(
            p,
            t("backup-schedule-models"),
            t("backup-schedule-models-body"),
            segmented(
                p,
                &[
                    (ModelSchedule::Daily, None, Some(t("backup-daily"))),
                    (ModelSchedule::Weekly, None, Some(t("backup-weekly"))),
                    (ModelSchedule::Manual, None, Some(t("backup-manual"))),
                ],
                schedule.models,
                |s| Message::Backup(Bx::ModelSchedule(s)),
            ),
        ),
    ]
    .spacing(theme::S5);
    // The limit holds for sync too, so any server counts.
    if app.places.list.iter().any(|pl| {
        (pl.backup || pl.sync)
            && matches!(&pl.at, printdex_core::places::PlaceAt::Target(t) if !t.is_folder())
    }) {
        let limits: Vec<_> = UPLOAD_LIMITS
            .iter()
            .map(|l| {
                (
                    *l,
                    None,
                    Some(match l {
                        None => t("backup-limit-off"),
                        Some(k) => format!("{} MB/s", k / 1024),
                    }),
                )
            })
            .collect();
        sched = sched.push(setting(
            p,
            t("backup-limit"),
            t("backup-limit-body"),
            segmented(p, &limits, schedule.upload_limit_kib, |l| {
                Message::Backup(Bx::UploadLimit(l))
            }),
        ));
    }
    col = col.push(sched);

    // History.
    let mut history = column![
        sub_heading(p, t("backup-history"), t("backup-history-body")),
        widgets::hairline(p),
    ]
    .spacing(theme::S3);
    if b.runs.is_empty() {
        history = history.push(
            text(t("backup-history-empty"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    for r in &b.runs {
        let (result, color) = match r.result.as_str() {
            "ok" => (t("backup-result-ok"), p.status.ok),
            "running" => (t("backup-result-running"), p.n.ink_2),
            "cancelled" => (t("backup-result-cancelled"), p.n.ink_2),
            "skipped" => (t("backup-result-skipped"), p.status.offline),
            _ => (t("backup-result-failed"), p.status.fail),
        };
        let mut line = row![
            text(when(r.started_at))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_2)
                .width(WHEN_WIDTH),
            text(run_kind(app, r))
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill),
            text(result)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_STRONG)
                .color(color)
                .width(RESULT_WIDTH),
            text(if r.bytes_added > 0 {
                format!("+{}", size(u64::try_from(r.bytes_added).unwrap_or(0)))
            } else {
                String::new()
            })
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2)
            .width(ADDED_WIDTH)
            .align_x(Alignment::End),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center);
        if r.result == "failed"
            && let Some(e) = &r.error
        {
            line = line.push(iced::widget::tooltip(
                icons::icon(Icon::Info, theme::ICON_DENSE, p.n.ink_3),
                container(text(e.clone()).size(theme::SIZE_CAPTION))
                    .max_width(360)
                    .padding([3.0, theme::S3])
                    .style(move |_| p.tooltip()),
                iced::widget::tooltip::Position::Left,
            ));
        }
        history = history.push(line);
    }
    col = col.push(history);

    col.into()
}
