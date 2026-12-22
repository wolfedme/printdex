//! What is sent to the AI: one JSON object per request (spec "Context sent
//! to the AI"). Built only from names, numbers and the user's own text:
//! never a path, a folder or a library.

use serde::Serialize;

use crate::advice::{Finding, PartFacts};
use crate::ids::AttemptId;
use crate::model_data::PrintSettings;

/// When advice is asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Moment {
    /// A model with empty recipe settings: where to start.
    StartingSettings,
    /// After a failed or partial print: what to change.
    AfterFailure(AttemptId),
    /// Before printing: explain the model check.
    ModelCheck,
}

impl Moment {
    pub fn key(&self) -> &'static str {
        match self {
            Moment::StartingSettings => "starting_settings",
            Moment::AfterFailure(_) => "after_failure",
            Moment::ModelCheck => "model_check",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PartContext {
    pub name: String,
    pub facts: Option<PartFacts>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct PrinterContext {
    pub name: String,
    /// Preset key ("bambu-p1s"), when known.
    pub model: Option<String>,
    pub build_volume_mm: Option<[u16; 3]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AttemptContext {
    pub result: String,
    pub settings: PrintSettings,
    pub notes: String,
    /// Part file names printed; empty means the whole model.
    pub parts: Vec<String>,
    pub duration_min: Option<u32>,
}

/// One request's facts.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AdviceContext {
    pub moment: &'static str,
    pub model: String,
    pub parts: Vec<PartContext>,
    pub findings: Vec<Finding>,
    pub material: Option<String>,
    pub printers: Vec<PrinterContext>,
    pub filament: Option<String>,
    /// The model's recipe settings as they are (empty when none).
    pub recipe: PrintSettings,
    pub recipe_notes: Vec<String>,
    pub attempt: Option<AttemptContext>,
    /// Settings of up to five of the user's successful prints in the same
    /// material, closest in size first: what works on their machines.
    pub history: Vec<PrintSettings>,
}

/// The part of `name` after its last `/` or `\`.
pub fn last_component(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_component_strips_both_separators() {
        assert_eq!(last_component("a/b/c.stl"), "c.stl");
        assert_eq!(last_component("a\\b\\c.stl"), "c.stl");
        assert_eq!(last_component("c.stl"), "c.stl");
    }
}
