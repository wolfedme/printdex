//! The own title bar (Settings › Appearance › Title bar): the sidebar and
//! the content reach up to the window's top edge, the empty part moves the
//! window, and the controls sit at the right. Edges resize the window,
//! since the system's frame is gone.

use iced::widget::{Space, button, column, container, image, mouse_area, row, stack, text};
use iced::window::Direction;
use iced::{Alignment, Element, Length, mouse};

use crate::app::{App, Message};
use crate::chrome::Wx;
use crate::i18n::t;
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};

pub const HEIGHT: f32 = 34.0;
/// Width of the grab strip along each edge.
const EDGE: f32 = 5.0;
const CONTROL_WIDTH: f32 = 46.0;

pub(super) fn logo() -> image::Handle {
    image::Handle::from_bytes(
        include_bytes!("../../../../packaging/icons/printdex-256.png").as_slice(),
    )
}

/// Makes `content` move the window: drag to move, double click to
/// maximise, right click for the window menu.
fn grab<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    mouse_area(content)
        .on_press(Message::Window(Wx::BarPressed))
        .on_move(|_| Message::Window(Wx::BarMoved))
        .on_release(Message::Window(Wx::BarReleased))
        .on_double_click(Message::Window(Wx::ToggleMaximize))
        .on_right_press(Message::Window(Wx::SystemMenu))
        .into()
}

fn control<'a>(p: Palette, icon: Icon, label: String, close: bool, wx: Wx) -> Element<'a, Message> {
    iced::widget::tooltip(
        button(container(icons::icon(icon, 14.0, p.n.ink_2)).center(Length::Fill))
            .width(CONTROL_WIDTH)
            .height(HEIGHT)
            .padding(0)
            .style(move |_, status| p.window_control(close, status))
            .on_press(Message::Window(wx)),
        container(text(label).size(theme::SIZE_CAPTION))
            .padding([3.0, theme::S3])
            .style(move |_| p.tooltip()),
        iced::widget::tooltip::Position::Bottom,
    )
    .into()
}

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let brand = row![
        image(logo()).width(16).height(16),
        text(t("app-title"))
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_STRONG)
            .color(p.n.on_rail),
    ]
    .spacing(theme::S4)
    .align_y(Alignment::Center);
    let left = grab(
        container(brand)
            .width(theme::SIDEBAR_WIDTH)
            .height(HEIGHT)
            .padding([0.0, theme::S7])
            .align_y(Alignment::Center)
            .style(move |_| p.rail()),
    );
    let (max_icon, max_label) = if app.maximized {
        (Icon::Restore, t("window-restore"))
    } else {
        (Icon::Maximize, t("window-maximize"))
    };
    let controls = row![
        control(p, Icon::Minimize, t("window-minimize"), false, Wx::Minimize),
        control(p, max_icon, max_label, false, Wx::ToggleMaximize),
        control(p, Icon::Close, t("window-close"), true, Wx::Close),
    ];
    let right = column![
        row![
            grab(Space::new().width(Length::Fill).height(HEIGHT)),
            controls
        ]
        .height(HEIGHT),
        container(Space::new().width(Length::Fill).height(1)).style(move |_| p.hairline()),
    ];
    row![
        left,
        container(Space::new().width(1).height(HEIGHT + 1.0)).style(move |_| p.hairline()),
        container(right).style(move |_| p.bar()),
    ]
    .height(HEIGHT + 1.0)
    .into()
}

/// Invisible strips along the edges and corners that resize the window.
/// Nothing while maximised.
pub fn resize_edges<'a>(app: &App) -> Option<Element<'a, Message>> {
    if app.maximized {
        return None;
    }
    let edge = |w: Length, h: Length, dir: Direction, cursor: mouse::Interaction| {
        mouse_area(Space::new().width(w).height(h))
            .on_press(Message::Window(Wx::Resize(dir)))
            .interaction(cursor)
    };
    let corner = |dir, cursor| edge(Length::Fixed(EDGE * 2.0), Length::Fixed(EDGE), dir, cursor);
    use mouse::Interaction as I;
    let top = row![
        corner(Direction::NorthWest, I::ResizingDiagonallyDown),
        edge(
            Length::Fill,
            Length::Fixed(EDGE),
            Direction::North,
            I::ResizingVertically
        ),
        corner(Direction::NorthEast, I::ResizingDiagonallyUp),
    ];
    let bottom = row![
        corner(Direction::SouthWest, I::ResizingDiagonallyUp),
        edge(
            Length::Fill,
            Length::Fixed(EDGE),
            Direction::South,
            I::ResizingVertically
        ),
        corner(Direction::SouthEast, I::ResizingDiagonallyDown),
    ];
    let middle = row![
        edge(
            Length::Fixed(EDGE),
            Length::Fill,
            Direction::West,
            I::ResizingHorizontally
        ),
        Space::new().width(Length::Fill).height(Length::Fill),
        edge(
            Length::Fixed(EDGE),
            Length::Fill,
            Direction::East,
            I::ResizingHorizontally
        ),
    ]
    .height(Length::Fill);
    Some(stack![column![top, middle, bottom]].into())
}
