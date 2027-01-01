//! Settings: libraries, appearance, about.

use super::focus::button;
use super::focus::toggler;
use iced::widget::{Space, column, container, row, scrollable, text, text_input, tooltip};
use iced::{Alignment, Element, Length};
use printdex_core::{ChangeMode, Library, LibraryKind, ScanPhase, WatchMode};

use super::widgets::{self, icon_button, segmented};
use crate::app::{App, Message, SettingsSection, rename_id};
use crate::format::{group, size};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::Cue;
use crate::org::Org;
use crate::settings::{CACHE_LIMITS_MB, Settings, ThemeMode, Translucency};
use crate::theme::{self, Badge, ColorTheme, Palette, Surface};

const SECTION_LIST_WIDTH: f32 = 200.0;
const CONTENT_MAX: f32 = 760.0;
/// Mono characters of a library's path that fit beside the other columns
/// at the default window size; the rest is clipped.
const LOCATION_CHARS: usize = 40;
const STATUS_WIDTH: f32 = 140.0;
const MODELS_WIDTH: f32 = 70.0;

pub fn theme_name(theme: ColorTheme) -> String {
    match theme {
        ColorTheme::Graphite => t("theme-graphite"),
        ColorTheme::Cobalt => t("theme-cobalt"),
        ColorTheme::Iris => t("theme-iris"),
        ColorTheme::Stone => t("theme-stone"),
        ColorTheme::Carbon => t("theme-carbon"),
    }
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let mut list = column![
        container(
            text(t("settings-title"))
                .size(theme::SIZE_TITLE)
                .font(theme::FONT_BOLD)
                .color(p.n.ink)
        )
        .padding([theme::S4, theme::S4]),
    ]
    .spacing(theme::S1);
    for (section, icon, label) in [
        (
            SettingsSection::Libraries,
            Icon::Library,
            t("settings-libraries"),
        ),
        (
            SettingsSection::Appearance,
            Icon::Settings,
            t("settings-appearance"),
        ),
        (SettingsSection::Apps, Icon::App, t("settings-apps")),
        (SettingsSection::Ai, Icon::Tip, t("settings-ai")),
        (
            SettingsSection::Storage,
            Icon::Layers,
            t("settings-storage"),
        ),
        (SettingsSection::Backup, Icon::Backup, t("settings-backup")),
        (SettingsSection::Sync, Icon::Sync, t("settings-sync")),
        (
            SettingsSection::Presets,
            Icon::Presets,
            t("settings-presets"),
        ),
        (SettingsSection::About, Icon::FileText, t("settings-about")),
    ] {
        let active = app.settings_section == section;
        list = list.push(
            button(
                row![
                    icons::icon(
                        icon,
                        theme::ICON,
                        if active { p.t.accent_ink } else { p.n.ink_2 }
                    ),
                    text(label).size(theme::SIZE_BODY).font(if active {
                        theme::FONT_STRONG
                    } else {
                        theme::FONT_BODY
                    }),
                ]
                .spacing(theme::ICON_GAP)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(theme::RAIL_ITEM_HEIGHT + 4.0)
            .padding([6, 8])
            .style(move |_, status| {
                // The new section's wash fades in with its page.
                let wash = if active {
                    app.motion.appear(Cue::Section)
                } else {
                    0.0
                };
                p.rail_item_wash(wash, status)
            })
            .on_press(Message::ShowSection(section)),
        );
    }

    let content = match app.settings_section {
        SettingsSection::Libraries => libraries(app, p),
        SettingsSection::Appearance => appearance(app, p),
        SettingsSection::Apps => apps(app, p),
        SettingsSection::Ai => super::ai::settings(app, p),
        SettingsSection::Storage => storage(app, p),
        SettingsSection::Backup => super::backup::view(app, p),
        SettingsSection::Sync => super::sync::view(app, p),
        SettingsSection::Presets => presets(app, p),
        SettingsSection::About => about(app, p),
    };

    row![
        container(list)
            .width(SECTION_LIST_WIDTH)
            .height(Length::Fill)
            .padding([theme::S6, theme::S4])
            .style(move |_| p.bar()),
        container(Space::new().width(1).height(Length::Fill)).style(move |_| p.hairline()),
        container(super::anim::veil(
            scrollable(
                container(content)
                    .max_width(CONTENT_MAX + 2.0 * theme::S9)
                    .padding([theme::S8, theme::S9])
            )
            .height(Length::Fill)
            .direction(super::widgets::slim())
            .style(move |_, status| p.scrollbar(status)),
            p.t.ground,
            1.0 - app.motion.appear(Cue::Section),
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| p.ground()),
    ]
    .into()
}

pub(super) fn heading<'a>(p: Palette, title: String, body: String) -> Element<'a, Message> {
    column![
        text(title)
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        text(body).size(theme::SIZE_BODY).color(p.n.ink_2),
    ]
    .spacing(theme::S2)
    .into()
}

pub(super) fn col_label<'a>(p: Palette, label: String) -> iced::widget::Text<'a> {
    text(label.to_uppercase())
        .size(theme::SIZE_GROUP)
        .font(theme::FONT_STRONG)
        .color(p.n.ink_3)
}

fn libraries(app: &App, p: Palette) -> Element<'_, Message> {
    let mut table = column![
        container(
            row![
                col_label(p, t("settings-col-library")).width(Length::Fill),
                col_label(p, t("settings-col-status")).width(STATUS_WIDTH),
                col_label(p, t("settings-col-models"))
                    .width(MODELS_WIDTH)
                    .align_x(Alignment::End),
                Space::new().width(ACTIONS_WIDTH),
            ]
            .spacing(theme::S5)
            .align_y(Alignment::Center)
        )
        .padding([theme::S4, theme::S5]),
    ];
    for lib in &app.libraries {
        table = table.push(widgets::hairline(p));
        table = table.push(library_row(app, p, lib));
        if let Some((total, list)) = app.skips.get(&lib.id) {
            table = table.push(skips_row(
                p,
                lib.id,
                *total,
                list,
                app.skips_open == Some(lib.id),
            ));
        }
        if app.confirm_remove == Some(lib.id) {
            table = table.push(confirm_row(p, lib));
        }
    }

    column![
        heading(p, t("settings-libraries"), t("settings-libraries-body")),
        container(table)
            .clip(true)
            .style(move |_| p.pane(false, false)),
        icon_button(
            p,
            Icon::Plus,
            t("sidebar-add-library"),
            Palette::button_secondary,
            Some(Message::PickLibrary)
        ),
        sidecars(app, p),
        change_detection(app, p),
    ]
    .spacing(theme::S6)
    .into()
}

/// Per library: write `.printdex.toml` sidecars next to models.
fn sidecars(app: &App, p: Palette) -> Element<'_, Message> {
    let col = column![
        column![
            text(t("settings-sidecars"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            text(t("settings-sidecars-body"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2),
        ]
        .spacing(theme::S2),
    ]
    .spacing(theme::S4);
    let mut rows = Vec::new();
    for lib in &app.libraries {
        let id = lib.id;
        let control = toggler(lib.sidecar_enabled)
            .size(20)
            .style(move |_, status| p.toggler(status))
            .on_toggle(move |on| Message::Org(Org::SetSidecars(id, on)));
        rows.push(setting_row(
            p,
            lib.display_name.clone(),
            if lib.sidecar_enabled {
                t("settings-sidecars-on")
            } else {
                t("settings-sidecars-off")
            },
            control.into(),
        ));
    }
    if rows.is_empty() {
        return col.into();
    }
    col.push(setting_group(p, rows)).into()
}

/// A change mode as shown in the picker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModeChoice(pub ChangeMode);

impl std::fmt::Display for ModeChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.0 {
            ChangeMode::Auto => t("change-auto"),
            ChangeMode::Watch => t("change-watch"),
            ChangeMode::Every(m) => {
                t_args("change-every", &[("minutes", Arg::count(u64::from(m)))])
            }
            ChangeMode::Manual => t("change-manual"),
        };
        f.write_str(&s)
    }
}

/// Every choice, in picker order.
pub fn mode_choices() -> Vec<ModeChoice> {
    let mut v = vec![ModeChoice(ChangeMode::Auto), ModeChoice(ChangeMode::Watch)];
    v.extend(ChangeMode::INTERVALS.map(|m| ModeChoice(ChangeMode::Every(m))));
    v.push(ModeChoice(ChangeMode::Manual));
    v
}

/// What Printdex does for `lib` right now ("Network share, checked every
/// 15 minutes").
/// `libs` are all libraries: they share the system's watch limit.
pub fn change_summary(lib: &Library, libs: &[Library]) -> String {
    summary_for(lib, printdex_core::monitor::library_watch_mode(lib, libs))
}

/// [`change_summary`] when the monitor's preflight for `lib` says `watch`.
pub(crate) fn summary_for(lib: &Library, watch: WatchMode) -> String {
    let kind = match lib.kind {
        LibraryKind::Local => t("kind-local"),
        LibraryKind::Network => t("kind-network"),
        LibraryKind::Removable => t("kind-removable"),
    };
    match lib.change_mode.resolve(lib.kind) {
        ChangeMode::Every(m) => t_args(
            "change-now-every",
            &[
                ("kind", Arg::str(kind)),
                ("minutes", Arg::count(u64::from(m))),
            ],
        ),
        ChangeMode::Manual => t_args("change-now-manual", &[("kind", Arg::str(kind))]),
        _ if watch != WatchMode::Watch => t_args(
            "change-now-too-many",
            &[
                ("kind", Arg::str(kind)),
                ("minutes", Arg::count(u64::from(ChangeMode::SHARE_MINUTES))),
            ],
        ),
        _ => t_args("change-now-watch", &[("kind", Arg::str(kind))]),
    }
}

/// Per library: how changes outside the app are noticed.
fn change_detection(app: &App, p: Palette) -> Element<'_, Message> {
    let col = column![
        column![
            text(t("settings-changes"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            text(t("settings-changes-body"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2),
        ]
        .spacing(theme::S2),
    ]
    .spacing(theme::S4);
    let mut rows = Vec::new();
    for lib in &app.libraries {
        let id = lib.id;
        let control = widgets::pick(
            p,
            mode_choices(),
            Some(ModeChoice(lib.change_mode)),
            (theme::CONTROL_HEIGHT, Length::Shrink),
            None,
            move |c| Message::Org(Org::SetChangeMode(id, c.0)),
        );
        rows.push(setting_row(
            p,
            lib.display_name.clone(),
            change_summary(lib, &app.libraries),
            control,
        ));
    }
    if rows.is_empty() {
        return col.into();
    }
    col.push(setting_group(p, rows)).into()
}

const ACTIONS_WIDTH: f32 = 180.0;

fn library_row<'a>(app: &'a App, p: Palette, lib: &'a Library) -> Element<'a, Message> {
    let name: Element<'a, Message> = match &app.renaming {
        Some((id, current)) if *id == lib.id => text_input("", current)
            .id(rename_id())
            .on_input(Message::RenameInput)
            .on_submit(Message::CommitRename)
            .size(theme::SIZE_BODY)
            .padding([5.0, theme::S4])
            .style(move |_, status| p.search_field(status))
            .into(),
        _ => text(lib.display_name.clone())
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .wrapping(text::Wrapping::None)
            .into(),
    };

    let offline = app.offline.get(&lib.id);
    let (badge, label) = match app.scans.get(&lib.id) {
        _ if offline.is_some() => (
            Badge::Offline,
            t_args(
                "settings-status-offline",
                &[("time", Arg::str(offline.cloned().unwrap_or_default()))],
            ),
        ),
        Some(scan) if scan.phase == ScanPhase::Walking || scan.total == 0 => {
            (Badge::Busy, t("settings-status-listing"))
        }
        Some(scan) => (
            Badge::Busy,
            t_args(
                "settings-status-scanning",
                &[
                    ("done", Arg::str(group(scan.done))),
                    ("total", Arg::str(group(scan.total))),
                ],
            ),
        ),
        None => (Badge::Ok, t("settings-status-ok")),
    };
    let badge_icon = match badge {
        Badge::Ok => Icon::Check,
        Badge::Busy => Icon::Refresh,
        Badge::Offline => Icon::Offline,
    };
    let fg = match badge {
        Badge::Ok => p.status.ok,
        Badge::Busy => p.t.accent_ink,
        Badge::Offline => p.status.offline,
    };
    let status = container(
        row![
            icons::icon(badge_icon, theme::ICON_CHIP, fg),
            text(label)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    )
    .padding([2.0, theme::S3])
    .style(move |_| p.badge(badge));

    let renaming = matches!(&app.renaming, Some((id, _)) if *id == lib.id);
    let actions: Element<'a, Message> = if renaming {
        row![
            small_button(p, t("settings-save"), Message::CommitRename),
            small_button(p, t("settings-cancel"), Message::CancelRename),
        ]
        .spacing(theme::S2)
        .into()
    } else {
        let scanning = app.scans.contains_key(&lib.id);
        row![
            icon_action(
                p,
                Icon::Refresh,
                if offline.is_some() {
                    t("settings-retry")
                } else {
                    t("settings-rescan")
                },
                (!scanning).then_some(Message::RescanLibrary(lib.id))
            ),
            icon_only(
                p,
                Icon::Sync,
                t("sync-this-library"),
                Some(Message::Sync(crate::sync_ui::Sx::SyncLibrary(lib.id)))
            ),
            icon_only(
                p,
                Icon::Rename,
                t("settings-rename"),
                Some(Message::StartRename(lib.id))
            ),
            icon_only(
                p,
                Icon::Remove,
                t("settings-remove"),
                (!scanning).then_some(Message::AskRemove(lib.id))
            ),
        ]
        .spacing(theme::S1)
        .into()
    };

    container(
        row![
            row![
                icons::icon(
                    if offline.is_some() {
                        Icon::Offline
                    } else {
                        Icon::Folder
                    },
                    theme::ICON,
                    p.n.ink_2
                ),
                column![name, location(p, lib)]
                    .spacing(theme::S1)
                    .width(Length::Fill)
                    .clip(true),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center)
            .width(Length::Fill),
            container(status).width(STATUS_WIDTH),
            text(group(app.counts.get(&lib.id).copied().unwrap_or(0)))
                .size(theme::SIZE_BODY)
                .font(theme::FONT_MEDIUM)
                .width(MODELS_WIDTH)
                .align_x(Alignment::End),
            container(actions)
                .width(ACTIONS_WIDTH)
                .align_x(Alignment::End),
        ]
        .spacing(theme::S5)
        .align_y(Alignment::Center),
    )
    .padding([theme::S4, theme::S5])
    .height(58)
    .align_y(Alignment::Center)
    .clip(true)
    .into()
}

/// The library's folder under its name, shortened in the middle (full path
/// in a tooltip) so a long path never runs into the status badge.
fn location<'a>(p: Palette, lib: &Library) -> Element<'a, Message> {
    let full = lib.path.display().to_string();
    let shown = crate::format::elide_middle(&full, LOCATION_CHARS);
    let label = container(
        text(shown.clone())
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2)
            .wrapping(text::Wrapping::None),
    )
    .width(Length::Fill)
    .clip(true);
    if shown == full {
        return label.into();
    }
    tooltip(
        label,
        container(text(full).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_| p.tooltip()),
        tooltip::Position::Bottom,
    )
    .into()
}

fn icon_action<'a>(
    p: Palette,
    icon: Icon,
    label: String,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    let fg = if on_press.is_some() {
        p.n.ink_2
    } else {
        p.n.ink_3
    };
    button(
        row![
            icons::icon(icon, theme::ICON_DENSE, fg),
            text(label).size(theme::SIZE_CAPTION),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    )
    .padding([4.0, theme::S3])
    .style(move |_, status| p.button_ghost(status))
    .on_press_maybe(on_press)
    .into()
}

/// An icon button whose label shows as a tooltip.
fn icon_only<'a>(
    p: Palette,
    icon: Icon,
    label: String,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    let fg = if on_press.is_some() {
        p.n.ink_2
    } else {
        p.n.ink_3
    };
    tooltip(
        button(icons::icon(icon, theme::ICON_DENSE, fg))
            .padding([5.0, theme::S3])
            .style(move |_, status| p.button_ghost(status))
            .on_press_maybe(on_press),
        container(text(label).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_| p.tooltip()),
        tooltip::Position::Top,
    )
    .into()
}

pub(super) fn small_button<'a>(p: Palette, label: String, msg: Message) -> Element<'a, Message> {
    button(text(label).size(theme::SIZE_CAPTION))
        .padding([4.0, theme::S4])
        .style(move |_, status| p.button_secondary(status))
        .on_press(msg)
        .into()
}

/// "N files skipped" under a library, opening into the paths and why.
fn skips_row<'a>(
    p: Palette,
    id: printdex_core::LibraryId,
    total: u64,
    list: &[printdex_core::SkippedFile],
    open: bool,
) -> Element<'a, Message> {
    let label = t_args(
        "scan-skipped-library",
        &[("count", Arg::count(total)), ("n", Arg::str(group(total)))],
    );
    let toggle = button(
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
            text(label)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    )
    .padding([4.0, theme::S3])
    .style(move |_, status| p.button_ghost(status))
    .on_press(Message::ToggleSkips(id));
    let mut col = column![toggle].spacing(theme::S2);
    if open {
        for s in list {
            let why = match s.reason {
                printdex_core::SkipReason::NonUtf8 => t("scan-skip-non-utf8"),
                printdex_core::SkipReason::Unreadable => t("scan-skip-unreadable"),
            };
            col = col.push(
                row![
                    text(s.path.clone())
                        .size(theme::SIZE_DATA)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink)
                        .wrapping(text::Wrapping::None)
                        .width(Length::FillPortion(3)),
                    text(why)
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2)
                        .width(Length::FillPortion(2)),
                ]
                .spacing(theme::S5),
            );
        }
        let shown = u64::try_from(list.len()).unwrap_or(u64::MAX);
        if total > shown {
            col = col.push(
                text(t_args(
                    "scan-skipped-more",
                    &[("n", Arg::str(group(total - shown)))],
                ))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2),
            );
        }
    }
    container(col).padding([theme::S2, theme::S5]).into()
}

fn confirm_row<'a>(p: Palette, lib: &Library) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.fail),
            text(t_args(
                "settings-remove-confirm",
                &[("name", Arg::str(lib.display_name.clone()))]
            ))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
            button(text(t("settings-cancel")).size(theme::SIZE_CAPTION))
                .padding([5.0, theme::S4])
                .style(move |_, status| p.button_secondary(status))
                .on_press(Message::CancelRemove),
            button(
                text(t("settings-remove-yes"))
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_STRONG)
            )
            .padding([5.0, theme::S4])
            .style(move |_, status| p.button_danger(status))
            .on_press(Message::ConfirmRemove(lib.id)),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .padding([theme::S4, theme::S5])
    .style(move |_| p.error_line())
    .into()
}

/// Settings that belong together: one pane, a hairline between rows.
pub(super) fn setting_group<'a>(
    p: Palette,
    rows: Vec<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut col = column![];
    for (i, r) in rows.into_iter().enumerate() {
        if i > 0 {
            col = col.push(container(widgets::hairline(p)).padding([0.0, theme::S6]));
        }
        col = col.push(container(r).padding([theme::S5, theme::S6]));
    }
    container(col)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into()
}

/// One labelled setting in a [`setting_group`]: title and explanation left,
/// control right.
pub(super) fn setting_row<'a>(
    p: Palette,
    title: String,
    body: String,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    row![
        column![
            text(title)
                .size(theme::SIZE_BODY)
                .font(theme::FONT_STRONG)
                .color(p.n.ink),
            text(body).size(theme::SIZE_CAPTION).color(p.n.ink_2),
        ]
        .spacing(theme::S1)
        .width(Length::Fill),
        control,
    ]
    .spacing(theme::S6)
    .align_y(Alignment::Center)
    .into()
}

/// A setting on its own, closed by a hairline (Backup and Sync).
pub(super) fn setting<'a>(
    p: Palette,
    title: String,
    body: String,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    column![
        row![
            column![
                text(title)
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_STRONG)
                    .color(p.n.ink),
                text(body).size(theme::SIZE_CAPTION).color(p.n.ink_2),
            ]
            .spacing(theme::S1)
            .width(Length::Fill),
            control,
        ]
        .spacing(theme::S6)
        .align_y(Alignment::Center),
        Space::new().height(theme::S5),
        widgets::hairline(p),
    ]
    .into()
}

fn appearance(app: &App, p: Palette) -> Element<'_, Message> {
    let s = app.settings;

    // Each theme as a small window in its own colours.
    let mut themes = row![].spacing(theme::S5);
    for ct in ColorTheme::ALL {
        themes = themes.push(theme_card(app, p, ct));
    }

    let mode_label = |m: ThemeMode| match m {
        ThemeMode::System => t("settings-mode-system"),
        ThemeMode::Light => t("settings-mode-light"),
        ThemeMode::Dark => t("settings-mode-dark"),
    };
    let modes = segmented(
        p,
        &ThemeMode::ALL.map(|m| (m, None, Some(mode_label(m)))),
        s.mode,
        move |mode| Message::SettingsChanged(Settings { mode, ..s }),
    );

    let blur = theme::blur_supported();
    let translucency_note = if !blur {
        t("settings-translucency-unsupported")
    } else if app.options.glass_window != (s.translucency == Translucency::Auto) {
        t("settings-translucency-restart")
    } else {
        t("settings-translucency-body")
    };
    let translucency = segmented(
        p,
        &[
            (
                Translucency::Auto,
                None,
                Some(t("settings-translucency-auto")),
            ),
            (
                Translucency::Off,
                None,
                Some(t("settings-translucency-off")),
            ),
        ],
        s.translucency,
        move |translucency| Message::SettingsChanged(Settings { translucency, ..s }),
    );

    let title_bar = toggler(s.own_title_bar)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(move |own_title_bar| Message::SettingsChanged(Settings { own_title_bar, ..s }));

    let motion = toggler(s.reduce_motion)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(move |reduce_motion| Message::SettingsChanged(Settings { reduce_motion, ..s }));

    column![
        text(t("settings-appearance"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        setting_group(
            p,
            vec![
                column![
                    text(t("settings-color-theme"))
                        .size(theme::SIZE_BODY)
                        .font(theme::FONT_STRONG)
                        .color(p.n.ink),
                    text(t("settings-color-theme-body"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2),
                    Space::new().height(theme::S4),
                    themes.wrap().vertical_spacing(theme::S5),
                ]
                .spacing(theme::S1)
                .into(),
                setting_row(p, t("settings-mode"), t("settings-mode-body"), modes),
            ]
        ),
        setting_group(
            p,
            vec![
                setting_row(
                    p,
                    t("settings-translucency"),
                    translucency_note,
                    translucency
                ),
                setting_row(
                    p,
                    t("settings-title-bar"),
                    t("settings-title-bar-body"),
                    title_bar.into()
                ),
                setting_row(
                    p,
                    t("settings-reduce-motion"),
                    t("settings-reduce-motion-body"),
                    motion.into()
                ),
            ]
        ),
    ]
    .spacing(theme::S6)
    .into()
}

const THEME_W: f32 = 116.0;
const THEME_H: f32 = 74.0;

/// A colour theme as a small Printdex window: rail, toolbar and two
/// models in their trays, drawn with that theme's own colours.
fn theme_card(app: &App, p: Palette, ct: ColorTheme) -> Element<'_, Message> {
    use printdex_render::Material;
    let s = app.settings;
    let active = s.color_theme == ct;
    let c = Palette::new(ct, app.mode(), Surface::Solid);
    let bar = move |w: f32, color: iced::Color| {
        container(Space::new().width(w).height(4)).style(move |_| container::Style {
            background: Some(color.into()),
            border: iced::Border {
                radius: 2.0.into(),
                ..iced::Border::default()
            },
            ..container::Style::default()
        })
    };
    let rail = container(
        column![
            bar(18.0, c.t.accent),
            bar(14.0, c.n.on_rail_2),
            bar(16.0, c.n.on_rail_2),
            bar(11.0, c.n.on_rail_2),
        ]
        .spacing(5),
    )
    .padding([9, 6])
    .width(30)
    .height(Length::Fill)
    .style(move |_| container::Style {
        background: Some(c.t.rail.into()),
        border: iced::Border {
            radius: iced::border::Radius {
                top_left: theme::RADIUS_WELL - 1.0,
                bottom_left: theme::RADIUS_WELL - 1.0,
                ..iced::border::Radius::default()
            },
            ..iced::Border::default()
        },
        ..container::Style::default()
    });
    let model = move |m: Material| {
        container(
            container(Space::new().width(11).height(14)).style(move |_| container::Style {
                border: iced::Border {
                    radius: 2.5.into(),
                    ..iced::Border::default()
                },
                ..c.material_dot(m)
            }),
        )
        .center(Length::Fill)
        .style(move |_| container::Style {
            border: iced::Border {
                radius: 5.0.into(),
                color: c.n.edge,
                width: 1.0,
            },
            ..c.material_well(m)
        })
    };
    let window = container(row![
        rail,
        column![
            row![
                bar(26.0, c.n.rule),
                Space::new().width(Length::Fill),
                bar(13.0, c.t.primary),
            ],
            row![model(Material::Pla), model(Material::Petg)].spacing(6),
        ]
        .spacing(8)
        .padding([9, 8]),
    ])
    .padding(2)
    .width(THEME_W)
    .height(THEME_H)
    .style(move |_| container::Style {
        background: Some(c.t.ground.into()),
        border: iced::Border {
            radius: theme::RADIUS_WELL.into(),
            color: if active { p.t.accent } else { p.n.rule },
            width: if active { 2.0 } else { 1.0 },
        },
        ..container::Style::default()
    });
    let mut name = row![].spacing(theme::S2).align_y(Alignment::Center);
    if active {
        name = name.push(icons::icon(Icon::Check, theme::ICON_CHIP, p.t.accent_ink));
    }
    let name = name.push(
        text(theme_name(ct))
            .size(theme::SIZE_CAPTION)
            .font(if active {
                theme::FONT_STRONG
            } else {
                theme::FONT_BODY
            }),
    );
    button(
        column![window, name]
            .spacing(theme::S3)
            .align_x(Alignment::Center),
    )
    .padding(theme::S2)
    .style(move |_, status| p.button_ghost(status))
    .on_press(Message::SettingsChanged(Settings {
        color_theme: ct,
        ..s
    }))
    .into()
}

/// "250 MB", "1 GB": round limits without decimals.
fn limit_label(mb: u32) -> String {
    if mb >= 1000 && mb.is_multiple_of(1000) {
        format!("{} GB", mb / 1000)
    } else {
        format!("{mb} MB")
    }
}

/// Settings › Apps: which app opens each printable format.
fn apps(app: &App, p: Palette) -> Element<'_, Message> {
    use crate::files::Fx;
    let mut rows = Vec::new();
    for f in crate::apps::FORMATS {
        let chosen = app.files.apps.get(f);
        let body = match chosen {
            Some(a) => t_args(
                "settings-apps-chosen",
                &[
                    ("app", Arg::str(crate::apps::app_name(a))),
                    ("path", Arg::str(a.display().to_string())),
                ],
            ),
            None => t("settings-apps-default"),
        };
        let mut controls = row![small_button(
            p,
            t("settings-apps-choose"),
            Message::Files(Fx::ChooseApp(f))
        )]
        .spacing(theme::S2);
        if chosen.is_some() {
            controls = controls.push(small_button(
                p,
                t("settings-apps-reset"),
                Message::Files(Fx::ResetApp(f)),
            ));
        }
        let label = match f {
            printdex_core::PrintableFormat::Stl => "STL",
            printdex_core::PrintableFormat::ThreeMf => "3MF",
            printdex_core::PrintableFormat::Obj => "OBJ",
        };
        rows.push(setting_row(
            p,
            t_args("settings-apps-format", &[("format", Arg::str(label))]),
            body,
            controls.into(),
        ));
    }
    column![
        heading(p, t("settings-apps"), t("settings-apps-body")),
        setting_group(p, rows),
    ]
    .spacing(theme::S6)
    .into()
}

fn storage(app: &App, p: Palette) -> Element<'_, Message> {
    let s = app.settings;
    let limits = segmented(
        p,
        &CACHE_LIMITS_MB.map(|mb| (mb, None, Some(limit_label(mb)))),
        s.cache_mb,
        move |cache_mb| Message::SettingsChanged(Settings { cache_mb, ..s }),
    );
    let usage = match app.cache_usage {
        Some(bytes) => t_args(
            "settings-cache-usage",
            &[
                ("used", Arg::str(size(bytes))),
                ("limit", Arg::str(limit_label(s.cache_mb))),
            ],
        ),
        None => t("settings-cache-measuring"),
    };
    let folder = app
        .engine
        .as_ref()
        .and_then(|e| {
            e.thumbnails()
                .cache_dir()
                .parent()
                .map(|d| d.display().to_string())
        })
        .unwrap_or_default();
    let clear = button(text(t("settings-cache-clear")).size(theme::SIZE_BODY))
        .height(theme::CONTROL_HEIGHT)
        .padding([8.0, theme::S5])
        .style(move |_, status| p.button_secondary(status))
        .on_press_maybe(
            (!app.clearing_cache && app.cache_usage.is_some_and(|b| b > 0))
                .then_some(Message::ClearCache),
        );
    let on_share = app.engine.as_ref().is_some_and(|e| e.data_on_share());
    // Only pushed when there is one, so no empty row adds a second gap.
    let share_note = on_share.then(|| {
        text(t("settings-data-on-share"))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
    });
    let measure = toggler(s.measure_in_background)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(move |measure_in_background| {
            Message::SettingsChanged(Settings {
                measure_in_background,
                ..s
            })
        });
    column![
        text(t("settings-storage"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
    ]
    .push(share_note)
    .push(setting_group(
        p,
        vec![
            setting_row(
                p,
                t("settings-cache-limit"),
                t("settings-cache-limit-body"),
                limits,
            ),
            setting_row(p, t("settings-cache"), usage, clear.into()),
            setting_row(
                p,
                t("settings-measure"),
                t("settings-measure-body"),
                measure.into(),
            ),
        ],
    ))
    .push(
        text(folder)
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3),
    )
    .spacing(theme::S6)
    .into()
}

/// Settings › Presets: the switch, the config folders Printdex watches,
/// and how much room the history takes.
fn presets(app: &App, p: Palette) -> Element<'_, Message> {
    use crate::presets_ui::Pm;
    use printdex_core::presets::Slicer;
    let s = app.settings;
    let ui = &app.presets;
    let on = toggler(s.presets_enabled)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(move |presets_enabled| {
            Message::SettingsChanged(Settings {
                presets_enabled,
                ..s
            })
        });
    let mut col = column![
        text(t("settings-presets-title"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
    ]
    .spacing(theme::S6);
    if let Some(e) = &ui.settings_error {
        col = col.push(
            container(text(e.clone()).size(theme::SIZE_BODY))
                .padding([theme::S3, theme::S5])
                .width(Length::Fill)
                .style(move |_| p.error_line()),
        );
    }
    col = col.push(setting_group(
        p,
        vec![setting_row(
            p,
            t("settings-presets-keep"),
            t("settings-presets-keep-body"),
            on.into(),
        )],
    ));

    let mut folders = column![
        row![
            column![
                text(t("settings-presets-folders"))
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_STRONG)
                    .color(p.n.ink),
                text(t("settings-presets-folders-body"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2),
            ]
            .spacing(theme::S1)
            .width(Length::Fill),
            icon_button(
                p,
                Icon::FolderPlus,
                t("settings-presets-add"),
                Palette::button_secondary,
                Some(Message::Presets(Pm::AddFolder)),
            ),
        ]
        .spacing(theme::S6)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S4);
    if let Some(path) = &ui.pending_folder {
        let mut pick = row![
            text(t_args(
                "settings-presets-which",
                &[("path", Arg::str(path.display().to_string()))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink)
            .width(Length::Fill),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        for sl in [Slicer::BambuStudio, Slicer::OrcaSlicer] {
            pick = pick.push(
                button(text(sl.display()).size(theme::SIZE_CAPTION))
                    .padding([3.0, theme::S4])
                    .style(move |_, st| p.button_secondary(st))
                    .on_press(Message::Presets(Pm::FolderSlicer(sl))),
            );
        }
        folders = folders.push(pick);
    }
    if ui.settings_roots.is_empty() {
        folders = folders.push(
            text(t("settings-presets-none"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    for r in &ui.settings_roots {
        let status = if r.gone {
            text(t("settings-presets-gone"))
                .size(theme::SIZE_CAPTION)
                .color(p.status.offline)
        } else {
            text(t_args(
                "settings-presets-count",
                &[("n", Arg::count(r.presets as u64))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2)
        };
        let id = r.id;
        let mut entry = column![
            row![
                column![
                    text(r.slicer.display())
                        .size(theme::SIZE_BODY)
                        .font(theme::FONT_MEDIUM)
                        .color(p.n.ink),
                    text(r.path.display().to_string())
                        .size(theme::SIZE_DATA)
                        .font(theme::FONT_DATA)
                        .color(p.n.ink_3),
                ]
                .spacing(theme::S1)
                .width(Length::Fill),
                status,
                toggler(r.enabled)
                    .size(18)
                    .style(move |_, st| p.toggler(st))
                    .on_toggle(move |on| Message::Presets(Pm::RootEnabled(id, on))),
            ]
            .spacing(theme::S5)
            .align_y(Alignment::Center),
        ]
        .spacing(theme::S3);
        if !r.choices.is_empty() {
            entry = entry.push(
                text(t("settings-presets-choose"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink),
            );
            for c in &r.choices {
                let path = c.clone();
                entry = entry.push(
                    button(
                        text(c.display().to_string())
                            .size(theme::SIZE_DATA)
                            .font(theme::FONT_DATA),
                    )
                    .padding([3.0, theme::S4])
                    .style(move |_, st| p.button_secondary(st))
                    .on_press(Message::Presets(Pm::Choose(id, path))),
                );
            }
        }
        folders = folders.push(
            container(entry)
                .padding([theme::S4, theme::S5])
                .width(Length::Fill)
                .style(move |_| p.pane(false, false)),
        );
    }
    col = col.push(folders).push(widgets::hairline(p));
    let used = match ui.history_bytes {
        Some(b) => t_args("settings-presets-usage", &[("size", Arg::str(size(b)))]),
        None => t("settings-cache-measuring"),
    };
    col = col.push(text(used).size(theme::SIZE_BODY).color(p.n.ink));
    col.push(
        row![
            icons::icon(Icon::Lock, theme::ICON_DENSE, p.n.ink_3),
            text(t("settings-presets-keys-note"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2)
                .width(Length::Fill),
        ]
        .spacing(theme::S3),
    )
    .into()
}

const ABOUT_LOGO: f32 = 56.0;

fn about(app: &App, p: Palette) -> Element<'_, Message> {
    let line = |label: String, value: String, mono: bool| -> Element<'_, Message> {
        row![
            text(label)
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3)
                .width(140),
            text(value)
                .size(if mono {
                    theme::SIZE_DATA
                } else {
                    theme::SIZE_BODY
                })
                .font(if mono {
                    theme::FONT_DATA
                } else {
                    theme::FONT_MEDIUM
                })
                .color(p.n.ink),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center)
        .into()
    };
    let config = app
        .options
        .config_dir
        .as_ref()
        .map(|d| d.join(crate::settings::FILE_NAME).display().to_string())
        .unwrap_or_default();
    column![
        text(t("settings-about"))
            .size(theme::SIZE_TITLE)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        container(
            row![
                iced::widget::image(super::titlebar::logo())
                    .width(ABOUT_LOGO)
                    .height(ABOUT_LOGO),
                column![
                    row![
                        text("Printdex")
                            .size(theme::SIZE_DISPLAY)
                            .font(theme::FONT_BOLD)
                            .color(p.n.ink),
                        text(env!("CARGO_PKG_VERSION"))
                            .size(theme::SIZE_BODY)
                            .font(theme::FONT_DATA)
                            .color(p.n.ink_3),
                    ]
                    .spacing(theme::S4)
                    .align_y(Alignment::Center),
                    text(t("about-line"))
                        .size(theme::SIZE_BODY)
                        .color(p.n.ink_2),
                ]
                .spacing(theme::S1)
                .width(Length::Fill),
                widgets::icon_button(
                    p,
                    Icon::Sparkle,
                    t("whats-new-button"),
                    Palette::button_secondary,
                    Some(Message::WhatsNew(crate::whats_new::Wx::Show)),
                ),
            ]
            .spacing(theme::S6)
            .align_y(Alignment::Center),
        )
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false)),
        container(
            column![
                line(
                    t("settings-data-folder"),
                    app.options.data_dir.display().to_string(),
                    true
                ),
                line(t("settings-config-folder"), config, true),
                line(t("settings-licence"), t("settings-licence-value"), false),
            ]
            .spacing(theme::S5)
        )
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false)),
        updates(app, p),
        report(p),
    ]
    .spacing(theme::S6)
    .into()
}

/// Settings › About › Updates: the automatic-check choice, Check now and
/// what the last check found.
fn updates(app: &App, p: Palette) -> Element<'_, Message> {
    use crate::updates::{UpdateState, Ux};
    let title = text(t("updates-title"))
        .size(theme::SIZE_SECTION)
        .font(theme::FONT_BOLD)
        .color(p.n.ink);
    if !app.updates.available() {
        return column![
            title,
            text(t("updates-unavailable"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2),
        ]
        .spacing(theme::S3)
        .into();
    }
    let s = app.settings;
    let auto = toggler(s.update_checks == Some(true))
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(|on| Message::Updates(Ux::Consent(on)));
    let pre = toggler(s.update_prereleases)
        .size(20)
        .style(move |_, status| p.toggler(status))
        .on_toggle(|on| Message::Updates(Ux::Prereleases(on)));
    let (status, color) = match &app.updates.state {
        UpdateState::Idle => (t("updates-idle"), p.n.ink_2),
        UpdateState::Checking => (t("updates-checking"), p.n.ink_2),
        UpdateState::UpToDate => (t("updates-up-to-date"), p.n.ink_2),
        UpdateState::Downloading(v) => (
            t_args("updates-downloading", &[("version", Arg::str(v.clone()))]),
            p.n.ink_2,
        ),
        UpdateState::Ready(info) => (
            t_args(
                "updates-ready",
                &[("version", Arg::str(info.TargetFullRelease.Version.clone()))],
            ),
            p.n.ink,
        ),
        UpdateState::Failed(e) => (
            t_args("updates-failed", &[("error", Arg::str(e.clone()))]),
            p.status.fail,
        ),
    };
    let action: Element<'_, Message> = if matches!(app.updates.state, UpdateState::Ready(_)) {
        widgets::icon_button(
            p,
            Icon::Refresh,
            t("updates-restart"),
            Palette::button_primary,
            Some(Message::Updates(Ux::Restart)),
        )
    } else {
        let busy = matches!(
            app.updates.state,
            UpdateState::Checking | UpdateState::Downloading(_)
        );
        widgets::icon_button(
            p,
            Icon::Refresh,
            t("updates-check-now"),
            Palette::button_secondary,
            (!busy).then_some(Message::Updates(Ux::CheckNow)),
        )
    };
    column![
        title,
        setting_group(
            p,
            vec![
                setting_row(p, t("updates-auto"), t("updates-auto-hint"), auto.into()),
                setting_row(
                    p,
                    t("updates-prereleases"),
                    t("updates-prereleases-hint"),
                    pre.into()
                ),
            ]
        ),
        row![
            text(status)
                .size(theme::SIZE_BODY)
                .color(color)
                .width(Length::Fill),
            action,
        ]
        .spacing(theme::S6)
        .align_y(Alignment::Center),
    ]
    .spacing(theme::S5)
    .into()
}

/// Settings › About › Report a bug: a prefilled GitHub issue, or a file
/// with logs to send another way.
fn report(p: Palette) -> Element<'static, Message> {
    use crate::app::ReportUx;
    column![
        text(t("report-title"))
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        widgets::hairline(p),
        text(t("report-body"))
            .size(theme::SIZE_BODY)
            .color(p.n.ink_2),
        row![
            widgets::icon_button(
                p,
                Icon::ExternalLink,
                t("report-open-issue"),
                Palette::button_primary,
                Some(Message::Report(ReportUx::OpenIssue)),
            ),
            widgets::icon_button(
                p,
                Icon::File,
                t("report-save"),
                Palette::button_secondary,
                Some(Message::Report(ReportUx::SaveDiagnostics)),
            ),
        ]
        .spacing(theme::S4),
    ]
    .spacing(theme::S5)
    .into()
}
