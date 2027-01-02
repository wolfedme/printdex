//! Model view: one model's parts, other files and details.

use super::focus::button;
use iced::widget::{Space, column, container, image, row, scrollable, stack, text};
use iced::{Alignment, ContentFit, Element, Length, Padding};
use printdex_core::{
    AssetInfo, Detail, FitState, ModelDetail, ModelKind, PartInfo, PrintableFormat, ThumbFailure,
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

/// Width of the side column (queue, recipe, print log, details).
const SIDE_WIDTH: f32 = 440.0;
/// Below this main-column width the side column goes under the preview.
const STACK_BELOW: f32 = 480.0;
/// Space kept below the log form for its pinned Save row.
const FOOT_ROOM: f32 = 56.0;
/// The preview well never gets shorter than this.
const PREVIEW_MIN: f32 = 340.0;
/// Notes and Files sit side by side from this main-column width.
const PAIR_FROM: f32 = 900.0;
/// A part thumbnail in the preview's strip.
const THUMB_W: f32 = 64.0;
const THUMB_H: f32 = 52.0;
/// The header without extras: padding, crumbs, title row.
const HEADER_BASE: f32 = 2.0 * theme::S5 + 24.0 + theme::S3 + theme::CONTROL_HEIGHT;
/// Windows narrower than this give the model's name its own line.
const TITLE_LINE_BELOW: f32 = 1040.0;
/// The chip row under the title.
const CHIP_ROW: f32 = theme::S3 + 26.0;
/// The caption under the well, with its gap.
const CAPTION_ROW: f32 = theme::S4 + 18.0;
/// The fit line under the caption, with its gap.
const FIT_ROW: f32 = theme::S4 + 18.0;
/// Side gutter of the header, body and status bar; the same as the
/// library's toolbar and grid, so content keeps its left edge.
const GUTTER: f32 = theme::S7;
/// Space between groups in the main column (and between the columns).
const GROUP_GAP: f32 = theme::S8;

/// How the page divides the window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    /// The side column sits under the preview instead of beside it.
    stacked: bool,
    main_width: f32,
    side_width: f32,
    /// Height of the preview well.
    preview_height: f32,
}

/// The page's columns and preview height for a window, given the height
/// of everything above the scrolling body (title bar, header, banners).
/// The preview fills the window's height, so the page's top half is the
/// model and how to print it; it never shrinks below [`PREVIEW_MIN`].
fn layout(window: iced::Size, chrome: f32) -> Layout {
    let content = (window.width - theme::SIDEBAR_WIDTH - 1.0 - 2.0 * GUTTER).max(1.0);
    let beside = content - SIDE_WIDTH - GROUP_GAP;
    let stacked = beside < STACK_BELOW;
    let main_width = if stacked { content } else { beside };
    let side_width = if stacked { content } else { SIDE_WIDTH };
    // Body: window less chrome, status bar and the two hairlines; then
    // the body's padding, the pane's padding and the caption.
    let body = window.height - chrome - theme::STATUSBAR_HEIGHT - 2.0;
    let fill = body - 2.0 * GROUP_GAP - 2.0 * theme::S5 - CAPTION_ROW;
    let mut preview_height = fill;
    if stacked {
        // Leave the side column in sight under a narrow preview.
        preview_height = preview_height.min(main_width * 0.75);
    }
    Layout {
        stacked,
        main_width,
        side_width,
        preview_height: preview_height.max(PREVIEW_MIN).floor(),
    }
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

/// "Fits MK4, Ender · partly fits Mini · too big for Voron", or "Fits all
/// your printers"; `None` when no printer has a verdict.
fn fit_line(fit: &[(printdex_core::PrinterId, String, FitState)]) -> Option<String> {
    let names = |state: FitState| -> Vec<&str> {
        fit.iter()
            .filter(|(_, _, s)| *s == state)
            .map(|(_, n, _)| n.as_str())
            .collect()
    };
    if !fit.is_empty() && fit.iter().all(|(_, _, s)| *s == FitState::Fits) {
        return Some(t("model-fit-all"));
    }
    let mut segments = Vec::new();
    for (state, key) in [
        (FitState::Fits, "model-fit-fits"),
        (FitState::Partly, "model-fit-partly"),
        (FitState::TooBig, "model-fit-too-big"),
    ] {
        // The group that leads the line starts a sentence.
        let key = if segments.is_empty() {
            format!("{key}-lead")
        } else {
            key.to_owned()
        };
        let names = names(state);
        if !names.is_empty() {
            segments.push(t_args(&key, &[("names", Arg::str(names.join(", ")))]));
        }
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join(&t("model-fit-sep")))
}

/// "Too big for MK4, Mini" for a part, when some printer can't take it.
/// Only with several parts: a lone part's verdict is the model's fit line.
fn part_note(pt: &PartInfo, several_parts: bool) -> Option<String> {
    (several_parts && !pt.too_big_for.is_empty()).then(|| {
        t_args(
            "model-part-too-big",
            &[("names", Arg::str(pt.too_big_for.join(", ")))],
        )
    })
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
/// `width` × `height` is the room the still picture may take, so it is
/// never clipped.
fn preview_well<'a>(
    app: &'a App,
    p: Palette,
    pt: &PartInfo,
    width: f32,
    height: f32,
) -> (Element<'a, Message>, bool) {
    let thumb = |label: Option<String>| -> Element<'a, Message> {
        let picture = preview::preview(
            app,
            p,
            ThumbTarget::Part(pt.id),
            Look::still(width, height - 2.0 * theme::S9).labelled(),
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
            Look::still(width, height - 2.0 * theme::S9),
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
    let actions = row![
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
    .align_y(Alignment::Center);
    // In the smallest windows the name gets a line of its own; beside the
    // actions only its first letters would be left.
    let own_line = app.window.width < TITLE_LINE_BELOW;
    let head: Element<'a, Message> = if own_line {
        column![title(p, d, favourite), actions]
            .spacing(theme::S3)
            .into()
    } else {
        row![title(p, d, favourite), actions]
            .spacing(theme::S4)
            .align_y(Alignment::Center)
            .into()
    };
    let header = container(
        column![
            crumbs,
            head,
            organize::header_row(&app.org, &app.motion, p, d.id),
        ]
        .spacing(theme::S3),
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
    // Banners and open editors make the header taller; the page then
    // scrolls a little rather than the preview guessing their height.
    let title_bar = if app.settings.own_title_bar {
        super::titlebar::HEIGHT
    } else {
        0.0
    };
    let fit_row = if fit_line(&d.fit).is_some() {
        FIT_ROW
    } else {
        0.0
    };
    let title_line = if own_line {
        theme::S3 + theme::CONTROL_HEIGHT
    } else {
        0.0
    };
    let lay = layout(
        app.window,
        title_bar + HEADER_BASE + CHIP_ROW + fit_row + title_line,
    );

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
        parts.extend(part_note(pt, d.parts.len() > 1));
        parts.join(" · ")
    });
    let fit_text = fit_line(&d.fit);
    let picture_w = (lay.main_width - 2.0 * theme::S5 - 2.0 * theme::S9).max(1.0);
    let (well, three_d) = match current {
        Some(pt) => preview_well(app, p, pt, picture_w, lay.preview_height),
        None => (icons::placeholder().into(), false),
    };
    let tray = current.map_or_else(Default::default, |pt| part_material(app, pt));
    let groups = part_groups(&d.parts);
    // Several parts: thumbnails along the bottom of the well. One part
    // needs no picker.
    let well: Element<'a, Message> = if groups.len() > 1 {
        stack![
            container(well)
                .padding(if three_d { theme::S2 } else { theme::S9 })
                .center_x(Length::Fill)
                .height(Length::Fill),
            container(part_strip(app, p, &d.parts, &groups, part))
                .padding(theme::S4)
                .align_bottom(Length::Fill),
        ]
        .into()
    } else {
        container(well)
            .padding(if three_d { theme::S2 } else { theme::S9 })
            .center_x(Length::Fill)
            .into()
    };
    let mut caption_row = row![
        text(caption)
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_3)
            .width(Length::Fill),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if let Some(pills) = format_pills(p, &d.parts, &groups, part) {
        caption_row = caption_row.push(pills);
    }
    let mut preview_col = column![
        container(well)
            .height(lay.preview_height)
            .width(Length::Fill)
            .style(move |_| p.material_well(tray)),
        caption_row,
    ]
    .spacing(theme::S4);
    if let Some(line) = fit_text {
        preview_col = preview_col.push(
            text(line)
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .color(p.n.ink_2),
        );
    }
    let preview = container(preview_col)
        .padding(theme::S5)
        .style(move |_| p.pane(false, false));

    // Notes and the model's other files, side by side when there's room.
    let notes = organize::notes(&app.org, p, d.id, super::sync::notes_device(app, d.id));
    let files = files_pane(app, p, &d.assets);
    let lower: Element<'a, Message> = match files {
        Some(files) if lay.main_width >= PAIR_FROM => row![
            container(notes).width(Length::FillPortion(1)),
            container(files).width(Length::FillPortion(1)),
        ]
        .spacing(GROUP_GAP)
        .into(),
        Some(files) => column![notes, files].spacing(GROUP_GAP).into(),
        None => notes,
    };
    let mut below = column![lower].spacing(GROUP_GAP);
    if let Some(e) = super::sync::edited_elsewhere(app, p, d.id) {
        below = below.push(e);
    }

    // Side column: queue, recipe, print log, then the facts in one line.
    let kind = match d.kind {
        ModelKind::Folder => t("model-kind-folder"),
        ModelKind::SingleFile => t("model-kind-file"),
    };
    let folder = if d.kind == ModelKind::Folder {
        d.rel_path.clone()
    } else {
        parent_path(&d.rel_path).to_owned()
    };
    // The facts wrap between items, never inside one.
    let mut details = row![].spacing(theme::S3);
    for (i, fact) in details_facts(&lib_name, &folder, &kind, &date(d.created_at))
        .into_iter()
        .enumerate()
    {
        let mut item = row![].spacing(theme::S3);
        if i > 0 {
            item = item.push(text("·").size(theme::SIZE_DATA).color(p.n.ink_3));
        }
        details = details.push(
            item.push(
                text(fact)
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_3)
                    .wrapping(text::Wrapping::None),
            ),
        );
    }
    let details = details.wrap().vertical_spacing(theme::S2);
    let data = app
        .org
        .data
        .as_ref()
        .filter(|(id, _)| *id == d.id)
        .map(|(_, data)| data);
    let side_w = lay.side_width;
    let mut side = column![].spacing(theme::S6).width(side_w);
    side = match (&app.prints.form, data) {
        // Room under the form for the pinned Save row.
        (Some(f), _) => side
            .push(prints::form(app, p, f))
            .push(Space::new().height(FOOT_ROOM)),
        (None, Some(data)) => {
            // What is planned, then the core loop: how to print it, how
            // it went.
            if let Some(item) = app.page_entry() {
                side = side.push(super::queue_popover::side_strip(p, item));
            }
            side = side.push(prints::recipe_card(p, data, app.prints.suggestion.as_ref()));
            // The log stays in sight next to the recipe; what Printdex can
            // work out about the model comes after what you know.
            side.push(prints::print_log(app, p, data))
                .push(super::ai::advice(app, p, d.id, data))
                .push(details)
        }
        (None, None) => side.push(details),
    };
    // As the log form leaves, the column it covered fades back (170ms,
    // faster than the form came in).
    let side = super::anim::veil(side, p.t.ground, 1.0 - app.motion.appear(Cue::PanelOut));

    let content: Element<'a, Message> = if lay.stacked {
        // With Log a print open, the form comes first so it is in view.
        if app.prints.form.is_some() {
            column![side, preview, below].spacing(GROUP_GAP).into()
        } else {
            column![preview, side, below].spacing(GROUP_GAP).into()
        }
    } else {
        row![
            column![preview, below]
                .spacing(GROUP_GAP)
                .width(Length::Fill),
            side,
        ]
        .spacing(GROUP_GAP)
        .into()
    };
    let body = scrollable(container(content).padding([GROUP_GAP, GUTTER]))
        .height(Length::Fill)
        .direction(super::widgets::slim())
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
                Some(f) => container(container(prints::form_foot(app, p, f)).width(lay.side_width))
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
                    .width(lay.side_width),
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

/// The part thumbnails along the bottom of the preview well, one per part
/// (a part saved in several formats is one thumbnail). The selected one
/// has the accent ring; the name shows on hover. Many parts scroll
/// sideways.
fn part_strip<'a>(
    app: &App,
    p: Palette,
    parts: &[PartInfo],
    groups: &[Vec<usize>],
    current: usize,
) -> Element<'a, Message> {
    let mut thumbs = row![].spacing(theme::S3);
    for members in groups {
        let shown = members
            .iter()
            .copied()
            .find(|&i| i == current)
            .or_else(|| members.first().copied())
            .unwrap_or(0);
        let Some(pt) = parts.get(shown) else { continue };
        let selected = app.motion.part(shown, current);
        let tray = part_material(app, pt);
        let name = match part_note(pt, parts.len() > 1) {
            Some(note) => format!("{}\n{note}", file_name(&pt.rel_path)),
            None => file_name(&pt.rel_path).to_owned(),
        };
        let thumb = button(
            container(preview::preview(
                app,
                p,
                ThumbTarget::Part(pt.id),
                Look::still(THUMB_W - 2.0 * theme::S2, THUMB_H - 2.0 * theme::S2),
            ))
            .padding(theme::S2)
            .width(THUMB_W)
            .height(THUMB_H)
            .center_x(THUMB_W)
            .style(move |_| {
                let mut s = p.part_tile(selected, false);
                s.background = p.material_well(tray).background;
                s
            }),
        )
        .padding(0)
        .style(move |_, _| p.bare())
        .radius(theme::RADIUS_WELL)
        .on_press(Message::SelectPart(shown));
        thumbs = thumbs.push(iced::widget::tooltip(
            thumb,
            container(text(name).size(theme::SIZE_CAPTION))
                .padding([3.0, theme::S3])
                .style(move |_| p.tooltip()),
            iced::widget::tooltip::Position::Top,
        ));
    }
    let n = groups.len() as u64;
    let count = container(
        text(t_args(
            "model-parts-count",
            &[("count", Arg::count(n)), ("n", Arg::str(group(n)))],
        ))
        .size(theme::SIZE_DATA)
        .font(theme::FONT_DATA)
        .color(p.n.ink_2)
        .wrapping(text::Wrapping::None),
    )
    .padding([2.0, theme::S3])
    .style(move |_| p.chip());
    row![
        container(
            scrollable(thumbs)
                .direction(scrollable::Direction::Horizontal(
                    scrollable::Scrollbar::new().width(4).scroller_width(4),
                ))
                .spacing(theme::S2)
                .style(move |_, status| p.scrollbar(status)),
        )
        .max_width((THUMB_W + theme::S3) * n as f32),
        count,
    ]
    .spacing(theme::S4)
    .align_y(Alignment::End)
    .into()
}

/// When the selected part is saved in several formats, a pill per format
/// (the selected one shows in the preview).
fn format_pills<'a>(
    p: Palette,
    parts: &[PartInfo],
    groups: &[Vec<usize>],
    current: usize,
) -> Option<Element<'a, Message>> {
    let members = groups.iter().find(|m| m.contains(&current))?;
    if members.len() < 2 {
        return None;
    }
    let mut pills = row![].spacing(theme::S1);
    for &i in members {
        let Some(m) = parts.get(i) else { continue };
        let active = i == current;
        pills = pills.push(
            button(
                text(format_label(m.format))
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA),
            )
            .padding([1.0, theme::S3])
            .style(move |_, status| p.segment(active, status))
            .on_press(Message::SelectPart(i)),
        );
    }
    Some(pills.into())
}

/// "Projekte", "/Deko/Spiele", "Single file", "Added 19 Dec 2026".
fn details_facts(library: &str, folder: &str, kind: &str, added: &str) -> Vec<String> {
    let added = t_args(
        "model-detail-added-on",
        &[("date", Arg::str(added.to_owned()))],
    );
    [
        library.to_owned(),
        format!("/{folder}"),
        kind.to_owned(),
        added,
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect()
}

/// One pane for the model's other files: sliced ones first (newest
/// first), then the rest. None when there are none.
fn files_pane<'a>(
    app: &'a App,
    p: Palette,
    assets: &'a [AssetInfo],
) -> Option<Element<'a, Message>> {
    let (others, sliced) = split_assets(assets);
    if others.is_empty() && sliced.is_empty() {
        return None;
    }
    let now = crate::format::now_ms();
    let mut rows = column![].spacing(0);
    let mut first = true;
    for a in &sliced {
        if !first {
            rows = rows.push(widgets::hairline(p));
        }
        first = false;
        rows = rows.push(sliced_row(app, p, a, now));
    }
    for a in &others {
        if !first {
            rows = rows.push(widgets::hairline(p));
        }
        first = false;
        rows = rows.push(asset_row(app, p, &a.rel_path, a.size));
    }
    let n = (others.len() + sliced.len()) as u64;
    // Heading inside the pane, like Notes beside it.
    Some(
        container(
            column![widgets::section(p, t("model-files"), Some(group(n))), rows].spacing(theme::S2),
        )
        .padding(theme::S6)
        .width(Length::Fill)
        .style(move |_| p.pane(false, false))
        .into(),
    )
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
            fit: None,
            too_big_for: vec![],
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

    #[test]
    fn model_fit_line_text() {
        use printdex_core::PrinterId;
        let row = |n: &str, s| (PrinterId::new(), n.to_owned(), s);
        // Nothing judged, or no printers: hidden.
        assert_eq!(fit_line(&[]), None);
        assert_eq!(fit_line(&[row("MK4", FitState::Unknown)]), None);
        // Every printer takes it.
        let all = [row("MK4", FitState::Fits), row("Mini", FitState::Fits)];
        assert_eq!(fit_line(&all).as_deref(), Some("Fits all your printers"));
        // All three groups, in order, unknown ones left out.
        let mixed = [
            row("MK4", FitState::Fits),
            row("Ender", FitState::Fits),
            row("Mini", FitState::Partly),
            row("Voron", FitState::TooBig),
            row("Old", FitState::Unknown),
        ];
        assert_eq!(
            fit_line(&mixed).as_deref(),
            Some("Fits MK4, Ender · partly fits Mini · too big for Voron")
        );
        // The first group leads with its own capitalised key.
        let two = [
            row("Mini", FitState::Partly),
            row("Voron", FitState::TooBig),
        ];
        assert_eq!(
            fit_line(&two).as_deref(),
            Some("Partly fits Mini · too big for Voron")
        );
        // One that fits and an unknown one is not "all".
        let some = [row("MK4", FitState::Fits), row("Old", FitState::Unknown)];
        assert_eq!(fit_line(&some).as_deref(), Some("Fits MK4"));
    }

    #[test]
    fn part_note_names_printers_it_is_too_big_for() {
        let mut pt = PartInfo {
            id: printdex_core::PartId::new(),
            rel_path: "a.stl".into(),
            format: PrintableFormat::Stl,
            size: 1,
            dims: None,
            triangles: None,
            material: None,
            fit: None,
            too_big_for: vec![],
        };
        assert_eq!(part_note(&pt, true), None);
        pt.too_big_for = vec!["MK4".into(), "Mini".into()];
        assert_eq!(
            part_note(&pt, true).as_deref(),
            Some("Too big for MK4, Mini")
        );
        // A single-part model leaves it to the fit line.
        assert_eq!(part_note(&pt, false), None);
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
    fn layout_wide_fills_height() {
        let l = layout(iced::Size::new(2556.0, 1345.0), 120.0);
        assert!(!l.stacked);
        assert_eq!(l.side_width, SIDE_WIDTH);
        assert!(l.preview_height > 900.0, "{l:?}");
        // The preview pane and its caption fit in the body exactly.
        let used = 120.0
            + theme::STATUSBAR_HEIGHT
            + 2.0
            + 2.0 * GROUP_GAP
            + 2.0 * theme::S5
            + CAPTION_ROW
            + l.preview_height;
        assert!((1345.0 - used).abs() < 1.0, "{used}");
    }

    #[test]
    fn layout_small_window_keeps_min_preview() {
        let l = layout(iced::Size::new(1280.0, 540.0), 120.0);
        assert!(!l.stacked);
        assert_eq!(l.preview_height, PREVIEW_MIN);
    }

    #[test]
    fn layout_narrow_stacks() {
        let l = layout(iced::Size::new(1100.0, 900.0), 120.0);
        assert!(l.stacked, "{l:?}");
        assert_eq!(l.side_width, l.main_width);
        // The side column stays in reach under the preview.
        assert!(l.preview_height <= l.main_width * 0.75 + 1.0);
        let wide = layout(iced::Size::new(1240.0, 900.0), 120.0);
        assert!(!wide.stacked, "{wide:?}");
    }

    #[test]
    fn details_facts_in_order() {
        assert_eq!(
            details_facts("Projekte", "Deko/Spiele", "Single file", "19 Dec 2026"),
            [
                "Projekte",
                "/Deko/Spiele",
                "Single file",
                "Added 19 Dec 2026"
            ]
        );
    }
}
