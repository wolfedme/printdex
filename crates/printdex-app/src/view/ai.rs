//! Settings › AI (AI print advice spec, goal 4) and the strings for advice
//! errors.

use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length};
use printdex_core::advice::{AdviceError, AiConfig};

use super::backup::input;
use super::focus::{button, toggler};
use super::settings::{heading, setting, small_button};
use super::widgets::{self, segmented};
use crate::ai_ui::{Ax, Kind};
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::theme::{self, Palette};

fn ax(m: Ax) -> Message {
    Message::Ai(m)
}

/// The words for an advice error.
pub fn error_text(e: &AdviceError) -> String {
    match e {
        AdviceError::Off => t("ai-error-off"),
        AdviceError::NoKey => t("ai-error-no-key"),
        AdviceError::Unreachable(at) => {
            t_args("ai-error-unreachable", &[("at", Arg::str(at.clone()))])
        }
        AdviceError::KeyRejected => t("ai-error-key"),
        AdviceError::ModelNotFound(m) => {
            t_args("ai-error-model", &[("model", Arg::str(m.clone()))])
        }
        AdviceError::RateLimited => t("ai-error-rate"),
        AdviceError::Refused => t("ai-error-refused"),
        AdviceError::BadAnswer => t("ai-error-bad-answer"),
        AdviceError::Cancelled => t("ai-error-cancelled"),
        AdviceError::TimedOut => t("ai-error-timeout"),
        AdviceError::Other(s) => t_args("ai-error-other", &[("error", Arg::str(s.clone()))]),
    }
}

/// Settings › AI.
pub fn settings(app: &App, p: Palette) -> Element<'_, Message> {
    let ai = &app.ai;
    let kind = Kind::of(&ai.file.config);
    let provider = segmented(
        p,
        &[
            (Kind::Off, None, Some(t("ai-off"))),
            (Kind::Local, None, Some(t("ai-local"))),
            (Kind::Claude, None, Some(t("ai-claude"))),
        ],
        kind,
        |k| ax(Ax::Provider(k)),
    );
    let mut col = column![
        heading(p, t("settings-ai"), t("settings-ai-body")),
        setting(p, t("ai-provider"), t("ai-provider-body"), provider),
    ]
    .spacing(theme::S5);

    match &ai.file.config {
        AiConfig::Off => {}
        AiConfig::Local { url, model } => {
            col = col.push(input(
                p,
                t("ai-url"),
                printdex_core::advice::provider::OLLAMA_URL,
                url,
                |u| ax(Ax::Url(u)),
                false,
            ));
            let models: Element<'_, Message> = match &ai.models {
                None => text(t("ai-models-loading"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2)
                    .into(),
                Some(Err(e)) => column![
                    text(e.clone())
                        .size(theme::SIZE_CAPTION)
                        .color(p.status.fail),
                    text(t("ai-local-help"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2),
                    row![small_button(p, t("ai-models-retry"), ax(Ax::LoadModels))],
                ]
                .spacing(theme::S2)
                .into(),
                Some(Ok(list)) if list.is_empty() => text(t("ai-models-none"))
                    .size(theme::SIZE_CAPTION)
                    .color(p.n.ink_2)
                    .into(),
                Some(Ok(list)) => {
                    let mut c = column![].spacing(theme::S1);
                    for (name, vision) in list {
                        let picked = name == model;
                        let label = if *vision {
                            t_args("ai-model-vision", &[("model", Arg::str(name.clone()))])
                        } else {
                            name.clone()
                        };
                        c = c.push(
                            button(text(label).size(theme::SIZE_BODY))
                                .width(Length::Fill)
                                .padding([6.0, theme::S4])
                                .style(move |_, status| {
                                    p.rail_item_wash(if picked { 1.0 } else { 0.0 }, status)
                                })
                                .on_press(ax(Ax::LocalModel(name.clone()))),
                        );
                    }
                    c.into()
                }
            };
            col = col.push(
                column![
                    text(t("ai-model"))
                        .size(theme::SIZE_BODY)
                        .font(theme::FONT_STRONG)
                        .color(p.n.ink),
                    models
                ]
                .spacing(theme::S2),
            );
        }
        AiConfig::Claude { model } => {
            let key: Element<'_, Message> = if ai.has_key {
                row![
                    text(t("ai-key-saved"))
                        .size(theme::SIZE_BODY)
                        .color(p.n.ink_2)
                        .width(Length::Fill),
                    small_button(p, t("ai-key-forget"), ax(Ax::ForgetKey)),
                ]
                .align_y(Alignment::Center)
                .into()
            } else {
                row![
                    container(input(
                        p,
                        t("ai-key"),
                        "sk-ant-…",
                        &ai.key_draft,
                        |k| ax(Ax::Key(k)),
                        true
                    ))
                    .width(Length::Fill),
                    small_button(p, t("ai-key-save"), ax(Ax::SaveKey)),
                ]
                .spacing(theme::S3)
                .align_y(Alignment::Center)
                .into()
            };
            col = col
                .push(key)
                .push(
                    text(t("ai-key-where"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2),
                )
                .push(input(
                    p,
                    t("ai-model"),
                    printdex_core::advice::provider::CLAUDE_MODEL,
                    model,
                    |m| ax(Ax::ClaudeModel(m)),
                    false,
                ))
                .push(
                    text(t("ai-claude-sends"))
                        .size(theme::SIZE_CAPTION)
                        .color(p.n.ink_2),
                );
        }
    }

    if kind != Kind::Off {
        let test_line: Element<'_, Message> = match (&ai.test, ai.testing) {
            (_, true) => text(t("ai-testing"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2)
                .into(),
            (Some(Ok(label)), _) => {
                text(t_args("ai-test-ok", &[("model", Arg::str(label.clone()))]))
                    .size(theme::SIZE_CAPTION)
                    .color(p.status.ok)
                    .into()
            }
            (Some(Err(e)), _) => text(e.clone())
                .size(theme::SIZE_CAPTION)
                .color(p.status.fail)
                .into(),
            (None, false) => Space::new().into(),
        };
        col = col.push(
            row![small_button(p, t("ai-test"), ax(Ax::Test)), test_line]
                .spacing(theme::S4)
                .align_y(Alignment::Center),
        );
        let pictures = toggler(ai.file.pictures)
            .size(20)
            .style(move |_, status| p.toggler(status))
            .on_toggle(|on| ax(Ax::Pictures(on)));
        col = col.push(widgets::hairline(p)).push(setting(
            p,
            t("ai-pictures"),
            t("ai-pictures-body"),
            pictures.into(),
        ));
        let sent: Element<'_, Message> = match (&ai.last_sent, ai.show_sent) {
            (None, _) => text(t("ai-sent-none"))
                .size(theme::SIZE_CAPTION)
                .color(p.n.ink_2)
                .into(),
            (Some(_), false) => {
                row![small_button(p, t("ai-sent-show"), ax(Ax::ShowSent(true)))].into()
            }
            (Some(s), true) => column![
                row![small_button(p, t("ai-sent-hide"), ax(Ax::ShowSent(false)))],
                container(
                    scrollable(
                        text(s.clone())
                            .size(theme::SIZE_CAPTION)
                            .font(theme::FONT_DATA)
                            .color(p.n.ink_2)
                    )
                    .height(240)
                )
                .padding(theme::S4)
                .width(Length::Fill)
                .style(move |_| p.pane(false, false)),
            ]
            .spacing(theme::S3)
            .into(),
        };
        col = col.push(
            column![
                text(t("ai-sent"))
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_STRONG)
                    .color(p.n.ink),
                sent
            ]
            .spacing(theme::S2),
        );
    }
    col.into()
}
