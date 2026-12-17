//! Capturing local changes (plan Task 4): each changed model's current
//! state is compared with what this install last published, and every
//! field that differs becomes a stamped record.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Value, json};
use uuid::Uuid;

use super::log::{
    AttemptField, CollectionField, FilamentField, Hlc, Key, ModelField, QueueField, RecipeField,
    SpoolEventField, SpoolField, Stamp,
};
use crate::db::FieldRow;
use crate::filament::{EventKind, FilamentView, SpoolEvent, format_color};
use crate::ids::{CollectionId, PhotoId};
use crate::model_data::{ModelData, name_key};
use crate::queue::QueueEntry;

/// Hash of a value's canonical JSON (object keys are sorted).
pub fn value_hash(v: &Value) -> u64 {
    xxhash_rust::xxh3::xxh3_64(&serde_json::to_vec(v).unwrap_or_default())
}

/// Where a model is and what it holds, as other installs match it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub path: String,
    /// Sorted, distinct part fingerprints.
    pub fps: Vec<u64>,
}

impl Identity {
    pub fn to_value(&self) -> Value {
        json!({ "path": self.path, "fps": self.fps })
    }

    pub fn from_value(v: &Value) -> Option<Identity> {
        let path = v.get("path")?.as_str()?.to_owned();
        let mut fps: Vec<u64> = v
            .get("fps")?
            .as_array()?
            .iter()
            .filter_map(Value::as_u64)
            .collect();
        fps.sort_unstable();
        fps.dedup();
        Some(Identity { path, fps })
    }
}

/// One field of the current state, with the time its entity last changed
/// (used as the stamp the first time the field is published).
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub value: Value,
    pub changed_at: i64,
}

/// Everything a model contributes, by key.
pub type ModelState = BTreeMap<Key, Current>;

/// What a model's data looks like as sync keys.
///
/// `photo` gives the value of a photo key (`{"hash","ext","name"}`), or
/// `None` while the photo file can't be read (it is left out then).
#[allow(clippy::too_many_arguments)]
pub fn model_state(
    lib: Uuid,
    model: Uuid,
    data: &ModelData,
    data_updated_at: i64,
    number: Option<u32>,
    identity: &Identity,
    collections: &HashMap<CollectionId, Uuid>,
    photo: &mut dyn FnMut(PhotoId) -> Option<Value>,
    now: i64,
) -> ModelState {
    let mut s = ModelState::new();
    // Never edited: the oldest possible stamp, so any real edit elsewhere wins.
    let at = data_updated_at.max(0);
    let mut put = |k: Key, value: Value, changed_at: i64| {
        s.insert(k, Current { value, changed_at });
    };
    put(Key::Identity { lib, model }, identity.to_value(), now);
    let field = |f| Key::Model {
        lib,
        model,
        field: f,
    };
    put(field(ModelField::Notes), json!(data.notes), at);
    put(field(ModelField::Source), json!(data.source), at);
    put(field(ModelField::Number), json!(number), at);
    // Unstarred carries no authority the first time it is published: an
    // install that synced before favourites existed has no Favourite row,
    // and its first capture must not beat a real star from elsewhere. An
    // unstar after a published star is a change, stamped by the clock.
    put(
        field(ModelField::Favourite),
        json!(data.favourite),
        if data.favourite { at } else { 0 },
    );
    for t in &data.tags {
        put(
            Key::Tag {
                lib,
                model,
                tag: name_key(t),
            },
            json!(t),
            at,
        );
    }
    for c in &data.collections {
        if let Some(&id) = collections.get(&c.id) {
            put(Key::Member { id, lib, model }, json!(true), at);
        }
    }
    let recipe = |f| Key::Recipe {
        lib,
        model,
        field: f,
    };
    match &data.recipe {
        None => put(recipe(RecipeField::Deleted), json!(true), at),
        Some(r) => {
            let rat = if r.updated_at > 0 { r.updated_at } else { at };
            put(recipe(RecipeField::Deleted), json!(false), rat);
            put(recipe(RecipeField::Settings), json!(r.settings), rat);
            put(recipe(RecipeField::Required), json!(r.required), rat);
            put(recipe(RecipeField::Notes), json!(r.notes), rat);
            put(recipe(RecipeField::Parts), json!(r.parts), rat);
            put(
                recipe(RecipeField::FromAttempt),
                json!(r.from_attempt.map(|a| a.0)),
                rat,
            );
            put(
                recipe(RecipeField::Filament),
                json!(r.filament.map(|f| f.0)),
                rat,
            );
        }
    }
    for a in &data.attempts {
        let aat = if a.updated_at > 0 { a.updated_at } else { at };
        let key = |f| Key::Attempt {
            lib,
            model,
            attempt: a.id.0,
            field: f,
        };
        put(key(AttemptField::Deleted), json!(false), aat);
        put(key(AttemptField::PrintedAt), json!(a.printed_at), aat);
        put(key(AttemptField::Result), json!(a.result), aat);
        put(key(AttemptField::Settings), json!(a.settings), aat);
        put(key(AttemptField::DurationMin), json!(a.duration_min), aat);
        put(key(AttemptField::Notes), json!(a.notes), aat);
        put(key(AttemptField::Parts), json!(a.parts), aat);
        put(key(AttemptField::SlicedFrom), json!(a.sliced_from), aat);
        for p in &a.photos {
            if let Some(v) = photo(p.id) {
                put(
                    Key::Photo {
                        lib,
                        model,
                        attempt: a.id.0,
                        photo: p.id.0,
                    },
                    v,
                    aat,
                );
            }
        }
    }
    s
}

/// A model's print queue entry and its counted attempts as sync keys;
/// nothing when it isn't queued. `counted` gives each counted attempt with
/// its change time.
pub fn queue_state(
    lib: Uuid,
    model: Uuid,
    entry: Option<&QueueEntry>,
    counted: &[(Uuid, i64)],
) -> ModelState {
    let mut s = ModelState::new();
    let Some(e) = entry else {
        return s;
    };
    let at = e.updated_at.max(0);
    let mut put = |field, value: Value| {
        s.insert(
            Key::Queue { lib, model, field },
            Current {
                value,
                changed_at: at,
            },
        );
    };
    put(QueueField::Deleted, json!(false));
    put(QueueField::Wanted, json!(e.wanted));
    put(QueueField::Position, json!(e.position));
    put(QueueField::Parts, json!(e.parts));
    put(QueueField::Note, json!(e.note));
    put(QueueField::AddedAt, json!(e.added_at));
    put(QueueField::DoneAt, json!(e.done_at));
    for &(attempt, changed_at) in counted {
        s.insert(
            Key::QueueCount {
                lib,
                model,
                attempt,
            },
            Current {
                value: json!(true),
                changed_at: changed_at.max(0),
            },
        );
    }
    s
}

/// Whether `rows` hold a queue entry that was done before `cutoff`: one
/// every install deletes on its own, so it is neither published as removed
/// nor brought back.
pub fn queue_expired<'a>(rows: impl IntoIterator<Item = &'a FieldRow>, cutoff: i64) -> bool {
    let mut done_at = None;
    let mut deleted = false;
    for r in rows {
        match Key::parse(&r.key) {
            Some(Key::Queue {
                field: QueueField::DoneAt,
                ..
            }) => done_at = r.value.as_i64(),
            Some(Key::Queue {
                field: QueueField::Deleted,
                ..
            }) => deleted = r.value == json!(true),
            _ => {}
        }
    }
    !deleted && done_at.is_some_and(|d| d < cutoff)
}

/// The keys of collections themselves (name, deleted), for every local
/// collection: `(sync id, name)`.
pub fn collection_state(local: &[(Uuid, String)], now: i64) -> ModelState {
    let mut s = ModelState::new();
    for (id, name) in local {
        s.insert(
            Key::Collection {
                id: *id,
                field: CollectionField::Name,
            },
            Current {
                value: json!(name),
                changed_at: now,
            },
        );
        s.insert(
            Key::Collection {
                id: *id,
                field: CollectionField::Deleted,
            },
            Current {
                value: json!(false),
                changed_at: now,
            },
        );
    }
    s
}

/// The whole filament drawer as sync keys.
pub fn drawer_state(drawer: &[FilamentView], events: &[SpoolEvent]) -> ModelState {
    let mut s = ModelState::new();
    for fv in drawer {
        let f = &fv.filament;
        let at = f.updated_at.max(0);
        let mut put = |field, value: Value| {
            s.insert(
                Key::Filament { id: f.id.0, field },
                Current {
                    value,
                    changed_at: at,
                },
            );
        };
        put(FilamentField::Deleted, json!(false));
        put(FilamentField::Brand, json!(f.brand));
        put(FilamentField::Name, json!(f.name));
        put(FilamentField::Material, json!(f.material.label()));
        put(FilamentField::Color, json!(f.color.map(format_color)));
        put(FilamentField::DiameterMm, json!(f.diameter_mm));
        put(FilamentField::NetG, json!(f.net_g));
        put(FilamentField::TareG, json!(f.tare_g));
        put(FilamentField::Notes, json!(f.notes));
        put(
            FilamentField::Rule,
            f.rule.map_or(
                Value::Null,
                |r| json!({"kind": r.kind(), "value": r.value()}),
            ),
        );
        put(FilamentField::Archived, json!(f.archived));
        for sv in &fv.spools {
            let sp = &sv.spool;
            let at = sp.updated_at.max(0);
            let mut put = |field, value: Value| {
                s.insert(
                    Key::Spool { id: sp.id.0, field },
                    Current {
                        value,
                        changed_at: at,
                    },
                );
            };
            put(SpoolField::Deleted, json!(false));
            put(SpoolField::Filament, json!(sp.filament.0));
            put(SpoolField::Number, json!(sp.number));
            put(SpoolField::NetG, json!(sp.net_g));
            put(SpoolField::TareG, json!(sp.tare_g));
            put(SpoolField::Location, json!(sp.location));
            put(SpoolField::AddedAt, json!(sp.added_at));
            put(SpoolField::Opened, json!(sp.opened));
            put(SpoolField::LastDried, json!(sp.last_dried));
            put(SpoolField::UsedUpAt, json!(sp.used_up_at));
        }
    }
    for e in events {
        let at = e.updated_at.max(0);
        let (grams, attempt) = match e.kind {
            EventKind::WeighIn { remaining_g } => (i64::from(remaining_g), None),
            EventKind::Used { grams, attempt } => (i64::from(grams), Some(attempt.0)),
            EventKind::Adjust { grams } => (i64::from(grams), None),
            EventKind::Dried => (0, None),
        };
        let mut put = |field, value: Value| {
            s.insert(
                Key::SpoolEvent { id: e.id.0, field },
                Current {
                    value,
                    changed_at: at,
                },
            );
        };
        put(SpoolEventField::Deleted, json!(false));
        put(SpoolEventField::Spool, json!(e.spool.0));
        put(SpoolEventField::At, json!(e.at));
        put(SpoolEventField::Kind, json!(e.kind.key()));
        put(SpoolEventField::Grams, json!(grams));
        // A print this install doesn't have: leave the field to whoever does.
        if attempt.is_none_or(|a| !a.is_nil()) {
            put(SpoolEventField::Attempt, json!(attempt));
        }
        put(SpoolEventField::Note, json!(e.note));
    }
    s
}

/// A change found by [`diff`], not stamped yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub key: Key,
    pub value: Value,
    /// Stamp time for a field published for the first time.
    pub first_at: Option<i64>,
}

/// What changed between the published rows and the current state.
/// Removed tags, memberships and photos become `null`, removed attempts
/// and collections `Deleted = true`; recipe fields of a removed recipe
/// stay as they were (its `Deleted` key says it's gone).
pub fn diff(published: &[FieldRow], current: &ModelState) -> Vec<Change> {
    let by_key: HashMap<&str, &FieldRow> = published.iter().map(|r| (r.key.as_str(), r)).collect();
    let mut out = Vec::new();
    for (key, cur) in current {
        let text = key.text();
        match by_key.get(text.as_str()) {
            Some(row) if row.hash == value_hash(&cur.value) => {}
            Some(_) => out.push(Change {
                key: key.clone(),
                value: cur.value.clone(),
                first_at: None,
            }),
            None => out.push(Change {
                key: key.clone(),
                value: cur.value.clone(),
                first_at: Some(cur.changed_at),
            }),
        }
    }
    for row in published {
        let Some(key) = Key::parse(&row.key) else {
            continue;
        };
        if current.contains_key(&key) {
            continue;
        }
        let gone = match &key {
            Key::Tag { .. }
            | Key::Member { .. }
            | Key::Photo { .. }
            | Key::QueueCount { .. }
            | Key::Device { .. } => (!row.value.is_null()).then_some(Value::Null),
            Key::Attempt {
                field: AttemptField::Deleted,
                ..
            }
            | Key::Collection {
                field: CollectionField::Deleted,
                ..
            }
            | Key::Queue {
                field: QueueField::Deleted,
                ..
            }
            | Key::Filament {
                field: FilamentField::Deleted,
                ..
            }
            | Key::Spool {
                field: SpoolField::Deleted,
                ..
            }
            | Key::SpoolEvent {
                field: SpoolEventField::Deleted,
                ..
            } => (row.value != json!(true)).then_some(json!(true)),
            _ => None,
        };
        if let Some(value) = gone {
            out.push(Change {
                key,
                value,
                first_at: None,
            });
        }
    }
    out
}

/// Stamps a change: the entity's own change time the first time a field
/// is published (so two machines used apart merge by what's newer), the
/// clock otherwise.
pub fn stamp(change: &Change, hlc: &mut Hlc, now: i64) -> Stamp {
    match change.first_at {
        Some(at) if at >= 0 && at < now => Stamp {
            wall_ms: at,
            counter: 0,
            install: hlc.last().install,
        },
        _ => hlc.tick(now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{AttemptId, CollectionId};
    use crate::model_data::{Attempt, AttemptResult, CollectionInfo, PrintSettings, Recipe};

    const LIB: Uuid = Uuid::from_u128(1);
    const MODEL: Uuid = Uuid::from_u128(2);
    const ME: Uuid = Uuid::from_u128(3);

    fn ident() -> Identity {
        Identity {
            path: "dragon".into(),
            fps: vec![1, 2],
        }
    }

    fn state(d: &ModelData) -> ModelState {
        let mut photo = |_| None;
        model_state(
            LIB,
            MODEL,
            d,
            100,
            Some(7),
            &ident(),
            &HashMap::new(),
            &mut photo,
            1000,
        )
    }

    /// Published rows equal to `s` (what a finished capture leaves).
    fn published(s: &ModelState) -> Vec<FieldRow> {
        s.iter()
            .map(|(k, c)| FieldRow {
                key: k.text(),
                model: Some(MODEL),
                stamp: Stamp {
                    wall_ms: 1,
                    counter: 0,
                    install: ME,
                },
                seq: 1,
                hash: value_hash(&c.value),
                value: c.value.clone(),
            })
            .collect()
    }

    fn attempt() -> Attempt {
        Attempt {
            id: AttemptId(Uuid::from_u128(9)),
            printed_at: 50,
            result: AttemptResult::Success,
            settings: PrintSettings::default(),
            duration_min: None,
            notes: String::new(),
            parts: vec![],
            spools: vec![],
            photos: vec![],
            number: 1,
            updated_at: 60,
            queue_count: false,
            sliced_from: None,
            from_queue: false,
        }
    }

    #[test]
    fn unchanged_state_no_records() {
        let d = ModelData::default();
        let s = state(&d);
        assert!(diff(&published(&s), &s).is_empty());
    }

    #[test]
    fn first_publish_uses_change_time() {
        let s = state(&ModelData::default());
        let changes = diff(&[], &s);
        let notes = changes
            .iter()
            .find(|c| {
                matches!(
                    c.key,
                    Key::Model {
                        field: ModelField::Notes,
                        ..
                    }
                )
            })
            .unwrap();
        assert_eq!(notes.first_at, Some(100));
        let mut hlc = Hlc::new(ME, None);
        assert_eq!(stamp(notes, &mut hlc, 1000).wall_ms, 100);
    }

    #[test]
    fn notes_edit_one_record() {
        let before = state(&ModelData::default());
        let after = state(&ModelData {
            notes: "Print slow.".into(),
            ..ModelData::default()
        });
        let changes = diff(&published(&before), &after);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].value, json!("Print slow."));
        assert_eq!(changes[0].first_at, None);
    }

    #[test]
    fn removed_tag_tombstone() {
        let before = state(&ModelData {
            tags: vec!["Dragon".into()],
            ..ModelData::default()
        });
        let after = state(&ModelData::default());
        let changes = diff(&published(&before), &after);
        assert_eq!(changes.len(), 1);
        assert!(matches!(&changes[0].key, Key::Tag { tag, .. } if tag == "dragon"));
        assert!(changes[0].value.is_null());
        // A tombstone already published is not sent again.
        let mut rows = published(&before);
        rows[0..].iter_mut().for_each(|r| {
            if r.key.contains("\"tag\"") {
                r.value = Value::Null;
                r.hash = value_hash(&Value::Null);
            }
        });
        assert!(diff(&rows, &after).is_empty());
    }

    #[test]
    fn deleted_attempt_tombstone() {
        let before = state(&ModelData {
            attempts: vec![attempt()],
            ..ModelData::default()
        });
        let after = state(&ModelData::default());
        let changes = diff(&published(&before), &after);
        assert_eq!(changes.len(), 1);
        assert!(matches!(
            changes[0].key,
            Key::Attempt {
                field: AttemptField::Deleted,
                ..
            }
        ));
        assert_eq!(changes[0].value, json!(true));
    }

    #[test]
    fn recipe_removed_marks_deleted() {
        let before = state(&ModelData {
            recipe: Some(Recipe {
                notes: vec![],
                ..Recipe::default()
            }),
            ..ModelData::default()
        });
        let after = state(&ModelData::default());
        let changes = diff(&published(&before), &after);
        assert_eq!(changes.len(), 1);
        assert!(matches!(
            changes[0].key,
            Key::Recipe {
                field: RecipeField::Deleted,
                ..
            }
        ));
        assert_eq!(changes[0].value, json!(true));
    }

    #[test]
    fn collection_membership_uses_sync_id() {
        let cid = CollectionId(Uuid::from_u128(40));
        let sync = Uuid::from_u128(41);
        let d = ModelData {
            collections: vec![CollectionInfo {
                id: cid,
                name: "Gifts".into(),
                count: 1,
            }],
            ..ModelData::default()
        };
        let mut photo = |_| None;
        let s = model_state(
            LIB,
            MODEL,
            &d,
            100,
            None,
            &ident(),
            &HashMap::from([(cid, sync)]),
            &mut photo,
            1000,
        );
        assert!(s.contains_key(&Key::Member {
            id: sync,
            lib: LIB,
            model: MODEL
        }));
    }

    fn entry(done_at: Option<i64>) -> QueueEntry {
        QueueEntry {
            model: crate::ids::ModelId(MODEL),
            wanted: 2,
            position: 1.5,
            parts: vec![],
            note: String::new(),
            added_at: 10,
            done_at,
            updated_at: 20,
        }
    }

    #[test]
    fn removed_entry_and_count_tombstones() {
        let a = Uuid::from_u128(9);
        let before = queue_state(LIB, MODEL, Some(&entry(None)), &[(a, 30)]);
        assert_eq!(diff(&[], &before).len(), 8);
        // Uncounted: the link goes to null, the entry stays.
        let after = queue_state(LIB, MODEL, Some(&entry(None)), &[]);
        let changes = diff(&published(&before), &after);
        assert_eq!(changes.len(), 1);
        assert!(matches!(changes[0].key, Key::QueueCount { attempt, .. } if attempt == a));
        assert!(changes[0].value.is_null());
        // Removed: Deleted, and the link.
        let changes = diff(&published(&before), &ModelState::new());
        assert_eq!(changes.len(), 2);
        assert!(changes.iter().any(|c| matches!(
            c.key,
            Key::Queue {
                field: QueueField::Deleted,
                ..
            }
        ) && c.value == json!(true)));
    }

    #[test]
    fn expired_done_entry() {
        let rows = published(&queue_state(LIB, MODEL, Some(&entry(Some(100))), &[]));
        assert!(queue_expired(&rows, 101));
        assert!(!queue_expired(&rows, 100));
        let active = published(&queue_state(LIB, MODEL, Some(&entry(None)), &[]));
        assert!(!queue_expired(&active, 101));
    }

    #[test]
    fn identity_value_roundtrip() {
        let i = ident();
        assert_eq!(Identity::from_value(&i.to_value()), Some(i));
    }
}
