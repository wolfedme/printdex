//! The answer the AI gives: its JSON schema and how it is read back.
//! Suggested values must pass the recipe's own checks; anything else is
//! dropped silently (spec "Answer schema").

use serde::Deserialize;
use serde_json::{Value, json};

use crate::model_data::PrintSettings;

/// Recipe fields the AI may suggest, by their settings names.
pub const FIELDS: [&str; 12] = [
    "material",
    "filament",
    "nozzle_mm",
    "layer_mm",
    "infill_pct",
    "walls",
    "supports",
    "supports_where",
    "adhesion",
    "nozzle_temp",
    "bed_temp",
    "orientation",
];

const NUMERIC: [&str; 6] = [
    "nozzle_mm",
    "layer_mm",
    "infill_pct",
    "walls",
    "nozzle_temp",
    "bed_temp",
];

/// One suggested field: `settings` holds only that field.
#[derive(Clone, Debug, PartialEq)]
pub struct SuggestedField {
    pub field: &'static str,
    pub settings: PrintSettings,
    pub reason: String,
}

/// A read answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Answer {
    pub summary: String,
    pub fields: Vec<SuggestedField>,
    pub notes: Vec<String>,
    /// Advice per part: (part file name, advice).
    pub findings: Vec<(String, String)>,
}

impl Answer {
    /// The answer's advice for the part named `part` (a file name).
    pub fn advice_for(&self, part: &str) -> Vec<&str> {
        let part = crate::advice::context::last_component(part.trim());
        self.findings
            .iter()
            .filter(|(p, _)| crate::advice::context::last_component(p.trim()) == part)
            .map(|(_, a)| a.as_str())
            .collect()
    }
}

/// Why an answer couldn't be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadAnswer;

/// The JSON schema answers must follow.
pub fn answer_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["summary", "settings", "notes", "findings"],
        "properties": {
            "summary": {"type": "string"},
            "settings": {"type": "array", "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["field", "value", "reason"],
                "properties": {
                    "field": {"type": "string", "enum": FIELDS},
                    "value": {"type": "string"},
                    "reason": {"type": "string"}
                }
            }},
            "notes": {"type": "array", "items": {"type": "string"}},
            "findings": {"type": "array", "items": {
                "type": "object",
                "additionalProperties": false,
                "required": ["part", "advice"],
                "properties": {
                    "part": {"type": "string"},
                    "advice": {"type": "string"}
                }
            }}
        }
    })
}

/// Reads `text` (the AI's JSON). With `empty_only`, fields already set
/// there are dropped.
pub fn parse_answer(text: &str, empty_only: Option<&PrintSettings>) -> Result<Answer, BadAnswer> {
    #[derive(Deserialize)]
    struct Raw {
        #[serde(default)]
        summary: String,
        #[serde(default)]
        settings: Vec<RawField>,
        #[serde(default)]
        notes: Vec<String>,
        #[serde(default)]
        findings: Vec<RawFinding>,
    }
    #[derive(Deserialize)]
    struct RawField {
        field: String,
        value: Value,
        #[serde(default)]
        reason: String,
    }
    #[derive(Deserialize)]
    struct RawFinding {
        part: String,
        advice: String,
    }
    let body = text.trim();
    let body = body
        .strip_prefix("```json")
        .or_else(|| body.strip_prefix("```"))
        .and_then(|b| b.trim_end().strip_suffix("```"))
        .unwrap_or(body);
    let raw: Raw = serde_json::from_str(body.trim()).map_err(|_| BadAnswer)?;
    let filled = empty_only
        .and_then(|s| serde_json::to_value(s).ok())
        .unwrap_or(Value::Null);
    let mut fields: Vec<SuggestedField> = Vec::new();
    for f in raw.settings {
        let Some(field) = FIELDS.iter().copied().find(|n| *n == f.field) else {
            continue;
        };
        if filled.get(field).is_some() || fields.iter().any(|x| x.field == field) {
            continue;
        }
        let Some(settings) = one_field(field, &f.value) else {
            continue;
        };
        fields.push(SuggestedField {
            field,
            settings,
            reason: f.reason.trim().to_owned(),
        });
    }
    Ok(Answer {
        summary: raw.summary.trim().to_owned(),
        fields,
        notes: raw
            .notes
            .into_iter()
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty())
            .collect(),
        findings: raw
            .findings
            .into_iter()
            .map(|f| (f.part, f.advice.trim().to_owned()))
            .collect(),
    })
}

/// Settings holding just `field` = `value`, if it reads and is in range.
fn one_field(field: &str, value: &Value) -> Option<PrintSettings> {
    let text = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let v = if NUMERIC.contains(&field) {
        let n: f64 = text
            .trim_end_matches(|c: char| c.is_alphabetic() || c == '%' || c == '°')
            .trim()
            .parse()
            .ok()?;
        if matches!(field, "nozzle_mm" | "layer_mm") {
            json!(n)
        } else {
            // Whole numbers only: "3" or "3.0" walls, not "2.5".
            if !n.is_finite() || n.fract() != 0.0 {
                return None;
            }
            json!(format!("{n:.0}").parse::<i64>().ok()?)
        }
    } else if matches!(field, "supports" | "adhesion") {
        json!(text.to_lowercase())
    } else {
        json!(text)
    };
    let s: PrintSettings = serde_json::from_value(json!({ field: v })).ok()?;
    (!s.is_empty() && s.validate().is_ok()).then_some(s)
}

#[cfg(test)]
mod tests {

    #[test]
    fn model_check_answer_maps_findings_by_part_name() {
        let a = parse_answer(
            r#"{"summary":"s","settings":[],"notes":[],"findings":[
                {"part":"hull.stl","advice":"Turn it on its back."},
                {"part":"pin.stl","advice":"Add a brim."},
                {"part":"hull.stl","advice":"Supports under the bow."}]}"#,
            None,
        )
        .unwrap();
        assert_eq!(
            a.advice_for("hull.stl"),
            vec!["Turn it on its back.", "Supports under the bow."]
        );
        assert_eq!(a.advice_for("pin.stl"), vec!["Add a brim."]);
        assert!(a.advice_for("lid.stl").is_empty());
    }

    use super::*;

    fn answer(settings: &str) -> String {
        format!(
            r#"{{"summary":"ok","settings":[{settings}],"notes":["n"],"findings":[{{"part":"a.stl","advice":"turn it"}}]}}"#
        )
    }

    fn names(a: &Answer) -> Vec<&str> {
        a.fields.iter().map(|f| f.field).collect()
    }

    #[test]
    fn parse_keeps_valid_drops_invalid() {
        let a = parse_answer(
            &answer(
                r#"{"field":"layer_mm","value":"0.2","reason":"r"},
                   {"field":"walls","value":"abc","reason":"r"},
                   {"field":"nozzle_temp","value":"900","reason":"r"},
                   {"field":"colour","value":"red","reason":"r"},
                   {"field":"supports","value":"Tree","reason":"r"}"#,
            ),
            None,
        )
        .unwrap();
        assert_eq!(names(&a), vec!["layer_mm", "supports"]);
        assert_eq!(a.fields[0].settings.layer_mm, Some(0.2));
        assert_eq!(a.fields[0].reason, "r");
        assert_eq!(a.summary, "ok");
        assert_eq!(a.notes, vec!["n".to_owned()]);
        assert_eq!(a.findings, vec![("a.stl".to_owned(), "turn it".to_owned())]);
    }

    #[test]
    fn parse_empty_only_skips_filled() {
        let recipe = PrintSettings {
            layer_mm: Some(0.16),
            ..PrintSettings::default()
        };
        let a = parse_answer(
            &answer(
                r#"{"field":"layer_mm","value":"0.2","reason":"r"},
                   {"field":"walls","value":"3","reason":"r"}"#,
            ),
            Some(&recipe),
        )
        .unwrap();
        assert_eq!(names(&a), vec!["walls"]);
    }

    #[test]
    fn parse_non_json_is_bad_answer() {
        assert_eq!(
            parse_answer("Sure! Here are some settings", None),
            Err(BadAnswer)
        );
    }

    #[test]
    fn parse_tolerates_code_fence() {
        let a = parse_answer(&format!("```json\n{}\n```", answer("")), None).unwrap();
        assert_eq!(a.summary, "ok");
    }

    #[test]
    fn schema_lists_every_field() {
        let s = answer_schema();
        let e = &s["properties"]["settings"]["items"]["properties"]["field"]["enum"];
        assert_eq!(e.as_array().unwrap().len(), FIELDS.len());
    }
}
