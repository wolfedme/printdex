//! Bounds the values that arrive through the sync log (#208).
//!
//! Another install's batches are a trust boundary of their own: a damaged
//! or hand-made batch could carry a note of many megabytes, a print
//! setting the database refuses or a weight no spool has. Records are
//! cleaned the way a hand-edited sidecar is ([`crate::sidecar::sanitize`]):
//! text is clipped, numbers out of range are dropped or held to their
//! range, so the rest of the entity still imports. A value this install
//! could never store at all (a tag key no name fits) drops its record.
//!
//! Cleaning happens before a record is stored, so the stored field rows
//! hold what the local data then holds: what this install publishes back
//! never differs from them just because a value was bounded.
//! [`record`] is idempotent.

use serde_json::{Map, Value};

use super::log::{
    AttemptField, CollectionField, DeviceKind, FilamentField, Key, ModelField, QueueField,
    RecipeField, Record, SpoolEventField, SpoolField,
};
use crate::filament::{FILAMENT_TEXT_MAX_CHARS, MAX_SPOOL_G};
use crate::model_data::{
    COLLECTION_MAX_CHARS, DURATION_MIN, PartOverride, PrintSettings, RECIPE_MAX_NOTES, RecipeNote,
    SETTING_TEXT_MAX_BYTES, SlicedRef, TAG_MAX_CHARS, TEXT_MAX_BYTES,
};
use crate::sidecar::{ATTEMPT_FUTURE_MS, clean_settings, clip, clip_to};

/// Longest tag (as typed, or its name key) kept: a tag key longer than any
/// tag name can be is never stored.
const TAG_MAX_BYTES: usize = TAG_MAX_CHARS * 4;
/// Part names (file names in the model) and other short strings.
const NAME_MAX_BYTES: usize = 4096;
/// Parts named in one list.
const MAX_PARTS: usize = 10_000;
/// Setting names a recipe marks required.
const MAX_REQUIRED: usize = 100;
/// A model's identity: its path and part fingerprints.
const IDENTITY_MAX_PATH_BYTES: usize = 64 * 1024;
const IDENTITY_MAX_FPS: usize = 100_000;
/// A source link longer than this is refused locally anyway.
const SOURCE_MAX_BYTES: usize = 2048;

/// The record cleaned, or `None` when nothing of it can be stored. `now`
/// is unix ms.
pub fn record(mut rec: Record, now: i64) -> Option<Record> {
    let v = &mut rec.value;
    match &rec.key {
        Key::Identity { .. } => {
            let path = v.get("path").and_then(Value::as_str).map_or(0, str::len);
            let fps = v.get("fps").and_then(Value::as_array).map_or(0, Vec::len);
            if path > IDENTITY_MAX_PATH_BYTES || fps > IDENTITY_MAX_FPS {
                return None;
            }
        }
        Key::Model { field, .. } => match field {
            ModelField::Notes => text(v, clip),
            ModelField::Source => {
                // A link the database refuses is no link, as it reads back.
                if let Some(s) = v.as_str()
                    && (s.len() > SOURCE_MAX_BYTES
                        || crate::model_data::check_source(s.trim()).is_err())
                {
                    *v = Value::Null;
                }
            }
            ModelField::Number | ModelField::Favourite => {}
        },
        Key::Tag { tag, .. } => {
            if tag.len() > TAG_MAX_BYTES {
                return None;
            }
            text(v, |s| clip_to(s, TAG_MAX_CHARS, TAG_MAX_BYTES));
        }
        Key::Collection {
            field: CollectionField::Name,
            ..
        } => text(v, |s| {
            let mut t = s.trim().to_owned();
            clip_to(&mut t, COLLECTION_MAX_CHARS, usize::MAX);
            *s = t.trim_end().to_owned();
        }),
        Key::Recipe { field, .. } => match field {
            RecipeField::Settings => settings(v),
            RecipeField::Required => {
                if let Some(a) = v.as_array_mut() {
                    a.truncate(MAX_REQUIRED);
                    for s in a {
                        text(s, |t| clip_to(t, usize::MAX, 64));
                    }
                }
            }
            RecipeField::Notes => {
                if let Ok(mut notes) = serde_json::from_value::<Vec<RecipeNote>>(v.clone()) {
                    notes.truncate(RECIPE_MAX_NOTES);
                    for n in &mut notes {
                        clip(&mut n.text);
                    }
                    put(v, &notes);
                }
            }
            RecipeField::Parts => {
                if let Ok(mut parts) = serde_json::from_value::<Vec<PartOverride>>(v.clone()) {
                    parts.truncate(MAX_PARTS);
                    for p in &mut parts {
                        clip_to(&mut p.part, usize::MAX, NAME_MAX_BYTES);
                        clean_settings(&mut p.settings);
                    }
                    put(v, &parts);
                }
            }
            RecipeField::FromAttempt | RecipeField::Filament | RecipeField::Deleted => {}
        },
        Key::Attempt { field, .. } => match field {
            AttemptField::PrintedAt => {
                // Held to the range a sidecar accepts, so the print still
                // arrives.
                if let Some(t) = v.as_i64() {
                    *v = Value::from(t.clamp(0, now.saturating_add(ATTEMPT_FUTURE_MS)));
                }
            }
            AttemptField::DurationMin => {
                if v.as_f64().is_some_and(|d| DURATION_MIN.check(d).is_err()) {
                    *v = Value::Null;
                }
            }
            AttemptField::Settings => settings(v),
            AttemptField::Notes => text(v, clip),
            AttemptField::Parts => names(v),
            AttemptField::SlicedFrom => {
                // Clipped as a sidecar's is.
                if let Ok(Some(mut r)) = serde_json::from_value::<Option<SlicedRef>>(v.clone()) {
                    clip_to(&mut r.file, usize::MAX, SETTING_TEXT_MAX_BYTES);
                    if let Some(sl) = &mut r.slicer {
                        clip_to(sl, usize::MAX, SETTING_TEXT_MAX_BYTES);
                    }
                    put(v, &r);
                }
            }
            AttemptField::Result | AttemptField::Deleted => {}
        },
        Key::Photo { .. } => {
            if let Some(o) = v.as_object_mut() {
                for s in o.values_mut() {
                    text(s, |t| clip_to(t, usize::MAX, NAME_MAX_BYTES));
                }
            }
        }
        Key::Queue { field, .. } => match field {
            QueueField::Note => text(v, clip),
            QueueField::Parts => names(v),
            QueueField::Wanted
            | QueueField::Position
            | QueueField::AddedAt
            | QueueField::DoneAt
            | QueueField::Deleted => {}
        },
        Key::Filament { field, .. } => match field {
            FilamentField::Brand | FilamentField::Name => short(v, FILAMENT_TEXT_MAX_CHARS),
            FilamentField::Material | FilamentField::Color => short(v, 64),
            FilamentField::Notes => text(v, clip),
            FilamentField::DiameterMm => {
                if v.as_f64().is_some_and(|d| !(0.5..=5.0).contains(&d)) {
                    *v = Value::Null;
                }
            }
            FilamentField::NetG => grams(v, 1),
            FilamentField::TareG => {
                if v.as_u64().is_some_and(|g| g > u64::from(MAX_SPOOL_G)) {
                    *v = Value::Null;
                }
            }
            FilamentField::Rule | FilamentField::Archived | FilamentField::Deleted => {}
        },
        Key::Spool { field, .. } => match field {
            SpoolField::Location => short(v, FILAMENT_TEXT_MAX_CHARS),
            SpoolField::NetG => grams(v, 1),
            SpoolField::TareG => {
                if v.as_u64().is_some_and(|g| g > u64::from(MAX_SPOOL_G)) {
                    *v = Value::Null;
                }
            }
            SpoolField::Filament
            | SpoolField::Number
            | SpoolField::AddedAt
            | SpoolField::Opened
            | SpoolField::LastDried
            | SpoolField::UsedUpAt
            | SpoolField::Deleted => {}
        },
        Key::SpoolEvent { field, .. } => match field {
            SpoolEventField::Note => text(v, clip),
            SpoolEventField::Grams => {
                let max = i64::from(MAX_SPOOL_G);
                if let Some(g) = v.as_i64() {
                    *v = Value::from(g.clamp(-max, max));
                } else if v.is_number() {
                    *v = Value::from(max);
                }
            }
            SpoolEventField::Kind => short(v, 32),
            SpoolEventField::Spool
            | SpoolEventField::At
            | SpoolEventField::Attempt
            | SpoolEventField::Deleted => {}
        },
        Key::Device { kind, .. } => {
            if let Some(o) = v.as_object_mut() {
                device(*kind, o);
            }
        }
        Key::Member { .. } | Key::QueueCount { .. } => {}
        Key::Collection { .. } => {}
    }
    Some(rec)
}

/// Runs `f` on a string value; other values are left alone (the reader
/// treats them as missing).
fn text(v: &mut Value, f: impl FnOnce(&mut String)) {
    if let Value::String(s) = v {
        f(s);
    }
}

/// Short free text: `chars` characters.
fn short(v: &mut Value, chars: usize) {
    text(v, |s| clip_to(s, chars, SETTING_TEXT_MAX_BYTES));
}

/// A list of part names.
fn names(v: &mut Value) {
    if let Some(a) = v.as_array_mut() {
        a.truncate(MAX_PARTS);
        for s in a {
            text(s, |t| clip_to(t, usize::MAX, NAME_MAX_BYTES));
        }
    }
}

/// Grams on a spool, held to `min..=MAX_SPOOL_G`.
fn grams(v: &mut Value, min: u64) {
    if let Some(g) = v.as_u64() {
        *v = Value::from(g.clamp(min, u64::from(MAX_SPOOL_G)));
    } else if v.as_i64().is_some() {
        // Negative.
        *v = Value::from(min);
    }
}

fn settings(v: &mut Value) {
    if let Ok(mut s) = serde_json::from_value::<PrintSettings>(v.clone()) {
        clean_settings(&mut s);
        put(v, &s);
    }
}

fn put<T: serde::Serialize>(v: &mut Value, value: &T) {
    if let Ok(clean) = serde_json::to_value(value) {
        *v = clean;
    }
}

/// A printer-maintenance row: text held to what the app accepts, intervals
/// out of range dropped.
fn device(kind: DeviceKind, o: &mut Map<String, Value>) {
    use crate::maintenance::{MAX_INTERVAL, NAME_MAX_CHARS, TEXT_MAX_CHARS};
    let mut clip_field = |k: &str, chars: usize| {
        if let Some(s) = o.get_mut(k) {
            text(s, |t| clip_to(t, chars, TEXT_MAX_BYTES));
        }
    };
    match kind {
        DeviceKind::Printer => {
            clip_field("name", NAME_MAX_CHARS);
            clip_field("model", NAME_MAX_CHARS);
            clip_field("notes", TEXT_MAX_CHARS);
        }
        DeviceKind::Job => {
            clip_field("title", NAME_MAX_CHARS);
            clip_field("how_to", TEXT_MAX_CHARS);
            clip_field("preset_job", NAME_MAX_CHARS);
            clip_field("source_url", 2048);
            for k in ["every_hours", "every_days", "every_grams"] {
                if let Some(n) = o.get_mut(k)
                    && n.as_u64()
                        .is_some_and(|x| x == 0 || x > u64::from(MAX_INTERVAL))
                {
                    *n = Value::Null;
                }
            }
        }
        DeviceKind::Done => clip_field("note", TEXT_MAX_CHARS),
        DeviceKind::Reading => {}
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::sync::log::Stamp;

    const NOW: i64 = 1_800_000_000_000;

    fn rec(key: Key, value: Value) -> Record {
        Record {
            stamp: Stamp {
                wall_ms: NOW,
                counter: 0,
                install: Uuid::from_u128(1),
            },
            key,
            value,
        }
    }

    fn clean(key: Key, value: Value) -> Option<Value> {
        let once = record(rec(key, value), NOW)?;
        // Idempotent.
        assert_eq!(record(once.clone(), NOW).as_ref(), Some(&once));
        Some(once.value)
    }

    fn model(field: ModelField) -> Key {
        Key::Model {
            lib: Uuid::nil(),
            model: Uuid::nil(),
            field,
        }
    }

    fn attempt(field: AttemptField) -> Key {
        Key::Attempt {
            lib: Uuid::nil(),
            model: Uuid::nil(),
            attempt: Uuid::nil(),
            field,
        }
    }

    #[test]
    fn long_notes_are_clipped_to_what_the_database_takes() {
        let huge = "ü".repeat(TEXT_MAX_BYTES);
        let v = clean(model(ModelField::Notes), json!(huge)).unwrap();
        let s = v.as_str().unwrap();
        assert!(s.len() <= TEXT_MAX_BYTES);
        assert!(s.starts_with("üü"));
        // Short notes are untouched.
        assert_eq!(
            clean(model(ModelField::Notes), json!("fine")).unwrap(),
            json!("fine")
        );
    }

    #[test]
    fn bad_source_becomes_none() {
        assert_eq!(
            clean(model(ModelField::Source), json!("javascript:alert(1)")).unwrap(),
            Value::Null
        );
        let long = format!("https://x.org/{}", "a".repeat(5000));
        assert_eq!(
            clean(model(ModelField::Source), json!(long)).unwrap(),
            Value::Null
        );
        assert_eq!(
            clean(model(ModelField::Source), json!("https://x.org/m")).unwrap(),
            json!("https://x.org/m")
        );
    }

    #[test]
    fn tag_key_too_long_is_dropped() {
        let key = Key::Tag {
            lib: Uuid::nil(),
            model: Uuid::nil(),
            tag: "x".repeat(10_000),
        };
        assert!(record(rec(key, json!("x")), NOW).is_none());
    }

    #[test]
    fn settings_out_of_range_are_dropped_and_the_rest_kept() {
        let v = clean(
            attempt(AttemptField::Settings),
            json!({ "nozzle_mm": -3.0, "layer_mm": 0.2, "nozzle_temp": 9999, "printer": "MK4" }),
        )
        .unwrap();
        let s: PrintSettings = serde_json::from_value(v).unwrap();
        assert_eq!(s.nozzle_mm, None);
        assert_eq!(s.nozzle_temp, None);
        assert_eq!(s.layer_mm, Some(0.2));
        assert_eq!(s.printer.as_deref(), Some("MK4"));
        assert!(s.validate().is_ok());
    }

    #[test]
    fn sliced_from_text_is_clipped() {
        let v = clean(
            attempt(AttemptField::SlicedFrom),
            json!({ "file": "a".repeat(SETTING_TEXT_MAX_BYTES * 2), "plate": 2 }),
        )
        .unwrap();
        let r: SlicedRef = serde_json::from_value(v).unwrap();
        assert!(r.validate().is_ok());
        assert_eq!(r.plate, Some(2));
        assert_eq!(
            clean(attempt(AttemptField::SlicedFrom), Value::Null).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn attempt_times_and_durations_are_held_to_range() {
        let far = NOW + 10 * ATTEMPT_FUTURE_MS;
        assert_eq!(
            clean(attempt(AttemptField::PrintedAt), json!(far)).unwrap(),
            json!(NOW + ATTEMPT_FUTURE_MS)
        );
        assert_eq!(
            clean(attempt(AttemptField::PrintedAt), json!(-5)).unwrap(),
            json!(0)
        );
        assert_eq!(
            clean(attempt(AttemptField::DurationMin), json!(u32::MAX)).unwrap(),
            Value::Null
        );
        assert_eq!(
            clean(attempt(AttemptField::DurationMin), json!(90)).unwrap(),
            json!(90)
        );
    }

    #[test]
    fn recipe_notes_and_parts_are_bounded() {
        let notes: Vec<Value> = (0..500)
            .map(|i| json!({ "text": format!("{i}{}", "n".repeat(TEXT_MAX_BYTES)) }))
            .collect();
        let key = |field| Key::Recipe {
            lib: Uuid::nil(),
            model: Uuid::nil(),
            field,
        };
        let v = clean(key(RecipeField::Notes), Value::Array(notes)).unwrap();
        let notes: Vec<RecipeNote> = serde_json::from_value(v).unwrap();
        assert_eq!(notes.len(), RECIPE_MAX_NOTES);
        assert!(notes.iter().all(|n| n.text.len() <= TEXT_MAX_BYTES));

        let v = clean(
            key(RecipeField::Parts),
            json!([{ "part": "a.stl", "walls": 99, "infill_pct": 20 }]),
        )
        .unwrap();
        let parts: Vec<PartOverride> = serde_json::from_value(v).unwrap();
        assert_eq!(parts[0].settings.walls, None);
        assert_eq!(parts[0].settings.infill_pct, Some(20));
    }

    #[test]
    fn drawer_values_pass_the_drawer_checks() {
        let fil = |field| Key::Filament {
            id: Uuid::nil(),
            field,
        };
        assert_eq!(
            clean(fil(FilamentField::NetG), json!(10_000_000)).unwrap(),
            json!(MAX_SPOOL_G)
        );
        assert_eq!(clean(fil(FilamentField::NetG), json!(0)).unwrap(), json!(1));
        assert_eq!(
            clean(fil(FilamentField::TareG), json!(10_000_000)).unwrap(),
            Value::Null
        );
        assert_eq!(
            clean(fil(FilamentField::DiameterMm), json!(f64::MAX)).unwrap(),
            Value::Null
        );
        let brand = clean(fil(FilamentField::Brand), json!("b".repeat(500))).unwrap();
        assert_eq!(
            brand.as_str().unwrap().chars().count(),
            FILAMENT_TEXT_MAX_CHARS
        );
        let ev = Key::SpoolEvent {
            id: Uuid::nil(),
            field: SpoolEventField::Grams,
        };
        assert_eq!(
            clean(ev.clone(), json!(-9_000_000_000_i64)).unwrap(),
            json!(-i64::from(MAX_SPOOL_G))
        );
        assert_eq!(clean(ev, json!(12)).unwrap(), json!(12));
    }

    #[test]
    fn printer_rows_are_bounded() {
        use crate::maintenance::{NAME_MAX_CHARS, TEXT_MAX_CHARS};
        let key = Key::Device {
            kind: DeviceKind::Job,
            id: Uuid::nil(),
        };
        let v = clean(
            key,
            json!({ "title": "t".repeat(1000), "how_to": "h".repeat(9000), "every_hours": 0,
                    "every_days": 30 }),
        )
        .unwrap();
        assert_eq!(v["title"].as_str().unwrap().chars().count(), NAME_MAX_CHARS);
        assert_eq!(
            v["how_to"].as_str().unwrap().chars().count(),
            TEXT_MAX_CHARS
        );
        assert_eq!(v["every_hours"], Value::Null);
        assert_eq!(v["every_days"], json!(30));
    }

    #[test]
    fn huge_identity_is_dropped() {
        let key = Key::Identity {
            lib: Uuid::nil(),
            model: Uuid::nil(),
        };
        let path = "p".repeat(IDENTITY_MAX_PATH_BYTES + 1);
        assert!(record(rec(key.clone(), json!({ "path": path, "fps": [] })), NOW).is_none());
        assert!(record(rec(key, json!({ "path": "a/b", "fps": [1, 2] })), NOW).is_some());
    }

    #[test]
    fn never_panics_on_junk() {
        let junk = [
            json!(null),
            json!(true),
            json!(-1),
            json!(1e300),
            json!("s"),
            json!([1, "x", null]),
            json!({ "a": [1] }),
        ];
        let keys = [
            model(ModelField::Notes),
            model(ModelField::Source),
            attempt(AttemptField::Settings),
            attempt(AttemptField::Parts),
            attempt(AttemptField::DurationMin),
            attempt(AttemptField::PrintedAt),
            Key::Filament {
                id: Uuid::nil(),
                field: FilamentField::NetG,
            },
            Key::SpoolEvent {
                id: Uuid::nil(),
                field: SpoolEventField::Grams,
            },
            Key::Device {
                kind: DeviceKind::Printer,
                id: Uuid::nil(),
            },
        ];
        for k in &keys {
            for v in &junk {
                let _ = clean(k.clone(), v.clone());
            }
        }
    }
}
