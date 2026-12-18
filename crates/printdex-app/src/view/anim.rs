//! Motion that lives in the controls themselves (DESIGN.md "Motion").
//!
//! [`Switch`] and [`Slide`] keep their own little bit of animation state in
//! iced's widget tree, like iced's own text input keeps its caret blink:
//! when the value they are built with changes, they ease from what was on
//! screen to the new value on the next frames and ask for redraws only
//! while they move. They are keyed by the call site that built them, so a
//! control that takes over another one's place in the tree (a different
//! settings section, say) shows its value at once instead of animating
//! from a stranger's.
//!
//! [`veil`] and [`fade_palette`] are the helpers for the moments
//! [`crate::motion::Motion`] drives from `update()`.

use std::cell::Cell;
use std::panic::Location;
use std::time::{Duration, Instant};

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer::{self, Quad};
use iced::advanced::widget::tree::{self, Tree};
use iced::advanced::widget::{Operation, Widget};
use iced::advanced::{Clipboard, Shell, overlay};
use iced::widget::{Space, container, stack, toggler};
use iced::{Background, Border, Color, Element, Event, Length, Rectangle, Size, Vector, mouse};

use crate::app::Message;
use crate::motion::{self, MOVE};
use crate::theme::lerp;

/// Toggle knobs spring across (`ease-pop`).
pub const SWITCH: Duration = Duration::from_millis(220);

thread_local! {
    /// Reduce motion, for the controls built in this frame (set once per
    /// `view()`, like the focus ring colour).
    static REDUCE: Cell<bool> = const { Cell::new(false) };
}

/// Sets Reduce motion for the controls built in this frame.
pub fn set_reduce(reduce: bool) {
    REDUCE.with(|r| r.set(reduce));
}

fn reduce() -> bool {
    REDUCE.with(Cell::get)
}

/// DESIGN.md `ease-pop`: cubic-bezier(0.34, 1.45, 0.64, 1). The only
/// overshoot in the app.
pub fn ease_pop(t: f32) -> f32 {
    motion::cubic_bezier(0.34, 1.45, 0.64, 1.0, t)
}

fn elapsed(start: Instant, now: Instant, total: Duration) -> f32 {
    let total = total.as_secs_f32();
    if total <= 0.0 {
        return 1.0;
    }
    (now.saturating_duration_since(start).as_secs_f32() / total).clamp(0.0, 1.0)
}

fn key_of(location: &'static Location<'static>) -> (&'static str, u32, u32) {
    (location.file(), location.line(), location.column())
}

type Key = (&'static str, u32, u32);

// ---------------------------------------------------------------- Switch

/// A switch whose knob springs across and whose track cross-fades between
/// the off and on colours. Draws like `iced::widget::toggler` with no label.
pub struct Switch<'a> {
    on: bool,
    size: f32,
    on_toggle: Option<Box<dyn Fn(bool) -> Message + 'a>>,
    style: Box<dyn Fn(toggler::Status) -> toggler::Style + 'a>,
    key: Key,
    reduce: bool,
}

struct SwitchState {
    key: Key,
    /// The value on screen, and where the knob was (0 off, 1 on) when it
    /// last started moving.
    shown: bool,
    from: f32,
    start: Option<Instant>,
    now: Instant,
    hovered: bool,
}

impl SwitchState {
    /// Knob position now, `0..=1` (overshoots a little on the way).
    fn knob(&self, reduce: bool) -> f32 {
        let to = if self.shown { 1.0 } else { 0.0 };
        match self.start {
            Some(start) if !reduce => {
                let t = elapsed(start, self.now, SWITCH);
                self.from + (to - self.from) * ease_pop(t)
            }
            _ => to,
        }
    }

    /// How "on" the colours are now, `0..=1`, without overshoot.
    fn tint(&self) -> f32 {
        let to = if self.shown { 1.0 } else { 0.0 };
        match self.start {
            Some(start) => {
                let t = elapsed(start, self.now, motion::QUICK);
                self.from + (to - self.from) * motion::ease_out(t)
            }
            None => to,
        }
    }

    fn moving(&self) -> bool {
        self.start
            .is_some_and(|s| self.now.saturating_duration_since(s) < SWITCH)
    }
}

impl<'a> Switch<'a> {
    #[track_caller]
    pub fn new(on: bool) -> Self {
        Switch {
            on,
            size: 20.0,
            on_toggle: None,
            style: Box::new(|_| toggler::Style {
                background: Background::Color(Color::BLACK),
                background_border_width: 0.0,
                background_border_color: Color::TRANSPARENT,
                foreground: Background::Color(Color::WHITE),
                foreground_border_width: 0.0,
                foreground_border_color: Color::TRANSPARENT,
                text_color: None,
                border_radius: None,
                padding_ratio: 0.1,
            }),
            key: key_of(Location::caller()),
            reduce: reduce(),
        }
    }

    pub fn on_toggle(mut self, f: impl Fn(bool) -> Message + 'a) -> Self {
        self.on_toggle = Some(Box::new(f));
        self
    }

    pub fn on_toggle_maybe(mut self, f: Option<impl Fn(bool) -> Message + 'a>) -> Self {
        self.on_toggle = f.map(|f| Box::new(f) as Box<dyn Fn(bool) -> Message + 'a>);
        self
    }

    pub fn size(mut self, size: impl Into<iced::Pixels>) -> Self {
        self.size = size.into().0;
        self
    }

    pub fn style(
        mut self,
        style: impl Fn(&iced::Theme, toggler::Status) -> toggler::Style + 'a,
    ) -> Self {
        let theme = iced::Theme::Light;
        self.style = Box::new(move |status| style(&theme, status));
        self
    }

    pub fn enabled(&self) -> bool {
        self.on_toggle.is_some()
    }
}

fn color_of(b: Background) -> Color {
    match b {
        Background::Color(c) => c,
        Background::Gradient(_) => Color::TRANSPARENT,
    }
}

impl Widget<Message, iced::Theme, iced::Renderer> for Switch<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SwitchState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SwitchState {
            key: self.key,
            shown: self.on,
            from: if self.on { 1.0 } else { 0.0 },
            start: None,
            now: Instant::now(),
            hovered: false,
        })
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.resolve(
            Length::Shrink,
            Length::Shrink,
            Size::new(2.0 * self.size, self.size),
        ))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<SwitchState>();
        match event {
            Event::Window(iced::window::Event::RedrawRequested(now)) => {
                state.now = *now;
                if state.key != self.key {
                    // Another switch took this place: show its value.
                    state.key = self.key;
                    state.shown = self.on;
                    state.start = None;
                } else if state.shown != self.on {
                    // Start from wherever the knob is (a click during a
                    // move turns it round).
                    state.from = state.knob(self.reduce).clamp(0.0, 1.0);
                    state.shown = self.on;
                    state.start = Some(*now);
                }
                if state.moving() {
                    shell.request_redraw();
                } else {
                    state.start = None;
                }
                let hovered = cursor.is_over(layout.bounds());
                if hovered != state.hovered {
                    state.hovered = hovered;
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let hovered = cursor.is_over(layout.bounds());
                if hovered != state.hovered {
                    state.hovered = hovered;
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if let Some(f) = &self.on_toggle
                    && cursor.is_over(layout.bounds())
                {
                    shell.publish(f(!self.on));
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        if self.on_toggle.is_some() && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<SwitchState>();
        // Before the first frame after a change, show where it was.
        let (knob, tint) = if state.key == self.key {
            (state.knob(self.reduce), state.tint())
        } else {
            let v = if self.on { 1.0 } else { 0.0 };
            (v, v)
        };
        let status = |is_toggled| {
            if self.on_toggle.is_none() {
                toggler::Status::Disabled { is_toggled }
            } else if state.hovered {
                toggler::Status::Hovered { is_toggled }
            } else {
                toggler::Status::Active { is_toggled }
            }
        };
        let (off, on) = ((self.style)(status(false)), (self.style)(status(true)));
        let bounds = layout.bounds();
        let radius = on
            .border_radius
            .unwrap_or_else(|| iced::border::Radius::new(bounds.height / 2.0));
        <iced::Renderer as renderer::Renderer>::fill_quad(
            renderer,
            Quad {
                bounds,
                border: Border {
                    radius,
                    width: on.background_border_width,
                    color: lerp(
                        off.background_border_color,
                        on.background_border_color,
                        tint,
                    ),
                },
                ..Quad::default()
            },
            lerp(color_of(off.background), color_of(on.background), tint),
        );
        let pad = (on.padding_ratio * bounds.height).round();
        let travel = bounds.width - bounds.height;
        let side = bounds.height - 2.0 * pad;
        <iced::Renderer as renderer::Renderer>::fill_quad(
            renderer,
            Quad {
                bounds: Rectangle {
                    x: bounds.x + pad + travel * knob,
                    y: bounds.y + pad,
                    width: side,
                    height: side,
                },
                border: Border {
                    radius,
                    width: on.foreground_border_width,
                    color: lerp(
                        off.foreground_border_color,
                        on.foreground_border_color,
                        tint,
                    ),
                },
                ..Quad::default()
            },
            lerp(color_of(off.foreground), color_of(on.foreground), tint),
        );
    }
}

impl<'a> From<Switch<'a>> for Element<'a, Message> {
    fn from(s: Switch<'a>) -> Self {
        Element::new(s)
    }
}

// ----------------------------------------------------------------- Slide

/// How the indicator of a [`Slide`] looks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Indicator {
    pub fill: Color,
    pub edge: Color,
    pub edge_width: f32,
    pub radius: f32,
}

/// A row of segments with one indicator under the active one that slides
/// to the next active segment (260ms) and takes its colours on the way.
/// The segments themselves draw no active fill.
pub struct Slide<'a> {
    content: Element<'a, Message>,
    active: Option<usize>,
    indicator: Indicator,
    key: Key,
    reduce: bool,
}

struct SlideState {
    key: Key,
    shown: Option<usize>,
    /// Where the indicator was, and how it looked, when it last started
    /// moving (relative to the row).
    from: Option<(Rectangle, Indicator)>,
    start: Option<Instant>,
    now: Instant,
    /// Where it is drawn now (relative), for a turn-around mid-move.
    at: Option<(Rectangle, Indicator)>,
}

impl<'a> Slide<'a> {
    /// `content` is a row whose children are the segments.
    #[track_caller]
    pub fn new(
        content: impl Into<Element<'a, Message>>,
        active: Option<usize>,
        indicator: Indicator,
    ) -> Self {
        Slide {
            content: content.into(),
            active,
            indicator,
            key: key_of(Location::caller()),
            reduce: reduce(),
        }
    }
}

fn lerp_f(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_rect(a: Rectangle, b: Rectangle, t: f32) -> Rectangle {
    Rectangle {
        x: lerp_f(a.x, b.x, t),
        y: lerp_f(a.y, b.y, t),
        width: lerp_f(a.width, b.width, t),
        height: lerp_f(a.height, b.height, t),
    }
}

fn lerp_indicator(a: Indicator, b: Indicator, t: f32) -> Indicator {
    Indicator {
        fill: lerp(a.fill, b.fill, t),
        edge: lerp(a.edge, b.edge, t),
        edge_width: lerp_f(a.edge_width, b.edge_width, t),
        radius: b.radius,
    }
}

fn transparent(i: Indicator) -> Indicator {
    Indicator {
        fill: Color { a: 0.0, ..i.fill },
        edge: Color { a: 0.0, ..i.edge },
        ..i
    }
}

impl Slide<'_> {
    /// The active segment's bounds, relative to the row.
    fn target(&self, layout: Layout<'_>) -> Option<Rectangle> {
        let origin = layout.bounds().position();
        let seg = layout.children().nth(self.active?)?.bounds();
        Some(Rectangle {
            x: seg.x - origin.x,
            y: seg.y - origin.y,
            ..seg
        })
    }

    /// Where the indicator is now and how it looks (relative), or `None`.
    fn current(&self, state: &SlideState, layout: Layout<'_>) -> Option<(Rectangle, Indicator)> {
        let target = self.target(layout);
        let (Some(start), Some((from_rect, from_look))) = (state.start, state.from) else {
            return target.map(|r| (r, self.indicator));
        };
        let duration = if self.reduce { motion::QUICK } else { MOVE };
        let t = motion::ease_out(elapsed(start, state.now, duration));
        match target {
            Some(to) => {
                // Reduce motion: no slide, the colours still fade across.
                let rect = if self.reduce {
                    to
                } else {
                    lerp_rect(from_rect, to, t)
                };
                Some((rect, lerp_indicator(from_look, self.indicator, t)))
            }
            // Nothing active any more: fade out where it was.
            None => Some((
                from_rect,
                lerp_indicator(from_look, transparent(from_look), t),
            )),
        }
    }
}

#[expect(
    clippy::indexing_slicing,
    reason = "iced builds this widget's tree from `children()`, so child 0 is always the content"
)]
impl Widget<Message, iced::Theme, iced::Renderer> for Slide<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SlideState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(SlideState {
            key: self.key,
            shown: self.active,
            from: None,
            start: None,
            now: Instant::now(),
            at: None,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Window(iced::window::Event::RedrawRequested(now)) = event {
            let before = {
                let state = tree.state.downcast_ref::<SlideState>();
                (state.key == self.key && state.shown != self.active)
                    .then_some(state.at)
                    .flatten()
            };
            let state = tree.state.downcast_mut::<SlideState>();
            state.now = *now;
            if state.key != self.key {
                state.key = self.key;
                state.shown = self.active;
                state.start = None;
                state.from = None;
            } else if state.shown != self.active {
                state.shown = self.active;
                // From where it was drawn; a first pick grows out of
                // nothing in place.
                state.from = before.or_else(|| {
                    self.target(layout)
                        .map(|r| (r, transparent(self.indicator)))
                });
                state.start = Some(*now);
            }
            let duration = if self.reduce { motion::QUICK } else { MOVE };
            if state
                .start
                .is_some_and(|s| now.saturating_duration_since(s) < duration)
            {
                shell.request_redraw();
            } else {
                state.start = None;
                state.from = None;
            }
            let at = {
                let state = tree.state.downcast_ref::<SlideState>();
                self.current(state, layout)
            };
            tree.state.downcast_mut::<SlideState>().at = at;
        }
        self.content.as_widget_mut().update(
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
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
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
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<SlideState>();
        let now = if state.key == self.key && state.shown == self.active {
            self.current(state, layout)
        } else {
            // A change not yet seen by a frame: keep showing the old spot.
            state
                .at
                .or_else(|| self.target(layout).map(|r| (r, self.indicator)))
        };
        if let Some((rect, look)) = now {
            let origin = layout.bounds().position();
            <iced::Renderer as renderer::Renderer>::fill_quad(
                renderer,
                Quad {
                    bounds: Rectangle {
                        x: rect.x + origin.x,
                        y: rect.y + origin.y,
                        ..rect
                    },
                    border: Border {
                        color: look.edge,
                        width: look.edge_width,
                        radius: look.radius.into(),
                    },
                    ..Quad::default()
                },
                look.fill,
            );
        }
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a> From<Slide<'a>> for Element<'a, Message> {
    fn from(s: Slide<'a>) -> Self {
        Element::new(s)
    }
}

// ------------------------------------------------------ driven from update

/// `content` under a wash of `color` at `alpha`: fades content in from the
/// colour behind it. Always a stack, so the content keeps its widget state
/// when the wash is gone.
pub fn veil<'a>(
    content: impl Into<Element<'a, Message>>,
    color: Color,
    alpha: f32,
) -> Element<'a, Message> {
    let a = (color.a * alpha).clamp(0.0, 1.0);
    stack![
        content.into(),
        container(Space::new().width(Length::Fill).height(Length::Fill)).style(move |_| {
            container::Style {
                background: (a > 0.0).then(|| Color { a, ..color }.into()),
                ..container::Style::default()
            }
        }),
    ]
    .into()
}

// ------------------------------------------------- Grow and Shift (driven)

/// The slot for `content`, `amount` (`0..=1`) of its full height, opening
/// (DESIGN.md "Log a print"): it pushes what is below down, and the content
/// shows once it is fully open. The content is laid out at full size, so
/// its own layout never jumps. At 1 it is the content as is.
pub fn grow<'a>(content: impl Into<Element<'a, Message>>, amount: f32) -> Element<'a, Message> {
    let content = content.into();
    if amount >= 1.0 {
        return content;
    }
    Element::new(Driven {
        content,
        grow: amount.clamp(0.0, 1.0),
        shift: Vector::ZERO,
    })
}

/// `content` drawn `offset` away from its place, without moving anything
/// around it: panels sliding in, a card nudged. Clicks land where it is
/// laid out, which is where it ends up a moment later.
pub fn shift<'a>(content: impl Into<Element<'a, Message>>, offset: Vector) -> Element<'a, Message> {
    let content = content.into();
    if offset == Vector::ZERO {
        return content;
    }
    Element::new(Driven {
        content,
        grow: 1.0,
        shift: offset,
    })
}

struct Driven<'a> {
    content: Element<'a, Message>,
    grow: f32,
    shift: Vector,
}

#[expect(
    clippy::indexing_slicing,
    reason = "iced builds this widget's tree from `children()`, so child 0 is always the content"
)]
impl Widget<Message, iced::Theme, iced::Renderer> for Driven<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let child = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits);
        if self.grow >= 1.0 {
            return child;
        }
        let full = child.size();
        layout::Node::with_children(
            Size::new(full.width, (full.height * self.grow).floor()),
            vec![child],
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        let layout = self.inner(layout);
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let layout = self.inner(layout);
        self.content.as_widget_mut().update(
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
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            self.inner(layout),
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::Renderer as _;
        let inner = self.inner(layout);
        let draw = |r: &mut iced::Renderer| {
            self.content.as_widget().draw(
                &tree.children[0],
                r,
                theme,
                style,
                inner,
                cursor,
                viewport,
            );
        };
        // An opening slot stays empty: clipping can't hold the content in
        // (iced's nested clip layers, such as a `clip(true)` row, don't stay
        // inside an outer one), and the entry fades in once its slot is open.
        if self.grow >= 1.0 {
            renderer.with_translation(self.shift, draw);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let layout = self.inner(layout);
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation + self.shift,
        )
    }
}

impl Driven<'_> {
    /// The content's layout: the only child while growing, else our own.
    fn inner<'l>(&self, layout: Layout<'l>) -> Layout<'l> {
        if self.grow < 1.0 {
            layout.children().next().unwrap_or(layout)
        } else {
            layout
        }
    }
}
