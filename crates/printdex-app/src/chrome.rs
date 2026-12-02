//! The own title bar: moving, resizing, minimising, maximising and closing
//! the window when the system's decorations are off (Settings › Appearance
//! › Title bar). The view lives in `view/titlebar.rs`.

use iced::Task;
use iced::window::{self, Direction};

use crate::app::{App, Message};

#[derive(Clone, Debug)]
pub enum Wx {
    /// Pressed on the bar's empty part. The move starts once the mouse
    /// moves, so a double click still reaches the bar.
    BarPressed,
    BarMoved,
    BarReleased,
    /// Double click on the bar, or the maximise button.
    ToggleMaximize,
    Minimize,
    Close,
    /// Right click on the bar: the window manager's menu.
    SystemMenu,
    /// Pressed on an edge or corner.
    Resize(Direction),
    /// The window's maximised state, asked after each resize.
    Maximized(bool),
}

impl App {
    pub fn on_window(&mut self, msg: Wx) -> Task<Message> {
        match msg {
            Wx::BarPressed => {
                self.bar_pressed = true;
                Task::none()
            }
            Wx::BarMoved if self.bar_pressed => {
                self.bar_pressed = false;
                window::latest().and_then(window::drag)
            }
            Wx::BarMoved => Task::none(),
            Wx::BarReleased => {
                self.bar_pressed = false;
                Task::none()
            }
            Wx::ToggleMaximize => {
                self.bar_pressed = false;
                window::latest().and_then(window::toggle_maximize)
            }
            Wx::Minimize => window::latest().and_then(|id| window::minimize(id, true)),
            Wx::Close => iced::exit(),
            Wx::SystemMenu => window::latest().and_then(window::show_system_menu),
            Wx::Resize(dir) => window::latest().and_then(move |id| window::drag_resize(id, dir)),
            Wx::Maximized(yes) => {
                self.maximized = yes;
                Task::none()
            }
        }
    }

    /// Asks whether the window is maximised (the button shows restore then,
    /// and the resize edges are off).
    pub fn query_maximized(&self) -> Task<Message> {
        if !self.settings.own_title_bar {
            return Task::none();
        }
        window::latest()
            .and_then(window::is_maximized)
            .map(|yes| Message::Window(Wx::Maximized(yes)))
    }

    /// Switches between the own and the system title bar in place (the
    /// window was created with decorations matching the old setting).
    pub fn switch_title_bar(&self) -> Task<Message> {
        window::latest().and_then(window::toggle_decorations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_drag_waits_for_a_move() {
        let mut a = App::new(crate::app::Options::in_memory(std::path::PathBuf::from(
            "/nonexistent",
        )));
        // A move without a press doesn't drag.
        assert_eq!(a.on_window(Wx::BarMoved).units(), 0);
        let _ = a.on_window(Wx::BarPressed);
        assert!(a.bar_pressed);
        // A release before moving (a click, or the first half of a double
        // click) never starts a drag.
        let _ = a.on_window(Wx::BarReleased);
        assert_eq!(a.on_window(Wx::BarMoved).units(), 0);
        // Press and move: one drag.
        let _ = a.on_window(Wx::BarPressed);
        assert!(a.on_window(Wx::BarMoved).units() > 0);
        assert!(!a.bar_pressed);
        assert_eq!(a.on_window(Wx::BarMoved).units(), 0);
    }
}
