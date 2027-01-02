//! Where advice comes from: the user's chosen AI (spec "Providers"). Off by
//! default; a local Ollama server, or an online service with the user's own
//! key.

use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};

use crate::advice::AdviceContext;

/// Default Ollama address.
pub const OLLAMA_URL: &str = "http://localhost:11434";
/// Default Claude model.
pub const CLAUDE_MODEL: &str = "claude-opus-5-5";

/// The user's AI choice (Settings › AI). Device-local; never synced.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiConfig {
    #[default]
    Off,
    Local {
        url: String,
        model: String,
    },
    Claude {
        model: String,
    },
    /// The user's own ChatGPT plan, through OpenAI's "Sign in with ChatGPT".
    ChatGpt {
        /// Empty until the account's models are known.
        model: String,
        vision: bool,
    },
    Online {
        service: Service,
        /// Base address, only for [`Service::Other`].
        url: String,
        model: String,
        /// Whether `model` reads pictures, from the service's model list.
        vision: bool,
    },
}

impl AiConfig {
    /// `service` with its usual model.
    pub fn online(service: Service) -> AiConfig {
        let (model, vision) = service.default_model();
        AiConfig::Online {
            service,
            url: String::new(),
            model: model.to_owned(),
            vision,
        }
    }

    /// Where this choice's API key is kept in the secrets store; `None` when
    /// it takes no key.
    pub(crate) fn key_slot(&self) -> Option<&'static str> {
        match self {
            AiConfig::Off | AiConfig::Local { .. } | AiConfig::ChatGpt { .. } => None,
            AiConfig::Claude { .. } => Some("ai-claude-key"),
            AiConfig::Online { service, .. } => Some(match service {
                Service::Groq => "ai-groq-key",
                Service::OpenRouter => "ai-openrouter-key",
                Service::Gemini => "ai-gemini-key",
                Service::Mistral => "ai-mistral-key",
                Service::Other => "ai-other-key",
            }),
        }
    }
}

/// An online service that speaks the OpenAI chat API. What each costs and
/// does with the data is in the app's strings (`ai-about-*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Service {
    Groq,
    OpenRouter,
    Gemini,
    Mistral,
    /// Any other service or server, at the user's address.
    Other,
}

impl Service {
    pub const ALL: [Service; 5] = [
        Service::Groq,
        Service::OpenRouter,
        Service::Gemini,
        Service::Mistral,
        Service::Other,
    ];

    /// Base address of its API.
    pub fn url(self) -> Option<&'static str> {
        match self {
            Service::Groq => Some("https://api.groq.com/openai/v1"),
            Service::OpenRouter => Some("https://openrouter.ai/api/v1"),
            Service::Gemini => Some("https://generativelanguage.googleapis.com/v1beta/openai"),
            Service::Mistral => Some("https://api.mistral.ai/v1"),
            Service::Other => None,
        }
    }

    /// Its own name.
    pub fn name(self) -> Option<&'static str> {
        match self {
            Service::Groq => Some("Groq"),
            Service::OpenRouter => Some("OpenRouter"),
            Service::Gemini => Some("Google Gemini"),
            Service::Mistral => Some("Mistral"),
            Service::Other => None,
        }
    }

    /// Where the user makes a key.
    pub fn key_page(self) -> Option<&'static str> {
        match self {
            Service::Groq => Some("https://console.groq.com/keys"),
            Service::OpenRouter => Some("https://openrouter.ai/settings/keys"),
            Service::Gemini => Some("https://aistudio.google.com/apikey"),
            Service::Mistral => Some("https://console.mistral.ai/api-keys"),
            Service::Other => None,
        }
    }

    /// The model picked until the user picks one, and whether it reads
    /// pictures (checked 2027-01-01).
    pub fn default_model(self) -> (&'static str, bool) {
        match self {
            Service::Groq => ("openai/gpt-oss-120b", false),
            Service::OpenRouter => ("openrouter/free", true),
            Service::Gemini => ("gemini-3.8-flash", true),
            Service::Mistral => ("mistral-small-latest", true),
            Service::Other => ("", false),
        }
    }
}

/// A PNG to send along.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub png: Vec<u8>,
}

/// Why advice couldn't be had. Each has its own message in the app.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AdviceError {
    #[error("AI is off")]
    Off,
    #[error("no API key")]
    NoKey,
    #[error("can't reach {0}")]
    Unreachable(String),
    #[error("the API key was rejected")]
    KeyRejected,
    #[error("model {0} not found")]
    ModelNotFound(String),
    #[error("{0} needs a paid plan or credits")]
    NeedsPlan(String),
    #[error("not signed in with ChatGPT")]
    SignedOut,
    #[error("the sign-in was declined")]
    Declined,
    #[error("this ChatGPT account has no plan use for other apps")]
    NoPlanUse,
    #[error("the ChatGPT plan's limit is reached")]
    PlanLimit,
    #[error("rate limited")]
    RateLimited,
    #[error("the AI declined to answer")]
    Refused,
    #[error("the answer couldn't be read")]
    BadAnswer,
    #[error("cancelled")]
    Cancelled,
    #[error("timed out")]
    TimedOut,
    #[error("{0}")]
    Other(String),
}

/// A boxed future, so providers can sit behind `dyn`.
pub type AdviceFuture<'a> = Pin<Box<dyn Future<Output = Result<String, AdviceError>> + Send + 'a>>;

/// One AI to ask.
pub trait AdviceProvider: Send + Sync {
    /// The model's name, shown as "Suggested by …".
    fn label(&self) -> String;
    /// Whether pictures can be sent.
    fn reads_images(&self) -> bool;
    /// Most pictures one question may carry.
    fn max_images(&self) -> usize {
        usize::MAX
    }
    /// Asks once; the answer's raw JSON text.
    fn advise<'a>(&'a self, ctx: &'a AdviceContext, images: &'a [Image]) -> AdviceFuture<'a>;
}

/// How the AI is told to answer. The context follows as JSON.
pub const INSTRUCTIONS: &str = "You help someone 3D print a model on their own FDM printer. \
You get one JSON object about the model: measurements Printdex took (sizes in mm, overhang \
share of the surface, bed contact in mm², the axis-aligned turn with the least overhang), \
findings from those numbers, the user's printers, the model's recipe so far, and `history`: \
settings of the user's own successful prints in the same material, which is what works on \
their machines. Pictures of the model may come with it.\n\
The `moment` says what is wanted: `starting_settings` = settings to start with, only for \
recipe fields that are empty; `after_failure` = what went wrong with `attempt` and which \
settings to change next time; `model_check` = practical advice per part on orientation, \
supports, adhesion, scaling or splitting it.\n\
Answer only with JSON in the given schema. Values are plain text (\"0.2\", \"3\", \"tree\", \
\"brim\"); supports is none, normal or tree; adhesion is none, skirt, brim or raft; \
orientation is a short instruction. Give one short reason per setting. Keep the summary to \
two sentences. Never suggest editing the model file itself; turning, scaling or splitting \
happens in the slicer.";

/// The user message: context as pretty JSON.
pub(crate) fn context_text(ctx: &AdviceContext) -> String {
    serde_json::to_string_pretty(ctx).unwrap_or_default()
}
