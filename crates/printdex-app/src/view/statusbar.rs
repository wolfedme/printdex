//! Status bar: counts and key hints.

use iced::widget::{Space, container, row, text};
use iced::{Alignment, Element, Length};

use crate::app::{App, Message};
use crate::format::group;
use crate::i18n::{Arg, t, t_args};
use crate::theme::{self, Palette};

pub fn view(app: &App, p: Palette) -> Element<'_, Message> {
    let s = &app.search;
    let n = s.len() as u64;
    let models = t_args(
        "status-models",
        &[("count", Arg::count(n)), ("n", Arg::str(group(n)))],
    );
    let libs = app.libraries.len() as u64;
    let libraries = t_args(
        "status-libraries",
        &[("count", Arg::count(libs)), ("n", Arg::str(group(libs)))],
    );

    // Scan progress shows in the sidebar and wins over measuring.
    let measuring =
        measuring_label(app).map(|label| text(label).size(theme::SIZE_CAPTION).color(p.n.ink_3));

    container(
        row![
            text(models)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM),
            text("·").size(theme::SIZE_CAPTION).color(p.n.ink_3),
            text(libraries)
                .size(theme::SIZE_CAPTION)
                .font(theme::FONT_MEDIUM),
            Space::new().width(Length::Fill),
            measuring,
            // Each key stays with its label; the hints sit apart from each
            // other, as on the model view.
            row![
                hint(p, "/", t("status-key-search")),
                hint(p, "↑↓←→", t("status-key-move")),
                hint(p, "Enter", t("status-key-open-model")),
                hint(p, "Q", t("status-key-queue")),
                hint(p, "F", t("status-key-favourite")),
                hint(p, "Esc", t("status-key-clear")),
            ]
            // The sheet with every key, when there's room to say so.
            .push((!app.compact()).then(|| hint(p, "?", t("status-key-shortcuts"))))
            .spacing(theme::S6)
            .align_y(Alignment::Center),
        ]
        .spacing(theme::S4)
        .align_y(Alignment::Center),
    )
    .height(theme::STATUSBAR_HEIGHT)
    .padding([0.0, theme::S7])
    .align_y(Alignment::Center)
    .style(move |_| p.bar())
    .into()
}

/// "Measuring sizes · N left" while parts wait to be measured and no scan runs.
fn measuring_label(app: &App) -> Option<String> {
    (app.scans.is_empty() && app.measuring_left > 0).then(|| {
        t_args(
            "status-measuring",
            &[("n", Arg::str(group(app.measuring_left)))],
        )
    })
}

pub(super) fn hint<'a>(p: Palette, key: &'static str, label: String) -> Element<'a, Message> {
    row![
        super::widgets::key(p, key),
        text(label)
            .size(theme::SIZE_CAPTION)
            .font(theme::FONT_MEDIUM),
    ]
    .spacing(theme::S3)
    .align_y(Alignment::Center)
    .into()
}

/// The bar under a page that has only its way out to say (Filament,
/// Printers, Presets, Settings), so every screen ends the same way.
pub fn page<'a>(p: Palette) -> Element<'a, Message> {
    container(
        row![
            Space::new().width(Length::Fill),
            hint(p, "?", t("status-key-shortcuts")),
            hint(p, "Esc", t("status-key-back")),
        ]
        .spacing(theme::S6)
        .align_y(Alignment::Center),
    )
    .height(theme::STATUSBAR_HEIGHT)
    .padding([0.0, theme::S7])
    .align_y(Alignment::Center)
    .style(move |_| p.bar())
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::app;
    use printdex_core::{EngineEvent, LibraryId};

    #[test]
    fn status_shows_measure_progress_until_zero() {
        let mut a = app();
        assert!(measuring_label(&a).is_none());
        let _ = a.update(Message::Engine(EngineEvent::Measured {
            models: vec![],
            left: 1200,
        }));
        let label = measuring_label(&a).unwrap();
        assert!(label.contains("Measuring sizes"), "{label}");
        assert!(label.contains("1,200") || label.contains("1 200") || label.contains("1200"));
        // A running scan wins.
        let lib = LibraryId::new();
        let _ = a.update(Message::Engine(EngineEvent::ScanStarted { library: lib }));
        assert!(measuring_label(&a).is_none());
        let _ = a.update(Message::Engine(EngineEvent::ScanFinished {
            library: lib,
            summary: Default::default(),
        }));
        assert!(measuring_label(&a).is_some());
        let _ = a.update(Message::Engine(EngineEvent::Measured {
            models: vec![],
            left: 0,
        }));
        assert!(measuring_label(&a).is_none());
    }
}
