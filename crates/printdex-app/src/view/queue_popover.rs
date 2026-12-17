//! Queue and favourite on cards and list rows (print queue design §7.1),
//! and the entry popover that hangs from the Queue button.

use iced::widget::{
    Space, checkbox, column, container, mouse_area, row, scrollable, text, text_input,
};
use iced::{Alignment, Element, Length};
use printdex_core::{ModelHit, ModelId, Place, QueueItem};

use super::dropdown::dropdown;
use super::focus::button;
use super::widgets::with_tip;
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::{Cue, DROP};
use crate::queue_ui::{Anchor, MAX_AMOUNT, PopMsg, Qu, QueuePopover, add_label};
use crate::theme::{self, Palette};

/// Width of the entry popover.
pub const POPOVER_WIDTH: f32 = 300.0;
/// The card's Queue / "In queue" button: one width for both labels, so the
/// star beside it never moves when the label changes.
pub const QUEUE_BUTTON_WIDTH: f32 = 92.0;
/// The star and Queue buttons together (the list keeps this much room
/// for them, hovered or not).
pub const ACTIONS_WIDTH: f32 = theme::CONTROL_SMALL + theme::S2 + QUEUE_BUTTON_WIDTH;
/// Tallest the "After…" list gets before it scrolls.
const AFTER_LIST_HEIGHT: f32 = 240.0;

/// How much the card's buttons show, `0..=1`: while hovered or under the
/// keyboard cursor (fading in 160 ms), and while its popover is open.
pub fn actions_shown(app: &App, id: printdex_core::ModelId) -> f32 {
    if app.queue.popover.as_ref().is_some_and(|p| p.model == id) {
        return 1.0;
    }
    app.motion
        .hover_amount(id)
        .max(app.motion.selection(id, app.selected))
}

/// "In queue · #2": list icon, the place in mono.
pub fn pill<'a>(p: Palette, place: u32) -> Element<'a, Message> {
    container(
        row![
            icons::icon(Icon::List, theme::ICON_CHIP, p.n.ink_2),
            text(t("queue-pill"))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_MEDIUM)
                .wrapping(text::Wrapping::None),
            text(place_text(place))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(theme::S2)
        .align_y(Alignment::Center),
    )
    .padding([1.0, 7.0])
    .style(move |_| p.chip())
    .into()
}

/// "#2" for the list's badge and the pill.
pub fn place_text(place: u32) -> String {
    t_args("queue-place", &[("place", Arg::str(place.to_string()))])
}

/// The star of a favourite at rest, in the accent (a state the user set).
pub fn rest_star<'a>(p: Palette, size: f32) -> Element<'a, Message> {
    icons::icon(Icon::StarFilled, size, p.t.accent).into()
}

/// The star toggle and the Queue / "In queue" button, small variant.
pub fn actions<'a>(app: &'a App, p: Palette, hit: &ModelHit) -> Element<'a, Message> {
    let id = hit.id;
    let star_icon = if hit.favourite {
        icons::icon(Icon::StarFilled, theme::ICON_DENSE, p.t.accent)
    } else {
        icons::icon(Icon::Star, theme::ICON_DENSE, p.n.ink_2)
    };
    let star = with_tip(
        p,
        button(star_icon)
            .width(theme::CONTROL_SMALL)
            .height(theme::CONTROL_SMALL)
            .padding(theme::S3)
            .style(move |_, status| p.button_secondary(status))
            .on_press(Message::Queue(Qu::ToggleFavourite(id))),
        t(if hit.favourite {
            "favourite-remove"
        } else {
            "favourite-add"
        }),
    );
    let queued = hit.queue_place.is_some();
    let (icon, label, fg) = if queued {
        (Icon::List, t("queue-in-queue"), p.t.accent_ink)
    } else {
        (Icon::ListPlus, t("queue-button"), p.t.on_primary)
    };
    let queue = button(
        container(
            row![
                icons::icon(icon, theme::ICON_DENSE, fg),
                text(label)
                    .size(theme::SIZE_CAPTION)
                    .font(theme::FONT_STRONG)
                    .wrapping(text::Wrapping::None),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        )
        .center_x(Length::Fill),
    )
    .width(QUEUE_BUTTON_WIDTH)
    .height(theme::CONTROL_SMALL)
    .padding([theme::S2, theme::S4])
    .style(move |_, status| {
        if queued {
            // The pressed style: it is on the queue.
            p.button_secondary(iced::widget::button::Status::Pressed)
        } else {
            p.button_primary(status)
        }
    })
    .on_press(Message::Queue(Qu::Quick(id)));
    let menu = app
        .queue
        .popover
        .as_ref()
        .filter(|pop| pop.model == id && pop.anchor == Anchor::Card)
        .map(|pop| view(app, p, pop));
    let queue = dropdown(queue, menu, POPOVER_WIDTH)
        .drop(app.motion.travel(Cue::Menu, DROP))
        .on_dismiss(Message::Queue(Qu::Pop(PopMsg::Dismiss)))
        .capture_dismiss();
    row![star, queue]
        .spacing(theme::S2)
        .align_y(Alignment::Center)
        .into()
}

/// Where the entry goes, as the segmented control shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seg {
    Next,
    End,
    After,
}

/// A label over its control.
fn labelled<'a>(p: Palette, label: String, control: Element<'a, Message>) -> Element<'a, Message> {
    column![
        text(label)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM)
            .color(p.n.ink_2),
        control,
    ]
    .spacing(theme::S2)
    .into()
}

/// The popover ("Add to print queue", print queue design §7.2-§7.3): how
/// many, place, parts (when there are several), note, then Remove /
/// Cancel / Add or Save.
pub fn view<'a>(app: &App, p: Palette, pop: &QueuePopover) -> Element<'a, Message> {
    let p = p.faded(app.motion.appear(Cue::Menu));
    let pm = |m: PopMsg| Message::Queue(Qu::Pop(m));
    let title = t(if pop.existing {
        "queue-pop-title-edit"
    } else {
        "queue-pop-title-add"
    });
    let n = pop.opts.wanted;
    let step = |icon: Icon, tip: &str, to: Option<u32>| {
        let fg = if to.is_some() { p.n.ink_2 } else { p.n.ink_3 };
        with_tip(
            p,
            button(icons::icon(icon, theme::ICON_DENSE, fg))
                .width(theme::CONTROL_SMALL)
                .height(theme::CONTROL_SMALL)
                .padding(theme::S3)
                .style(move |_, status| p.button_secondary(status))
                .on_press_maybe(to.map(|n| pm(PopMsg::Amount(n)))),
            t(tip),
        )
    };
    let amount = row![
        text(t("queue-pop-amount"))
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM)
            .color(p.n.ink_2)
            .width(Length::Fill),
        step(Icon::Minimize, "queue-pop-less", (n > 1).then(|| n - 1)),
        text(n.to_string())
            .size(theme::SIZE_BODY)
            .font(theme::FONT_DATA)
            .width(theme::S9)
            .align_x(Alignment::Center),
        step(
            Icon::Plus,
            "queue-pop-more",
            (n < MAX_AMOUNT).then(|| n + 1)
        ),
    ]
    .spacing(theme::S2)
    .align_y(Alignment::Center);
    let amount: Element<'a, Message> = match pop.progress() {
        Some((printed, left)) => column![
            amount,
            text(t_args(
                if left == 0 {
                    "queue-pop-printed-done"
                } else {
                    "queue-pop-printed"
                },
                &[
                    ("printed", Arg::count(u64::from(printed))),
                    ("left", Arg::count(u64::from(left))),
                ],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_3),
        ]
        .spacing(theme::S1)
        .into(),
        None => amount.into(),
    };

    // Place: Next up / At the end / After…, and which one it follows.
    let seg = match pop.opts.place {
        Place::Next => Seg::Next,
        Place::End => Seg::End,
        Place::After(_) => Seg::After,
    };
    let segments = super::widgets::segmented(
        p,
        &[
            (Seg::Next, None, Some(t("queue-place-next"))),
            (Seg::End, None, Some(t("queue-place-end"))),
            (Seg::After, None, Some(t("queue-place-after"))),
        ],
        seg,
        move |s| match s {
            Seg::Next => pm(PopMsg::Place(Place::Next)),
            Seg::End => pm(PopMsg::Place(Place::End)),
            Seg::After => pm(PopMsg::AfterList(true)),
        },
    );
    let mut place = column![segments].spacing(theme::S3);
    if let Some(name) = pop.after_name() {
        place = place.push(after_select(app, p, pop, name));
    } else if pop.after_none {
        place = place.push(
            text(t("queue-pop-after-none"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }

    let mut body = column![
        text(title)
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        amount,
        labelled(p, t("queue-pop-place"), place.into()),
    ]
    .spacing(theme::S5);

    if pop.shows_parts() {
        let mut checks = column![].spacing(theme::S3);
        for name in pop.parts.iter().flatten() {
            let on = pop.part_on(name);
            let only = on && !pop.opts.parts.is_empty() && pop.opts.parts.len() == 1;
            let owned = name.clone();
            let check = checkbox(on)
                .label(name.clone())
                .size(theme::ICON)
                .text_size(theme::SIZE_BODY)
                .font(theme::FONT_DATA)
                .spacing(theme::S3)
                .style(move |_, status| p.checkbox(status))
                // The last part on stays on.
                .on_toggle_maybe((!only).then_some(move |on| pm(PopMsg::Part(owned.clone(), on))));
            checks = checks.push(super::focus::wrap(check, 4.0));
        }
        body = body.push(labelled(p, t("queue-pop-parts"), checks.into()));
    }

    let note = text_input(&t("queue-pop-note-placeholder"), &pop.opts.note)
        .on_input(move |s| pm(PopMsg::Note(s)))
        .on_submit_maybe(pop.ready().then_some(pm(PopMsg::Save)))
        .size(theme::SIZE_BODY)
        .padding([5.0, theme::S4])
        .style(move |_, status| p.search_field(status));
    body = body.push(labelled(p, t("queue-pop-note"), note.into()));

    let ready = pop.ready();
    if !ready {
        body = body.push(
            text(t("queue-pop-loading"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    let save_label = if pop.existing {
        t("queue-pop-save")
    } else {
        add_label(n)
    };
    let save = button(
        text(save_label)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_STRONG),
    )
    .height(theme::CONTROL_SMALL)
    .padding([theme::S2, theme::S4])
    .style(move |_, status| p.button_primary(status))
    .on_press_maybe(ready.then_some(pm(PopMsg::Save)));
    let cancel = button(text(t("queue-pop-cancel")).size(theme::SIZE_CAPTION))
        .height(theme::CONTROL_SMALL)
        .padding([theme::S2, theme::S4])
        .style(move |_, status| p.button_ghost(status))
        .on_press(pm(PopMsg::Close));
    let mut actions = row![].spacing(theme::S2).align_y(Alignment::Center);
    if pop.existing {
        actions = actions.push(
            button(text(t("queue-pop-remove")).size(theme::SIZE_CAPTION))
                .height(theme::CONTROL_SMALL)
                .padding([theme::S2, theme::S4])
                .style(move |_, status| p.button_ghost(status))
                .on_press_maybe(ready.then_some(pm(PopMsg::Remove))),
        );
    }
    actions = actions
        .push(Space::new().width(Length::Fill))
        .push(cancel)
        .push(save);
    body = body.push(actions);
    // On a short window the popover gets only the room there is and
    // scrolls (the dropdown keeps it on screen).
    container(
        scrollable(container(body).padding(theme::S5))
            .height(Length::Shrink)
            .style(move |_, s| p.scrollbar(s)),
    )
    .width(Length::Fill)
    .style(move |_| p.dialog())
    .into()
}

/// "After: Wall hook ▾": the entry it follows, with the list of queued
/// models to pick from.
fn after_select<'a>(
    app: &App,
    p: Palette,
    pop: &QueuePopover,
    name: String,
) -> Element<'a, Message> {
    let open = pop.after_open;
    let anchor = with_tip(
        p,
        button(
            row![
                text(name)
                    .size(theme::SIZE_BODY)
                    .wrapping(text::Wrapping::None)
                    .width(Length::Fill),
                icons::icon(Icon::ChevronDown, theme::ICON_DENSE, p.n.ink_2),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .height(theme::CONTROL_SMALL)
        .padding([theme::S2, theme::S4])
        .style(move |_, status| {
            if open {
                p.button_secondary(iced::widget::button::Status::Pressed)
            } else {
                p.button_secondary(status)
            }
        })
        .on_press(Message::Queue(Qu::Pop(PopMsg::AfterList(!open)))),
        t("queue-pop-after-tip"),
    );
    let menu = open.then(|| {
        let p = p.faded(app.motion.appear(Cue::SubMenu));
        let current = match pop.opts.place {
            Place::After(m) => Some(m),
            _ => None,
        };
        let mut list = column![].spacing(theme::S1);
        for (id, name) in pop.after_choices() {
            let on = current == Some(*id);
            list = list.push(
                button(
                    row![
                        text(name.clone())
                            .size(theme::SIZE_CAPTION)
                            .wrapping(text::Wrapping::None)
                            .width(Length::Fill),
                        if on {
                            Element::from(icons::icon(
                                Icon::Check,
                                theme::ICON_DENSE,
                                p.t.accent_ink,
                            ))
                        } else {
                            Space::new().width(theme::ICON_DENSE).into()
                        },
                    ]
                    .spacing(theme::S3)
                    .align_y(Alignment::Center),
                )
                .width(Length::Fill)
                .padding([5.0, theme::S4])
                .style(move |_, status| p.button_ghost(status))
                .on_press(Message::Queue(Qu::Pop(PopMsg::Place(Place::After(*id))))),
            );
        }
        // Clicks between the rows stay inside the list.
        mouse_area(
            container(scrollable(list).height(Length::Shrink))
                .padding(theme::S2)
                .max_height(AFTER_LIST_HEIGHT)
                .width(Length::Fill)
                .style(move |_| p.dialog()),
        )
        .interaction(iced::mouse::Interaction::Idle)
        .into()
    });
    dropdown(anchor, menu, POPOVER_WIDTH - 2.0 * theme::S5)
        .drop(app.motion.travel(Cue::SubMenu, DROP))
        .on_dismiss(Message::Queue(Qu::Pop(PopMsg::AfterList(false))))
        .into()
}

/// The model page's star, after the catalogue number.
pub fn header_star<'a>(p: Palette, id: ModelId, favourite: bool) -> Element<'a, Message> {
    let icon = if favourite {
        icons::icon(Icon::StarFilled, theme::ICON, p.t.accent)
    } else {
        icons::icon(Icon::Star, theme::ICON, p.n.ink_3)
    };
    with_tip(
        p,
        button(icon)
            .padding(theme::S2)
            .style(move |_, status| p.button_ghost(status))
            .on_press(Message::Queue(Qu::ToggleFavourite(id))),
        t(if favourite {
            "favourite-remove"
        } else {
            "favourite-add"
        }),
    )
}

/// The model page's split button, "Add to queue | ▾", secondary (Log a
/// print stays the one primary). Queued, its main part reads "In queue ·
/// #2" in the pressed style and opens the entry; ▾ always opens the
/// options. The popover hangs from it.
pub fn header_button<'a>(
    app: &'a App,
    p: Palette,
    id: ModelId,
    compact: bool,
) -> Element<'a, Message> {
    let place = app.page_entry().map(|i| i.place);
    let open = app
        .queue
        .popover
        .as_ref()
        .filter(|pop| pop.model == id && pop.anchor == Anchor::Header);
    let (icon, label, fg) = match place {
        Some(n) => (
            Icon::List,
            t_args("queue-header-in", &[("place", Arg::str(n.to_string()))]),
            p.t.accent_ink,
        ),
        None => (Icon::ListPlus, t("queue-header-add"), p.n.ink_2),
    };
    let mut content = row![icons::icon(icon, theme::ICON, fg)]
        .spacing(theme::ICON_GAP)
        .align_y(Alignment::Center);
    if !compact || place.is_some() {
        content = content.push(text(label.clone()).size(theme::SIZE_BODY));
    }
    let queued = place.is_some();
    let main = button(content)
        .height(theme::CONTROL_HEIGHT)
        .padding([8.0, theme::S5])
        .style(move |_, status| {
            Palette::split_half(
                if queued {
                    p.button_secondary(iced::widget::button::Status::Pressed)
                } else {
                    p.button_secondary(status)
                },
                true,
            )
        })
        .on_press(Message::Queue(Qu::Quick(id)));
    let main: Element<'a, Message> = if compact && !queued {
        with_tip(p, main, label)
    } else {
        main.into()
    };
    let pressed = open.is_some();
    let chevron = with_tip(
        p,
        button(icons::icon(
            Icon::ChevronDown,
            theme::ICON_DENSE,
            if pressed { p.t.accent_ink } else { p.n.ink_2 },
        ))
        .height(theme::CONTROL_HEIGHT)
        .padding([8.0, theme::S2])
        // Pressed while its popover is open.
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
        .on_press(if open.is_some() {
            Message::Queue(Qu::Pop(PopMsg::Dismiss))
        } else {
            Message::Queue(Qu::Options(id))
        }),
        t("queue-header-options"),
    );
    let menu = open.map(|pop| view(app, p, pop));
    dropdown(row![main, chevron], menu, POPOVER_WIDTH)
        .drop(app.motion.travel(Cue::Menu, DROP))
        .on_dismiss(Message::Queue(Qu::Pop(PopMsg::Dismiss)))
        .capture_dismiss()
        .into()
}

/// The side column's "In the queue" pane: place, prints left, parts,
/// note, and Edit (the entry popover).
pub fn side_pane<'a>(p: Palette, item: &QueueItem, width: f32) -> Element<'a, Message> {
    let row_of = |label: String, value: Element<'a, Message>| -> Element<'a, Message> {
        row![
            text(label)
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3)
                .width(110),
            container(value).width(Length::Fill),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center)
        .into()
    };
    let value = |s: String, mono: bool| -> Element<'a, Message> {
        text(s)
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
            .color(p.n.ink)
            .into()
    };
    // A pencil, like the recipe card's edit.
    let edit = super::widgets::ghost_icon(
        p,
        Icon::Rename,
        t("queue-pane-edit"),
        Message::Queue(Qu::Options(item.entry.model)),
    );
    let parts = if item.entry.parts.is_empty() {
        value(t("queue-pane-whole"), false)
    } else {
        value(item.entry.parts.join(", "), true)
    };
    let mut col = column![
        row![
            icons::icon(Icon::List, theme::ICON, p.n.ink_2),
            text(t("queue-pane-title"))
                .size(theme::SIZE_SECTION)
                .font(theme::FONT_BOLD)
                .color(p.n.ink),
            Space::new().width(Length::Fill),
            edit,
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
        row_of(t("queue-pane-place"), value(place_text(item.place), true)),
        row_of(
            t("queue-pop-amount"),
            value(
                t_args(
                    "queue-pane-left",
                    &[
                        ("left", Arg::str(item.left.to_string())),
                        ("wanted", Arg::str(item.entry.wanted.to_string())),
                    ],
                ),
                false,
            ),
        ),
        row_of(t("queue-pane-parts"), parts),
    ]
    .spacing(theme::S4);
    if !item.entry.note.trim().is_empty() {
        col = col.push(row_of(
            t("queue-pane-note"),
            value(item.entry.note.clone(), false),
        ));
    }
    container(col)
        .padding(theme::S6)
        .width(width)
        .style(move |_| p.pane(false, false))
        .into()
}
