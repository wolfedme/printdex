//! Model view: one model's parts, other files and details.

use super::focus::button;
use iced::widget::{Space, column, container, image, row, scrollable, stack, text};
use iced::{Alignment, ContentFit, Element, Length, Padding};
use printdex_core::{
    AssetInfo, Detail, ModelDetail, ModelKind, PartInfo, PrintableFormat, ThumbFailure,
    ThumbTarget, format_number,
};

use super::organize;
use super::preview::{self, Look};
use super::prints;
use super::statusbar::hint;
use super::viewer::{self, Scene};
use super::widgets::{self, date, icon_button};
use crate::app::{App, Message, ModelView, Screen};
use crate::files::Fx;
use crate::format::{file_name, group, parent_path, size};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::log_form::FormMode;
use crate::motion::{Cue, DROP, RISE};
use crate::org::Org;
use crate::theme::{self, Palette};
use crate::viewer::Load;

/// Width of the details column.
const SIDE_WIDTH: f32 = 384.0;
/// Space kept below the log form for its pinned Save row.
const FOOT_ROOM: f32 = 56.0;
/// Height of the large preview well.
const PREVIEW_HEIGHT: f32 = 340.0;
/// Width of the preview inside the well (4:3 of its inner height).
const PREVIEW_WIDTH: f32 = (PREVIEW_HEIGHT - 2.0 * theme::S9) * 4.0 / 3.0;
/// Narrowest a part tile gets; tiles widen to fill the main column.
const TILE_MIN_WIDTH: f32 = 100.0;
/// Preview well height per pixel of tile width.
const TILE_WELL_RATIO: f32 = 0.68;
/// Side gutter of the header, body and status bar; the same as the
/// library's toolbar and grid, so content keeps its left edge.
const GUTTER: f32 = theme::S7;
/// Space between groups in the main column (and between the columns).
const GROUP_GAP: f32 = theme::S8;

/// Width of each part tile so a row of them fills `main` exactly.
fn tile_width(main: f32) -> f32 {
    let n = ((main + theme::S4) / (TILE_MIN_WIDTH + theme::S4))
        .floor()
        .max(1.0);
    // Whole pixels, rounded down so a full row never wraps.
    ((main - theme::S4 * (n - 1.0)) / n)
        .floor()
        .max(TILE_MIN_WIDTH)
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    match &app.model {
        Some(ModelView::Loaded { detail, part }) => loaded(app, p, detail, *part),
        Some(ModelView::Missing(_)) => missing(app, p),
        Some(ModelView::Loading(_)) | None => container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_| p.ground())
            .into(),
    }
}

/// A length in mm for the dimension readout: one decimal below 100 mm.
fn mm(v: f32) -> String {
    if v < 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

/// The material a part's preview is drawn in, so its well matches it:
/// the model's recipe or latest print, else the part's own 3MF settings
/// or path (the same rule the viewer and the thumbnails use).
fn part_material(app: &App, pt: &PartInfo) -> printdex_render::Material {
    match app
        .org
        .data
        .as_ref()
        .filter(|(id, _)| app.open_model() == Some(*id))
    {
        Some((_, data)) => data.preview_material_at(&pt.rel_path, pt.material.as_ref()),
        None => printdex_core::preview_ramp(
            pt.material
                .clone()
                .or_else(|| printdex_core::Material::infer_from_path(&pt.rel_path)),
        ),
    }
}

/// The large preview: the interactive 3D viewer once the part's mesh is
/// loaded, the thumbnail until then. The flag says whether the viewer
/// shows (it fills the well with less padding).
/// `width` is the most the still picture may take: [`PREVIEW_WIDTH`], or
/// less when the main column is narrow, so the picture is never clipped.
fn preview_well<'a>(
    app: &'a App,
    p: Palette,
    pt: &PartInfo,
    width: f32,
) -> (Element<'a, Message>, bool) {
    let thumb = |label: Option<String>| -> Element<'a, Message> {
        let picture = preview::preview(
            app,
            p,
            ThumbTarget::Part(pt.id),
            Look::still(width, PREVIEW_HEIGHT - 2.0 * theme::S9).labelled(),
        );
        match label {
            Some(l) => stack![
                picture,
                container(note(p, l))
                    .align_bottom(Length::Fill)
                    .align_right(Length::Fill),
            ]
            .into(),
            None => picture,
        }
    };
    // A missing model's files are gone: its last thumbnail, if cached, and
    // no 3D view.
    if matches!(&app.model, Some(ModelView::Loaded { detail, .. }) if detail.missing_since.is_some())
    {
        let picture = preview::preview(
            app,
            p,
            ThumbTarget::Part(pt.id),
            Look::still(width, PREVIEW_HEIGHT - 2.0 * theme::S9),
        );
        return (picture, false);
    }
    let v = &app.viewer;
    let loaded = match &v.load {
        Load::Ready(l) => l,
        Load::Loading(_) => return (thumb(Some(t("viewer-loading"))), false),
        Load::Failed(ThumbFailure::TooLarge) => {
            return (thumb(Some(t("preview-too-large"))), false);
        }
        Load::Failed(_) => return (thumb(Some(t("viewer-unavailable"))), false),
        Load::Idle => return (thumb(None), false),
    };
    let base: Element<'a, Message> = if v.software {
        match &v.picture {
            Some(h) => image(h.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Contain)
                .into(),
            None => container(thumb(None)).center(Length::Fill).into(),
        }
    } else {
        Space::new().into()
    };
    let shader = viewer::shader_view(Some(Scene::new(
        loaded,
        app.motion.camera(v.view),
        v.material,
    )))
    .map(Message::Viewer);
    let mut actions = row![Space::new().width(Length::Fill)].spacing(theme::S3);
    if loaded.decimated && loaded.detail == Detail::Preview {
        actions = actions.push(small_button(
            p,
            t("viewer-full-detail"),
            Message::Viewer(crate::viewer::Msg::FullDetail),
        ));
    }
    if v.touched {
        actions = actions.push(small_button(
            p,
            t("viewer-reset"),
            Message::Viewer(crate::viewer::Msg::Reset),
        ));
    }
    let overlay = container(actions).padding(theme::S4);
    let layers = stack![base, shader, overlay]
        .width(Length::Fill)
        .height(Length::Fill);
    (layers.into(), true)
}

/// The primary "Log a print" button in the header. While its panel is
/// open it shows pressed (Signal Wash, accent border) rather than greyed
/// out, so it reads as "this is open", not "you can't" (DESIGN.md
/// "Buttons").
fn log_button<'a>(p: Palette, form: Option<FormMode>) -> Element<'a, Message> {
    // Pressed only while its own panel (a log or an attempt being edited)
    // is open. With the recipe editor open it is just unavailable, so it
    // does not claim the recipe editor is the log form.
    let enabled = form.is_none();
    let pressed = matches!(form, Some(FormMode::Log | FormMode::Edit(_)));
    let fg = if enabled {
        p.t.on_primary
    } else if pressed {
        p.t.accent_ink
    } else {
        p.n.ink_3
    };
    button(
        row![
            icons::icon(Icon::LogPrint, theme::ICON, fg),
            text(t("log-a-print")).size(theme::SIZE_BODY),
        ]
        .spacing(theme::ICON_GAP)
        .align_y(Alignment::Center),
    )
    .height(theme::CONTROL_HEIGHT)
    .padding([8.0, theme::S5])
    .style(move |_, status| {
        if enabled {
            p.button_primary(status)
        } else if pressed {
            p.button_secondary(iced::widget::button::Status::Pressed)
        } else {
            p.button_primary(iced::widget::button::Status::Disabled)
        }
    })
    .on_press_maybe(enabled.then_some(Message::Prints(crate::prints::Pr::OpenLog)))
    .into()
}

fn note<'a>(p: Palette, s: String) -> Element<'a, Message> {
    text(s)
        .size(theme::SIZE_DATA)
        .font(theme::FONT_DATA)
        .color(p.n.ink_3)
        .into()
}

fn small_button<'a>(p: Palette, label: String, msg: Message) -> Element<'a, Message> {
    button(text(label).size(theme::SIZE_CAPTION))
        .padding([theme::S2, theme::S4])
        .style(move |_, status| p.button_secondary(status))
        .on_press(msg)
        .into()
}

fn format_label(f: PrintableFormat) -> &'static str {
    match f {
        PrintableFormat::Stl => "STL",
        PrintableFormat::ThreeMf => "3MF",
        PrintableFormat::Obj => "OBJ",
    }
}

/// "Back to library", or "Back to queue" for a model opened from there.
fn back_label(app: &App) -> String {
    t(if app.back_screen() == Screen::Queue {
        "status-key-back-queue"
    } else {
        "status-key-back"
    })
}

/// Mono digits are about this wide for their size.
const MONO_ADVANCE: f32 = 0.62;

/// The name, catalogue number and star. A long name is clipped rather
/// than pushing the actions (and Log a print) out of the window, and it
/// gives way first: the number and star always keep their room.
fn title<'a>(p: Palette, d: &ModelDetail, favourite: bool) -> Element<'a, Message> {
    let name = d.name.clone();
    let number = d.number.map(format_number).unwrap_or_default();
    let id = d.id;
    // The star button is its icon and padding.
    let star_w = theme::ICON + 2.0 * theme::S2;
    let number_w = number.chars().count() as f32 * theme::SIZE_BODY * MONO_ADVANCE;
    let tail = number_w + star_w + 2.0 * theme::S4;
    iced::widget::responsive(move |size| {
        row![
            container(
                text(name.clone())
                    .size(theme::SIZE_DISPLAY)
                    .font(theme::FONT_BOLD)
                    .color(p.n.ink)
                    .wrapping(text::Wrapping::None),
            )
            .max_width((size.width - tail).max(0.0))
            .clip(true),
            text(number.clone())
                .size(theme::SIZE_BODY)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
            super::queue_popover::header_star(p, id, favourite),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center)
        .into()
    })
    .height(Length::Shrink)
    .into()
}

fn loaded<'a>(app: &'a App, p: Palette, d: &'a ModelDetail, part: usize) -> Element<'a, Message> {
    let lib_name = app
        .library(d.library_id)
        .map(|l| l.display_name.clone())
        .unwrap_or_default();

    // Header: back, breadcrumb, name, actions. Every crumb opens that
    // folder in the library.
    let back = if app.back_screen() == Screen::Queue {
        t("queue-title")
    } else {
        super::toolbar::scope_title(app).0
    };
    let crumbs = row![
        widgets::back_button(p, back),
        container(Space::new().width(1).height(14)).style(move |_| container::Style {
            background: Some(p.n.rule.into()),
            ..container::Style::default()
        }),
        widgets::crumbs(p, d.library_id, lib_name.clone(), parent_path(&d.rel_path)),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    let current = d.parts.get(part);
    let gone = d.missing_since.is_some();
    let favourite = app.org.data_for(d.id).is_some_and(|data| data.favourite);
    let compact = app.compact();
    let reveal = app
        .model_path(&d.rel_path)
        .filter(|_| !gone)
        .map(Message::ShowInFolder);
    let open = current
        .filter(|_| !gone && app.model_path(&d.rel_path).is_some())
        .map(|_| Message::OpenPart);
    let header = container(
        column![
            crumbs,
            row![
                title(p, d, favourite),
                if compact {
                    tip(p, Icon::FolderOpen, t("model-show-in-folder"), reveal)
                } else {
                    icon_button(
                        p,
                        Icon::FolderOpen,
                        t("model-show-in-folder"),
                        Palette::button_ghost,
                        reveal,
                    )
                },
                file_actions(p, gone, app.targets_read_only()),
                restore_button(app, p, d.id),
                open_button(app, p, open),
                super::queue_popover::header_button(app, p, d.id, compact),
                log_button(p, app.prints.form.as_ref().map(|f| f.mode)),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        ]
        .spacing(theme::S2),
    )
    .padding([theme::S5, GUTTER])
    .width(Length::Fill)
    .style(move |_| p.bar());
    let mut header = column![header];
    if let Some(since) = d.missing_since {
        header = header.push(missing_banner(app, p, d, since));
    }
    if let Some(panel) = super::restore::model_panel(app, p, d) {
        header = header.push(panel);
    }
    let header: Element<'a, Message> = header.into();

    // Main column: preview, parts, other files.
    let caption = current.map_or_else(String::new, |pt| {
        let mut parts = vec![
            file_name(&pt.rel_path).to_owned(),
            size(pt.size),
            format_label(pt.format).to_owned(),
        ];
        // The 3D preview measures as it loads; the database once the
        // thumbnail has been rendered.
        let loaded = match &app.viewer.load {
            Load::Ready(l) if app.viewer.part == Some(pt.id) => Some(l),
            _ => None,
        };
        let dims = loaded.map(|l| l.dims).or(pt.dims);
        let triangles = loaded.map(|l| l.triangles).or(pt.triangles);
        if let Some([x, y, z]) = dims {
            parts.push(t_args(
                "model-measured",
                &[
                    ("x", Arg::str(mm(x))),
                    ("y", Arg::str(mm(y))),
                    ("z", Arg::str(mm(z))),
                ],
            ));
        }
        if let Some(n) = triangles {
            parts.push(t_args(
                "model-triangles",
                &[("count", Arg::count(n)), ("n", Arg::str(group(n)))],
            ));
        }
        if let Some(l) = loaded.filter(|l| l.decimated) {
            parts.push(t_args(
                "viewer-simplified",
                &[("shown", Arg::str(group(l.mesh.triangles() as u64)))],
            ));
        }
        parts.join(" · ")
    });
    // The main column's width: the part tiles fill it edge to edge, and
    // the still preview shrinks to fit it.
    let main_width =
        app.window.width - theme::SIDEBAR_WIDTH - 1.0 - 2.0 * GUTTER - SIDE_WIDTH - GROUP_GAP;
    let picture_w = PREVIEW_WIDTH
        .min(main_width - 2.0 * theme::S5 - 2.0 * theme::S9)
        .max(1.0);
    let (well, three_d) = match current {
        Some(pt) => preview_well(app, p, pt, picture_w),
        None => (icons::placeholder().into(), false),
    };
    let tray = current.map_or_else(Default::default, |pt| part_material(app, pt));
    let preview = container(
        column![
            container(well)
                .padding(if three_d { theme::S2 } else { theme::S9 })
                .center_x(Length::Fill)
                .height(PREVIEW_HEIGHT)
                .style(move |_| p.material_well(tray)),
            text(caption)
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3),
        ]
        .spacing(theme::S4),
    )
    .padding(theme::S5)
    .style(move |_| p.pane(false, false));

    let parts_size: u64 = d.parts.iter().map(|pt| pt.size).sum();
    let n = d.parts.len() as u64;
    let tile_w = tile_width(main_width);
    let mut tiles = row![].spacing(theme::S4);
    let groups = part_groups(&d.parts);
    for members in &groups {
        tiles = tiles.push(tile(app, p, &d.parts, members, part, tile_w));
    }
    // A heading sits close to what it names and apart from the group
    // before it.
    let parts = column![
        widgets::section(
            p,
            t("model-parts"),
            Some(t_args(
                "model-parts-summary",
                &[
                    ("count", Arg::count(n)),
                    ("n", Arg::str(group(n))),
                    ("size", Arg::str(size(parts_size))),
                ],
            )),
        ),
        tiles.wrap().vertical_spacing(theme::S4),
    ]
    .spacing(theme::S4);
    let mut main = column![
        preview,
        parts,
        organize::notes(&app.org, p, d.id, super::sync::notes_device(app, d.id))
    ]
    .spacing(GROUP_GAP);
    if let Some(e) = super::sync::edited_elsewhere(app, p, d.id) {
        main = main.push(e);
    }

    let (others, sliced) = split_assets(&d.assets);
    if !sliced.is_empty() {
        let now = crate::format::now_ms();
        let mut files = column![].spacing(0);
        for (i, a) in sliced.iter().enumerate() {
            if i > 0 {
                files = files.push(widgets::hairline(p));
            }
            files = files.push(sliced_row(app, p, a, now));
        }
        main = main.push(
            column![
                widgets::section(p, t("model-sliced-files"), None),
                container(files)
                    .padding([theme::S2, theme::S5])
                    .style(move |_| p.pane(false, false)),
            ]
            .spacing(theme::S4),
        );
    }
    if !others.is_empty() {
        let mut files = column![].spacing(0);
        for (i, a) in others.iter().enumerate() {
            if i > 0 {
                files = files.push(widgets::hairline(p));
            }
            files = files.push(asset_row(app, p, &a.rel_path, a.size));
        }
        main = main.push(
            column![
                widgets::section(p, t("model-other-files"), None),
                container(files)
                    .padding([theme::S2, theme::S5])
                    .style(move |_| p.pane(false, false)),
            ]
            .spacing(theme::S4),
        );
    }

    // Side column: details.
    let kind = match d.kind {
        ModelKind::Folder => t("model-kind-folder"),
        ModelKind::SingleFile => t("model-kind-file"),
    };
    let folder = if d.kind == ModelKind::Folder {
        d.rel_path.clone()
    } else {
        parent_path(&d.rel_path).to_owned()
    };
    let organize = container(organize::side(&app.org, &app.motion, p, d.id))
        .padding(theme::S6)
        .width(SIDE_WIDTH)
        .style(move |_| p.pane(false, false));
    let details = container(
        column![
            widgets::section(p, t("model-details"), None),
            detail_row(p, t("model-detail-library"), lib_name, false),
            detail_row(p, t("model-detail-folder"), format!("/{folder}"), true),
            detail_row(
                p,
                t("model-detail-parts"),
                group(groups.len() as u64),
                false
            ),
            detail_row(p, t("model-detail-size"), size(d.total_size()), false),
            detail_row(p, t("model-detail-added"), date(d.created_at), false),
            detail_row(p, t("model-detail-kind"), kind, false),
        ]
        .spacing(theme::S4),
    )
    .padding(theme::S6)
    .width(SIDE_WIDTH)
    .style(move |_| p.pane(false, false));
    let data = app
        .org
        .data
        .as_ref()
        .filter(|(id, _)| *id == d.id)
        .map(|(_, data)| data);
    let mut side = column![].spacing(theme::S6).width(SIDE_WIDTH);
    side = match (&app.prints.form, data) {
        // Room under the form for the pinned Save row.
        (Some(f), _) => side
            .push(prints::form(app, p, f))
            .push(Space::new().height(FOOT_ROOM)),
        (None, Some(data)) => {
            // What is planned, then the core loop: how to print it, how
            // it went.
            if let Some(item) = app.page_entry() {
                side = side.push(super::queue_popover::side_pane(p, item, SIDE_WIDTH));
            }
            side.push(prints::recipe_card(p, data, app.prints.suggestion.as_ref()))
                .push(prints::print_log(app, p, data))
                .push(organize)
                .push(details)
        }
        (None, None) => side.push(organize).push(details),
    };
    // As the log form leaves, the column it covered fades back (170ms,
    // faster than the form came in).
    let side = super::anim::veil(side, p.t.ground, 1.0 - app.motion.appear(Cue::PanelOut));

    let body = scrollable(
        row![main.width(Length::Fill), side]
            .spacing(GROUP_GAP)
            .padding([GROUP_GAP, GUTTER]),
    )
    .height(Length::Fill)
    .style(move |_, status| p.scrollbar(status));

    // Key hints only; the added date lives in Details. The viewer hint
    // goes first when the window narrows.
    let mut hints = row![
        hint(p, "Esc", back_label(app)),
        hint(p, "←→", t("status-key-part")),
        hint(p, "O", t("status-key-open-file")),
        hint(p, "T", t("status-key-tag")),
        hint(p, "N", t("status-key-notes")),
        hint(p, "L", t("status-key-log")),
        hint(p, "Q", t("status-key-queue")),
    ]
    .spacing(theme::S6)
    .align_y(Alignment::Center);
    if !compact {
        hints = hints.push(
            text(t("status-key-turn"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    let status = container(hints)
        .width(Length::Fill)
        .height(theme::STATUSBAR_HEIGHT)
        .padding([0.0, GUTTER])
        .align_y(Alignment::Center)
        .style(move |_| p.bar());

    column![
        header,
        widgets::hairline(p),
        stack![
            container(body)
                .height(Length::Fill)
                .style(move |_| p.ground()),
            // The form's Save row stays pinned to the bottom of the side
            // column while the form scrolls under it.
            match &app.prints.form {
                Some(f) => container(container(prints::form_foot(app, p, f)).width(SIDE_WIDTH))
                    .padding(Padding {
                        right: GUTTER,
                        bottom: theme::S5,
                        ..Padding::ZERO
                    })
                    .align_bottom(Length::Fill)
                    .align_right(Length::Fill)
                    .into(),
                None => Element::from(Space::new()),
            },
            // "Attempt 4 saved" floats over the bottom of the side column.
            match app.prints.toast.as_deref() {
                Some(m) => container(
                    container(prints::toast(
                        p.faded(app.motion.appear(Cue::SavedToast)),
                        m,
                    ))
                    .width(SIDE_WIDTH),
                )
                .padding(Padding {
                    top: GROUP_GAP,
                    bottom: GROUP_GAP - app.motion.travel(Cue::SavedToast, RISE),
                    left: GUTTER,
                    right: GUTTER,
                })
                .align_bottom(Length::Fill)
                .align_right(Length::Fill)
                .into(),
                None => Element::from(Space::new()),
            },
        ]
        .height(Length::Fill),
        widgets::hairline(p),
        status,
    ]
    .into()
}

/// Which part files are one part saved in several formats: the same
/// folder and name (ignoring case), another extension. Indices into
/// `parts`, each group led by its 3MF, then STL, then OBJ; groups in the
/// order their first file comes.
pub(crate) fn part_groups(parts: &[PartInfo]) -> Vec<Vec<usize>> {
    let key = |pt: &PartInfo| {
        let name = file_name(&pt.rel_path);
        let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
        (parent_path(&pt.rel_path).to_owned(), stem.to_lowercase())
    };
    let mut groups: Vec<((String, String), Vec<usize>)> = Vec::new();
    for (i, pt) in parts.iter().enumerate() {
        let k = key(pt);
        match groups.iter_mut().find(|(g, _)| *g == k) {
            Some((_, members)) => members.push(i),
            None => groups.push((k, vec![i])),
        }
    }
    let rank = |i: &usize| match parts.get(*i).map(|pt| pt.format) {
        Some(PrintableFormat::ThreeMf) => 0,
        Some(PrintableFormat::Stl) => 1,
        _ => 2,
    };
    groups
        .into_iter()
        .map(|(_, mut members)| {
            members.sort_by_key(rank);
            members
        })
        .collect()
}

/// One part: its preview and name, and when it is saved in several
/// formats, a pill per format (the selected one shows in the preview).
fn tile<'a>(
    app: &App,
    p: Palette,
    parts: &[PartInfo],
    members: &[usize],
    current: usize,
    width: f32,
) -> Element<'a, Message> {
    let shown = members
        .iter()
        .copied()
        .find(|&i| i == current)
        .or_else(|| members.first().copied())
        .unwrap_or(0);
    let Some(pt) = parts.get(shown) else {
        return Space::new().into();
    };
    let selected = app.motion.part(shown, current);
    let inner = width - 2.0 * theme::S3 - 2.0 * theme::S4;
    let well = (width * TILE_WELL_RATIO).round();
    let tray = part_material(app, pt);
    let several = members.len() > 1;
    let name = if several {
        let n = file_name(&pt.rel_path);
        n.rsplit_once('.').map_or(n, |(s, _)| s).to_owned()
    } else {
        file_name(&pt.rel_path).to_owned()
    };
    let meta: Element<'a, Message> = if several {
        let mut pills = row![].spacing(theme::S1);
        for &i in members {
            let Some(m) = parts.get(i) else { continue };
            let active = i == shown;
            pills = pills.push(
                iced::widget::button(
                    text(format_label(m.format))
                        .size(theme::SIZE_DATA)
                        .font(theme::FONT_DATA),
                )
                .padding([1.0, theme::S3])
                .style(move |_, status| p.segment(active, status))
                .on_press(Message::SelectPart(i)),
            );
        }
        row![
            pills,
            Space::new().width(Length::Fill),
            text(size(pt.size))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center)
        .into()
    } else {
        text(size(pt.size))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .into()
    };
    let body = column![
        container(preview::preview(
            app,
            p,
            ThumbTarget::Part(pt.id),
            Look::still(inner, well - 2.0 * theme::S4),
        ))
        .padding(theme::S4)
        .width(Length::Fill)
        .height(well)
        .style(move |_| p.material_well(tray)),
        container(
            text(name)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM)
                .wrapping(text::Wrapping::None)
        )
        .clip(true),
        meta,
    ]
    .spacing(theme::S2);
    button(
        container(body)
            .padding(theme::S3)
            .width(width)
            .clip(true)
            .style(move |_| p.part_tile(selected, false)),
    )
    .padding(0)
    .style(move |_, _| p.bare())
    .radius(theme::RADIUS_PANE)
    .on_press(Message::SelectPart(shown))
    .into()
}

/// A model's files other than parts: the plain ones, then the sliced
/// ones (newest first, so the one to print comes first).
pub(crate) fn split_assets(assets: &[AssetInfo]) -> (Vec<&AssetInfo>, Vec<&AssetInfo>) {
    let (sliced, others): (Vec<_>, Vec<_>) = assets.iter().partition(|a| a.sliced);
    let mut sliced = sliced;
    sliced.sort_by_key(|a| std::cmp::Reverse(a.mtime_ms));
    (others, sliced)
}

/// The format pill of a sliced file: "G-code" or "Sliced 3MF".
pub(crate) fn sliced_pill(rel: &str) -> String {
    let gcode = rel.to_ascii_lowercase().ends_with(".gcode");
    t(if gcode {
        "model-sliced-gcode"
    } else {
        "model-sliced-3mf"
    })
}

/// A sliced file: name, format pill, age and size, and Open in slicer
/// with a menu for the default app and choosing the slicer.
fn sliced_row<'a>(app: &'a App, p: Palette, a: &'a AssetInfo, now: i64) -> Element<'a, Message> {
    let name = file_name(&a.rel_path);
    let chosen = app.files.apps.get(PrintableFormat::ThreeMf);
    let label = match chosen {
        Some(c) => t_args(
            "model-open-in",
            &[("app", Arg::str(crate::apps::app_name(c)))],
        ),
        None => t("model-sliced-open"),
    };
    let enabled = app.model_path(&a.rel_path).is_some();
    let rel = a.rel_path.clone();
    let main = button(text(label).size(theme::SIZE_CAPTION))
        .padding([2.0, theme::S4])
        .style(move |_, status| p.button_ghost(status))
        .on_press_maybe(enabled.then(|| Message::Files(Fx::OpenSliced(rel, false))));
    let chevron = button(icons::icon(
        Icon::ChevronDown,
        theme::ICON_DENSE,
        if enabled { p.n.ink_2 } else { p.n.ink_3 },
    ))
    .padding([2.0, theme::S2])
    .style(move |_, status| p.button_ghost(status))
    .on_press_maybe(enabled.then_some(Message::Files(Fx::ToggleSlicedMenu(a.id))));
    let menu = (app.files.sliced_menu == Some(a.id) && enabled).then(|| {
        let p = p.faded(app.motion.appear(Cue::Menu));
        let mut menu = column![].spacing(theme::S1);
        if chosen.is_some() {
            menu = menu.push(menu_item(
                p,
                Icon::ExternalLink,
                t("model-open-default"),
                Message::Files(Fx::OpenSliced(a.rel_path.clone(), true)),
            ));
        }
        menu = menu.push(menu_item(
            p,
            Icon::App,
            t_args(
                "model-open-choose",
                &[(
                    "format",
                    Arg::str(format_label(PrintableFormat::ThreeMf).to_owned()),
                )],
            ),
            Message::Files(Fx::ChooseApp(PrintableFormat::ThreeMf)),
        ));
        container(menu)
            .padding(theme::S2)
            .width(Length::Fill)
            .style(move |_| p.dialog())
            .into()
    });
    let open = super::dropdown::dropdown(row![main, chevron].spacing(1), menu, OPEN_MENU_WIDTH)
        .drop(app.motion.travel(Cue::Menu, DROP))
        .on_dismiss(Message::Files(Fx::CloseOpenMenu));
    row![
        icons::icon(Icon::File, theme::ICON, p.n.ink_3),
        text(name.to_owned())
            .size(theme::SIZE_BODY)
            .wrapping(text::Wrapping::None)
            .width(Length::Fill),
        text(sliced_pill(&a.rel_path))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2),
        text(crate::sync_ui::ago(a.mtime_ms, now))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3),
        text(size(a.size))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3),
        open,
    ]
    .spacing(theme::S4)
    .padding([theme::S3, 0.0])
    .align_y(Alignment::Center)
    .into()
}

fn asset_row<'a>(app: &App, p: Palette, rel: &str, bytes: u64) -> Element<'a, Message> {
    let name = file_name(rel);
    let lower = name.to_ascii_lowercase();
    let icon = if [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        Icon::Image
    } else if [".pdf", ".txt", ".md"].iter().any(|e| lower.ends_with(e))
        || lower.starts_with("readme")
    {
        Icon::FileText
    } else {
        Icon::File
    };
    let open = app.model_path(rel).map(Message::OpenFile);
    row![
        icons::icon(icon, theme::ICON, p.n.ink_3),
        text(name.to_owned())
            .size(theme::SIZE_BODY)
            .wrapping(text::Wrapping::None)
            .width(Length::Fill),
        text(size(bytes))
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3),
        button(text(t("model-open")).size(theme::SIZE_CAPTION))
            .padding([2.0, theme::S4])
            .style(move |_, status| p.button_ghost(status))
            .on_press_maybe(open),
    ]
    .spacing(theme::S4)
    .padding([theme::S3, 0.0])
    .align_y(Alignment::Center)
    .into()
}

fn detail_row<'a>(p: Palette, label: String, value: String, mono: bool) -> Element<'a, Message> {
    let value = text(value)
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
        .color(p.n.ink);
    row![
        text(label)
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3)
            .width(110),
        value.width(Length::Fill),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center)
    .into()
}

/// Rename, Move to…, Move to trash: icon buttons with tooltips.
/// In a read-only library they are off, and say why.
fn file_actions<'a>(p: Palette, gone: bool, read_only: bool) -> Element<'a, Message> {
    let msg = |f: Fx| (!gone && !read_only).then_some(Message::Files(f));
    let label = |key: &str| {
        if read_only {
            t("files-read-only")
        } else {
            t(key)
        }
    };
    row![
        tip(p, Icon::Rename, label("files-rename"), msg(Fx::AskRename)),
        tip(p, Icon::Move, label("files-move"), msg(Fx::AskMove)),
        tip(p, Icon::Remove, label("files-trash"), msg(Fx::AskTrash)),
    ]
    .spacing(theme::S1)
    .into()
}

fn tip<'a>(p: Palette, icon: Icon, label: String, msg: Option<Message>) -> Element<'a, Message> {
    let fg = if msg.is_some() { p.n.ink_2 } else { p.n.ink_3 };
    iced::widget::tooltip(
        button(icons::icon(icon, theme::ICON, fg))
            .height(theme::CONTROL_HEIGHT)
            .padding([8.0, theme::S3])
            .style(move |_, status| p.button_ghost(status))
            .on_press_maybe(msg),
        container(text(label).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_| p.tooltip()),
        iced::widget::tooltip::Position::Bottom,
    )
    .into()
}

/// Open (in the chosen app: "Open in PrusaSlicer"), with a menu for the
/// default app and choosing one.
fn open_button<'a>(app: &'a App, p: Palette, open: Option<Message>) -> Element<'a, Message> {
    let chosen = app.open_with();
    let label = match chosen {
        Some(a) => t_args(
            "model-open-in",
            &[("app", Arg::str(crate::apps::app_name(a)))],
        ),
        None => t("model-open"),
    };
    open_split(
        app,
        p,
        OpenSplit {
            label,
            chosen: chosen.is_some(),
            format: app.current_part().map(|pt| pt.format),
            open,
            open_default: Message::Files(Fx::OpenDefault),
        },
    )
}

/// What the Open split button opens and how.
pub(super) struct OpenSplit {
    pub label: String,
    /// An app is chosen for the format: the menu offers the default app.
    pub chosen: bool,
    /// The format "Choose app for …" sets the app of.
    pub format: Option<PrintableFormat>,
    /// The main button; `None` disables both halves.
    pub open: Option<Message>,
    /// "Open with default app".
    pub open_default: Message,
}

/// The Open split button: the main action, and a menu with the default
/// app (when another is chosen) and choosing an app for the format.
pub(super) fn open_split<'a>(app: &'a App, p: Palette, o: OpenSplit) -> Element<'a, Message> {
    let enabled = o.open.is_some();
    let main = icon_button(
        p,
        Icon::ExternalLink,
        o.label,
        |p, s| Palette::split_half(p.button_secondary(s), true),
        o.open,
    );
    let pressed = app.files.open_menu && enabled;
    let chevron = button(icons::icon(
        Icon::ChevronDown,
        theme::ICON_DENSE,
        if pressed {
            p.t.accent_ink
        } else if enabled {
            p.n.ink_2
        } else {
            p.n.ink_3
        },
    ))
    .height(theme::CONTROL_HEIGHT)
    .padding([8.0, theme::S2])
    // Pressed while its menu is open.
    .style(move |_, status| {
        Palette::split_half(
            p.button_secondary(if pressed {
                iced::widget::button::Status::Pressed
            } else {
                status
            }),
            false,
        )
    })
    .on_press_maybe(enabled.then_some(Message::Files(Fx::ToggleOpenMenu)));
    let r = row![main, chevron];
    let menu = (app.files.open_menu && enabled).then(|| {
        let p = p.faded(app.motion.appear(Cue::Menu));
        let mut menu = column![].spacing(theme::S1);
        if o.chosen {
            menu = menu.push(menu_item(
                p,
                Icon::ExternalLink,
                t("model-open-default"),
                o.open_default,
            ));
        }
        if let Some(f) = o.format {
            menu = menu.push(menu_item(
                p,
                Icon::App,
                t_args(
                    "model-open-choose",
                    &[("format", Arg::str(format_label(f).to_owned()))],
                ),
                Message::Files(Fx::ChooseApp(f)),
            ));
        }
        container(menu)
            .padding(theme::S2)
            .width(Length::Fill)
            .style(move |_| p.dialog())
            .into()
    });
    super::dropdown::dropdown(r, menu, OPEN_MENU_WIDTH)
        .drop(app.motion.travel(Cue::Menu, DROP))
        .on_dismiss(Message::Files(Fx::CloseOpenMenu))
        .into()
}

/// Width of the Open menu.
const OPEN_MENU_WIDTH: f32 = 280.0;

fn menu_item<'a>(p: Palette, icon: Icon, label: String, msg: Message) -> Element<'a, Message> {
    button(
        row![
            icons::icon(icon, theme::ICON_DENSE, p.n.ink_2),
            text(label).size(theme::SIZE_CAPTION),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding([5.0, theme::S4])
    .style(move |_, status| p.button_ghost(status))
    .on_press(msg)
    .into()
}

/// Under the header of a missing model: since when, where it was, and
/// Forget (asks first).
fn missing_banner<'a>(
    app: &'a App,
    p: Palette,
    d: &'a ModelDetail,
    since: i64,
) -> Element<'a, Message> {
    let where_it_was = app.model_path(&d.rel_path).map(Message::ShowWhereItWas);
    let content: Element<'a, Message> = if app.org.confirm_forget {
        row![
            icons::icon(Icon::Alert, theme::ICON, p.status.fail),
            text(t_args(
                "model-forget-confirm",
                &[("name", Arg::str(d.name.clone()))]
            ))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
            small_button(p, t("settings-cancel"), Message::Org(Org::Cancel)),
            button(
                text(t("model-forget-yes"))
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_STRONG)
            )
            .padding([5.0, theme::S4])
            .style(move |_, status| p.button_danger(status))
            .on_press(Message::Org(Org::ConfirmForget(d.id))),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center)
        .into()
    } else {
        let mut r = row![
            icons::icon(Icon::Offline, theme::ICON, p.status.offline),
            text(t_args(
                "model-missing-since",
                &[("date", Arg::str(date(since)))]
            ))
            .size(theme::SIZE_BODY)
            .color(p.n.ink)
            .width(Length::Fill),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center);
        if let Some(msg) = where_it_was {
            r = r.push(small_button(p, t("model-where-it-was"), msg));
        }
        if app.backup.target().is_some() {
            r = r.push(small_button(
                p,
                t("restore-model"),
                Message::Restore(crate::restore_ui::Rx::OpenModel(d.id)),
            ));
        }
        r.push(small_button(
            p,
            t("model-forget"),
            Message::Org(Org::AskForget),
        ))
        .into()
    };
    container(content)
        .padding([theme::S4, GUTTER])
        .width(Length::Fill)
        .style(move |_| p.error_line())
        .into()
}

fn missing<'a>(app: &App, p: Palette) -> Element<'a, Message> {
    container(
        column![
            icons::icon(Icon::Alert, theme::S9, p.n.ink_3),
            text(t("model-missing-title"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            text(t("model-missing-body"))
                .size(theme::SIZE_BODY)
                .color(p.n.ink_2),
            button(text(back_label(app)).size(theme::SIZE_BODY))
                .height(theme::CONTROL_HEIGHT)
                .padding([8.0, theme::S5])
                .style(move |_, status| p.button_secondary(status))
                .on_press(Message::Back),
        ]
        .spacing(theme::S5)
        .align_x(Alignment::Center),
    )
    .center(Length::Fill)
    .style(move |_| p.ground())
    .into()
}

/// "Restore from backup…" in the header, once backups are set up.
fn restore_button<'a>(app: &App, p: Palette, id: printdex_core::ModelId) -> Element<'a, Message> {
    if app.backup.target().is_none() {
        return Space::new().into();
    }
    icon_button(
        p,
        Icon::Backup,
        t("restore-model"),
        Palette::button_ghost,
        Some(Message::Restore(crate::restore_ui::Rx::OpenModel(id))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_of_one_part_share_a_tile() {
        let part = |rel: &str, format| PartInfo {
            id: printdex_core::PartId::new(),
            rel_path: rel.into(),
            format,
            size: 1,
            dims: None,
            triangles: None,
            material: None,
        };
        use PrintableFormat::{Obj, Stl, ThreeMf};
        let parts = [
            part("Kit/arm.obj", Obj),
            part("Kit/Arm.STL", Stl),
            part("Kit/arm.3mf", ThreeMf),
            part("Kit/base.stl", Stl),
            part("Kit/supported/arm.stl", Stl),
        ];
        // The 3MF leads; another folder is another part.
        assert_eq!(part_groups(&parts), [vec![2, 1, 0], vec![3], vec![4]]);
    }

    fn asset(rel: &str, sliced: bool, mtime_ms: i64) -> AssetInfo {
        AssetInfo {
            id: printdex_core::AssetId::new(),
            rel_path: rel.into(),
            size: 1,
            sliced,
            mtime_ms,
        }
    }

    #[test]
    fn sliced_assets_render_in_own_group() {
        let assets = [
            asset("K/readme.txt", false, 5),
            asset("K/old.gcode", true, 1),
            asset("K/new.gcode.3mf", true, 9),
            asset("K/photo.png", false, 2),
        ];
        let (others, sliced) = split_assets(&assets);
        let names = |v: &[&AssetInfo]| v.iter().map(|a| a.rel_path.clone()).collect::<Vec<_>>();
        assert_eq!(names(&others), ["K/readme.txt", "K/photo.png"]);
        // Newest first.
        assert_eq!(names(&sliced), ["K/new.gcode.3mf", "K/old.gcode"]);
    }

    #[test]
    fn format_pill_for_sliced() {
        assert_eq!(sliced_pill("K/a.gcode"), "G-code");
        assert_eq!(sliced_pill("K/A.GCODE"), "G-code");
        assert_eq!(sliced_pill("K/a.gcode.3mf"), "Sliced 3MF");
        assert_eq!(sliced_pill("K/a.3mf"), "Sliced 3MF");
    }

    #[test]
    fn part_tiles_fill_the_main_column() {
        for main in [343.0_f32, 420.0, 599.0, 1000.0] {
            let w = tile_width(main);
            let n = ((main + theme::S4) / (w + theme::S4)).floor();
            let row = n * w + (n - 1.0) * theme::S4;
            assert!(w >= TILE_MIN_WIDTH, "{main}: {w}");
            assert!(row <= main && main - row < n, "{main}: {n} × {w} = {row}");
        }
        // Too narrow for even one tile: the minimum, never less.
        assert_eq!(tile_width(40.0), TILE_MIN_WIDTH);
    }
}
