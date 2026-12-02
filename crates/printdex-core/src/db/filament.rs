//! The filament drawer's tables: filaments, spools and spool events.

use std::collections::HashMap;

use sqlx::SqliteConnection;

use crate::db::Db;
use crate::error::{CoreError, Result};
use crate::filament::{
    EventKind, Filament, FilamentView, Spool, SpoolEvent, SpoolUse, SpoolView, StockRule,
    format_color, parse_color, remaining, use_event_id,
};
use crate::ids::{AttemptId, FilamentId, SpoolEventId, SpoolId};
use crate::model_data::Material;
use crate::time::now_ms;

fn u32_from(v: i64) -> u32 {
    u32::try_from(v.max(0)).unwrap_or(u32::MAX)
}

struct FilamentRow {
    id: FilamentId,
    brand: String,
    name: String,
    material: String,
    color: Option<String>,
    diameter_mm: f64,
    net_g: i64,
    tare_g: Option<i64>,
    notes: String,
    rule_kind: Option<String>,
    rule_value: Option<i64>,
    archived: bool,
    updated_at: i64,
}

impl FilamentRow {
    fn into_filament(self) -> Filament {
        #[expect(clippy::cast_possible_truncation, reason = "diameters are a few mm")]
        let diameter_mm = self.diameter_mm as f32;
        Filament {
            id: self.id,
            brand: self.brand,
            name: self.name,
            material: Material::parse(&self.material).unwrap_or(Material::Other(String::new())),
            color: self.color.as_deref().and_then(parse_color),
            diameter_mm,
            net_g: u32_from(self.net_g),
            tare_g: self.tare_g.map(u32_from),
            notes: self.notes,
            rule: StockRule::from_parts(self.rule_kind.as_deref(), self.rule_value),
            archived: self.archived,
            updated_at: self.updated_at,
        }
    }
}

struct SpoolRow {
    id: SpoolId,
    filament_id: FilamentId,
    number: i64,
    net_g: i64,
    tare_g: Option<i64>,
    location: String,
    added_at: i64,
    opened: bool,
    last_dried: Option<i64>,
    used_up_at: Option<i64>,
    updated_at: i64,
}

impl SpoolRow {
    fn into_spool(self) -> Spool {
        Spool {
            id: self.id,
            filament: self.filament_id,
            number: u32_from(self.number),
            net_g: u32_from(self.net_g),
            tare_g: self.tare_g.map(u32_from),
            location: self.location,
            added_at: self.added_at,
            opened: self.opened,
            last_dried: self.last_dried,
            used_up_at: self.used_up_at,
            updated_at: self.updated_at,
        }
    }
}

struct EventRow {
    id: SpoolEventId,
    spool_id: SpoolId,
    at: i64,
    kind: String,
    grams: i64,
    attempt_id: Option<AttemptId>,
    note: String,
    updated_at: i64,
}

impl EventRow {
    fn into_event(self) -> Option<SpoolEvent> {
        let kind = match (self.kind.as_str(), self.attempt_id) {
            ("weigh_in", _) => EventKind::WeighIn {
                remaining_g: u32_from(self.grams),
            },
            // A print this install doesn't have (yet) still used it.
            ("used", attempt) => EventKind::Used {
                grams: u32_from(self.grams),
                attempt: attempt.unwrap_or(AttemptId(uuid::Uuid::nil())),
            },
            ("adjust", _) => EventKind::Adjust {
                grams: i32::try_from(self.grams).unwrap_or(0),
            },
            ("dried", _) => EventKind::Dried,
            _ => return None,
        };
        Some(SpoolEvent {
            id: self.id,
            spool: self.spool_id,
            at: self.at,
            kind,
            note: self.note,
            updated_at: self.updated_at,
        })
    }
}

/// `(grams, attempt)` as the event row stores them.
fn event_parts(kind: &EventKind) -> (i64, Option<AttemptId>) {
    match *kind {
        EventKind::WeighIn { remaining_g } => (i64::from(remaining_g), None),
        EventKind::Used { grams, attempt } => {
            (i64::from(grams), (!attempt.0.is_nil()).then_some(attempt))
        }
        EventKind::Adjust { grams } => (i64::from(grams), None),
        EventKind::Dried => (0, None),
    }
}

async fn load_filaments(conn: &mut SqliteConnection) -> Result<Vec<Filament>> {
    let rows = sqlx::query_as!(
        FilamentRow,
        r#"SELECT id as "id!: FilamentId", brand, name, material, color, diameter_mm,
                  net_g, tare_g, notes, rule_kind, rule_value, archived as "archived: bool",
                  updated_at
           FROM filaments ORDER BY material, brand, name"#
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(FilamentRow::into_filament).collect())
}

async fn load_spools(conn: &mut SqliteConnection) -> Result<Vec<Spool>> {
    let rows = sqlx::query_as!(
        SpoolRow,
        r#"SELECT id as "id!: SpoolId", filament_id as "filament_id: FilamentId", number, net_g,
                  tare_g, location, added_at, opened as "opened: bool", last_dried, used_up_at,
                  updated_at
           FROM spools ORDER BY number"#
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(SpoolRow::into_spool).collect())
}

async fn load_spool(conn: &mut SqliteConnection, id: SpoolId) -> Result<Spool> {
    let row = sqlx::query_as!(
        SpoolRow,
        r#"SELECT id as "id!: SpoolId", filament_id as "filament_id: FilamentId", number, net_g,
                  tare_g, location, added_at, opened as "opened: bool", last_dried, used_up_at,
                  updated_at
           FROM spools WHERE id = ?"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?;
    row.map(SpoolRow::into_spool)
        .ok_or(CoreError::SpoolNotFound)
}

async fn load_events(
    conn: &mut SqliteConnection,
    spool: Option<SpoolId>,
) -> Result<Vec<SpoolEvent>> {
    let rows = sqlx::query_as!(
        EventRow,
        r#"SELECT id as "id!: SpoolEventId", spool_id as "spool_id: SpoolId", at, kind, grams,
                  attempt_id as "attempt_id: AttemptId", note, updated_at
           FROM spool_events WHERE ?1 IS NULL OR spool_id = ?1 ORDER BY at DESC, created_at DESC"#,
        spool
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().filter_map(EventRow::into_event).collect())
}

/// Hands out the next spool number.
async fn next_number(conn: &mut SqliteConnection) -> Result<u32> {
    let n = sqlx::query_scalar!(
        r#"SELECT CAST(value AS INTEGER) as "n!: i64" FROM meta WHERE key = 'next_spool_number'"#
    )
    .fetch_optional(&mut *conn)
    .await?
    .unwrap_or(1);
    // Never hand out a number a spool already has (e.g. after sync).
    let max = sqlx::query_scalar!(r#"SELECT coalesce(max(number), 0) as "m!: i64" FROM spools"#)
        .fetch_one(&mut *conn)
        .await?;
    let n = n.max(max + 1);
    let next = (n + 1).to_string();
    sqlx::query!(
        "INSERT INTO meta (key, value) VALUES ('next_spool_number', ?)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        next
    )
    .execute(&mut *conn)
    .await?;
    Ok(u32_from(n))
}

/// Marks a spool opened (its first use).
async fn mark_opened(conn: &mut SqliteConnection, spool: SpoolId, now: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE spools SET opened = 1, updated_at = ? WHERE id = ? AND opened = 0",
        now,
        spool
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn insert_event(conn: &mut SqliteConnection, e: &SpoolEvent, now: i64) -> Result<()> {
    let (grams, attempt) = event_parts(&e.kind);
    let kind = e.kind.key();
    sqlx::query!(
        "INSERT INTO spool_events (id, spool_id, at, kind, grams, attempt_id, note, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET at = excluded.at, kind = excluded.kind,
           grams = excluded.grams, note = excluded.note, updated_at = excluded.updated_at",
        e.id,
        e.spool,
        e.at,
        kind,
        grams,
        attempt,
        e.note,
        now,
        now
    )
    .execute(&mut *conn)
    .await?;
    match e.kind {
        EventKind::Used { .. } => mark_opened(conn, e.spool, now).await?,
        EventKind::Adjust { grams } if grams > 0 => mark_opened(conn, e.spool, now).await?,
        EventKind::WeighIn { .. } => {
            // Weighed below a full spool: it has been opened.
            sqlx::query!(
                "UPDATE spools SET opened = 1, updated_at = ?
                 WHERE id = ? AND opened = 0 AND net_g > ?",
                now,
                e.spool,
                grams
            )
            .execute(&mut *conn)
            .await?;
        }
        EventKind::Dried => {
            sqlx::query!(
                "UPDATE spools SET last_dried = max(coalesce(last_dried, 0), ?), updated_at = ?
                 WHERE id = ?",
                e.at,
                now,
                e.spool
            )
            .execute(&mut *conn)
            .await?;
        }
        EventKind::Adjust { .. } => {}
    }
    Ok(())
}

/// Replaces attempt `attempt`'s spool usage (printed at `at`) with `uses`.
/// Part of the attempt's own transaction.
pub(crate) async fn set_attempt_uses(
    conn: &mut SqliteConnection,
    attempt: AttemptId,
    at: i64,
    uses: &[SpoolUse],
    now: i64,
) -> Result<()> {
    let keep: Vec<SpoolEventId> = uses
        .iter()
        .map(|u| use_event_id(attempt, u.spool))
        .collect();
    let existing = sqlx::query_scalar!(
        r#"SELECT id as "id!: SpoolEventId" FROM spool_events WHERE attempt_id = ?"#,
        attempt
    )
    .fetch_all(&mut *conn)
    .await?;
    for id in existing.into_iter().filter(|id| !keep.contains(id)) {
        sqlx::query!("DELETE FROM spool_events WHERE id = ?", id)
            .execute(&mut *conn)
            .await?;
    }
    for u in uses {
        let found = sqlx::query_scalar!("SELECT 1 FROM spools WHERE id = ?", u.spool)
            .fetch_optional(&mut *conn)
            .await?;
        if found.is_none() {
            return Err(CoreError::SpoolNotFound);
        }
        let e = SpoolEvent {
            id: use_event_id(attempt, u.spool),
            spool: u.spool,
            at,
            kind: EventKind::Used {
                grams: u.grams,
                attempt,
            },
            note: String::new(),
            updated_at: now,
        };
        insert_event(conn, &e, now).await?;
    }
    Ok(())
}

/// Spools and grams attempt `attempt` used, in spool-number order.
pub(crate) async fn attempt_uses(
    conn: &mut SqliteConnection,
    attempt: AttemptId,
) -> Result<Vec<SpoolUse>> {
    let rows = sqlx::query!(
        r#"SELECT e.spool_id as "spool: SpoolId", e.grams FROM spool_events e
           JOIN spools s ON s.id = e.spool_id
           WHERE e.attempt_id = ? AND e.kind = 'used' ORDER BY s.number"#,
        attempt
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| SpoolUse {
            spool: r.spool,
            grams: u32_from(r.grams),
        })
        .collect())
}

impl Db {
    /// Every filament with its spools and what is left on each.
    pub async fn drawer(&self) -> Result<Vec<FilamentView>> {
        let mut conn = self.reader().acquire().await?;
        let filaments = load_filaments(&mut conn).await?;
        let spools = load_spools(&mut conn).await?;
        let events = load_events(&mut conn, None).await?;
        let mut by_spool: HashMap<SpoolId, Vec<SpoolEvent>> = HashMap::new();
        for e in events {
            by_spool.entry(e.spool).or_default().push(e);
        }
        let mut by_filament: HashMap<FilamentId, Vec<SpoolView>> = HashMap::new();
        for s in spools {
            let ev = by_spool.get(&s.id).map(Vec::as_slice).unwrap_or_default();
            let remaining_g = remaining(s.net_g, ev);
            by_filament.entry(s.filament).or_default().push(SpoolView {
                spool: s,
                remaining_g,
            });
        }
        Ok(filaments
            .into_iter()
            .map(|f| {
                let spools = by_filament.remove(&f.id).unwrap_or_default();
                FilamentView::build(f, spools)
            })
            .collect())
    }

    /// Inserts or updates a filament.
    pub async fn save_filament(&self, f: &Filament) -> Result<()> {
        f.validate()?;
        let now = now_ms();
        let material = f.material.label().to_owned();
        let color = f.color.map(format_color);
        let diameter = f64::from(f.diameter_mm);
        let net = i64::from(f.net_g);
        let tare = f.tare_g.map(i64::from);
        let rule_kind = f.rule.map(|r| r.kind());
        let rule_value = f.rule.map(|r| i64::from(r.value()));
        sqlx::query!(
            "INSERT INTO filaments (id, brand, name, material, color, diameter_mm, net_g, tare_g,
               notes, rule_kind, rule_value, archived, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET brand = excluded.brand, name = excluded.name,
               material = excluded.material, color = excluded.color,
               diameter_mm = excluded.diameter_mm, net_g = excluded.net_g,
               tare_g = excluded.tare_g, notes = excluded.notes, rule_kind = excluded.rule_kind,
               rule_value = excluded.rule_value, archived = excluded.archived,
               updated_at = excluded.updated_at",
            f.id,
            f.brand,
            f.name,
            material,
            color,
            diameter,
            net,
            tare,
            f.notes,
            rule_kind,
            rule_value,
            f.archived,
            now,
            now
        )
        .execute(self.writer())
        .await?;
        Ok(())
    }

    /// Adds `count` new spools of filament `id`, with its net and tare.
    pub async fn add_spools(&self, id: FilamentId, count: u32) -> Result<Vec<Spool>> {
        let mut tx = self.writer().begin().await?;
        let f = sqlx::query!("SELECT net_g, tare_g FROM filaments WHERE id = ?", id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(CoreError::FilamentNotFound)?;
        let now = now_ms();
        let mut out = Vec::new();
        for _ in 0..count.clamp(1, 50) {
            let number = next_number(&mut tx).await?;
            let spool = Spool {
                id: SpoolId::new(),
                filament: id,
                number,
                net_g: u32_from(f.net_g),
                tare_g: f.tare_g.map(u32_from),
                location: String::new(),
                added_at: now,
                opened: false,
                last_dried: None,
                used_up_at: None,
                updated_at: now,
            };
            write_spool(&mut tx, &spool, now).await?;
            out.push(spool);
        }
        tx.commit().await?;
        Ok(out)
    }

    /// Saves a spool's own fields (not its number).
    pub async fn save_spool(&self, s: &Spool) -> Result<()> {
        s.validate()?;
        let mut tx = self.writer().begin().await?;
        load_spool(&mut tx, s.id).await?;
        write_spool(&mut tx, s, now_ms()).await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn spool(&self, id: SpoolId) -> Result<Spool> {
        let mut conn = self.reader().acquire().await?;
        load_spool(&mut conn, id).await
    }

    /// Records a weigh-in, adjustment or drying (not a print's use: that
    /// belongs to its attempt).
    pub async fn add_spool_event(&self, e: &SpoolEvent) -> Result<()> {
        if matches!(e.kind, EventKind::Used { .. }) {
            return Err(CoreError::FilamentValueInvalid("event"));
        }
        let mut tx = self.writer().begin().await?;
        load_spool(&mut tx, e.spool).await?;
        insert_event(&mut tx, e, now_ms()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Removes a weigh-in, adjustment or drying.
    pub async fn delete_spool_event(&self, id: SpoolEventId) -> Result<()> {
        sqlx::query!(
            "DELETE FROM spool_events WHERE id = ? AND kind != 'used'",
            id
        )
        .execute(self.writer())
        .await?;
        Ok(())
    }

    /// Everything that happened to a spool, newest first.
    pub async fn spool_history(&self, id: SpoolId) -> Result<Vec<SpoolEvent>> {
        let mut conn = self.reader().acquire().await?;
        load_events(&mut conn, Some(id)).await
    }

    /// Deletes a spool no print used.
    pub async fn delete_spool(&self, id: SpoolId) -> Result<()> {
        let mut tx = self.writer().begin().await?;
        let used = sqlx::query_scalar!(
            "SELECT 1 FROM spool_events WHERE spool_id = ? AND kind = 'used' LIMIT 1",
            id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if used.is_some() {
            return Err(CoreError::SpoolInUse);
        }
        let done = sqlx::query!("DELETE FROM spools WHERE id = ?", id)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(CoreError::SpoolNotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes a filament whose spools no print used.
    pub async fn delete_filament(&self, id: FilamentId) -> Result<()> {
        let mut tx = self.writer().begin().await?;
        let used = sqlx::query_scalar!(
            "SELECT 1 FROM spool_events e JOIN spools s ON s.id = e.spool_id
             WHERE s.filament_id = ? AND e.kind = 'used' LIMIT 1",
            id
        )
        .fetch_optional(&mut *tx)
        .await?;
        if used.is_some() {
            return Err(CoreError::SpoolInUse);
        }
        let done = sqlx::query!("DELETE FROM filaments WHERE id = ?", id)
            .execute(&mut *tx)
            .await?;
        if done.rows_affected() == 0 {
            return Err(CoreError::FilamentNotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    /// The spools attempt `id` used.
    pub async fn attempt_spools(&self, id: AttemptId) -> Result<Vec<SpoolUse>> {
        let mut conn = self.reader().acquire().await?;
        attempt_uses(&mut conn, id).await
    }
}

async fn write_spool(conn: &mut SqliteConnection, s: &Spool, now: i64) -> Result<()> {
    let number = i64::from(s.number);
    let net = i64::from(s.net_g);
    let tare = s.tare_g.map(i64::from);
    sqlx::query!(
        "INSERT INTO spools (id, filament_id, number, net_g, tare_g, location, added_at, opened,
           last_dried, used_up_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET filament_id = excluded.filament_id, net_g = excluded.net_g,
           tare_g = excluded.tare_g, location = excluded.location, opened = excluded.opened,
           last_dried = excluded.last_dried, used_up_at = excluded.used_up_at,
           updated_at = excluded.updated_at",
        s.id,
        s.filament,
        number,
        net,
        tare,
        s.location,
        s.added_at,
        s.opened,
        s.last_dried,
        s.used_up_at,
        now,
        now
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// What sync applies to one drawer row.
pub(crate) enum DrawerApply<'a> {
    Filament(&'a Filament),
    Spool(&'a Spool),
    /// An event; its attempt is dropped when this install doesn't have it.
    Event(&'a SpoolEvent),
    DeleteFilament(FilamentId),
    DeleteSpool(SpoolId),
    DeleteEvent(SpoolEventId),
}

impl Db {
    /// Every spool event (sync capture).
    pub(crate) async fn drawer_events(&self) -> Result<Vec<SpoolEvent>> {
        let mut conn = self.reader().acquire().await?;
        load_events(&mut conn, None).await
    }

    /// Whether some print usage names a print this install doesn't have.
    pub(crate) async fn has_unlinked_uses(&self) -> Result<bool> {
        Ok(sqlx::query_scalar!(
            "SELECT 1 FROM spool_events WHERE kind = 'used' AND attempt_id IS NULL LIMIT 1"
        )
        .fetch_optional(self.reader())
        .await?
        .is_some())
    }

    /// Ids of drawer rows deleted on this install.
    pub(crate) async fn drawer_tombstones(&self) -> Result<std::collections::HashSet<uuid::Uuid>> {
        let ids = sqlx::query_scalar!(r#"SELECT id as "id!: uuid::Uuid" FROM drawer_tombstones"#)
            .fetch_all(self.reader())
            .await?;
        Ok(ids.into_iter().collect())
    }

    /// Writes what sync merged, keeping row times. Rows whose parent this
    /// install doesn't have are skipped (`false`). Spool numbers that clash
    /// renumber the spool created later.
    pub(crate) async fn apply_drawer(&self, what: DrawerApply<'_>) -> Result<bool> {
        let mut tx = self.writer().begin().await?;
        let done = match what {
            DrawerApply::Filament(f) => {
                let material = f.material.label().to_owned();
                let color = f.color.map(format_color);
                let diameter = f64::from(f.diameter_mm);
                let net = i64::from(f.net_g);
                let tare = f.tare_g.map(i64::from);
                let rule_kind = f.rule.map(|r| r.kind());
                let rule_value = f.rule.map(|r| i64::from(r.value()));
                sqlx::query!(
                    "INSERT INTO filaments (id, brand, name, material, color, diameter_mm, net_g,
                       tare_g, notes, rule_kind, rule_value, archived, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                     ON CONFLICT(id) DO UPDATE SET brand = excluded.brand, name = excluded.name,
                       material = excluded.material, color = excluded.color,
                       diameter_mm = excluded.diameter_mm, net_g = excluded.net_g,
                       tare_g = excluded.tare_g, notes = excluded.notes,
                       rule_kind = excluded.rule_kind, rule_value = excluded.rule_value,
                       archived = excluded.archived, updated_at = excluded.updated_at",
                    f.id,
                    f.brand,
                    f.name,
                    material,
                    color,
                    diameter,
                    net,
                    tare,
                    f.notes,
                    rule_kind,
                    rule_value,
                    f.archived,
                    f.updated_at,
                    f.updated_at
                )
                .execute(&mut *tx)
                .await?;
                true
            }
            DrawerApply::Spool(s) => {
                let parent =
                    sqlx::query_scalar!("SELECT 1 FROM filaments WHERE id = ?", s.filament)
                        .fetch_optional(&mut *tx)
                        .await?;
                if parent.is_none() {
                    false
                } else {
                    let mut s = s.clone();
                    let clash = sqlx::query!(
                        r#"SELECT id as "id!: SpoolId", added_at FROM spools
                           WHERE number = ? AND id != ?"#,
                        s.number,
                        s.id
                    )
                    .fetch_optional(&mut *tx)
                    .await?;
                    if let Some(other) = clash {
                        if (s.added_at, s.id) > (other.added_at, other.id) {
                            s.number = next_number(&mut tx).await?;
                        } else {
                            let n = i64::from(next_number(&mut tx).await?);
                            let now = now_ms();
                            sqlx::query!(
                                "UPDATE spools SET number = ?, updated_at = ? WHERE id = ?",
                                n,
                                now,
                                other.id
                            )
                            .execute(&mut *tx)
                            .await?;
                        }
                    }
                    let number = i64::from(s.number);
                    sqlx::query!("UPDATE spools SET number = ? WHERE id = ?", number, s.id)
                        .execute(&mut *tx)
                        .await?;
                    write_spool(&mut tx, &s, s.updated_at).await?;
                    // Keep the counter past every number in use.
                    let max = sqlx::query_scalar!(
                        r#"SELECT coalesce(max(number), 0) as "m!: i64" FROM spools"#
                    )
                    .fetch_one(&mut *tx)
                    .await?;
                    let next = (max + 1).to_string();
                    sqlx::query!(
                        "UPDATE meta SET value = ? WHERE key = 'next_spool_number' AND CAST(value AS INTEGER) <= ?",
                        next,
                        max
                    )
                    .execute(&mut *tx)
                    .await?;
                    true
                }
            }
            DrawerApply::Event(e) => {
                let parent = sqlx::query_scalar!("SELECT 1 FROM spools WHERE id = ?", e.spool)
                    .fetch_optional(&mut *tx)
                    .await?;
                if parent.is_none() {
                    false
                } else {
                    let (grams, attempt) = event_parts(&e.kind);
                    let attempt = match attempt {
                        Some(a) => {
                            sqlx::query_scalar!(
                                r#"SELECT id as "id!: AttemptId" FROM attempts WHERE id = ?"#,
                                a
                            )
                            .fetch_optional(&mut *tx)
                            .await?
                        }
                        None => None,
                    };
                    let kind = e.kind.key();
                    sqlx::query!(
                        "INSERT INTO spool_events (id, spool_id, at, kind, grams, attempt_id, note,
                           created_at, updated_at)
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                         ON CONFLICT(id) DO UPDATE SET spool_id = excluded.spool_id, at = excluded.at,
                           kind = excluded.kind, grams = excluded.grams,
                           attempt_id = excluded.attempt_id, note = excluded.note,
                           updated_at = excluded.updated_at",
                        e.id,
                        e.spool,
                        e.at,
                        kind,
                        grams,
                        attempt,
                        e.note,
                        e.updated_at,
                        e.updated_at
                    )
                    .execute(&mut *tx)
                    .await?;
                    true
                }
            }
            DrawerApply::DeleteFilament(id) => {
                sqlx::query!("DELETE FROM filaments WHERE id = ?", id)
                    .execute(&mut *tx)
                    .await?;
                true
            }
            DrawerApply::DeleteSpool(id) => {
                sqlx::query!("DELETE FROM spools WHERE id = ?", id)
                    .execute(&mut *tx)
                    .await?;
                true
            }
            DrawerApply::DeleteEvent(id) => {
                sqlx::query!("DELETE FROM spool_events WHERE id = ?", id)
                    .execute(&mut *tx)
                    .await?;
                true
            }
        };
        tx.commit().await?;
        Ok(done)
    }
}
