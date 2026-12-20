//! Printers and their maintenance history as sync keys (printer maintenance
//! design §10). Install-wide, published in every space like the filament
//! drawer. Each row is one key whose value is the whole row (or `null` once
//! deleted), so the last writer wins per row. Done records and counter
//! readings are rows of their own, so ticking off a job on two machines
//! offline keeps both.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};
use uuid::Uuid;

use super::log::{DeviceKind, Key};
use super::state::{Current, ModelState};
use crate::db::maintenance::MaintenanceData;
use crate::engine::Engine;
use crate::error::Result;
use crate::events::EngineEvent;
use crate::fit::Volume;
use crate::ids::{DoneId, JobId, PrinterId, ReadingId};
use crate::maintenance::{BUILD_SIDE_MAX, Done, Intervals, Job, Printer, Reading};

fn put(out: &mut ModelState, kind: DeviceKind, id: Uuid, value: Value, changed_at: i64) {
    out.insert(Key::Device { kind, id }, Current { value, changed_at });
}

pub fn printer_value(p: &Printer) -> Value {
    json!({
        "name": p.name, "model": p.model, "notes": p.notes, "added_at": p.added_at,
        "preset_revision": p.preset_revision, "archived": p.archived,
        "build": p.build_volume.map(|v| v.0),
    })
}

pub fn job_value(j: &Job) -> Value {
    json!({
        "printer": j.printer.0, "title": j.title, "how_to": j.how_to, "source_url": j.source_url,
        "every_hours": j.every.hours, "every_days": j.every.days, "every_grams": j.every.grams,
        "as_needed": j.as_needed, "position": j.position, "preset_job": j.preset_job,
        "since": j.since,
    })
}

pub fn done_value(d: &Done) -> Value {
    json!({ "job": d.job.0, "at": d.at, "note": d.note })
}

pub fn reading_value(r: &Reading) -> Value {
    json!({ "printer": r.printer.0, "at": r.at, "minutes": r.minutes })
}

/// Every printer row as sync keys.
pub fn device_state(d: &MaintenanceData) -> ModelState {
    let mut out = ModelState::new();
    for p in &d.printers {
        put(
            &mut out,
            DeviceKind::Printer,
            p.id.0,
            printer_value(p),
            p.updated_at,
        );
    }
    for j in &d.jobs {
        put(
            &mut out,
            DeviceKind::Job,
            j.id.0,
            job_value(j),
            j.updated_at,
        );
    }
    for x in &d.done {
        put(
            &mut out,
            DeviceKind::Done,
            x.id.0,
            done_value(x),
            x.updated_at,
        );
    }
    for r in &d.readings {
        put(
            &mut out,
            DeviceKind::Reading,
            r.id.0,
            reading_value(r),
            r.updated_at,
        );
    }
    out
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k)?.as_str().map(str::to_owned)
}
fn os(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(Value::as_str).map(str::to_owned)
}
fn i(v: &Value, k: &str) -> Option<i64> {
    v.get(k)?.as_i64()
}
fn ou32(v: &Value, k: &str) -> Option<u32> {
    v.get(k)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}
fn b(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}
fn id(v: &Value, k: &str) -> Option<Uuid> {
    Uuid::parse_str(v.get(k)?.as_str()?).ok()
}

/// The printer a row describes, and whether the row says its volume: an
/// explicit `null` (none) or a valid volume. Rows from an older Printdex
/// have no `build` key; those and malformed values say nothing.
pub fn printer_from(uid: Uuid, v: &Value) -> Option<(Printer, bool)> {
    let side = |n: &Value| {
        n.as_u64()
            .and_then(|n| u16::try_from(n).ok())
            .filter(|s| (1..=BUILD_SIDE_MAX).contains(s))
    };
    let (volume, says_volume) = match v.get("build") {
        Some(Value::Null) => (None, true),
        Some(Value::Array(a)) => match a.as_slice() {
            [x, y, z] => match (side(x), side(y), side(z)) {
                (Some(x), Some(y), Some(z)) => (Some(Volume([x, y, z])), true),
                _ => (None, false),
            },
            _ => (None, false),
        },
        _ => (None, false),
    };
    let p = Printer {
        id: PrinterId(uid),
        name: s(v, "name")?,
        model: os(v, "model"),
        notes: os(v, "notes").unwrap_or_default(),
        added_at: i(v, "added_at")?,
        preset_revision: ou32(v, "preset_revision"),
        archived: b(v, "archived"),
        build_volume: volume,
        updated_at: 0,
    };
    Some((p, says_volume))
}

/// What to store for the printer row `v`, if anything: `None` when the row
/// is invalid or changes nothing. A row that doesn't say its volume (no
/// `build` key, or a malformed one) keeps the local volume.
fn printer_to_apply(uid: Uuid, v: &Value, local: Option<&Printer>) -> Option<Printer> {
    let (mut p, says_volume) = printer_from(uid, v)?;
    if !says_volume {
        p.build_volume = local.and_then(|l| l.build_volume);
    }
    match local {
        Some(l) if printer_value(l) == printer_value(&p) => None,
        _ => Some(p),
    }
}

pub fn job_from(uid: Uuid, v: &Value) -> Option<Job> {
    Some(Job {
        id: JobId(uid),
        printer: PrinterId(id(v, "printer")?),
        title: s(v, "title")?,
        how_to: os(v, "how_to").unwrap_or_default(),
        source_url: os(v, "source_url"),
        every: Intervals {
            hours: ou32(v, "every_hours"),
            days: ou32(v, "every_days"),
            grams: ou32(v, "every_grams"),
        },
        as_needed: b(v, "as_needed"),
        position: i(v, "position").unwrap_or(0),
        preset_job: os(v, "preset_job"),
        since: i(v, "since")?,
        updated_at: 0,
    })
}

pub fn done_from(uid: Uuid, v: &Value) -> Option<Done> {
    Some(Done {
        id: DoneId(uid),
        job: JobId(id(v, "job")?),
        at: i(v, "at")?,
        note: os(v, "note").unwrap_or_default(),
        updated_at: 0,
    })
}

pub fn reading_from(uid: Uuid, v: &Value) -> Option<Reading> {
    Some(Reading {
        id: ReadingId(uid),
        printer: PrinterId(id(v, "printer")?),
        at: i(v, "at")?,
        minutes: v.get("minutes")?.as_u64()?,
        updated_at: 0,
    })
}

impl Engine {
    /// Brings local printers in line with the merged rows of `space`.
    pub(crate) async fn apply_devices(&self, space: i64) -> Result<()> {
        let mut rows: BTreeMap<DeviceKind, Vec<(Uuid, Value)>> = BTreeMap::new();
        for r in self.db.space_fields(space).await? {
            if let Some(Key::Device { kind, id }) = Key::parse(&r.key) {
                rows.entry(kind).or_default().push((id, r.value));
            }
        }
        let local = self.db.maintenance_data().await?;
        let mine = device_state(&local);
        let have = |kind, id| mine.get(&Key::Device { kind, id }).map(|c| &c.value);
        let mut changed = false;
        let rows_of = |k| rows.get(&k).map(Vec::as_slice).unwrap_or_default();
        // Deletions, children first.
        for kind in [
            DeviceKind::Done,
            DeviceKind::Reading,
            DeviceKind::Job,
            DeviceKind::Printer,
        ] {
            for (uid, v) in rows_of(kind) {
                if v.is_null() && have(kind, *uid).is_some() {
                    match kind {
                        DeviceKind::Done => self.db.delete_done(DoneId(*uid)).await?,
                        DeviceKind::Reading => self.db.delete_reading(ReadingId(*uid)).await?,
                        DeviceKind::Job => self.db.delete_job(JobId(*uid)).await?,
                        DeviceKind::Printer => self.db.delete_printer(PrinterId(*uid)).await?,
                    }
                    changed = true;
                }
            }
        }
        // Then what exists, parents first, where it differs. A row whose
        // parent isn't here is skipped and comes with a later pass.
        for kind in [
            DeviceKind::Printer,
            DeviceKind::Job,
            DeviceKind::Done,
            DeviceKind::Reading,
        ] {
            for (uid, v) in rows_of(kind) {
                if v.is_null() || have(kind, *uid) == Some(v) {
                    continue;
                }
                let applied = match kind {
                    DeviceKind::Printer => {
                        let mine = local.printers.iter().find(|p| p.id.0 == *uid);
                        match printer_to_apply(*uid, v, mine) {
                            Some(p) => self.db.save_printer(&p, &[]).await.is_ok(),
                            None => false,
                        }
                    }
                    DeviceKind::Job => match job_from(*uid, v) {
                        Some(j) => self.db.save_job(&j).await.is_ok(),
                        None => false,
                    },
                    DeviceKind::Done => match done_from(*uid, v) {
                        Some(d) => self.db.save_done(&d).await.is_ok(),
                        None => false,
                    },
                    DeviceKind::Reading => match reading_from(*uid, v) {
                        Some(r) => self.db.save_reading(&r).await.is_ok(),
                        None => false,
                    },
                };
                if !applied {
                    tracing::debug!(id = %uid, ?kind, "synced printer row not applied");
                }
                changed |= applied;
            }
        }
        if changed {
            let _ = self.events.send(EngineEvent::PrintersChanged);
        }
        Ok(())
    }
}

/// Takes the published value for printers whose published row has no
/// `build` key (written by an older Printdex) and otherwise matches the
/// local row, so they don't go out again: an older install would answer
/// without the key, and the two would trade the row every cycle. A volume
/// changed here meanwhile goes out with the row's next other change, or
/// once the older install upgrades.
pub fn match_rows_without_build(current: &mut ModelState, published: &[crate::db::FieldRow]) {
    for row in published {
        let Some(
            key @ Key::Device {
                kind: DeviceKind::Printer,
                ..
            },
        ) = Key::parse(&row.key)
        else {
            continue;
        };
        let Value::Object(theirs) = &row.value else {
            continue;
        };
        if theirs.contains_key("build") {
            continue;
        }
        let Some(cur) = current.get_mut(&key) else {
            continue;
        };
        let mut mine = cur.value.clone();
        if let Some(obj) = mine.as_object_mut() {
            obj.remove("build");
        }
        if mine == row.value {
            cur.value = row.value.clone();
        }
    }
}

/// Rows of `published` this install deleted (so their deletion goes out).
pub fn deleted_here<'a>(
    published: impl IntoIterator<Item = &'a crate::db::FieldRow>,
    tombs: &HashSet<Uuid>,
) -> Vec<crate::db::FieldRow> {
    published
        .into_iter()
        .filter(
            |r| matches!(Key::parse(&r.key), Some(Key::Device { id, .. }) if tombs.contains(&id)),
        )
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_without_build_keeps_local_volume_and_counts_unchanged() {
        let mut local = Printer::new("MK4");
        local.added_at = 5;
        local.build_volume = Some(Volume([250, 210, 220]));
        let mut old_row = printer_value(&local);
        old_row.as_object_mut().unwrap().remove("build");
        assert_eq!(printer_to_apply(local.id.0, &old_row, Some(&local)), None);
        old_row["notes"] = json!("new");
        let p = printer_to_apply(local.id.0, &old_row, Some(&local)).unwrap();
        assert_eq!(
            (p.notes.as_str(), p.build_volume),
            ("new", local.build_volume)
        );
        // A row that says `null` clears it, one with a volume sets it.
        let mut cleared = printer_value(&local);
        cleared["build"] = Value::Null;
        let p = printer_to_apply(local.id.0, &cleared, Some(&local)).unwrap();
        assert_eq!(p.build_volume, None);
    }

    #[test]
    fn malformed_build_keeps_local_volume() {
        let mut local = Printer::new("MK4");
        local.added_at = 5;
        local.build_volume = Some(Volume([250, 210, 220]));
        for bad in [
            json!([250, 210]),
            json!([250, 210, 220, 1]),
            json!(["250", 210, 220]),
            json!([250.5, 210, 220]),
            json!([70000, 210, 220]),
            json!([0, 210, 220]),
            json!([2001, 210, 220]),
            json!(-1),
            json!("big"),
            json!({}),
        ] {
            let mut row = printer_value(&local);
            row["build"] = bad.clone();
            assert_eq!(
                printer_from(local.id.0, &row).map(|(p, says)| (p.build_volume, says)),
                Some((None, false)),
                "{bad}"
            );
            row["notes"] = json!("new");
            let p = printer_to_apply(local.id.0, &row, Some(&local)).unwrap();
            assert_eq!(p.build_volume, local.build_volume, "{bad}");
        }
        let mut row = printer_value(&local);
        row["build"] = json!([1, 2000, 300]);
        assert_eq!(
            printer_from(local.id.0, &row).map(|(p, says)| (p.build_volume, says)),
            Some((Some(Volume([1, 2000, 300])), true))
        );
    }

    fn published(key: &Key, value: Value) -> crate::db::FieldRow {
        crate::db::FieldRow {
            key: key.text(),
            model: None,
            stamp: super::super::log::Stamp {
                wall_ms: 0,
                counter: 0,
                install: Uuid::nil(),
            },
            seq: 0,
            hash: super::super::state::value_hash(&value),
            value,
        }
    }

    #[test]
    fn row_without_build_matching_local_is_not_pushed() {
        let mut p = Printer::new("MK4");
        p.added_at = 5;
        p.build_volume = Some(Volume([250, 210, 220]));
        let data = MaintenanceData {
            printers: vec![p.clone()],
            ..MaintenanceData::default()
        };
        let key = Key::Device {
            kind: DeviceKind::Printer,
            id: p.id.0,
        };
        let mut old_row = printer_value(&p);
        old_row.as_object_mut().unwrap().remove("build");

        let mut now = device_state(&data);
        let rows = [published(&key, old_row.clone())];
        assert_eq!(super::super::state::diff(&rows, &now).len(), 1);
        match_rows_without_build(&mut now, &rows);
        assert!(super::super::state::diff(&rows, &now).is_empty());

        // Something else changed here: the row goes out, with the volume.
        let mut edited = p.clone();
        edited.notes = "here".into();
        let mut now = device_state(&MaintenanceData {
            printers: vec![edited.clone()],
            ..MaintenanceData::default()
        });
        match_rows_without_build(&mut now, &rows);
        let out = super::super::state::diff(&rows, &now);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].value, printer_value(&edited));
    }

    #[test]
    fn rows_round_trip() {
        let mut p = Printer::new("MK4");
        p.model = Some("prusa-mk4".into());
        p.preset_revision = Some(1);
        p.added_at = 5;
        p.build_volume = Some(Volume([250, 210, 220]));
        assert_eq!(
            printer_from(p.id.0, &printer_value(&p)),
            Some((p.clone(), true))
        );
        let mut j = Job::new(p.id, "Lube", 7);
        j.every.hours = Some(200);
        j.source_url = Some("https://x".into());
        assert_eq!(job_from(j.id.0, &job_value(&j)), Some(j.clone()));
        let d = Done {
            id: DoneId::new(),
            job: j.id,
            at: 9,
            note: "ok".into(),
            updated_at: 0,
        };
        assert_eq!(done_from(d.id.0, &done_value(&d)), Some(d));
        let r = Reading {
            id: ReadingId::new(),
            printer: p.id,
            at: 3,
            minutes: 600,
            updated_at: 0,
        };
        assert_eq!(reading_from(r.id.0, &reading_value(&r)), Some(r));
    }
}
