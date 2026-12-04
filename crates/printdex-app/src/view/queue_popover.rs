//! Queue and favourite on cards and list rows (print queue design §7.1),
//! and the entry popover that hangs from the Queue button.

use iced::widget::{Space, column, container, row, text};
use iced::{Alignment, Element, Length};
use printdex_core::ModelHit;

use super::dropdown::dropdown;
use super::focus::button;
use super::widgets::with_tip;
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::motion::{Cue, DROP};
use crate::queue_ui::{Anchor, MAX_AMOUNT, PopMsg, Qu, QueuePopover};
use crate::theme::{self, Palette};

/// Width of the entry popover.
const POPOVER_WIDTH: f32 = 280.0;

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
                .font(theme::FONT_MEDIUM),
            text(place_text(place))
                .size(theme::SIZE_DATA)
                .font(theme::FONT_DATA),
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
        row![
            icons::icon(icon, theme::ICON_DENSE, fg),
            text(label)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_STRONG),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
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
        .on_dismiss(Message::Queue(Qu::Pop(PopMsg::Close)));
    row![star, queue]
        .spacing(theme::S2)
        .align_y(Alignment::Center)
        .into()
}

/// The popover: how many, then Save (or Add) / Remove / Close. Place,
/// parts and note join it on the model page.
pub fn view<'a>(app: &App, p: Palette, pop: &QueuePopover) -> Element<'a, Message> {
    let p = p.faded(app.motion.appear(Cue::Menu));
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
                .on_press_maybe(to.map(|n| Message::Queue(Qu::Pop(PopMsg::Amount(n))))),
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

    let ready = pop.ready();
    let save_label = if pop.existing {
        t("queue-pop-save")
    } else {
        t_args(
            "queue-add-many",
            &[
                ("count", Arg::count(u64::from(n))),
                ("n", Arg::str(n.to_string())),
            ],
        )
    };
    let save = button(
        text(save_label)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_STRONG),
    )
    .height(theme::CONTROL_SMALL)
    .padding([theme::S2, theme::S4])
    .style(move |_, status| p.button_primary(status))
    .on_press_maybe(ready.then_some(Message::Queue(Qu::Pop(PopMsg::Save))));
    let close = button(text(t("queue-pop-close")).size(theme::SIZE_CAPTION))
        .height(theme::CONTROL_SMALL)
        .padding([theme::S2, theme::S4])
        .style(move |_, status| p.button_ghost(status))
        .on_press(Message::Queue(Qu::Pop(PopMsg::Close)));
    let mut actions = row![].spacing(theme::S2).align_y(Alignment::Center);
    if pop.existing {
        actions = actions.push(
            button(text(t("queue-pop-remove")).size(theme::SIZE_CAPTION))
                .height(theme::CONTROL_SMALL)
                .padding([theme::S2, theme::S4])
                .style(move |_, status| p.button_ghost(status))
                .on_press_maybe(ready.then_some(Message::Queue(Qu::Pop(PopMsg::Remove)))),
        );
    }
    actions = actions
        .push(Space::new().width(Length::Fill))
        .push(close)
        .push(save);

    let mut body = column![
        text(title)
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink),
        amount,
    ]
    .spacing(theme::S5);
    if !ready {
        body = body.push(
            text(t("queue-pop-loading"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3),
        );
    }
    body = body.push(actions);
    container(body)
        .padding(theme::S5)
        .width(Length::Fill)
        .style(move |_| p.dialog())
        .into()
}
