//! Views: turn [`App`] state into widgets. No logic beyond layout.

pub mod ai;
mod anim;
pub(crate) mod backup;
mod drawer;
mod dropdown;
mod empty;
mod filament;
mod files;
mod focus;
mod grid;
mod list;
mod model;
mod organize;
mod passphrase;
pub(crate) mod places;
mod presets;
mod preview;
mod printers;
mod prints;
mod queue;
mod queue_popover;
mod restore;
mod section_heading;
pub mod settings;
mod shortcuts;
mod sidebar;
mod statusbar;
mod sync;
mod titlebar;
mod toolbar;
mod viewer;
mod whats_new;
pub(crate) mod widgets;

pub use anim::Indicator;
pub(crate) use model::part_groups;
pub use organize::notes_editor_id;
pub use widgets::date;

use focus::button;
use iced::widget::{Space, column, container, row, stack, text};
use iced::{Alignment, Element, Length};

use crate::app::{
    App, Boot, BootFailure, BootUx, CrashUx, Message, Screen, boot_failure_text, disk_full_text,
    task_stopped_text,
};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::{Cue, RISE};
use crate::settings::ViewMode;
use crate::theme::{self, Palette};

pub fn view(app: &App) -> Element<'_, Message> {
    let p = app.palette();
    focus::set_accent(p.t.accent);
    anim::set_reduce(app.motion.reduce);
    let body = match &app.boot {
        Boot::Opening => centered(
            p,
            text(t("app-opening"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2),
        ),
        Boot::Failed { dir, reason } => centered(p, boot_failed(p, dir, *reason)),
        Boot::Ready => shell(app, p),
    };
    let framed: Element<'_, Message> = if app.settings.own_title_bar {
        let framed = column![titlebar::view(app, p), body];
        match titlebar::resize_edges(app) {
            Some(edges) => stack![framed, edges].into(),
            None => framed.into(),
        }
    } else {
        body
    };
    // A card dragged toward the queue drawer follows the pointer, in
    // window coordinates.
    match drawer::ghost(app, p) {
        Some(ghost) => stack![framed, ghost].into(),
        None => framed,
    }
}

fn shell(app: &App, p: Palette) -> Element<'_, Message> {
    let main = match app.screen {
        Screen::Model(_) => model::view(app, p),
        Screen::Settings => settings::view(app, p),
        Screen::Filament => filament::view(app, p),
        Screen::Printers => printers::view(app, p),
        Screen::Presets => presets::view(app, p),
        Screen::Queue => queue::view(app, p),
        Screen::Library => library(app, p),
    };
    let main = match app.screen {
        Screen::Settings | Screen::Filament | Screen::Printers | Screen::Presets => column![
            container(main).height(Length::Fill),
            hairline(p),
            statusbar::page(p),
        ]
        .into(),
        Screen::Model(_) | Screen::Queue | Screen::Library => main,
    };
    // Screens cross-fade: the new one comes up out of the ground.
    let main = anim::veil(main, p.t.ground, 1.0 - app.motion.appear(Cue::Screen));
    let mut r = row![
        sidebar::view(app, p),
        container(Space::new().width(1).height(Length::Fill)).style(move |_| p.hairline()),
        main,
    ];
    if !app.viewer.software {
        // Finds out on the first frame whether shaders can draw.
        r = r.push(viewer::software_probe(Message::Viewer(
            crate::viewer::Msg::Software,
        )));
    }
    let mut layers = stack![r];
    if let Some(toast) = files::toast(app, p.faded(app.motion.appear(Cue::Toast))) {
        layers = layers.push(toast);
    }
    if let Some(toasts) = task_stopped(app, p.faded(app.motion.appear(Cue::Note))) {
        layers = layers.push(toasts);
    }
    let dialog_p = p.faded(app.motion.appear(Cue::Dialog));
    if let Some(dialog) = files::dialog(app, dialog_p) {
        layers = layers.push(dialog);
    }
    if let Some(dialog) = shortcuts::dialog(app, dialog_p) {
        layers = layers.push(dialog);
    }
    if let Some(dialog) = whats_new::dialog(app, dialog_p) {
        layers = layers.push(dialog);
    }
    layers.into()
}

fn library(app: &App, p: Palette) -> Element<'_, Message> {
    let mut content = column![].height(Length::Fill);
    if let Some(error) = &app.error {
        content = content.push(anim::veil(
            container(error_line(p, error)).padding([theme::S5, theme::S7]),
            p.t.ground,
            1.0 - app.motion.appear(Cue::Banner),
        ));
    }
    let no_library = app.libraries.is_empty() && app.search.loaded;
    if !no_library {
        content = content.push(toolbar::header(app, p));
    }
    let filtered = !app.search.query.text.trim().is_empty() || !app.chips.is_empty();
    content = content.push(if no_library {
        empty::no_library(app, p)
    } else if app.search.loaded && app.search.is_empty() && filtered {
        empty::no_results(p, &app.search.query.text, !app.chips.is_empty())
    } else if app.search.loaded && app.search.is_empty() && app.scans.is_empty() {
        empty::empty_scope(p, &app.search.query.scope)
    } else if app.settings.view == ViewMode::List {
        list::view(app, p)
    } else {
        grid::view(app, p)
    });

    let mut top = column![];
    if let Some(b) = update_banner(app, p) {
        top = top.push(b).push(hairline(p));
    }
    if let Some(b) = crash_notice(app, p) {
        top = top.push(b).push(hairline(p));
    }
    if let Some(b) = restore::relink_banner(app, p) {
        top = top.push(b).push(hairline(p));
    }
    let mut top = top.push(toolbar::view(app, p)).push(hairline(p));
    if app.filter_menu {
        top = top
            .push(anim::veil(
                toolbar::filter_bar(app, p),
                p.t.ground,
                1.0 - app.motion.appear(Cue::FilterBar),
            ))
            .push(hairline(p));
    }
    let content = container(content)
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| p.ground());
    let middle: Element<'_, Message> = if app.drawer_shown() && !no_library {
        row![
            content,
            container(Space::new().width(1).height(Length::Fill)).style(move |_| p.hairline()),
            // The drawer slides in from the window edge while the grid
            // makes room at once (DESIGN.md "Bars and banners").
            anim::shift(
                anim::veil(
                    drawer::view(app, p),
                    p.t.ground,
                    1.0 - app.motion.appear(Cue::Drawer),
                ),
                iced::Vector::new(
                    app.motion.travel(Cue::Drawer, crate::motion::PANEL_SLIDE),
                    0.0
                ),
            ),
        ]
        .into()
    } else {
        content.into()
    };
    let mut col = column![top, middle, hairline(p)];
    if let Some(bar) = files::selection_bar(app, p) {
        col = col
            .push(anim::veil(
                bar,
                p.t.ground,
                1.0 - app.motion.appear(Cue::SelectionBar),
            ))
            .push(hairline(p));
    }
    col.push(statusbar::view(app, p)).into()
}

/// The "could not open" screen: what happened and what to do about it.
fn boot_failed<'a>(p: Palette, dir: &std::path::Path, reason: BootFailure) -> Element<'a, Message> {
    let (title, body) = boot_failure_text(reason, dir);
    let button_for = |label: &str, ux: BootUx, primary: bool| -> Element<'a, Message> {
        button(text(t(label)).size(theme::SIZE_BODY))
            .padding([5.0, theme::S4])
            .style(move |_, status| {
                if primary {
                    p.button_primary(status)
                } else {
                    p.button_ghost(status)
                }
            })
            .on_press(Message::BootAction(ux))
            .into()
    };
    let actions: Vec<Element<'a, Message>> = match reason {
        BootFailure::TooNew => vec![button_for("boot-show-folder", BootUx::ShowFolder, true)],
        // Fixed from outside (permissions, a remount): try again in place
        // instead of restarting Printdex (#165).
        BootFailure::ReadOnly => vec![
            button_for("boot-try-again", BootUx::Retry, true),
            button_for("boot-show-folder", BootUx::ShowFolder, false),
        ],
        BootFailure::Corrupt => vec![
            button_for("boot-set-aside", BootUx::SetAside, true),
            button_for("boot-show-folder", BootUx::ShowFolder, false),
            button_for("crash-report", BootUx::Report, false),
        ],
        BootFailure::DiskFull | BootFailure::AlreadyRunning => vec![
            button_for("boot-try-again", BootUx::Retry, true),
            button_for("boot-show-folder", BootUx::ShowFolder, false),
        ],
        BootFailure::Other => vec![button_for("crash-report", BootUx::Report, true)],
    };
    let mut buttons = row![].spacing(theme::S3).align_y(Alignment::Center);
    for a in actions {
        buttons = buttons.push(a);
    }
    column![
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.fail),
            text(title)
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_STRONG)
                .color(p.n.ink),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
        text(body).size(theme::SIZE_BODY).color(p.n.ink_2),
        buttons,
    ]
    .spacing(theme::S5)
    .max_width(BOOT_FAILED_WIDTH)
    .into()
}

const BOOT_FAILED_WIDTH: f32 = 520.0;

fn centered<'a>(p: Palette, content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .center(Length::Fill)
        .style(move |_| p.ground())
        .into()
}

fn hairline<'a>(p: Palette) -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(1))
        .style(move |_| p.hairline())
        .into()
}

fn error_line<'a>(p: Palette, message: &str) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.fail),
            text(message.to_owned())
                .size(theme::SIZE_CAPTION)
                .width(Length::Fill),
            button(icons::icon(Icon::Close, theme::ICON_DENSE, p.status.fail))
                .padding(theme::S2)
                .style(move |_, status| p.button_ghost(status))
                .on_press(Message::DismissError),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .padding([theme::S3, theme::S5])
    .style(move |_| p.error_line())
    .into()
}

/// One line over the library: the first-launch "Check for updates
/// automatically?" question, or "Restart to update" once one is ready.
fn update_banner(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    use crate::updates::{UpdateState, Ux};
    let (message, actions): (String, Vec<Element<'_, Message>>) =
        if let UpdateState::Ready(info) = &app.updates.state {
            (
                t_args(
                    "updates-ready",
                    &[("version", Arg::str(info.TargetFullRelease.Version.clone()))],
                ),
                vec![widgets::icon_button(
                    p,
                    Icon::Refresh,
                    t("updates-restart"),
                    Palette::button_primary,
                    Some(Message::Updates(Ux::Restart)),
                )],
            )
        } else if app.ask_update_consent() {
            (
                t("updates-ask"),
                vec![
                    widgets::icon_button(
                        p,
                        Icon::Refresh,
                        t("updates-yes"),
                        Palette::button_primary,
                        Some(Message::Updates(Ux::Consent(true))),
                    ),
                    button(text(t("updates-not-now")).size(theme::SIZE_CAPTION))
                        .padding([5.0, theme::S4])
                        .style(move |_, status| p.button_ghost(status))
                        .on_press(Message::Updates(Ux::Consent(false)))
                        .into(),
                ],
            )
        } else {
            return None;
        };
    let mut r = row![
        text(message)
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    for a in actions {
        r = r.push(a);
    }
    Some(
        container(r)
            .padding([theme::S3, theme::S7])
            .width(Length::Fill)
            .style(move |_| p.bar())
            .into(),
    )
}

/// Bottom right, notes that stay until dismissed: one per engine task that
/// stopped after repeated errors (with the crash notice's "Report a bug"),
/// one for a full disk (the last folder reported), and where a damaged database was set
/// aside.
pub fn task_stopped(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    if app.stopped.is_empty() && app.disk_full.is_none() && app.boot_note.is_none() {
        return None;
    }
    let dismiss = |msg: Message| {
        button(text(t("crash-dismiss")).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_, status| p.button_ghost(status))
            .on_press(msg)
    };
    let card = |r: iced::widget::Row<'static, Message>| {
        container(r.spacing(theme::S3).align_y(Alignment::Center))
            .padding([theme::S4, theme::S5])
            .width(TASK_TOAST_WIDTH)
            .style(move |_| p.dialog())
    };
    let mut cards = column![].spacing(theme::S3).align_x(Alignment::End);
    if let Some(note) = &app.boot_note {
        cards = cards.push(card(row![
            icons::icon(Icon::Success, theme::ICON_DENSE, p.status.ok),
            text(note.clone())
                .size(theme::SIZE_CAPTION)
                .width(Length::Fill),
            dismiss(Message::DismissBootNote),
        ]));
    }
    if let Some(path) = &app.disk_full {
        cards = cards.push(card(row![
            icons::icon(Icon::Alert, theme::ICON_DENSE, p.status.fail),
            text(disk_full_text(path))
                .size(theme::SIZE_CAPTION)
                .width(Length::Fill),
            dismiss(Message::DismissDiskFull),
        ]));
    }
    for &task in &app.stopped {
        cards = cards.push(card(row![
            icons::icon(Icon::Alert, theme::ICON_DENSE, p.status.fail),
            text(task_stopped_text(task, &app.libraries))
                .size(theme::SIZE_CAPTION)
                .width(Length::Fill),
            button(text(t("crash-report")).size(theme::SIZE_CAPTION))
                .padding([3.0, theme::S3])
                .style(move |_, status| p.button_primary(status))
                .on_press(Message::CrashNotice(CrashUx::Report)),
            dismiss(Message::DismissTaskStopped(task)),
        ]));
    }
    Some(
        container(cards)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .padding(iced::Padding {
                bottom: theme::S8 - app.motion.travel(Cue::Note, RISE),
                ..iced::Padding::new(theme::S8)
            })
            .into(),
    )
}

const TASK_TOAST_WIDTH: f32 = 460.0;

/// Over the library after a crash: says so, with where to read about it.
pub fn crash_notice(app: &App, p: Palette) -> Option<Element<'_, Message>> {
    app.crash.as_ref()?;
    let ghost = |label: String, ux: CrashUx| -> Element<'_, Message> {
        button(text(label).size(theme::SIZE_CAPTION))
            .padding([5.0, theme::S4])
            .style(move |_, status| p.button_ghost(status))
            .on_press(Message::CrashNotice(ux))
            .into()
    };
    let r = row![
        icons::icon(Icon::Alert, theme::ICON, p.status.partial),
        text(t("crash-notice"))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
        ghost(t("crash-show"), CrashUx::Show),
        button(text(t("crash-report")).size(theme::SIZE_CAPTION))
            .padding([5.0, theme::S4])
            .style(move |_, status| p.button_primary(status))
            .on_press(Message::CrashNotice(CrashUx::Report)),
        ghost(t("crash-dismiss"), CrashUx::Dismiss),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center);
    Some(
        container(r)
            .padding([theme::S3, theme::S7])
            .width(Length::Fill)
            .style(move |_| p.bar())
            .into(),
    )
}
