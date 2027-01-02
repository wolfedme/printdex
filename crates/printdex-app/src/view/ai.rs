//! Settings › AI (AI print advice spec, goal 4) and the strings for advice
//! errors.

use iced::widget::{Space, column, container, row, scrollable, text};
use iced::{Alignment, Element, Length};
use printdex_core::advice::chatgpt::USAGE_PAGE;
use printdex_core::advice::{AdviceError, AiConfig, Moment, Service};
use printdex_core::{ModelData, ModelId};

use super::backup::input;
use super::focus::{button, toggler};
use super::settings::{heading, setting_group, setting_row, small_button};
use super::widgets::{self, segmented};
use crate::advice_ui::{AdviceState, SuggestView, model_label, suggest_view};
use crate::ai_ui::{AiUi, Ax, Kind, Place};
use crate::app::{App, Message};
use crate::i18n::{Arg, t, t_args};
use crate::icons::{self, Icon};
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
        AdviceError::NeedsPlan(s) => t_args("ai-error-plan", &[("service", Arg::str(s.clone()))]),
        AdviceError::SignedOut => t("ai-error-signed-out"),
        AdviceError::Declined => t("ai-error-declined"),
        AdviceError::NoPlanUse => t("ai-error-no-plan-use"),
        AdviceError::PlanLimit => t("ai-error-plan-limit"),
        AdviceError::RateLimited => t("ai-error-rate"),
        AdviceError::Refused => t("ai-error-refused"),
        AdviceError::BadAnswer => t("ai-error-bad-answer"),
        AdviceError::Cancelled => t("ai-error-cancelled"),
        AdviceError::TimedOut => t("ai-error-timeout"),
        AdviceError::Other(s) => t_args("ai-error-other", &[("error", Arg::str(s.clone()))]),
    }
}

/// A caption in quiet ink.
fn caption<'a>(p: Palette, s: String) -> Element<'a, Message> {
    text(s).size(theme::SIZE_CAPTION).color(p.n.ink_2).into()
}

/// A row to pick in a list: its name and, under it, what to know.
fn pick<'a>(
    p: Palette,
    name: String,
    about: Option<String>,
    picked: bool,
    msg: Ax,
) -> Element<'a, Message> {
    let mut c = column![text(name).size(theme::SIZE_BODY)];
    if let Some(about) = about {
        c = c.push(caption(p, about));
    }
    button(c)
        .width(Length::Fill)
        .padding([6.0, theme::S4])
        .style(move |_, status| p.rail_item_wash(if picked { 1.0 } else { 0.0 }, status))
        .on_press(ax(msg))
        .into()
}

/// A strong label over `body`.
fn labelled<'a>(p: Palette, label: String, body: Element<'a, Message>) -> Element<'a, Message> {
    column![
        text(label)
            .size(theme::SIZE_BODY)
            .font(theme::FONT_STRONG)
            .color(p.n.ink),
        body
    ]
    .spacing(theme::S2)
    .into()
}

/// The models to pick from, or why there are none.
fn model_list<'a>(
    p: Palette,
    ai: &'a AiUi,
    model: &str,
    help: Option<String>,
    none: String,
    on_pick: fn(String, bool) -> Ax,
) -> Element<'a, Message> {
    match &ai.models {
        None => caption(p, t("ai-models-loading")),
        Some(Err(e)) => {
            let mut c = column![
                text(e.clone())
                    .size(theme::SIZE_CAPTION)
                    .color(p.status.fail)
            ]
            .spacing(theme::S2);
            if let Some(help) = help {
                c = c.push(caption(p, help));
            }
            c.push(row![small_button(
                p,
                t("ai-models-retry"),
                ax(Ax::LoadModels)
            )])
            .into()
        }
        Some(Ok(list)) if list.is_empty() => caption(p, none),
        Some(Ok(list)) => {
            let mut c = column![].spacing(theme::S1);
            for (name, vision) in list {
                let label = if *vision {
                    t_args("ai-model-vision", &[("model", Arg::str(name.clone()))])
                } else {
                    name.clone()
                };
                c = c.push(pick(
                    p,
                    label,
                    None,
                    name == model,
                    on_pick(name.clone(), *vision),
                ));
            }
            // OpenRouter has dozens.
            if list.len() > LONG_LIST {
                scrollable(c).height(LIST_HEIGHT).into()
            } else {
                c.into()
            }
        }
    }
}

/// Where Claude API keys are made.
const CLAUDE_KEYS: &str = "https://platform.claude.com/settings/keys";

/// Model lists longer than this scroll on their own.
const LONG_LIST: usize = 8;
const LIST_HEIGHT: f32 = 240.0;

/// The online services, each with what it costs and does with the data.
fn services<'a>(p: Palette, kind: Kind) -> Element<'a, Message> {
    let mut c = column![].spacing(theme::S1);
    let online = Service::ALL.map(Kind::Online);
    // ChatGPT and Claude before "Other".
    let (named, other) = online.split_at(online.len() - 1);
    for k in named
        .iter()
        .chain(&[Kind::ChatGpt, Kind::Claude])
        .chain(other)
    {
        let about = match k {
            Kind::Online(Service::Groq) => "ai-about-groq",
            Kind::Online(Service::OpenRouter) => "ai-about-openrouter",
            Kind::Online(Service::Gemini) => "ai-about-gemini",
            Kind::Online(Service::Mistral) => "ai-about-mistral",
            Kind::Online(Service::Other) => "ai-about-other",
            Kind::ChatGpt => "ai-about-chatgpt",
            Kind::Claude => "ai-about-claude",
            Kind::Off | Kind::Local => continue,
        };
        let name = match k {
            Kind::Online(s) => s.name().map_or_else(|| t("ai-other"), str::to_owned),
            Kind::ChatGpt => t("ai-chatgpt"),
            _ => t("ai-claude"),
        };
        c = c.push(pick(p, name, Some(t(about)), *k == kind, Ax::Provider(*k)));
    }
    labelled(p, t("ai-service"), c.into())
}

/// The key for the picked service: typed in, or saved.
fn key_row<'a>(
    p: Palette,
    ai: &'a AiUi,
    label: String,
    hint: &str,
    page: Option<&'static str>,
) -> Element<'a, Message> {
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
        let mut r = row![
            container(input(
                p,
                label,
                hint,
                &ai.key_draft,
                |k| ax(Ax::Key(k)),
                true
            ))
            .width(Length::Fill),
            small_button(p, t("ai-key-save"), ax(Ax::SaveKey)),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        if let Some(page) = page {
            r = r.push(small_button(
                p,
                t("ai-key-get"),
                Message::OpenUrl(page.to_owned()),
            ));
        }
        r.into()
    };
    column![key, caption(p, t("ai-key-where"))]
        .spacing(theme::S3)
        .into()
}

/// Signing in with ChatGPT, or the account that is.
fn chatgpt_account<'a>(p: Palette, ai: &'a AiUi) -> Element<'a, Message> {
    let mut c = column![].spacing(theme::S3);
    if ai.signing_out {
        c = c.push(caption(p, t("ai-chatgpt-signing-out")));
    } else if ai.signing_in.is_some() {
        c = c.push(
            row![
                caption(p, t("ai-chatgpt-waiting")),
                small_button(p, t("ai-cancel"), ax(Ax::CancelSignIn)),
            ]
            .spacing(theme::S4)
            .align_y(Alignment::Center),
        );
    } else if let Some((email, true)) = &ai.account {
        c = c.push(
            row![
                column![
                    text(t_args(
                        "ai-chatgpt-account",
                        &[("email", Arg::str(email.clone()))]
                    ))
                    .size(theme::SIZE_BODY)
                    .color(p.n.ink),
                    caption(p, t("ai-chatgpt-using")),
                ]
                .width(Length::Fill),
                small_button(
                    p,
                    t("ai-chatgpt-usage"),
                    Message::OpenUrl(USAGE_PAGE.to_owned())
                ),
                small_button(p, t("ai-chatgpt-sign-out"), ax(Ax::SignOut)),
            ]
            .spacing(theme::S3)
            .align_y(Alignment::Center),
        );
    } else {
        let mut r = row![widgets::icon_button(
            p,
            Icon::ExternalLink,
            t("ai-chatgpt-sign-in"),
            Palette::button_secondary,
            Some(ax(Ax::SignIn)),
        )]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        if let Some((email, _)) = &ai.account {
            r = r
                .push(caption(
                    p,
                    t_args("ai-chatgpt-known", &[("email", Arg::str(email.clone()))]),
                ))
                .push(small_button(p, t("ai-chatgpt-other"), ax(Ax::OtherAccount)));
        }
        c = c.push(r);
    }
    if let Some(e) = &ai.sign_error {
        c = c.push(
            text(e.clone())
                .size(theme::SIZE_CAPTION)
                .color(p.status.fail),
        );
    }
    c.into()
}

fn sends<'a>(p: Palette, service: String) -> Element<'a, Message> {
    caption(p, t_args("ai-sends", &[("service", Arg::str(service))]))
}

/// Settings › AI.
pub fn settings(app: &App, p: Palette) -> Element<'_, Message> {
    let ai = &app.ai;
    let kind = Kind::of(&ai.file.config);
    let provider = segmented(
        p,
        &[
            (Place::Off, None, Some(t("ai-off"))),
            (Place::Local, None, Some(t("ai-local"))),
            (Place::Online, None, Some(t("ai-online"))),
        ],
        kind.place(),
        move |place| ax(Ax::Provider(place.kind(kind))),
    );
    let mut col = column![
        heading(p, t("settings-ai"), t("settings-ai-body")),
        setting_group(
            p,
            vec![setting_row(
                p,
                t("ai-provider"),
                t("ai-provider-body"),
                provider
            )]
        ),
    ]
    .spacing(theme::S5);
    if kind.place() == Place::Online {
        col = col.push(services(p, kind));
    }

    match &ai.file.config {
        AiConfig::Off => {}
        AiConfig::Local { url, model } => {
            col = col
                .push(input(
                    p,
                    t("ai-url"),
                    printdex_core::advice::provider::OLLAMA_URL,
                    url,
                    |u| ax(Ax::Url(u)),
                    false,
                ))
                .push(labelled(
                    p,
                    t("ai-model"),
                    model_list(
                        p,
                        ai,
                        model,
                        Some(t("ai-local-help")),
                        t("ai-models-none"),
                        |m, _| Ax::LocalModel(m),
                    ),
                ));
        }
        AiConfig::Claude { model } => {
            col = col
                .push(key_row(p, ai, t("ai-key"), "sk-ant-…", Some(CLAUDE_KEYS)))
                .push(input(
                    p,
                    t("ai-model"),
                    printdex_core::advice::provider::CLAUDE_MODEL,
                    model,
                    |m| ax(Ax::ClaudeModel(m)),
                    false,
                ))
                .push(sends(p, "Anthropic".to_owned()));
        }
        AiConfig::ChatGpt { model, .. } => {
            let models = if ai.models.is_some() || ai.listing {
                model_list(p, ai, model, None, t("ai-models-empty"), Ax::OnlineModel)
            } else {
                caption(p, t("ai-chatgpt-models"))
            };
            col = col
                .push(chatgpt_account(p, ai))
                .push(labelled(p, t("ai-model"), models))
                .push(sends(p, "OpenAI".to_owned()));
        }
        AiConfig::Online {
            service: Service::Other,
            url,
            model,
            ..
        } => {
            col = col
                .push(input(
                    p,
                    t("ai-other-url"),
                    "http://localhost:1234/v1",
                    url,
                    |u| ax(Ax::Url(u)),
                    false,
                ))
                .push(key_row(p, ai, t("ai-key-optional"), "", None))
                .push(input(
                    p,
                    t("ai-model"),
                    "",
                    model,
                    |m| ax(Ax::OnlineModel(m, false)),
                    false,
                ));
            col = if ai.models.is_some() || ai.listing {
                col.push(model_list(
                    p,
                    ai,
                    model,
                    None,
                    t("ai-models-empty"),
                    Ax::OnlineModel,
                ))
            } else {
                col.push(row![small_button(
                    p,
                    t("ai-models-show"),
                    ax(Ax::LoadModels)
                )])
            };
            col = col.push(caption(p, t("ai-other-pictures")));
            if !url.trim().is_empty() {
                col = col.push(sends(p, url.trim().to_owned()));
            }
        }
        AiConfig::Online { service, model, .. } => {
            let models = if ai.models.is_some() || ai.listing {
                model_list(p, ai, model, None, t("ai-models-empty"), Ax::OnlineModel)
            } else {
                caption(
                    p,
                    t_args("ai-models-need-key", &[("model", Arg::str(model.clone()))]),
                )
            };
            col = col
                .push(key_row(p, ai, t("ai-key"), "", service.key_page()))
                .push(labelled(p, t("ai-model"), models))
                .push(sends(p, service.name().unwrap_or_default().to_owned()));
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
        col = col.push(setting_group(
            p,
            vec![setting_row(
                p,
                t("ai-pictures"),
                t("ai-pictures-body"),
                pictures.into(),
            )],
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

/// The advice under the print log: while neither "Suggest settings" nor
/// the model check has been used, one quiet pane offers both; each gets a
/// pane of its own once it has something to say.
pub fn advice<'a>(
    app: &'a App,
    p: Palette,
    id: ModelId,
    data: &'a ModelData,
) -> Element<'a, Message> {
    let suggest = suggest_view(
        &app.ai.file.config,
        data.recipe.as_ref(),
        app.ai.advice.get(&(id, Moment::StartingSettings)),
    );
    let offer = match suggest {
        SuggestView::SetUp => Some((t("ai-suggest-setup"), ax(Ax::OpenSettings))),
        SuggestView::Ready => Some((t("ai-suggest"), ax(Ax::Suggest(id)))),
        _ => None,
    };
    let unchecked = !app.ai.checks.contains_key(&id);
    if !unchecked || (offer.is_none() && !matches!(suggest, SuggestView::Hidden)) {
        let mut col = column![].spacing(theme::S6);
        if let Some(panel) = suggest_panel(app, p, id, data) {
            col = col.push(panel);
        }
        return col.push(model_check_panel(app, p, id)).into();
    }
    let line = |title: String, body: String, label: String, msg: Message| {
        row![
            column![
                text(title)
                    .size(theme::SIZE_BODY)
                    .font(theme::FONT_STRONG)
                    .color(p.n.ink),
                text(body).size(theme::SIZE_CAPTION).color(p.n.ink_2),
            ]
            .spacing(theme::S1)
            .width(Length::Fill),
            small_button(p, label, msg),
        ]
        .spacing(theme::S6)
        .align_y(Alignment::Center)
    };
    let mut col = column![super::prints::section_head(
        p,
        Icon::Tip,
        t("advice-title"),
        None
    )]
    .spacing(theme::S5);
    if let Some((label, msg)) = offer {
        col = col
            .push(line(t("ai-suggest-title"), t("advice-suggest"), label, msg))
            .push(widgets::hairline(p));
    }
    col = col.push(line(
        t("check-title"),
        t("advice-check"),
        t("check-run"),
        ax(Ax::Check(id)),
    ));
    super::prints::pane(p, col)
}

/// "Suggest settings" under the recipe card while a recipe setting is
/// empty (AI print advice spec, moment 1); `None` when it has nothing to
/// show.
pub fn suggest_panel<'a>(
    app: &'a App,
    p: Palette,
    id: ModelId,
    data: &'a ModelData,
) -> Option<Element<'a, Message>> {
    let key = Moment::StartingSettings;
    let cfg = &app.ai.file.config;
    let state = app.ai.advice.get(&(id, key));
    let view = suggest_view(cfg, data.recipe.as_ref(), state);
    let head = super::prints::section_head(p, Icon::Tip, t("ai-suggest-title"), None);
    let caption = |s: String| text(s).size(theme::SIZE_CAPTION).color(p.n.ink_2);
    let body: Element<'a, Message> = match (view, state) {
        (SuggestView::Hidden, _) => return None,
        (SuggestView::SetUp, _) => column![
            caption(t("ai-suggest-body")),
            row![widgets::icon_button(
                p,
                Icon::Settings,
                t("ai-suggest-setup"),
                Palette::button_secondary,
                Some(ax(Ax::OpenSettings)),
            )],
        ]
        .spacing(theme::S4)
        .into(),
        (SuggestView::Ready, _) => column![
            caption(t("ai-suggest-body")),
            row![widgets::icon_button(
                p,
                Icon::Tip,
                t("ai-suggest"),
                Palette::button_secondary,
                Some(ax(Ax::Suggest(id))),
            )],
        ]
        .spacing(theme::S4)
        .into(),
        (SuggestView::Asking, _) => row![
            caption(t_args(
                "ai-asking",
                &[("model", Arg::str(model_label(cfg)))]
            ))
            .width(Length::Fill),
            small_button(p, t("ai-cancel"), ax(Ax::Cancel(id, key))),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center)
        .into(),
        (SuggestView::Failed, Some(AdviceState::Failed(e))) => column![
            text(error_text(e))
                .size(theme::SIZE_CAPTION)
                .color(p.status.fail),
            row![
                small_button(p, t("ai-retry"), ax(Ax::Suggest(id))),
                small_button(p, t("ai-dismiss"), ax(Ax::Dismiss(id, key))),
            ]
            .spacing(theme::S3),
        ]
        .spacing(theme::S3)
        .into(),
        (SuggestView::Answered, Some(AdviceState::Answered { advice, ticked })) => {
            answer_view(p, id, key, data, advice, ticked)
        }
        _ => return None,
    };
    Some(super::prints::pane(
        p,
        column![head, body].spacing(theme::S5),
    ))
}

/// The Model check panel (AI print advice spec, moment 3): local
/// findings per part on request, "Show" for a suggested turn (viewer
/// only), and Explain when AI is set up.
pub fn model_check_panel<'a>(app: &'a App, p: Palette, id: ModelId) -> Element<'a, Message> {
    use crate::ai_ui::CheckState;
    let head = super::prints::section_head(p, Icon::Tip, t("check-title"), None);
    let caption = |s: String| text(s).size(theme::SIZE_CAPTION).color(p.n.ink_2);
    let body: Element<'a, Message> = match app.ai.checks.get(&id) {
        None => column![
            caption(t("check-body")),
            row![widgets::icon_button(
                p,
                Icon::Tip,
                t("check-run"),
                Palette::button_secondary,
                Some(ax(Ax::Check(id))),
            )],
        ]
        .spacing(theme::S4)
        .into(),
        Some(CheckState::Running) => caption(t("check-running")).into(),
        Some(CheckState::Failed(e)) => column![
            text(e.clone())
                .size(theme::SIZE_CAPTION)
                .color(p.status.fail),
            row![small_button(p, t("ai-retry"), ax(Ax::Check(id)))],
        ]
        .spacing(theme::S3)
        .into(),
        Some(CheckState::Done(findings)) => check_body(app, p, id, findings),
    };
    super::prints::pane(p, column![head, body].spacing(theme::S5))
}

/// The findings, the AI's explanation when asked, and Explain.
fn check_body<'a>(
    app: &'a App,
    p: Palette,
    id: ModelId,
    findings: &'a [printdex_core::advice::Finding],
) -> Element<'a, Message> {
    let key = Moment::ModelCheck;
    let cfg = &app.ai.file.config;
    let state = app.ai.advice.get(&(id, key));
    let answer = match state {
        Some(AdviceState::Answered { advice, .. }) => Some(advice),
        _ => None,
    };
    let mut col = column![].spacing(theme::S4);
    if let Some(a) = answer
        && !a.answer.summary.trim().is_empty()
    {
        col = col.push(
            text(a.answer.summary.clone())
                .size(theme::SIZE_BODY)
                .color(p.n.ink),
        );
    }
    let rows = crate::advice_ui::check_rows(findings, answer.map(|a| &a.answer));
    if rows.is_empty() {
        col = col.push(
            text(t("check-clean"))
                .size(theme::SIZE_CAPTION)
                .color(p.status.ok),
        );
    }
    // "Show" only for the part the 3D view shows, and only when its file
    // name is unique (findings are named by file name).
    let shown_part = match &app.model {
        Some(crate::app::ModelView::Loaded { detail, .. }) => {
            let parts: Vec<_> = detail
                .parts
                .iter()
                .map(|x| (x.id, x.rel_path.as_str()))
                .collect();
            crate::advice_ui::shown_part_name(&parts, app.viewer.part)
        }
        _ => None,
    };
    let several = {
        let mut parts: Vec<&str> = rows.iter().map(|r| r.part.as_str()).collect();
        parts.dedup();
        parts.len() > 1
    };
    let mut last_part: Option<&str> = None;
    for r in &rows {
        if several && last_part != Some(r.part.as_str()) {
            col = col.push(
                text(r.part.clone())
                    .size(theme::SIZE_DATA)
                    .font(theme::FONT_DATA)
                    .color(p.n.ink_3),
            );
        }
        last_part = Some(r.part.as_str());
        let mut line = row![
            text(r.text.clone())
                .size(theme::SIZE_BODY)
                .color(p.n.ink)
                .width(Length::Fill)
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center);
        if let Some(turn) = r.turn
            && shown_part.as_deref() == Some(r.part.as_str())
        {
            let (label, to) = if app.viewer.turn == turn {
                (t("check-as-is"), printdex_core::advice::AS_IS)
            } else {
                (t("check-show"), turn)
            };
            line = line.push(small_button(
                p,
                label,
                Message::Viewer(crate::viewer::Msg::Turn(to)),
            ));
        }
        col = col.push(line);
        for a in &r.advice {
            col = col.push(
                row![
                    icons::icon(Icon::Tip, theme::ICON, p.n.ink_3),
                    text(a.clone()).size(theme::SIZE_CAPTION).color(p.n.ink_2),
                ]
                .spacing(theme::S2),
            );
        }
    }
    // Advice for parts without a local finding.
    if let Some(a) = answer {
        for (part, advice) in &a.answer.findings {
            if !rows
                .iter()
                .any(|r| r.part == printdex_core::advice::context::last_component(part))
            {
                col = col.push(
                    row![
                        icons::icon(Icon::Tip, theme::ICON, p.n.ink_3),
                        text(format!("{part}: {advice}"))
                            .size(theme::SIZE_CAPTION)
                            .color(p.n.ink_2),
                    ]
                    .spacing(theme::S2),
                );
            }
        }
    }
    let again = small_button(p, t("check-again"), ax(Ax::Check(id)));
    if !crate::advice_ui::explain_shown(cfg) {
        return col.push(row![again]).into();
    }
    let explain: Element<'a, Message> = match state {
        None => row![
            widgets::icon_button(
                p,
                Icon::Tip,
                t("check-explain"),
                Palette::button_secondary,
                Some(ax(Ax::Explain(id))),
            ),
            again,
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center)
        .into(),
        Some(AdviceState::Asking { .. }) => row![
            text(t_args(
                "ai-asking",
                &[("model", Arg::str(model_label(cfg)))]
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.n.ink_2)
            .width(Length::Fill),
            small_button(p, t("ai-cancel"), ax(Ax::Cancel(id, key))),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center)
        .into(),
        Some(AdviceState::Failed(e)) => column![
            text(error_text(e))
                .size(theme::SIZE_CAPTION)
                .color(p.status.fail),
            row![
                small_button(p, t("ai-retry"), ax(Ax::Explain(id))),
                small_button(p, t("ai-dismiss"), ax(Ax::Dismiss(id, key))),
            ]
            .spacing(theme::S3),
        ]
        .spacing(theme::S3)
        .into(),
        Some(AdviceState::Answered { advice, .. }) => row![
            text(t_args(
                "ai-suggested-by",
                &[("model", Arg::str(advice.label.clone()))]
            ))
            .size(theme::SIZE_DATA)
            .color(p.n.ink_3)
            .width(Length::Fill),
            small_button(p, t("ai-dismiss"), ax(Ax::Dismiss(id, key))),
        ]
        .align_y(Alignment::Center)
        .into(),
    };
    col.push(explain).into()
}

/// "What should I change?" under a failed or partial attempt (AI print
/// advice spec, moment 2): busy line, error, or the answer with "Try
/// these next"; `None` before it is asked.
pub fn after_failure_panel<'a>(
    app: &'a App,
    p: Palette,
    id: ModelId,
    data: &'a ModelData,
    aid: printdex_core::AttemptId,
) -> Option<Element<'a, Message>> {
    let key = Moment::AfterFailure(aid);
    let cfg = &app.ai.file.config;
    let caption = |s: String| text(s).size(theme::SIZE_CAPTION).color(p.n.ink_2);
    let body: Element<'a, Message> = match app.ai.advice.get(&(id, key))? {
        AdviceState::Asking { .. } => row![
            caption(t_args(
                "ai-asking",
                &[("model", Arg::str(model_label(cfg)))]
            ))
            .width(Length::Fill),
            small_button(p, t("ai-cancel"), ax(Ax::Cancel(id, key))),
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center)
        .into(),
        AdviceState::Failed(e) => column![
            text(error_text(e))
                .size(theme::SIZE_CAPTION)
                .color(p.status.fail),
            row![
                small_button(p, t("ai-retry"), ax(Ax::AskAfter(id, aid))),
                small_button(p, t("ai-dismiss"), ax(Ax::Dismiss(id, key))),
            ]
            .spacing(theme::S3),
        ]
        .spacing(theme::S3)
        .into(),
        AdviceState::Answered { advice, ticked } => answer_view(p, id, key, data, advice, ticked),
    };
    Some(
        container(body)
            .padding(theme::S4)
            .width(Length::Fill)
            .style(move |_| p.pane(false, false))
            .into(),
    )
}

/// The "What should I change?" button for an attempt row, when it fits:
/// a failed or partial print, AI set up, and nothing asked yet.
pub fn after_failure_button<'a>(
    app: &'a App,
    p: Palette,
    id: ModelId,
    a: &'a printdex_core::Attempt,
) -> Option<Element<'a, Message>> {
    let show = crate::advice_ui::can_ask_after(a.result)
        && !matches!(app.ai.file.config, AiConfig::Off)
        && !app
            .ai
            .advice
            .contains_key(&(id, Moment::AfterFailure(a.id)));
    show.then(|| small_button(p, t("ai-ask-after"), ax(Ax::AskAfter(id, a.id))))
}

/// An answer: summary, tickable fields with reasons, notes, who suggested
/// it, and "Use suggestions" (or "Try these next" after a failure).
fn answer_view<'a>(
    p: Palette,
    id: ModelId,
    key: Moment,
    data: &'a ModelData,
    advice: &'a printdex_core::Advice,
    ticked: &'a [bool],
) -> Element<'a, Message> {
    let a = &advice.answer;
    // Suggest fills empty fields (one set meanwhile is kept); "Try these
    // next" replaces them.
    let after = match key {
        Moment::AfterFailure(aid) => Some(aid),
        _ => None,
    };
    let current = data
        .recipe
        .as_ref()
        .map(|r| &r.settings)
        .filter(|_| after.is_none());
    let mut col = column![].spacing(theme::S4);
    if !a.summary.trim().is_empty() {
        col = col.push(
            text(a.summary.clone())
                .size(theme::SIZE_BODY)
                .color(p.n.ink),
        );
    }
    if !advice.unmeasured.is_empty() {
        col = col.push(
            text(t_args(
                "ai-not-measured",
                &[("parts", Arg::str(advice.unmeasured.join(", ")))],
            ))
            .size(theme::SIZE_CAPTION)
            .color(p.status.partial),
        );
    }
    let mut fields = column![].spacing(theme::S3);
    for (i, f) in a.fields.iter().enumerate() {
        let (label, value) =
            field_text(&f.settings).unwrap_or_else(|| (f.field.to_owned(), String::new()));
        // A field the recipe has meanwhile is kept as it is.
        let taken = current.is_some_and(|s| crate::advice_ui::is_set(s, f.field));
        let on = ticked.get(i).copied().unwrap_or(false) && !taken;
        let mut check = iced::widget::checkbox(on)
            .label(format!("{label}: {value}"))
            .size(theme::ICON)
            .text_size(theme::SIZE_BODY)
            .spacing(theme::S3)
            .style(move |_, s| p.checkbox(s));
        if !taken {
            check = check.on_toggle(move |v| ax(Ax::Tick(id, key, i, v)));
        }
        let mut line = column![super::focus::wrap(check, 4.0)].spacing(theme::S1);
        let reason = if taken {
            t("ai-field-kept")
        } else {
            f.reason.clone()
        };
        if !reason.trim().is_empty() {
            line = line.push(
                container(text(reason).size(theme::SIZE_CAPTION).color(p.n.ink_2))
                    .padding(iced::Padding::ZERO.left(theme::ICON + theme::S3)),
            );
        }
        fields = fields.push(line);
    }
    if !a.fields.is_empty() {
        col = col.push(fields);
    }
    let known = |n: &str| {
        data.recipe
            .as_ref()
            .is_some_and(|r| r.notes.iter().any(|x| x.text == n.trim()))
    };
    for n in a.notes.iter().filter(|n| !known(n)) {
        col = col.push(
            row![
                icons::icon(Icon::Notes, theme::ICON, p.n.ink_3),
                text(n.clone()).size(theme::SIZE_CAPTION).color(p.n.ink_2),
            ]
            .spacing(theme::S2),
        );
    }
    col = col.push(
        text(t_args(
            "ai-suggested-by",
            &[("model", Arg::str(advice.label.clone()))],
        ))
        .size(theme::SIZE_DATA)
        .color(p.n.ink_3),
    );
    let (usable, label, msg) = match after {
        Some(aid) => (
            crate::advice_ui::try_these_next(data.recipe.as_ref(), a, ticked).is_some(),
            t("ai-try-next"),
            ax(Ax::TryNext(id, aid)),
        ),
        None => (
            crate::advice_ui::use_suggestions(data.recipe.as_ref(), a, ticked).is_some(),
            t("ai-use"),
            ax(Ax::UseSuggestions(id)),
        ),
    };
    let use_button = button(
        row![
            icons::icon(Icon::Check, theme::ICON, p.t.on_primary),
            text(label).size(theme::SIZE_BODY),
        ]
        .spacing(theme::ICON_GAP)
        .align_y(Alignment::Center),
    )
    .height(theme::CONTROL_HEIGHT)
    .padding([8.0, theme::S5])
    .style(move |_, status| p.button_primary(status))
    .on_press_maybe(usable.then_some(msg));
    col.push(
        row![
            use_button,
            small_button(p, t("ai-dismiss"), ax(Ax::Dismiss(id, key)))
        ]
        .spacing(theme::S3)
        .align_y(Alignment::Center),
    )
    .into()
}

/// The label and value of the one field `s` sets.
fn field_text(s: &printdex_core::PrintSettings) -> Option<(String, String)> {
    if let Some((label, value, _)) = super::prints::recipe_rows(s).into_iter().next() {
        return Some((label, value));
    }
    s.supports_where
        .clone()
        .map(|w| (t("ai-supports-where"), w))
}
