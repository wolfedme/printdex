//! Small pieces shared by several views.

use super::anim::Slide;
use super::focus::button;
use iced::widget::{Space, container, pick_list, row, scrollable, stack, text};
use iced::{Alignment, Element, Length, Padding};

use crate::app::Message;
use crate::format::civil_date;
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};

/// "3 Oct 2026" for unix milliseconds.
pub fn date(unix_ms: i64) -> String {
    let (year, month, day) = civil_date(unix_ms);
    let month = match month {
        1 => t("month-1"),
        2 => t("month-2"),
        3 => t("month-3"),
        4 => t("month-4"),
        5 => t("month-5"),
        6 => t("month-6"),
        7 => t("month-7"),
        8 => t("month-8"),
        9 => t("month-9"),
        10 => t("month-10"),
        11 => t("month-11"),
        _ => t("month-12"),
    };
    t_args(
        "date-short",
        &[
            ("day", Arg::str(day.to_string())),
            ("month", Arg::str(month)),
            ("year", Arg::str(year.to_string())),
        ],
    )
}

/// Button with an icon and a label, in one of the button styles.
pub fn icon_button<'a>(
    p: Palette,
    icon: Icon,
    label: String,
    style: fn(&Palette, iced::widget::button::Status) -> iced::widget::button::Style,
    on_press: Option<Message>,
) -> Element<'a, Message> {
    let idle = if on_press.is_some() {
        iced::widget::button::Status::Active
    } else {
        iced::widget::button::Status::Disabled
    };
    let fg = p.button_icon(&style(&p, idle));
    button(
        row![
            icons::icon(icon, theme::ICON, fg),
            text(label).size(theme::SIZE_BODY),
        ]
        .spacing(theme::ICON_GAP)
        .align_y(Alignment::Center),
    )
    .height(theme::CONTROL_HEIGHT)
    .padding([8.0, theme::S5])
    .style(move |_, status| style(&p, status))
    .on_press_maybe(on_press)
    .into()
}

/// Wraps a control in the app's tooltip, shown below it. Used where a
/// label is dropped for space, so the name is still one hover away.
pub fn with_tip<'a>(
    p: Palette,
    content: impl Into<Element<'a, Message>>,
    label: String,
) -> Element<'a, Message> {
    tip_at(p, content, label, iced::widget::tooltip::Position::Bottom)
}

/// [`with_tip`] beside the control, for rows in a list: below, it would
/// cover the next row.
pub fn with_side_tip<'a>(
    p: Palette,
    content: impl Into<Element<'a, Message>>,
    label: String,
) -> Element<'a, Message> {
    tip_at(p, content, label, iced::widget::tooltip::Position::Right)
}

fn tip_at<'a>(
    p: Palette,
    content: impl Into<Element<'a, Message>>,
    label: String,
    at: iced::widget::tooltip::Position,
) -> Element<'a, Message> {
    iced::widget::tooltip(
        content,
        container(text(label).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_| p.tooltip()),
        at,
    )
    .gap(theme::S2)
    .into()
}

/// The page's vertical scrollbar: slim, and clear of the window edge.
pub fn slim() -> scrollable::Direction {
    scrollable::Direction::Vertical(
        scrollable::Scrollbar::new()
            .width(6)
            .scroller_width(6)
            .margin(2),
    )
}

/// Room a [`pick`] keeps free at its right end for the chevron.
const PICK_HANDLE: f32 = theme::S4 + theme::ICON_DENSE + theme::S3;

/// A pick list as every other menu button: the same chevron, a hairline
/// and the app's menu. `tall` px is its height, `width` its width.
pub fn pick<'a, T, L, V>(
    p: Palette,
    options: L,
    selected: Option<V>,
    (tall, width): (f32, Length),
    placeholder: Option<String>,
    on_pick: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message>
where
    T: ToString + PartialEq + Clone + 'a,
    L: std::borrow::Borrow<[T]> + 'a,
    V: std::borrow::Borrow<T> + 'a,
{
    // 13px text in iced's default 1.3 line.
    let line = theme::SIZE_BODY * 1.3;
    let pad = ((tall - line) / 2.0).max(0.0);
    let mut list = pick_list(options, selected, on_pick)
        .handle(pick_list::Handle::None)
        .width(width)
        .text_size(theme::SIZE_BODY)
        .text_line_height(iced::Pixels(line))
        .padding(Padding {
            top: pad,
            bottom: pad,
            left: theme::S4 + theme::S1,
            right: PICK_HANDLE,
        })
        .style(move |_, status| p.pick(status))
        .menu_style(move |_| p.pick_menu());
    if let Some(words) = placeholder {
        list = list.placeholder(words);
    }
    stack![
        list,
        container(icons::icon(Icon::ChevronDown, theme::ICON_DENSE, p.n.ink_2))
            .padding(Padding {
                right: theme::S4,
                ..Padding::ZERO
            })
            .align_right(Length::Fill)
            .center_y(Length::Fill),
    ]
    .into()
}

/// A key's name as a small cap: "Esc", "Ctrl ,".
pub fn key<'a>(p: Palette, name: &'static str) -> Element<'a, Message> {
    container(
        text(name)
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(p.n.ink_2)
            .wrapping(text::Wrapping::None),
    )
    .padding([1.0, 5.0])
    .style(move |_| p.key_cap())
    .into()
}

/// A round count in a status colour (spools to reorder, tasks due).
pub fn count_badge<'a>(n: usize, ink: iced::Color, wash: iced::Color) -> Element<'a, Message> {
    container(
        text(n.to_string())
            .size(theme::SIZE_DATA)
            .font(theme::FONT_DATA)
            .color(ink),
    )
    .padding([0.0, theme::S3])
    .style(move |_| container::Style {
        background: Some(wash.into()),
        border: iced::Border {
            radius: theme::RADIUS_CHIP.into(),
            ..iced::Border::default()
        },
        ..container::Style::default()
    })
    .into()
}

/// Section heading with an optional caption after it.
pub fn section<'a>(p: Palette, title: String, caption: Option<String>) -> Element<'a, Message> {
    let mut r = row![
        text(title)
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink)
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    if let Some(c) = caption {
        r = r.push(text(c).size(theme::SIZE_CAPTION).color(p.n.ink_3));
    }
    r.into()
}

/// Horizontal hairline.
pub fn hairline<'a>(p: Palette) -> Element<'a, Message> {
    container(Space::new().width(Length::Fill).height(1))
        .style(move |_| p.hairline())
        .into()
}

/// The bar at the top of a page (Print queue, Filament, Printers): the
/// shared 20px gutter and one control-tall row, so the title sits at the
/// same place and the bar keeps its height whether or not the page has a
/// control in it yet.
pub fn page_bar<'a>(content: iced::widget::Row<'a, Message>, p: Palette) -> Element<'a, Message> {
    container(
        content
            .height(theme::CONTROL_HEIGHT)
            .align_y(Alignment::Center),
    )
    .padding([theme::S5, theme::S7])
    .width(Length::Fill)
    .style(move |_| p.bar())
    .into()
}

/// A segmented control: one button per option, the active one washed.
/// The wash is one indicator that slides to the picked segment.
#[track_caller]
pub fn segmented<'a, T: Copy + PartialEq + 'a>(
    p: Palette,
    options: &[(T, Option<Icon>, Option<String>)],
    active: T,
    on_pick: impl Fn(T) -> Message + 'a,
) -> Element<'a, Message> {
    let mut r = row![].spacing(theme::S1);
    let index = options.iter().position(|(v, _, _)| *v == active);
    for (value, icon, label) in options.iter().cloned() {
        let is_active = value == active;
        let color = if is_active { p.t.accent_ink } else { p.n.ink_2 };
        let mut content = row![].spacing(theme::S3).align_y(Alignment::Center);
        if let Some(i) = icon {
            content = content.push(icons::icon(i, theme::ICON, color));
        }
        if let Some(l) = label {
            content = content.push(text(l).size(theme::SIZE_BODY));
        }
        r = r.push(
            button(container(content).center_y(Length::Fill))
                .height(theme::CONTROL_HEIGHT - 6.0)
                .padding([0.0, theme::S4])
                .style(move |_, status| p.segment_over_indicator(is_active, status))
                .radius(theme::RADIUS_CONTROL - 3.0)
                .on_press(on_pick(value)),
        );
    }
    container(Slide::new(r, index, p.segment_indicator()))
        .padding(2)
        .height(theme::CONTROL_HEIGHT)
        .style(move |_| p.segmented())
        .into()
}

/// An icon-only ghost button with its label as a tooltip.
pub fn ghost_icon<'a>(p: Palette, icon: Icon, label: String, msg: Message) -> Element<'a, Message> {
    iced::widget::tooltip(
        button(icons::icon(icon, theme::ICON_DENSE, p.n.ink_2))
            .padding([5.0, theme::S3])
            .style(move |_, status| p.button_ghost(status))
            .on_press(msg),
        container(text(label).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_| p.tooltip()),
        iced::widget::tooltip::Position::Top,
    )
    .into()
}

/// "Library › Folder › Folder" with every segment a link to that scope.
/// `path` is a folder relative to the library root ("" for the root).
pub fn crumbs<'a>(
    p: Palette,
    library: printdex_core::LibraryId,
    library_name: String,
    path: &str,
) -> Element<'a, Message> {
    use printdex_core::Scope;
    let link = move |label: String, scope: Scope| {
        button(text(label).size(theme::SIZE_CAPTION))
            .padding([1.0, theme::S2])
            .style(move |_, status| p.button_ghost(status))
            .on_press(Message::SelectScope(scope))
    };
    let mut r = row![
        icons::icon(Icon::Folder, theme::ICON_DENSE, p.n.ink_3),
        link(library_name, Scope::Library(library)),
    ]
    .spacing(theme::S1)
    .align_y(Alignment::Center);
    let mut end = 0;
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        end = path[end..].find(seg).map_or(end, |i| end + i) + seg.len();
        r = r
            .push(icons::icon(Icon::Chevron, theme::ICON_CHIP, p.n.ink_3))
            .push(link(
                seg.to_owned(),
                Scope::Folder(library, path[..end].to_owned()),
            ));
    }
    r.into()
}

/// The way back from a screen above the library: "‹ All models".
pub fn back_button<'a>(p: Palette, label: String) -> Element<'a, Message> {
    with_tip(
        p,
        button(
            row![
                icons::icon(Icon::ChevronLeft, theme::ICON_DENSE, p.n.ink_2),
                text(label).size(theme::SIZE_CAPTION),
            ]
            .spacing(theme::S2)
            .align_y(Alignment::Center),
        )
        .padding([3.0, theme::S3])
        .style(move |_, status| p.button_ghost(status))
        .on_press(Message::Back),
        t("model-back-tip"),
    )
}

/// An empty state alone on a screen: centred both ways in the content
/// pane under the toolbar, with room at the sides on narrow windows.
pub fn centered_empty<'a>(content: Element<'a, Message>) -> Element<'a, Message> {
    container(content)
        .padding([theme::S7, theme::S8])
        .center(Length::Fill)
        .into()
}
