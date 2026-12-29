//! Where advice comes from: the user's chosen AI (spec "Providers"). Off by
//! default; a local Ollama server or Claude with the user's own key.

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
