//! A button with a menu that drops down over the content below it, so
//! opening it never pushes the layout around. The menu's right edge lines
//! up with the button's; it opens upwards when there is no room below, and
//! when it fits neither way it takes the roomier side at that side's
//! height (a menu that can scroll then scrolls).

use iced::advanced::layout::{self, Layout};
use iced::advanced::overlay;
use iced::advanced::renderer;
use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector, mouse};

/// Space between the button and the menu.
const GAP: f32 = 4.0;
/// Space a menu keeps from the window's edge when it has to shrink.
const MARGIN: f32 = 8.0;

pub struct Dropdown<'a, Message, Theme, Renderer> {
    anchor: Element<'a, Message, Theme, Renderer>,
    menu: Option<Element<'a, Message, Theme, Renderer>>,
    width: f32,
    on_dismiss: Option<Message>,
    drop: f32,
    capture_dismiss: bool,
}

/// `anchor` with `menu` below it while `menu` is `Some`; the menu is laid
/// out `width` wide.
pub fn dropdown<'a, Message, Theme, Renderer>(
    anchor: impl Into<Element<'a, Message, Theme, Renderer>>,
    menu: Option<Element<'a, Message, Theme, Renderer>>,
    width: f32,
) -> Dropdown<'a, Message, Theme, Renderer> {
    Dropdown {
        anchor: anchor.into(),
        menu,
        width,
        on_dismiss: None,
        drop: 0.0,
        capture_dismiss: false,
    }
}

impl<Message, Theme, Renderer> Dropdown<'_, Message, Theme, Renderer> {
    /// Sent on a click outside the menu and the anchor.
    pub fn on_dismiss(mut self, msg: Message) -> Self {
        self.on_dismiss = Some(msg);
        self
    }

    /// The click that dismisses the menu goes no further: it doesn't also
    /// press (or select) what is under it.
    pub fn capture_dismiss(mut self) -> Self {
        self.capture_dismiss = true;
        self
    }

    /// How far the menu still has to drop into place, in px (it arrives
    /// from its button: DESIGN.md "Motion").
    pub fn drop(mut self, px: f32) -> Self {
        self.drop = px;
        self
    }
}

#[expect(
    clippy::indexing_slicing,
    reason = "iced builds this widget's tree from `children()`, so child 0 is always the anchor"
)]
impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for Dropdown<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: renderer::Renderer,
{
    fn children(&self) -> Vec<Tree> {
        let mut c = vec![Tree::new(&self.anchor)];
        if let Some(m) = &self.menu {
            c.push(Tree::new(m));
        }
        c
    }

    fn diff(&self, tree: &mut Tree) {
        match &self.menu {
            Some(m) => tree.diff_children(&[self.anchor.as_widget(), m.as_widget()]),
            None => tree.diff_children(&[self.anchor.as_widget()]),
        }
    }

    fn size(&self) -> Size<Length> {
        self.anchor.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.anchor.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.anchor
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.anchor.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.anchor.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.anchor.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.anchor
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        _renderer: &Renderer,
        _viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        let menu = self.menu.as_mut()?;
        let tree = tree.children.get_mut(1)?;
        let b = layout.bounds();
        Some(overlay::Element::new(Box::new(Menu {
            menu,
            tree,
            anchor: Point::new(b.x + b.width, b.y + b.height + GAP) + translation,
            button: b + translation,
            width: self.width,
            on_dismiss: self.on_dismiss.clone(),
            drop: self.drop,
            capture_dismiss: self.capture_dismiss,
        })))
    }
}

struct Menu<'a, 'b, Message, Theme, Renderer> {
    menu: &'b mut Element<'a, Message, Theme, Renderer>,
    tree: &'b mut Tree,
    /// Top-right corner of the menu.
    anchor: Point,
    /// Where the anchor button is, so its own click isn't a dismissal.
    button: Rectangle,
    width: f32,
    on_dismiss: Option<Message>,
    drop: f32,
    capture_dismiss: bool,
}

impl<Message, Theme, Renderer> Menu<'_, '_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
{
    /// The menu laid out at most `max_height` tall.
    fn lay_out(&mut self, renderer: &Renderer, max_height: f32) -> layout::Node {
        let limits = layout::Limits::new(Size::ZERO, Size::new(self.width, max_height));
        self.menu
            .as_widget_mut()
            .layout(self.tree, renderer, &limits.width(self.width))
    }
}

impl<Message, Theme, Renderer> overlay::Overlay<Message, Theme, Renderer>
    for Menu<'_, '_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: renderer::Renderer,
{
    fn layout(&mut self, renderer: &Renderer, bounds: Size) -> layout::Node {
        let below = (bounds.height - self.anchor.y - MARGIN).max(0.0);
        let above = (self.button.y - GAP - MARGIN).max(0.0);
        let mut node = self.lay_out(renderer, bounds.height);
        let mut h = node.size().height;
        // Below if it fits, else above if it fits there; else on the
        // roomier side, as tall as that side allows (the menu scrolls).
        let up = if h <= below {
            false
        } else if h <= above {
            true
        } else {
            let up = above > below;
            node = self.lay_out(renderer, if up { above } else { below });
            h = node.size().height;
            up
        };
        let w = node.size().width;
        let x = (self.anchor.x - w).clamp(0.0, (bounds.width - w).max(0.0));
        let y = if up {
            self.button.y - GAP - h + self.drop
        } else {
            self.anchor.y - self.drop
        };
        node.move_to(Point::new(x, y.clamp(0.0, (bounds.height - h).max(0.0))))
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
    ) {
        self.menu.as_widget().draw(
            self.tree,
            renderer,
            theme,
            style,
            layout,
            cursor,
            &layout.bounds(),
        );
    }

    fn operate(
        &mut self,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.menu
            .as_widget_mut()
            .operate(self.tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
    ) {
        let bounds = layout.bounds();
        // An unavailable cursor is over a menu opened from this one (the
        // popover's "After…" list): not a click outside.
        if let Event::Mouse(mouse::Event::ButtonPressed(_)) = event
            && let Some(msg) = &self.on_dismiss
            && cursor.position().is_some()
            && !cursor.is_over(bounds)
            && !cursor.is_over(self.button)
        {
            shell.publish(msg.clone());
            if self.capture_dismiss {
                shell.capture_event();
                return;
            }
        }
        self.menu.as_widget_mut().update(
            self.tree, event, layout, cursor, renderer, clipboard, shell, &bounds,
        );
    }

    /// A dropdown inside the menu opens over it.
    fn overlay<'c>(
        &'c mut self,
        layout: Layout<'c>,
        renderer: &Renderer,
    ) -> Option<overlay::Element<'c, Message, Theme, Renderer>> {
        let bounds = layout.bounds();
        self.menu
            .as_widget_mut()
            .overlay(self.tree, layout, renderer, &bounds, Vector::ZERO)
    }

    fn mouse_interaction(
        &self,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.menu.as_widget().mouse_interaction(
            self.tree,
            layout,
            cursor,
            &layout.bounds(),
            renderer,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<Dropdown<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: Clone + 'a,
    Theme: 'a,
    Renderer: renderer::Renderer + 'a,
{
    fn from(d: Dropdown<'a, Message, Theme, Renderer>) -> Self {
        Element::new(d)
    }
}
