//! The heading of a folder section in the overview: fold chevron, folder
//! name (opens the folder) and model count.

use iced::widget::{Space, button, column, container, mouse_area, row, text};
use iced::{Alignment, Element, Length};
use printdex_core::Scope;

use crate::app::{App, Message};
use crate::format::group;
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
use crate::sections::{SECTION_HEADING, Section};
use crate::theme::{self, Palette};

/// The last segment of a folder path.
fn leaf(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

pub fn view<'a>(app: &'a App, p: Palette, section: &Section, folded: bool) -> Element<'a, Message> {
    let key = section.key.clone();
    let library = app.library(key.library_id);
    let library_name = library.map(|l| l.display_name.clone()).unwrap_or_default();
    let tip = if folded {
        t("section-unfold")
    } else {
        t("section-fold")
    };
    // One chevron that turns between down (open) and right (folded).
    let turn = app.motion.chevron(&key, folded);
    let chevron = icons::icon(Icon::ChevronDown, theme::ICON_DENSE, p.n.ink_2).rotation(
        iced::Rotation::Floating(iced::Radians(-std::f32::consts::FRAC_PI_2 * turn)),
    );
    let fold = super::widgets::with_tip(
        p,
        button(chevron)
            .padding([5.0, theme::S2])
            .style(move |_, status| p.button_ghost(status))
            .on_press(Message::ToggleSection(key.clone())),
        tip,
    );

    // The library before the title and the count after it: the same small
    // text, on the title's baseline.
    let caption = |s: String| {
        super::widgets::on_baseline(
            text(s)
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_3)
                .wrapping(text::Wrapping::None),
            theme::SIZE_CAPTION,
            theme::SIZE_SECTION,
        )
    };

    let mut line = row![fold].spacing(theme::S3).align_y(Alignment::Center);
    // With several libraries on one page, say whose folder this is.
    let several = app.libraries.len() > 1
        && !matches!(
            app.search.query.scope,
            Scope::Library(_) | Scope::Folder(..)
        );
    if several && !key.loose {
        line = line.push(caption(library_name.clone()));
    }
    let title = |s: String| {
        text(s)
            .size(theme::SIZE_SECTION)
            .font(theme::FONT_BOLD)
            .color(p.n.ink)
            .wrapping(text::Wrapping::None)
    };
    line = if key.loose {
        // Models right in the scope root: the root itself, not a link.
        let name = if key.path.is_empty() {
            library_name
        } else {
            leaf(&key.path).to_owned()
        };
        line.push(title(t_args("section-loose", &[("name", Arg::str(name))])))
    } else {
        line.push(
            mouse_area(title(leaf(&key.path).to_owned()))
                .on_press(Message::SelectScope(Scope::Folder(
                    key.library_id,
                    key.path.clone(),
                )))
                .interaction(iced::mouse::Interaction::Pointer),
        )
    };
    let n = section.len as u64;
    line = line.push(caption(t_args(
        "section-count",
        &[("count", Arg::count(n)), ("n", Arg::str(group(n)))],
    )));
    // Headings sit 8px above what they name (DESIGN.md › Layout).
    container(column![
        Space::new().height(Length::Fill),
        line,
        Space::new().height(theme::S4)
    ])
    .height(SECTION_HEADING)
    .width(Length::Fill)
    .clip(true)
    .into()
}
