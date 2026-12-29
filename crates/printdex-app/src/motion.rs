//! Motion (DESIGN.md "Motion"): durations, easing and the small amount of
//! animation state the views read. Everything here is pure: callers pass
//! the current time, so tests can step through an animation.
//!
//! Animations start in `update()` on events and only change colours,
//! alpha and offsets. While one runs, the app subscribes to window frames;
//! when none runs, it does not.

use std::time::{Duration, Instant};

use std::collections::HashMap;

use printdex_core::{ModelId, Scope, SectionKey, ThumbTarget};

use crate::filters::Chip;
use crate::theme::Palette;

/// Press feedback.
pub const INSTANT: Duration = Duration::from_millis(90);
/// Hover, selection ring, state colours.
pub const QUICK: Duration = Duration::from_millis(160);
/// Panels and sliding indicators (the log form).
pub const MOVE: Duration = Duration::from_millis(260);
/// The print-in.
pub const FOCAL: Duration = Duration::from_millis(720);
/// Filter chips scaling in.
pub const CHIP: Duration = Duration::from_millis(180);
/// Colour theme and light/dark changes.
pub const THEME: Duration = Duration::from_millis(240);

/// Print-in: layers, delay between items, longest delay, the fade that
/// replaces it under Reduce motion, and the "Rendering preview" label's
/// fade-out.
pub const PRINT_LAYERS: u32 = 16;
pub const PRINT_STAGGER: Duration = Duration::from_millis(30);
pub const PRINT_STAGGER_CAP: Duration = Duration::from_millis(330);
pub const PRINT_FADE: Duration = Duration::from_millis(150);
pub const LABEL_FADE: Duration = Duration::from_millis(120);
/// Where rendered thumbnails stand: the bed line, as a fraction of the
/// image height from the top (printdex-render's thumbnail margins).
pub const BED_LINE: f32 = 0.8;

/// How a thumbnail shows right now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reveal {
    Shown,
    /// Printing in: rows above `clip` (a fraction of the image height
    /// from the top) are hidden; `label` is the fading "Rendering
    /// preview" note's opacity.
    Build {
        clip: f32,
        label: f32,
    },
    /// Reduce motion: fading in.
    Fade(f32),
}

/// Hover lift of the placeholder model, in px.
pub const LIFT: f32 = 4.0;
/// Contact shadow scale at full lift.
pub const SHADOW_LIFTED: f32 = 0.82;
/// Press sink, in px.
pub const SINK: f32 = 1.0;
/// Chip scale when it appears.
pub const CHIP_FROM: f32 = 0.92;

/// `cubic-bezier(x1, y1, x2, y2)` at time `t` in `0..=1`.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let bez = |a: f32, b: f32, s: f32| {
        let u = 1.0 - s;
        3.0 * u * u * s * a + 3.0 * u * s * s * b + s * s * s
    };
    // Find s with x(s) = t by bisection: monotonic for valid curves.
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if bez(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bez(y1, y2, (lo + hi) / 2.0)
}

/// DESIGN.md `ease-out`: cubic-bezier(0.16, 1, 0.3, 1).
pub fn ease_out(t: f32) -> f32 {
    cubic_bezier(0.16, 1.0, 0.3, 1.0, t)
}

/// Eased progress of an animation that started at `start` and lasts
/// `duration`, at `now`.
pub fn progress(start: Instant, duration: Duration, now: Instant) -> f32 {
    let elapsed = now.saturating_duration_since(start).as_secs_f32();
    let total = duration.as_secs_f32();
    if total <= 0.0 {
        return 1.0;
    }
    ease_out(elapsed / total)
}

fn running(start: Instant, duration: Duration, now: Instant) -> bool {
    now.saturating_duration_since(start) < duration
}

/// Animation state read by the views.
#[derive(Clone, Debug)]
pub struct Motion {
    /// Reduce motion: no lift, sink or scale; colour fades stay.
    pub reduce: bool,
    /// The time views draw for (the last frame, or the last event).
    pub now: Instant,
    hover_in: Option<(ModelId, Instant)>,
    hover_out: Option<(ModelId, Instant)>,
    /// Selection change: previous, new, start.
    select: Option<(Option<ModelId>, Option<ModelId>, Instant)>,
    press: Option<(ModelId, Instant)>,
    chip: Option<(Chip, Instant)>,
    /// Part tile selection change: previous, new, start.
    part: Option<(usize, usize, Instant)>,
    /// The palette before a theme change, and when it started.
    palette: Option<(Palette, Instant)>,
    /// Running print-ins: start and the model's top edge (a fraction of
    /// the image height).
    print_ins: HashMap<ThumbTarget, (Instant, f32)>,
    /// Start of the latest print-in, for the stagger.
    last_print_in: Option<Instant>,
    /// The side-column panel (log form) opened.
    panel: Option<Instant>,
    /// Things that just appeared, and when they started to.
    cues: HashMap<Cue, Instant>,
    /// Sidebar highlight change: previous scope, new scope, start.
    nav: Option<(Option<Scope>, Option<Scope>, Instant)>,
    /// A tag just added to the open model.
    tag: Option<(String, Instant)>,
    /// When the newest print-log entry (or queued row) slotted in: its
    /// accent ring holds, then fades.
    ring: Option<Instant>,
    /// A folder section folded (`true`) or unfolded, and when.
    fold: Option<(SectionKey, bool, Instant)>,
    /// Numbers easing to a new value (a spool's grams, a job's progress):
    /// what they showed before, and when they started to change.
    values: HashMap<u64, (f64, Instant)>,
    /// A model that just joined the queue, and when.
    arrived: Option<(ModelId, Instant)>,
    /// The queue count went up: the count bumps.
    bump: Option<Instant>,
    /// The 3D viewer's camera gliding from a view to the current one.
    camera: Option<(printdex_render::View, Instant, Duration)>,
}

/// A model opened in the 3D viewer settles into its view with a short
/// turntable turn.
pub const SETTLE: Duration = Duration::from_millis(420);
/// How far it turns as it settles, in radians (about 15°).
pub const SETTLE_TURN: f32 = 0.26;
/// Reset view glides back instead of jumping.
pub const RESET: Duration = Duration::from_millis(380);

/// The queue count's bump: up and back.
pub const BUMP: Duration = Duration::from_millis(360);
/// How far the count rises at the top of its bump, in px.
pub const BUMP_RISE: f32 = 3.0;

/// A measured amount easing to its new value: a spool winding down after
/// weighing, a maintenance bar draining after Done.
pub const VALUE: Duration = Duration::from_millis(420);

/// The key [`Motion::value`] knows a number by: what it is, and whose.
pub fn value_key(what: &str, id: impl std::hash::Hash) -> u64 {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    BuildHasherDefault::<DefaultHasher>::default().hash_one((what, id))
}

/// Rows of an unfolded section come up one after another, this far apart,
/// and none waits longer than the cap.
pub const ROW_STAGGER: Duration = Duration::from_millis(30);
pub const ROW_STAGGER_CAP: Duration = Duration::from_millis(150);

/// The accent ring on a new entry holds this long, then fades out.
pub const RING_HOLD: Duration = Duration::from_millis(1400);
pub const RING_FADE: Duration = Duration::from_millis(400);

/// How far the log form slides in from, in px.
pub const PANEL_SLIDE: f32 = 24.0;

/// Screens and settings sections cross-fade.
pub const SCREEN: Duration = Duration::from_millis(200);
/// The log form leaves faster than it came.
pub const PANEL_OUT: Duration = Duration::from_millis(170);
/// A new print-log entry's slot opens.
pub const SLOT: Duration = Duration::from_millis(280);
/// Toasts and dialogs arrive.
pub const ARRIVE: Duration = Duration::from_millis(200);
/// "Attempt 4 saved" waits for the entry to land first.
pub const TOAST_DELAY: Duration = Duration::from_millis(200);
/// How far toasts and dialogs rise as they arrive, and menus drop, in px.
pub const RISE: f32 = 8.0;
pub const DROP: f32 = 4.0;

/// Something that just appeared and fades (and, without Reduce motion,
/// moves) into place. Started in `update()` when the app state shows it
/// for the first time (`App::update` compares before and after).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cue {
    /// A different screen in the main area.
    Screen,
    /// A different settings section.
    Section,
    /// A dialog over the window.
    Dialog,
    /// A menu or popover dropped from its button.
    Menu,
    /// A list dropped from a control inside a menu or popover.
    SubMenu,
    /// The undo toast or a short note at the bottom.
    Toast,
    /// "Attempt 4 saved".
    SavedToast,
    /// A note that stays until dismissed (stopped task, full disk).
    Note,
    /// The print log comes back as the log form leaves.
    PanelOut,
    /// The newest print-log entry slots in.
    Entry,
    /// The filter bar under the toolbar.
    FilterBar,
    /// "3 selected" with its actions.
    SelectionBar,
    /// A one-line banner over the library (update, crash, relink, error).
    Banner,
    /// The queue drawer beside the library.
    Drawer,
}

impl Cue {
    pub fn duration(self) -> Duration {
        match self {
            Cue::Screen | Cue::Section => SCREEN,
            Cue::Dialog | Cue::Toast | Cue::SavedToast | Cue::Note | Cue::SelectionBar => ARRIVE,
            Cue::Menu | Cue::SubMenu | Cue::FilterBar | Cue::Banner => QUICK,
            Cue::PanelOut => PANEL_OUT,
            Cue::Entry => SLOT,
            Cue::Drawer => MOVE,
        }
    }
}

impl Motion {
    pub fn new(now: Instant) -> Motion {
        Motion {
            reduce: false,
            now,
            hover_in: None,
            hover_out: None,
            select: None,
            press: None,
            chip: None,
            part: None,
            palette: None,
            print_ins: HashMap::new(),
            last_print_in: None,
            panel: None,
            cues: HashMap::new(),
            nav: None,
            tag: None,
            ring: None,
            fold: None,
            values: HashMap::new(),
            arrived: None,
            bump: None,
            camera: None,
        }
    }

    pub fn tag_added(&mut self, tag: String, now: Instant) {
        self.now = now;
        self.tag = Some((tag, now));
    }

    /// Scale and opacity of tag chip `tag`: a new one pops in from
    /// [`CHIP_FROM`] (only the fade under Reduce motion).
    pub fn tag_pop(&self, tag: &str) -> (f32, f32) {
        match &self.tag {
            Some((t, start)) if t == tag && running(*start, CHIP, self.now) => {
                let p = progress(*start, CHIP, self.now);
                let scale = if self.reduce {
                    1.0
                } else {
                    CHIP_FROM + (1.0 - CHIP_FROM) * p
                };
                (scale, p)
            }
            _ => (1.0, 1.0),
        }
    }

    /// `cue` appears now.
    pub fn cue(&mut self, cue: Cue, now: Instant) {
        self.cue_after(cue, now, Duration::ZERO);
    }

    /// `cue` appears `delay` from now (hidden until then).
    pub fn cue_after(&mut self, cue: Cue, now: Instant, delay: Duration) {
        self.now = now;
        self.cues.retain(|c, s| now < *s + c.duration());
        self.cues.insert(cue, now + delay);
        if cue == Cue::Entry {
            self.ring = Some(now + delay);
        }
    }

    /// A model just appeared in the 3D viewer at `home`: it turns into
    /// place. Nothing under Reduce motion.
    pub fn camera_settle(&mut self, home: printdex_render::View, now: Instant) {
        self.now = now;
        if self.reduce {
            return;
        }
        let mut from = home;
        from.camera.azimuth -= SETTLE_TURN;
        from.zoom *= 0.96;
        self.camera = Some((from, now, SETTLE));
    }

    /// The camera jumps from `from` to a new view (Reset): it glides there
    /// instead (jumps under Reduce motion).
    pub fn camera_glide(&mut self, from: printdex_render::View, now: Instant) {
        self.now = now;
        if self.reduce {
            return;
        }
        // From wherever a running glide had got to.
        let from = match self.camera {
            Some(_) => self.camera(from),
            None => from,
        };
        self.camera = Some((from, now, RESET));
    }

    /// The pointer took the camera: stop gliding.
    pub fn camera_stop(&mut self) {
        self.camera = None;
    }

    /// The camera view to draw, on its way to `to`.
    pub fn camera(&self, to: printdex_render::View) -> printdex_render::View {
        let Some((from, start, duration)) = self.camera else {
            return to;
        };
        if !running(start, duration, self.now) {
            return to;
        }
        let t = progress(start, duration, self.now);
        let lerp = |a: f32, b: f32| a + (b - a) * t;
        // The short way round.
        let mut da = to.camera.azimuth - from.camera.azimuth;
        let tau = std::f32::consts::TAU;
        da = (da + std::f32::consts::PI).rem_euclid(tau) - std::f32::consts::PI;
        let mut v = to;
        v.camera.azimuth = from.camera.azimuth + da * t;
        v.camera.elevation = lerp(from.camera.elevation, to.camera.elevation);
        v.zoom = lerp(from.zoom, to.zoom);
        v.pan = from.pan + (to.pan - from.pan) * t;
        v
    }

    /// `id` joined the queue: its row slots in with the accent ring.
    pub fn queue_arrived(&mut self, id: ModelId, now: Instant) {
        self.now = now;
        self.arrived = Some((id, now));
    }

    /// How far queue row `id`'s slot has opened, how far the row has faded
    /// in (once the slot is open), and how strong its ring is.
    pub fn arrival(&self, id: ModelId) -> (f32, f32, f32) {
        match self.arrived {
            Some((a, start)) if a == id => {
                let (slot, fade) = if self.reduce {
                    (1.0, progress(start, SLOT, self.now))
                } else if self.now < start + SLOT {
                    (progress(start, SLOT, self.now), 0.0)
                } else {
                    (1.0, progress(start + SLOT, QUICK, self.now))
                };
                let fade_from = start + RING_HOLD;
                let ring = if self.now < fade_from {
                    1.0
                } else {
                    1.0 - progress(fade_from, RING_FADE, self.now)
                };
                (slot, fade, ring)
            }
            _ => (1.0, 1.0, 0.0),
        }
    }

    /// The queue count went up.
    pub fn count_bumped(&mut self, now: Instant) {
        self.now = now;
        self.bump = Some(now);
    }

    /// The queue count's rise (px, up is negative) and accent flash
    /// (`0..=1`). Under Reduce motion only the flash.
    pub fn bump(&self) -> (f32, f32) {
        match self.bump {
            Some(start) if running(start, BUMP, self.now) => {
                let t =
                    self.now.saturating_duration_since(start).as_secs_f32() / BUMP.as_secs_f32();
                let rise = if self.reduce {
                    0.0
                } else {
                    -BUMP_RISE * (std::f32::consts::PI * ease_out(t)).sin()
                };
                (rise, 1.0 - ease_out(t))
            }
            _ => (0.0, 0.0),
        }
    }

    /// The number known by `key` changes from `from`: it eases from what
    /// is on screen (`from`, or wherever a running change has got to).
    pub fn value_changed(&mut self, key: u64, from: f64, now: Instant) {
        self.now = now;
        if self.reduce {
            return;
        }
        let shown = match self.values.get(&key) {
            Some(&(was, start)) if running(start, VALUE, now) => {
                // Mid-change: carry on from the drawn value, not the stored
                // `from` (the caller only knows the old target).
                let p = f64::from(progress(start, VALUE, now));
                was + (from - was) * p
            }
            _ => from,
        };
        self.values.retain(|_, (_, s)| running(*s, VALUE, now));
        self.values.insert(key, (shown, now));
    }

    /// The number known by `key` to draw now, on its way to `to`.
    pub fn value(&self, key: u64, to: f64) -> f64 {
        match self.values.get(&key) {
            Some(&(from, start)) if running(start, VALUE, self.now) => {
                from + (to - from) * f64::from(progress(start, VALUE, self.now))
            }
            _ => to,
        }
    }

    /// A folder section was folded or unfolded.
    pub fn section_toggled(&mut self, key: SectionKey, folded: bool, now: Instant) {
        // Turning back mid-turn starts from where the chevron is.
        let back = match &self.fold {
            Some((k, f, start)) if *k == key && *f != folded && running(*start, QUICK, now) => {
                let left =
                    1.0 - now.saturating_duration_since(*start).as_secs_f32() / QUICK.as_secs_f32();
                now.checked_sub(QUICK.mul_f32(left.clamp(0.0, 1.0)))
                    .unwrap_or(now)
            }
            _ => now,
        };
        self.now = now;
        self.fold = Some((key, folded, back));
    }

    /// How folded the chevron of section `key` looks, `0` (open, pointing
    /// down) to `1` (folded, pointing right). It turns over [`QUICK`]
    /// (snaps under Reduce motion).
    pub fn chevron(&self, key: &SectionKey, folded: bool) -> f32 {
        let end = if folded { 1.0 } else { 0.0 };
        match &self.fold {
            Some((k, f, start)) if k == key && *f == folded && !self.reduce => {
                let p = progress(*start, QUICK, self.now);
                if folded { p } else { 1.0 - p }
            }
            _ => end,
        }
    }

    /// How far row `row` (counted from the section's first) of a section
    /// just unfolded has come up, `0..=1`.
    pub fn unfolded_row(&self, key: &SectionKey, row: usize) -> f32 {
        match &self.fold {
            Some((k, false, start)) if k == key => {
                let delay = ROW_STAGGER
                    .saturating_mul(u32::try_from(row).unwrap_or(u32::MAX))
                    .min(ROW_STAGGER_CAP);
                let start = *start + delay;
                if self.now < start {
                    0.0
                } else {
                    progress(start, SCREEN, self.now)
                }
            }
            _ => 1.0,
        }
    }

    /// How far a new entry's slot has opened, `0..=1` (open at once under
    /// Reduce motion: the entry still fades in).
    pub fn slot(&self) -> f32 {
        if self.reduce {
            1.0
        } else {
            self.appear(Cue::Entry)
        }
    }

    /// How far the newest entry has faded in, `0..=1`: once its slot is
    /// open (at once, as a fade, under Reduce motion).
    pub fn entry_fade(&self) -> f32 {
        match self.ring {
            Some(start) if self.reduce => progress(start, SLOT, self.now),
            Some(start) => {
                let after = start + SLOT;
                if self.now < after {
                    0.0
                } else {
                    progress(after, QUICK, self.now)
                }
            }
            None => 1.0,
        }
    }

    /// Strength of the accent ring on the newest entry, `0..=1`: on while
    /// it lands and for [`RING_HOLD`], then fading out over [`RING_FADE`].
    pub fn ring(&self) -> f32 {
        let Some(start) = self.ring else { return 0.0 };
        let fade_from = start + RING_HOLD;
        if self.now < fade_from {
            1.0
        } else {
            1.0 - progress(fade_from, RING_FADE, self.now)
        }
    }

    /// How far `cue` has arrived, eased, `0..=1` (1 when it isn't moving).
    pub fn appear(&self, cue: Cue) -> f32 {
        match self.cues.get(&cue) {
            Some(&start) if self.now < start => 0.0,
            Some(&start) => progress(start, cue.duration(), self.now),
            None => 1.0,
        }
    }

    /// How far `cue` still has to travel, in px (`distance` at the start,
    /// 0 once there, always 0 under Reduce motion).
    pub fn travel(&self, cue: Cue, distance: f32) -> f32 {
        if self.reduce {
            0.0
        } else {
            distance * (1.0 - self.appear(cue))
        }
    }

    /// The sidebar highlight moved from `old` to `new`.
    pub fn nav_changed(&mut self, old: Option<Scope>, new: Option<Scope>, now: Instant) {
        self.now = now;
        if old != new {
            self.nav = Some((old, new, now));
        }
    }

    /// How highlighted the sidebar row for `scope` is, `0..=1`.
    pub fn nav(&self, scope: &Scope, active: bool) -> f32 {
        if let Some((old, new, start)) = &self.nav
            && running(*start, QUICK, self.now)
        {
            let p = progress(*start, QUICK, self.now);
            if new.as_ref() == Some(scope) {
                return p;
            }
            if old.as_ref() == Some(scope) {
                return 1.0 - p;
            }
        }
        if active { 1.0 } else { 0.0 }
    }

    /// A thumbnail was just rendered: it prints in once, starting
    /// [`PRINT_STAGGER`] after the previous one (at most
    /// [`PRINT_STAGGER_CAP`] from now).
    pub fn print_in(&mut self, target: ThumbTarget, top: f32, now: Instant) {
        self.now = now;
        let start = match self.last_print_in {
            Some(prev) if prev + PRINT_STAGGER > now => {
                (prev + PRINT_STAGGER).min(now + PRINT_STAGGER_CAP)
            }
            _ => now,
        };
        self.last_print_in = Some(start);
        let total = self.print_duration();
        self.print_ins
            .retain(|_, (s, _)| running(*s, total + PRINT_STAGGER_CAP, now));
        self.print_ins
            .insert(target, (start, top.clamp(0.0, BED_LINE)));
    }

    fn print_duration(&self) -> Duration {
        if self.reduce { PRINT_FADE } else { FOCAL }
    }

    /// How `target`'s thumbnail shows now.
    pub fn reveal(&self, target: ThumbTarget) -> Reveal {
        let Some(&(start, top)) = self.print_ins.get(&target) else {
            return Reveal::Shown;
        };
        let elapsed = self.now.saturating_duration_since(start);
        let before = self.now < start;
        if self.reduce {
            if !before && elapsed >= PRINT_FADE {
                return Reveal::Shown;
            }
            let t = if before {
                0.0
            } else {
                elapsed.as_secs_f32() / PRINT_FADE.as_secs_f32()
            };
            return Reveal::Fade(ease_out(t));
        }
        if !before && elapsed >= FOCAL {
            return Reveal::Shown;
        }
        // Even steps in time, so every layer shows.
        let layers = if before {
            0
        } else {
            let t = elapsed.as_secs_f32() / FOCAL.as_secs_f32();
            crate::format::to_u32((t * PRINT_LAYERS as f32).floor())
                .saturating_add(1)
                .min(PRINT_LAYERS)
        };
        let label = if before {
            1.0
        } else {
            1.0 - progress(start, LABEL_FADE, self.now)
        };
        Reveal::Build {
            clip: BED_LINE - (BED_LINE - top) * layers as f32 / PRINT_LAYERS as f32,
            label,
        }
    }

    pub fn hover_changed(&mut self, old: Option<ModelId>, new: Option<ModelId>, now: Instant) {
        self.now = now;
        if old == new {
            return;
        }
        if let Some(id) = old {
            // Fall back from wherever the lift had got to.
            let lifted = self.hover_amount(id);
            let back = now.checked_sub(QUICK.mul_f32(1.0 - lifted)).unwrap_or(now);
            self.hover_out = Some((id, back));
        }
        self.hover_in = new.map(|id| (id, now));
    }

    pub fn selection_changed(&mut self, old: Option<ModelId>, new: Option<ModelId>, now: Instant) {
        self.now = now;
        if old != new {
            self.select = Some((old, new, now));
        }
    }

    pub fn pressed(&mut self, id: ModelId, now: Instant) {
        self.now = now;
        self.press = Some((id, now));
    }

    /// The log form slides in from the right.
    pub fn panel_opened(&mut self, now: Instant) {
        self.now = now;
        self.panel = Some(now);
    }

    /// The log form's offset from its place (px) and opacity.
    pub fn panel(&self) -> (f32, f32) {
        match self.panel {
            Some(start) if !self.reduce && running(start, MOVE, self.now) => {
                let p = progress(start, MOVE, self.now);
                (PANEL_SLIDE * (1.0 - p), p)
            }
            _ => (0.0, 1.0),
        }
    }

    pub fn chip_added(&mut self, chip: Chip, now: Instant) {
        self.now = now;
        self.chip = Some((chip, now));
    }

    pub fn part_changed(&mut self, old: usize, new: usize, now: Instant) {
        self.now = now;
        if old != new {
            self.part = Some((old, new, now));
        }
    }

    pub fn palette_changed(&mut self, old: Palette, now: Instant) {
        // A change during a change starts from what is on screen.
        let from = self.palette(old);
        self.now = now;
        self.palette = Some((from, now));
    }

    /// Hover amount of `id`, eased, `0..=1`.
    pub fn hover_amount(&self, id: ModelId) -> f32 {
        match (self.hover_in, self.hover_out) {
            (Some((h, start)), _) if h == id => progress(start, QUICK, self.now),
            (_, Some((h, start))) if h == id => 1.0 - progress(start, QUICK, self.now),
            _ => 0.0,
        }
    }

    /// How far the placeholder model of `id` is lifted, in px.
    pub fn lift(&self, id: ModelId) -> f32 {
        if self.reduce {
            0.0
        } else {
            LIFT * self.hover_amount(id)
        }
    }

    /// Scale of the contact shadow of `id`.
    pub fn shadow_scale(&self, id: ModelId) -> f32 {
        if self.reduce {
            1.0
        } else {
            1.0 - (1.0 - SHADOW_LIFTED) * self.hover_amount(id)
        }
    }

    /// How selected `id` looks, `0..=1`; `selected` is the current selection.
    pub fn selection(&self, id: ModelId, selected: Option<ModelId>) -> f32 {
        if let Some((old, new, start)) = self.select
            && running(start, QUICK, self.now)
        {
            let p = progress(start, QUICK, self.now);
            if new == Some(id) {
                return p;
            }
            if old == Some(id) {
                return 1.0 - p;
            }
        }
        if selected == Some(id) { 1.0 } else { 0.0 }
    }

    /// Press sink of `id`, in px: down at once, back up over [`INSTANT`].
    pub fn sink(&self, id: ModelId) -> f32 {
        match self.press {
            Some((p, start)) if p == id && !self.reduce => {
                SINK * (1.0 - progress(start, INSTANT, self.now))
            }
            _ => 0.0,
        }
    }

    /// Scale of a filter chip.
    pub fn chip_scale(&self, chip: Chip) -> f32 {
        match self.chip {
            Some((c, start)) if c == chip && !self.reduce => {
                CHIP_FROM + (1.0 - CHIP_FROM) * progress(start, CHIP, self.now)
            }
            _ => 1.0,
        }
    }

    /// How selected part tile `index` looks, `0..=1`.
    pub fn part(&self, index: usize, current: usize) -> f32 {
        if let Some((old, new, start)) = self.part
            && running(start, QUICK, self.now)
        {
            let p = progress(start, QUICK, self.now);
            if new == index {
                return p;
            }
            if old == index {
                return 1.0 - p;
            }
        }
        if index == current { 1.0 } else { 0.0 }
    }

    /// The palette to draw: `current`, or a cross-fade into it.
    pub fn palette(&self, current: Palette) -> Palette {
        match self.palette {
            Some((from, start)) if running(start, THEME, self.now) => {
                Palette::blend(&from, &current, progress(start, THEME, self.now))
            }
            _ => current,
        }
    }

    /// Whether anything is still moving at `now`; the app asks for frames
    /// only while this holds.
    pub fn animating(&self, now: Instant) -> bool {
        let quick = [
            self.hover_in.map(|(_, s)| s),
            self.hover_out.map(|(_, s)| s),
            self.select.map(|(_, _, s)| s),
            self.part.map(|(_, _, s)| s),
        ];
        quick.into_iter().flatten().any(|s| running(s, QUICK, now))
            || self.press.is_some_and(|(_, s)| running(s, INSTANT, now))
            || self.chip.is_some_and(|(_, s)| running(s, CHIP, now))
            || self.panel.is_some_and(|s| running(s, MOVE, now))
            || self
                .cues
                .iter()
                .any(|(c, s)| now < *s || running(*s, c.duration(), now))
            || self
                .nav
                .as_ref()
                .is_some_and(|(_, _, s)| running(*s, QUICK, now))
            || self
                .tag
                .as_ref()
                .is_some_and(|(_, s)| running(*s, CHIP, now))
            || self.palette.is_some_and(|(_, s)| running(s, THEME, now))
            || self.camera.is_some_and(|(_, s, d)| running(s, d, now))
            || self
                .arrived
                .is_some_and(|(_, s)| now < s + RING_HOLD + RING_FADE)
            || self.bump.is_some_and(|s| running(s, BUMP, now))
            || self.values.values().any(|(_, s)| running(*s, VALUE, now))
            || self
                .fold
                .as_ref()
                .is_some_and(|(_, _, s)| running(*s, SCREEN + ROW_STAGGER_CAP, now))
            || self.ring.is_some_and(|s| now < s + RING_HOLD + RING_FADE)
            || self
                .last_print_in
                .is_some_and(|s| now < s || running(s, self.print_duration(), now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{ColorTheme, Mode, Surface};
    use printdex_core::PrintableFormat;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn durations_match_design() {
        assert_eq!(INSTANT, ms(90));
        assert_eq!(QUICK, ms(160));
        assert_eq!(MOVE, ms(260));
        assert_eq!(FOCAL, ms(720));
        assert_eq!(CHIP, ms(180));
        assert_eq!(THEME, ms(240));
    }

    #[test]
    fn ease_out_curve_endpoints() {
        assert!(ease_out(0.0).abs() < 1e-4);
        assert!((ease_out(1.0) - 1.0).abs() < 1e-4);
        // Front-loaded: most of the way there by the halfway point.
        assert!(ease_out(0.5) > 0.85, "{}", ease_out(0.5));
        let mut last = 0.0;
        for i in 1..=20 {
            let v = ease_out(i as f32 / 20.0);
            assert!(v >= last - 1e-4, "monotonic");
            last = v;
        }
        // A linear bezier is the identity.
        assert!((cubic_bezier(0.0, 0.0, 1.0, 1.0, 0.3) - 0.3).abs() < 1e-3);
    }

    #[test]
    fn hover_lift_settles() {
        let t0 = Instant::now();
        let id = ModelId::new();
        let mut m = Motion::new(t0);
        m.hover_changed(None, Some(id), t0);
        assert!(m.lift(id) < 0.01);
        m.now = t0 + ms(80);
        let mid = m.lift(id);
        assert!(mid > 0.0 && mid < LIFT);
        m.now = t0 + QUICK;
        assert!((m.lift(id) - LIFT).abs() < 1e-3);
        assert!((m.shadow_scale(id) - SHADOW_LIFTED).abs() < 1e-3);
        // Leaving drops it back to the bed.
        m.hover_changed(Some(id), None, t0 + ms(400));
        m.now = t0 + ms(400) + QUICK;
        assert!(m.lift(id).abs() < 1e-3);
        assert!((m.shadow_scale(id) - 1.0).abs() < 1e-3);
    }

    #[test]
    fn reduce_motion_disables_movement_keeps_fades() {
        let t0 = Instant::now();
        let (a, b) = (ModelId::new(), ModelId::new());
        let mut m = Motion::new(t0);
        m.reduce = true;
        m.hover_changed(None, Some(a), t0);
        m.pressed(a, t0);
        let chip = Chip::Format(PrintableFormat::Stl);
        m.chip_added(chip, t0);
        m.selection_changed(None, Some(b), t0);
        m.now = t0 + ms(40);
        assert_eq!(m.lift(a), 0.0);
        assert_eq!(m.shadow_scale(a), 1.0);
        assert_eq!(m.sink(a), 0.0);
        assert_eq!(m.chip_scale(chip), 1.0);
        // The selection colour still fades.
        let s = m.selection(b, Some(b));
        assert!(s > 0.0 && s < 1.0, "{s}");
    }

    #[test]
    fn selection_cross_fades() {
        let t0 = Instant::now();
        let (a, b) = (ModelId::new(), ModelId::new());
        let mut m = Motion::new(t0);
        assert_eq!(m.selection(a, Some(a)), 1.0);
        m.selection_changed(Some(a), Some(b), t0);
        m.now = t0 + ms(40);
        let (fa, fb) = (m.selection(a, Some(b)), m.selection(b, Some(b)));
        assert!(fa > 0.0 && fa < 1.0 && fb > 0.0 && fb < 1.0);
        assert!((fa + fb - 1.0).abs() < 1e-4);
        m.now = t0 + QUICK;
        assert_eq!(m.selection(a, Some(b)), 0.0);
        assert_eq!(m.selection(b, Some(b)), 1.0);
    }

    fn part(n: u128) -> ThumbTarget {
        ThumbTarget::Part(printdex_core::PartId(printdex_core::ids::Uuid::from_u128(
            n,
        )))
    }

    #[test]
    fn print_in_builds_in_sixteen_layers() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        assert_eq!(
            m.reveal(part(1)),
            Reveal::Shown,
            "cached thumbnails just show"
        );
        m.print_in(part(1), 0.1, t0);
        let mut clips = Vec::new();
        for i in 0..=72 {
            m.now = t0 + ms(i * 10);
            if let Reveal::Build { clip, .. } = m.reveal(part(1)) {
                clips.push(clip);
            }
        }
        clips.dedup();
        assert_eq!(clips.len(), PRINT_LAYERS as usize, "{clips:?}");
        assert!(clips.windows(2).all(|w| w[1] < w[0]), "grows upwards");
        assert!(
            (clips[clips.len() - 1] - 0.1).abs() < 1e-4,
            "reaches the top"
        );
        assert!(m.animating(t0 + ms(700)));
        m.now = t0 + FOCAL;
        assert_eq!(m.reveal(part(1)), Reveal::Shown);
        assert!(!m.animating(t0 + FOCAL));
    }

    #[test]
    fn print_in_staggers_and_caps() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        for i in 0..20 {
            m.print_in(part(i), 0.1, t0);
        }
        m.now = t0 + ms(15);
        // The first has started, the second waits 30 ms.
        assert!(matches!(m.reveal(part(0)), Reveal::Build { clip, .. } if clip < BED_LINE));
        assert!(matches!(m.reveal(part(1)), Reveal::Build { clip, .. } if clip == BED_LINE));
        // The twentieth waits no more than 330 ms.
        m.now = t0 + PRINT_STAGGER_CAP + ms(1);
        assert!(matches!(m.reveal(part(19)), Reveal::Build { clip, .. } if clip < BED_LINE));
    }

    #[test]
    fn reduce_motion_fades_print_in() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        m.reduce = true;
        m.print_in(part(1), 0.1, t0);
        m.now = t0 + ms(50);
        assert!(matches!(m.reveal(part(1)), Reveal::Fade(a) if a > 0.0 && a < 1.0));
        m.now = t0 + PRINT_FADE;
        assert_eq!(m.reveal(part(1)), Reveal::Shown);
    }

    #[test]
    fn cues_arrive_and_wait_their_turn() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        assert_eq!(m.appear(Cue::Toast), 1.0, "nothing cued shows as is");
        m.cue(Cue::Toast, t0);
        m.cue_after(Cue::SavedToast, t0, TOAST_DELAY);
        m.now = t0 + ms(100);
        let a = m.appear(Cue::Toast);
        assert!(a > 0.0 && a < 1.0, "{a}");
        assert!(m.travel(Cue::Toast, RISE) > 0.0);
        assert_eq!(m.appear(Cue::SavedToast), 0.0, "still waiting");
        assert!(m.animating(m.now));
        m.now = t0 + TOAST_DELAY + ARRIVE;
        assert_eq!(m.appear(Cue::SavedToast), 1.0);
        assert!(!m.animating(m.now));
        // Reduce motion keeps the fade, drops the rise.
        m.reduce = true;
        m.cue(Cue::Dialog, m.now);
        m.now += ms(50);
        assert!(m.appear(Cue::Dialog) < 1.0);
        assert_eq!(m.travel(Cue::Dialog, RISE), 0.0);
    }

    #[test]
    fn sidebar_highlight_cross_fades() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        m.nav_changed(Some(Scope::All), None, t0);
        m.now = t0 + ms(40);
        let all = m.nav(&Scope::All, false);
        assert!(all > 0.0 && all < 1.0, "{all}");
        m.now = t0 + QUICK;
        assert_eq!(m.nav(&Scope::All, false), 0.0);
    }

    #[test]
    fn only_animating_requests_frames() {
        let t0 = Instant::now();
        let id = ModelId::new();
        let mut m = Motion::new(t0);
        assert!(!m.animating(t0));
        m.pressed(id, t0);
        assert!(m.animating(t0 + ms(50)));
        assert!(!m.animating(t0 + INSTANT));
        let p = Palette::new(ColorTheme::default(), Mode::Light, Surface::Solid);
        m.palette_changed(p, t0);
        assert!(m.animating(t0 + ms(200)));
        assert!(!m.animating(t0 + THEME));
        let dark = Palette::new(ColorTheme::default(), Mode::Dark, Surface::Solid);
        m.now = t0 + THEME;
        assert_eq!(m.palette(dark), dark);
    }

    #[test]
    fn new_entry_slot_opens_and_ring_fades() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        assert_eq!(m.ring(), 0.0, "no entry, no ring");
        m.cue(Cue::Entry, t0);
        m.now = t0 + ms(100);
        let slot = m.slot();
        assert!(slot > 0.0 && slot < 1.0, "{slot}");
        assert_eq!(m.entry_fade(), 0.0, "shows once its slot is open");
        m.now = t0 + SLOT + ms(60);
        let f = m.entry_fade();
        assert!(f > 0.0 && f < 1.0, "{f}");
        assert_eq!(m.ring(), 1.0);
        m.now = t0 + RING_HOLD + ms(100);
        assert_eq!(m.slot(), 1.0);
        let r = m.ring();
        assert!(r > 0.0 && r < 1.0, "{r}");
        assert!(m.animating(m.now));
        m.now = t0 + RING_HOLD + RING_FADE;
        assert!(m.ring() < 1e-4);
        assert!(!m.animating(m.now));
        // Reduce motion: the slot is open at once, the ring still fades.
        m.reduce = true;
        m.cue(Cue::Entry, m.now);
        assert_eq!(m.slot(), 1.0);
        assert_eq!(m.ring(), 1.0);
    }

    fn key(name: &str) -> SectionKey {
        printdex_core::section_key(
            &Scope::All,
            printdex_core::LibraryId::new(),
            &format!("{name}/model"),
        )
    }

    #[test]
    fn section_chevron_turns_and_rows_stagger_in() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        let k = key("Gridfinity");
        assert_eq!(m.chevron(&k, true), 1.0);
        assert_eq!(m.chevron(&k, false), 0.0);
        m.section_toggled(k.clone(), true, t0);
        m.now = t0 + ms(40);
        let c = m.chevron(&k, true);
        assert!(c > 0.0 && c < 1.0, "{c}");
        // Unfold: later rows wait their turn, capped.
        m.section_toggled(k.clone(), false, t0 + QUICK);
        m.now = t0 + QUICK + ms(10);
        assert!(m.unfolded_row(&k, 0) > 0.0);
        assert_eq!(m.unfolded_row(&k, 1), 0.0);
        m.now = t0 + QUICK + ROW_STAGGER_CAP + ms(1);
        assert!(m.unfolded_row(&k, 50) > 0.0, "capped");
        m.now = t0 + QUICK + ROW_STAGGER_CAP + SCREEN;
        assert_eq!(m.unfolded_row(&k, 50), 1.0);
        assert_eq!(m.unfolded_row(&key("Other"), 0), 1.0);
    }

    #[test]
    fn values_ease_to_their_new_number() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        let k = value_key("spool", 7_u32);
        assert_eq!(m.value(k, 400.0), 400.0);
        m.value_changed(k, 1000.0, t0);
        m.now = t0 + ms(100);
        let v = m.value(k, 400.0);
        assert!(v < 1000.0 && v > 400.0, "{v}");
        // A second change mid-way carries on from what is drawn.
        m.value_changed(k, 400.0, m.now);
        let again = m.value(k, 100.0);
        assert!((again - v).abs() < 1.0, "{again} vs {v}");
        m.now += VALUE;
        assert_eq!(m.value(k, 100.0), 100.0);
        assert!(!m.animating(m.now));
        m.reduce = true;
        m.value_changed(k, 0.0, m.now);
        assert_eq!(m.value(k, 50.0), 50.0, "jumps under Reduce motion");
    }

    #[test]
    fn queue_arrival_and_count_bump() {
        let t0 = Instant::now();
        let (a, b) = (ModelId::new(), ModelId::new());
        let mut m = Motion::new(t0);
        m.queue_arrived(a, t0);
        m.count_bumped(t0);
        m.now = t0 + ms(100);
        let (slot, fade, ring) = m.arrival(a);
        assert!(slot > 0.0 && slot < 1.0 && fade == 0.0 && ring == 1.0);
        m.now = t0 + SLOT + ms(60);
        let (slot, fade, _) = m.arrival(a);
        assert!(
            slot == 1.0 && fade > 0.0 && fade < 1.0,
            "fades in once open"
        );
        assert_eq!(m.arrival(b), (1.0, 1.0, 0.0));
        m.now = t0 + ms(100);
        let (rise, flash) = m.bump();
        assert!(rise < 0.0 && flash > 0.0);
        m.now = t0 + BUMP;
        assert_eq!(m.bump(), (0.0, 0.0));
        m.reduce = true;
        m.count_bumped(m.now);
        m.now += ms(100);
        let (rise, flash) = m.bump();
        assert_eq!(rise, 0.0, "no hop under Reduce motion");
        assert!(flash > 0.0, "the light stays");
    }

    #[test]
    fn camera_settles_into_home_and_stops_for_the_pointer() {
        let t0 = Instant::now();
        let mut m = Motion::new(t0);
        let home = printdex_render::View::default();
        m.camera_settle(home, t0);
        m.now = t0 + ms(1);
        assert!(m.camera(home).camera.azimuth < home.camera.azimuth);
        m.now = t0 + ms(200);
        let mid = m.camera(home);
        assert!(mid.camera.azimuth < home.camera.azimuth && mid.zoom < home.zoom);
        m.now = t0 + SETTLE;
        assert_eq!(m.camera(home), home);
        m.camera_settle(home, m.now);
        m.camera_stop();
        assert_eq!(m.camera(home), home);
        assert!(!m.animating(m.now));
    }
}
