//! Settings › AI and the advice panels' state (AI print advice spec,
//! goal 4). The choice lives in `ai.toml` next to `settings.toml`; the
//! Claude key in the OS keychain through the engine. Nothing here syncs.

use std::path::{Path, PathBuf};

use iced::Task;
use std::collections::HashMap;

use printdex_core::ModelId;
use printdex_core::advice::{
    AdviceError, AiConfig, Moment,
    provider::{CLAUDE_MODEL, OLLAMA_URL},
};

use crate::advice_ui::AdviceState;
use crate::app::{App, Message};

/// File name inside the config folder.
pub const FILE_NAME: &str = "ai.toml";

/// The saved choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiFile {
    pub config: AiConfig,
    /// "Send pictures of the model".
    pub pictures: bool,
}

impl Default for AiFile {
    fn default() -> Self {
        AiFile {
            config: AiConfig::Off,
            pictures: true,
        }
    }
}

impl AiFile {
    pub fn parse(text: &str) -> AiFile {
        let mut f = AiFile::default();
        let Ok(t) = text.parse::<toml::Table>() else {
            return f;
        };
        let s = |k: &str| t.get(k).and_then(toml::Value::as_str).map(str::to_owned);
        f.config = match s("provider").as_deref() {
            Some("local") => AiConfig::Local {
                url: s("url")
                    .filter(|u| !u.is_empty())
                    .unwrap_or_else(|| OLLAMA_URL.to_owned()),
                model: s("model").unwrap_or_default(),
            },
            Some("claude") => AiConfig::Claude {
                model: s("model")
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| CLAUDE_MODEL.to_owned()),
            },
            _ => AiConfig::Off,
        };
        if let Some(p) = t.get("pictures").and_then(toml::Value::as_bool) {
            f.pictures = p;
        }
        f
    }

    pub fn to_toml(&self) -> String {
        let mut t = toml::Table::new();
        match &self.config {
            AiConfig::Off => {
                t.insert("provider".into(), "off".into());
            }
            AiConfig::Local { url, model } => {
                t.insert("provider".into(), "local".into());
                t.insert("url".into(), url.clone().into());
                t.insert("model".into(), model.clone().into());
            }
            AiConfig::Claude { model } => {
                t.insert("provider".into(), "claude".into());
                t.insert("model".into(), model.clone().into());
            }
        }
        t.insert("pictures".into(), self.pictures.into());
        t.to_string()
    }

    /// Loads `dir/ai.toml`; off when missing or unusable (set aside then).
    pub fn load(dir: &Path) -> AiFile {
        let (text, _) =
            crate::settings::read_config(&dir.join(FILE_NAME), crate::settings::set_aside);
        text.map_or_else(AiFile::default, |t| AiFile::parse(&t))
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        printdex_core::fsx::durable_write(
            &dir.join(FILE_NAME),
            self.to_toml().as_bytes(),
            printdex_core::fsx::Durability::UserData,
        )
    }
}

/// Which provider the segmented control shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Off,
    Local,
    Claude,
}

impl Kind {
    pub fn of(c: &AiConfig) -> Kind {
        match c {
            AiConfig::Off => Kind::Off,
            AiConfig::Local { .. } => Kind::Local,
            AiConfig::Claude { .. } => Kind::Claude,
        }
    }
}

/// Settings › AI and advice state.
#[derive(Default)]
pub struct AiUi {
    pub file: AiFile,
    /// The key being typed (never shown back once saved).
    pub key_draft: String,
    pub has_key: bool,
    /// Installed Ollama models (name, reads images), or why not.
    pub models: Option<Result<Vec<(String, bool)>, String>>,
    pub testing: bool,
    pub test: Option<Result<String, String>>,
    /// The last request as sent, for "What gets sent".
    pub last_sent: Option<String>,
    pub show_sent: bool,
    /// Advice panels per model and moment (`Moment::key`). Kept in memory
    /// only, until used or dismissed.
    pub advice: HashMap<(ModelId, Moment), AdviceState>,
    /// Model check findings per model, measured on request.
    pub checks: HashMap<ModelId, CheckState>,
    /// Numbers questions, so a late answer to an older one is dropped.
    pub next_req: u64,
}

/// The Model check panel's local findings.
#[derive(Clone, Debug)]
pub enum CheckState {
    Running,
    Done(Vec<printdex_core::advice::Finding>),
    Failed(String),
}

/// Settings › AI messages.
#[derive(Clone, Debug)]
pub enum Ax {
    Provider(Kind),
    Url(String),
    LocalModel(String),
    ClaudeModel(String),
    Key(String),
    SaveKey,
    ForgetKey,
    Pictures(bool),
    LoadModels,
    Models(Result<Vec<(String, bool)>, String>),
    Test,
    Tested(Result<String, String>),
    ShowSent(bool),
    /// "Suggest settings" on the recipe card.
    Suggest(ModelId),
    /// An answer to question number `u64`.
    Answered(
        ModelId,
        Moment,
        u64,
        Result<printdex_core::Advice, AdviceError>,
    ),
    Cancel(ModelId, Moment),
    Tick(ModelId, Moment, usize, bool),
    /// "Check model": measure locally.
    Check(ModelId),
    Checked(ModelId, Result<Vec<printdex_core::advice::Finding>, String>),
    /// "Explain" on the Model check.
    Explain(ModelId),
    /// "What should I change?" on a failed or partial attempt.
    AskAfter(ModelId, printdex_core::AttemptId),
    /// "Try these next": the ticked values replace recipe settings.
    TryNext(ModelId, printdex_core::AttemptId),
    /// "Use suggestions": fills recipe settings that are still empty.
    UseSuggestions(ModelId),
    /// "Try these next" saved (true) or had nothing to change, or why not.
    Saved(Result<bool, String>),
    /// Closes an answer or an error.
    Dismiss(ModelId, Moment),
    /// Settings › AI, from the "Set up AI" hint.
    OpenSettings,
}

impl From<Ax> for Message {
    fn from(a: Ax) -> Message {
        Message::Ai(a)
    }
}

impl AiUi {
    /// Applies a settings change; whether the file needs saving.
    pub fn apply(&mut self, m: &Ax) -> bool {
        let c = &mut self.file.config;
        match (m, &mut *c) {
            (Ax::Provider(k), _) => {
                if Kind::of(c) == *k {
                    return false;
                }
                *c = match k {
                    Kind::Off => AiConfig::Off,
                    Kind::Local => AiConfig::Local {
                        url: OLLAMA_URL.to_owned(),
                        model: String::new(),
                    },
                    Kind::Claude => AiConfig::Claude {
                        model: CLAUDE_MODEL.to_owned(),
                    },
                };
                self.test = None;
                self.models = None;
                true
            }
            (Ax::Url(u), AiConfig::Local { url, .. }) => {
                *url = u.clone();
                self.models = None;
                true
            }
            (Ax::LocalModel(m), AiConfig::Local { model, .. }) => {
                *model = m.clone();
                self.test = None;
                true
            }
            (Ax::ClaudeModel(m), AiConfig::Claude { model }) => {
                *model = m.clone();
                self.test = None;
                true
            }
            (Ax::Pictures(on), _) => {
                self.file.pictures = *on;
                true
            }
            _ => false,
        }
    }
}

impl App {
    fn ai_config_dir(&self) -> Option<PathBuf> {
        self.options.config_dir.clone()
    }

    /// Opening Settings › AI: key state and the local model list.
    pub fn load_ai(&mut self) -> Task<Message> {
        self.ai.has_key = self.engine.as_ref().is_some_and(|e| e.has_ai_key());
        if matches!(self.ai.file.config, AiConfig::Local { .. }) && self.ai.models.is_none() {
            return self.on_ai(Ax::LoadModels);
        }
        Task::none()
    }

    pub fn on_ai(&mut self, m: Ax) -> Task<Message> {
        if self.ai.apply(&m) {
            if let Some(dir) = self.ai_config_dir()
                && let Err(e) = self.ai.file.save(&dir)
            {
                tracing::warn!(error = %e, "saving ai.toml failed");
            }
            return match m {
                Ax::Provider(Kind::Local) | Ax::Url(_) => self.on_ai(Ax::LoadModels),
                Ax::Provider(Kind::Claude) => {
                    self.ai.has_key = self.engine.as_ref().is_some_and(|e| e.has_ai_key());
                    Task::none()
                }
                _ => Task::none(),
            };
        }
        match m {
            Ax::Key(k) => {
                self.ai.key_draft = k;
                Task::none()
            }
            Ax::SaveKey => {
                if let Some(e) = &self.engine {
                    e.set_ai_key(Some(&self.ai.key_draft));
                    self.ai.has_key = e.has_ai_key();
                }
                self.ai.key_draft.clear();
                self.ai.test = None;
                Task::none()
            }
            Ax::ForgetKey => {
                if let Some(e) = &self.engine {
                    e.set_ai_key(None);
                }
                self.ai.has_key = false;
                self.ai.test = None;
                Task::none()
            }
            Ax::LoadModels => {
                let AiConfig::Local { url, .. } = &self.ai.file.config else {
                    return Task::none();
                };
                let url = url.clone();
                Task::perform(
                    async move {
                        printdex_core::advice::ollama::ollama_models(&url)
                            .await
                            .map_err(|e| crate::view::ai::error_text(&e))
                    },
                    |r| Message::Ai(Ax::Models(r)),
                )
            }
            Ax::Models(r) => {
                // Pick the first model when none is chosen yet.
                if let (Ok(list), AiConfig::Local { model, .. }) = (&r, &mut self.ai.file.config)
                    && model.is_empty()
                    && let Some((first, _)) = list.first()
                {
                    *model = first.clone();
                    if let Some(dir) = self.ai_config_dir() {
                        let _ = self.ai.file.save(&dir);
                    }
                }
                self.ai.models = Some(r);
                Task::none()
            }
            Ax::Test => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                self.ai.testing = true;
                self.ai.test = None;
                let cfg = self.ai.file.config.clone();
                Task::perform(
                    async move {
                        engine
                            .ai_test(&cfg)
                            .await
                            .map_err(|e| crate::view::ai::error_text(&e))
                    },
                    |r| Message::Ai(Ax::Tested(r)),
                )
            }
            Ax::Tested(r) => {
                self.ai.testing = false;
                self.ai.test = Some(r);
                Task::none()
            }
            Ax::ShowSent(on) => {
                self.ai.show_sent = on;
                Task::none()
            }
            Ax::Suggest(id) => self.ask(id, Moment::StartingSettings),
            Ax::Answered(id, key, req, r) => {
                self.ai.answered(id, key, req, r);
                Task::none()
            }
            Ax::Cancel(id, key) => {
                self.ai.cancel(id, key);
                Task::none()
            }
            Ax::Tick(id, key, i, on) => {
                if let Some(AdviceState::Answered { ticked, .. }) =
                    self.ai.advice.get_mut(&(id, key))
                    && let Some(t) = ticked.get_mut(i)
                {
                    *t = on;
                }
                Task::none()
            }
            Ax::UseSuggestions(id) => {
                let key = Moment::StartingSettings;
                let Some(AdviceState::Answered { advice, ticked }) =
                    self.ai.advice.remove(&(id, key))
                else {
                    return Task::none();
                };
                let answer = advice.answer;
                // Re-read the recipe: it may have changed while asking.
                crate::prints::run(self.engine.as_ref(), move |e| async move {
                    let current = e.model_data(id).await?.and_then(|d| d.recipe);
                    match crate::advice_ui::use_suggestions(current.as_ref(), &answer, &ticked) {
                        Some(recipe) => e.set_recipe(id, Some(&recipe)).await,
                        None => Ok(()),
                    }
                })
            }
            Ax::Check(id) => {
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                if matches!(self.ai.checks.get(&id), Some(CheckState::Running)) {
                    return Task::none();
                }
                self.ai.checks.insert(id, CheckState::Running);
                Task::perform(
                    async move { engine.model_findings(id).await.map_err(|e| e.to_string()) },
                    move |r| Message::Ai(Ax::Checked(id, r)),
                )
            }
            Ax::Checked(id, r) => {
                self.ai.checks.insert(
                    id,
                    match r {
                        Ok(f) => CheckState::Done(f),
                        Err(e) => CheckState::Failed(e),
                    },
                );
                Task::none()
            }
            Ax::Explain(id) => self.ask(id, Moment::ModelCheck),
            Ax::AskAfter(id, aid) => self.ask(id, Moment::AfterFailure(aid)),
            Ax::TryNext(id, aid) => {
                let key = Moment::AfterFailure(aid);
                let Some(AdviceState::Answered { advice, ticked }) =
                    self.ai.advice.remove(&(id, key))
                else {
                    return Task::none();
                };
                let answer = advice.answer;
                let Some(engine) = self.engine.clone() else {
                    return Task::none();
                };
                Task::perform(
                    async move {
                        let current = engine.model_data(id).await?.and_then(|d| d.recipe);
                        match crate::advice_ui::try_these_next(current.as_ref(), &answer, &ticked) {
                            Some(recipe) => {
                                engine.set_recipe(id, Some(&recipe)).await.map(|()| true)
                            }
                            None => Ok(false),
                        }
                    },
                    |r: Result<bool, printdex_core::CoreError>| {
                        Message::Ai(Ax::Saved(r.map_err(|e| e.to_string())))
                    },
                )
            }
            Ax::Saved(r) => match r {
                Ok(true) => self.toast(crate::i18n::t("ai-saved-to-recipe")),
                Ok(false) => Task::none(),
                Err(e) => {
                    tracing::warn!(error = %e, "saving the AI's settings failed");
                    self.toast(e)
                }
            },
            Ax::Dismiss(id, key) => {
                self.ai.advice.remove(&(id, key));
                Task::none()
            }
            Ax::OpenSettings => Task::batch([
                self.update(Message::OpenSettings),
                self.update(Message::ShowSection(crate::app::SettingsSection::Ai)),
            ]),
            _ => Task::none(),
        }
    }

    /// Asks the AI for `moment` on model `id`; one question at a time per
    /// panel.
    fn ask(&mut self, id: ModelId, moment: Moment) -> Task<Message> {
        let key = moment;
        let Some(engine) = self.engine.clone() else {
            return Task::none();
        };
        let Some((req, token)) = self.ai.start_asking(id, key) else {
            return Task::none();
        };
        let cfg = self.ai.file.config.clone();
        let pictures = self.ai.file.pictures;
        Task::perform(
            async move { engine.advise(id, moment, &cfg, pictures, token).await },
            move |r| Message::Ai(Ax::Answered(id, key, req, r)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ai_file_roundtrip() {
        for f in [
            AiFile::default(),
            AiFile {
                config: AiConfig::Local {
                    url: "http://nas:11434".into(),
                    model: "llava:13b".into(),
                },
                pictures: false,
            },
            AiFile {
                config: AiConfig::Claude {
                    model: "claude-sonnet-5-5".into(),
                },
                pictures: true,
            },
        ] {
            assert_eq!(AiFile::parse(&f.to_toml()), f);
        }
    }

    #[test]
    fn broken_file_is_off() {
        assert_eq!(AiFile::parse("provider = [nope"), AiFile::default());
        assert_eq!(AiFile::parse("provider = \"martian\""), AiFile::default());
    }

    #[test]
    fn provider_switch_sets_defaults() {
        let mut ui = AiUi::default();
        assert!(ui.apply(&Ax::Provider(Kind::Local)));
        assert_eq!(
            ui.file.config,
            AiConfig::Local {
                url: OLLAMA_URL.into(),
                model: String::new()
            }
        );
        assert!(ui.apply(&Ax::Provider(Kind::Claude)));
        assert_eq!(
            ui.file.config,
            AiConfig::Claude {
                model: CLAUDE_MODEL.into()
            }
        );
        assert!(!ui.apply(&Ax::Provider(Kind::Claude)));
        assert!(!ui.apply(&Ax::Url("x".into())), "url only applies to local");
    }

    #[test]
    fn saves_and_loads_from_dir() {
        let dir = tempfile::tempdir().unwrap();
        let f = AiFile {
            config: AiConfig::Claude {
                model: CLAUDE_MODEL.into(),
            },
            pictures: false,
        };
        f.save(dir.path()).unwrap();
        assert_eq!(AiFile::load(dir.path()), f);
    }
}
