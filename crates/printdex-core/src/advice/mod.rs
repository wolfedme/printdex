//! AI print advice (spec 2026-12-20): local facts about a model's shape,
//! rule-based findings, the request sent to the user's chosen AI and the
//! answer it gives back. Nothing here changes a model file.

pub mod answer;
pub mod chatgpt;
pub mod claude;
pub mod context;
pub mod facts;
pub mod findings;
pub mod ollama;
pub mod online;
pub mod provider;
#[cfg(test)]
mod test_http;
pub mod views;

pub use answer::{Answer, BadAnswer, FIELDS, SuggestedField, answer_schema, parse_answer};
pub use context::{
    AdviceContext, AttemptContext, Moment, PartContext, PrinterContext, last_component,
};
pub use facts::{AS_IS, Axis, OrientationFacts, PartFacts, Turn, facts_of, rotate};
pub use findings::{Finding, FindingKind, findings, scale_to_fit};
pub use provider::{AdviceError, AdviceProvider, AiConfig, Image, Service};
