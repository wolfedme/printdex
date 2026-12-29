//! The print queue's tables (print queue design §8) and the favourite flag.

use std::collections::{BTreeMap, HashMap};

use sqlx::SqliteConnection;

use crate::db::Db;
use crate::db::organize::{ensure_model, touch, touch_many};
use crate::db::sync::mark_sync_dirty_in;
use crate::error::Result;
use crate::ids::{AttemptId, ModelId};
use crate::queue::{
    Place, QueueBatch, QueueEntry, QueueMark, QueueOptions, QueueSnapshot, Queued, position_for,
};

/// Fewest and most prints an entry can want.
pub const WANTED_MIN: u32 = 1;
pub const WANTED_MAX: u32 = 99;

/// `wanted` kept to 1–99.
pub fn clamp_wanted(wanted: u32) -> u32 {
    wanted.clamp(WANTED_MIN, WANTED_MAX)
}

/// A sliced 3MF of a model as the last scan saw it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ThreeMfStamp {
    pub rel_path: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub fp: Option<i64>,
}

struct EntryRow {
    model_id: ModelId,
    wanted: i64,
    position: f64,
    parts: String,
    note: String,
    added_at: i64,
    done_at: Option<i64>,
    updated_at: i64,
}

impl EntryRow {
    fn into_entry(self) -> QueueEntry {
        QueueEntry {
            model: self.model_id,
            wanted: u32::try_from(self.wanted).unwrap_or(WANTED_MIN),
            position: self.position,
            parts: serde_json::from_str(&self.parts).unwrap_or_default(),
            note: self.note,
            added_at: self.added_at,
            done_at: self.done_at,
            updated_at: self.updated_at,
        }
    }
}

/// The active entries, next up first (ties by the `queue_order` tie key,
/// the same on every install).
async fn active_order(conn: &mut SqliteConnection) -> Result<Vec<(ModelId, f64)>> {
    let rows = sqlx::query!(
        r#"SELECT model_id as "model_id!: ModelId", position FROM queue_order
           WHERE done_at IS NULL ORDER BY position, tie, model_id"#
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(|r| (r.model_id, r.position)).collect())
}

/// Spreads the active entries out to 1.0, 2.0, … in their order, for when
/// a midpoint has run out of precision. Every one of them syncs.
async fn renumber(conn: &mut SqliteConnection, now: i64) -> Result<()> {
    let order = active_order(conn).await?;
    let ids: Vec<ModelId> = order.iter().map(|(id, _)| *id).collect();
    mark_sync_dirty_in(conn, &ids).await?;
    for (i, (id, _)) in order.into_iter().enumerate() {
        let p = f64::from(u32::try_from(i + 1).unwrap_or(u32::MAX));
        sqlx::query!(
            "UPDATE queue_entries SET position = ?, updated_at = ? WHERE model_id = ?",
            p,
            now,
            id
        )
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

/// The position `model` gets at `place` among the other active entries.
/// When the gap is too narrow for a new position, renumbers first.
async fn position_at(
    conn: &mut SqliteConnection,
    model: ModelId,
    place: &Place,
    now: i64,
) -> Result<f64> {
    let others = |all: Vec<(ModelId, f64)>| -> Vec<(ModelId, f64)> {
        all.into_iter().filter(|(id, _)| *id != model).collect()
    };
    let order = others(active_order(conn).await?);
    let p = position_for(place, &order);
    if p.is_finite() && !order.iter().any(|&(_, q)| q == p) {
        return Ok(p);
    }
    renumber(conn, now).await?;
    let order = others(active_order(conn).await?);
    Ok(position_for(place, &order))
}

/// Whether active `model` already sits at `place`: the entry before it is
/// the one `place` would put it after. An unknown `After` is the end.
fn already_there(order: &[(ModelId, f64)], model: ModelId, place: &Place) -> bool {
    let Some(i) = order.iter().position(|(id, _)| *id == model) else {
        return false;
    };
    let before = i
        .checked_sub(1)
        .and_then(|j| order.get(j))
        .map(|(id, _)| *id);
    let others: Vec<ModelId> = order
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| *id != model)
        .collect();
    let target = match place {
        Place::Next => None,
        Place::End => others.last().copied(),
        Place::After(m) if *m == model => return true,
        Place::After(m) if others.contains(m) => Some(*m),
        Place::After(_) => others.last().copied(),
    };
    before == target
}

/// Moves active `model` to `place` unless it is already there.
async fn move_to(
    conn: &mut SqliteConnection,
    model: ModelId,
    place: &Place,
    now: i64,
) -> Result<()> {
    if already_there(&active_order(conn).await?, model, place) {
        return Ok(());
    }
    let p = position_at(conn, model, place, now).await?;
    sqlx::query!(
        "UPDATE queue_entries SET position = ?, updated_at = ? WHERE model_id = ?",
        p,
        now,
        model
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether `model` has an entry, and whether that entry is done.
async fn entry_state(conn: &mut SqliteConnection, model: ModelId) -> Result<Option<bool>> {
    let done = sqlx::query_scalar!(
        r#"SELECT done_at IS NOT NULL as "done!: bool" FROM queue_entries WHERE model_id = ?"#,
        model
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(done)
}

/// When `model`'s entry was done (`None` while active or not queued).
async fn done_at(conn: &mut SqliteConnection, model: ModelId) -> Result<Option<i64>> {
    let d = sqlx::query_scalar!(
        r#"SELECT done_at as "d: i64" FROM queue_entries WHERE model_id = ?"#,
        model
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(d.flatten())
}

/// Marks `model`'s entry done when its counted prints reach what it wants.
pub(crate) async fn settle(conn: &mut SqliteConnection, model: ModelId, now: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE queue_entries SET done_at = ?, updated_at = ?
         WHERE model_id = ? AND done_at IS NULL
           AND wanted <= (SELECT count(*) FROM queue_counted c WHERE c.model_id = ?)",
        now,
        now,
        model,
        model
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Clears done on `model`'s entry when prints are left again, after it
/// lost a counted attempt.
pub(crate) async fn reopen(conn: &mut SqliteConnection, model: ModelId, now: i64) -> Result<()> {
    sqlx::query!(
        "UPDATE queue_entries SET done_at = NULL, updated_at = ?
         WHERE model_id = ? AND done_at IS NOT NULL
           AND wanted > (SELECT count(*) FROM queue_counted c WHERE c.model_id = ?)",
        now,
        model,
        model
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

/// Whether `attempt` took one off a queue entry.
pub(crate) async fn is_counted(conn: &mut SqliteConnection, attempt: AttemptId) -> Result<bool> {
    let n = sqlx::query_scalar!(
        r#"SELECT count(*) as "n!: i64" FROM queue_counted WHERE attempt_id = ?"#,
        attempt
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(n > 0)
}

/// Links or unlinks `attempt` of `model` to its entry, in the attempt's
/// write. `count` is "successful, with Takes one off the queue on". A new
/// link needs an active entry (an existing one stays when its entry is
/// done); the last print marks the entry done and losing a link reopens
/// it while prints are left.
pub(crate) async fn set_counted(
    conn: &mut SqliteConnection,
    model: ModelId,
    attempt: AttemptId,
    count: bool,
    now: i64,
) -> Result<()> {
    let linked = is_counted(conn, attempt).await?;
    let want = count
        && match entry_state(conn, model).await? {
            Some(done) => !done || linked,
            None => false,
        };
    if want && !linked {
        sqlx::query!(
            "INSERT INTO queue_counted (model_id, attempt_id) VALUES (?, ?)",
            model,
            attempt
        )
        .execute(&mut *conn)
        .await?;
        settle(conn, model, now).await?;
    } else if !want && linked {
        // Safe because the attempt no longer counts (failed, or switched off).
        sqlx::query!("DELETE FROM queue_counted WHERE attempt_id = ?", attempt)
            .execute(&mut *conn)
            .await?;
        // Nor did it come off the queue any more.
        sqlx::query!("DELETE FROM queue_printed WHERE attempt_id = ?", attempt)
            .execute(&mut *conn)
            .await?;
        reopen(conn, model, now).await?;
    }
    Ok(())
}

/// Queues `model` (it must exist): a new entry, an active one updated and
/// moved, or a done one reopened with its counted prints cleared.
async fn add(
    conn: &mut SqliteConnection,
    model: ModelId,
    opts: &QueueOptions,
    now: i64,
) -> Result<()> {
    let wanted = i64::from(clamp_wanted(opts.wanted));
    let parts = serde_json::to_string(&opts.parts).unwrap_or_else(|_| "[]".into());
    match entry_state(conn, model).await? {
        Some(false) => {
            update(conn, model, opts, now).await?;
        }
        Some(true) => {
            sqlx::query!("DELETE FROM queue_counted WHERE model_id = ?", model)
                .execute(&mut *conn)
                .await?;
            let p = position_at(conn, model, &opts.place, now).await?;
            sqlx::query!(
                "UPDATE queue_entries SET wanted = ?, position = ?, parts = ?, note = ?,
                   added_at = ?, done_at = NULL, updated_at = ?
                 WHERE model_id = ?",
                wanted,
                p,
                parts,
                opts.note,
                now,
                now,
                model
            )
            .execute(&mut *conn)
            .await?;
        }
        None => {
            let p = position_at(conn, model, &opts.place, now).await?;
            sqlx::query!(
                "INSERT INTO queue_entries (model_id, wanted, position, parts, note, added_at,
                   done_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, NULL, ?)",
                model,
                wanted,
                p,
                parts,
                opts.note,
                now,
                now
            )
            .execute(&mut *conn)
            .await?;
        }
    }
    Ok(())
}

/// Sets active `model`'s amount, parts and note and moves it to the place.
/// Does nothing when it isn't queued.
async fn update(
    conn: &mut SqliteConnection,
    model: ModelId,
    opts: &QueueOptions,
    now: i64,
) -> Result<()> {
    let wanted = i64::from(clamp_wanted(opts.wanted));
    let parts = serde_json::to_string(&opts.parts).unwrap_or_else(|_| "[]".into());
    let n = sqlx::query!(
        "UPDATE queue_entries SET wanted = ?, parts = ?, note = ?, updated_at = ?
         WHERE model_id = ? AND done_at IS NULL",
        wanted,
        parts,
        opts.note,
        now,
        model
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Ok(());
    }
    move_to(conn, model, &opts.place, now).await?;
    settle(conn, model, now).await
}

/// `model`'s entry, done or not, and the attempts counted on it.
/// Puts `s` back as it was (see `Db::queue_restore`).
/// How `model`'s entry stands now; `None` when it has none.
async fn mark_in(conn: &mut SqliteConnection, model: ModelId) -> Result<Option<QueueMark>> {
    let row = sqlx::query!(
        r#"SELECT updated_at as "updated_at!: i64", done_at as "done_at: i64",
                  (SELECT count(*) FROM queue_counted c WHERE c.model_id = q.model_id)
                    as "counted!: i64"
           FROM queue_entries q WHERE model_id = ?"#,
        model
    )
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(|r| QueueMark {
        updated_at: r.updated_at,
        done: r.done_at.is_some(),
        counted: u32::try_from(r.counted).unwrap_or(u32::MAX),
    }))
}

async fn restore(conn: &mut SqliteConnection, s: &QueueSnapshot, now: i64) -> Result<()> {
    let model = s.entry.model;
    let wanted = i64::from(clamp_wanted(s.entry.wanted));
    let parts = serde_json::to_string(&s.entry.parts).unwrap_or_else(|_| "[]".into());
    ensure_model(&mut *conn, model).await?;
    sqlx::query!("DELETE FROM queue_entries WHERE model_id = ?", model)
        .execute(&mut *conn)
        .await?;
    sqlx::query!(
        "INSERT INTO queue_entries (model_id, wanted, position, parts, note, added_at,
           done_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        model,
        wanted,
        s.entry.position,
        parts,
        s.entry.note,
        s.entry.added_at,
        s.entry.done_at,
        now
    )
    .execute(&mut *conn)
    .await?;
    for &attempt in &s.counted {
        // Only an attempt of this model that still exists.
        sqlx::query!(
            "INSERT OR IGNORE INTO queue_counted (model_id, attempt_id)
             SELECT ?, id FROM attempts WHERE id = ? AND model_id = ?",
            model,
            attempt,
            model
        )
        .execute(&mut *conn)
        .await?;
    }
    if s.entry.done_at.is_none() {
        settle(&mut *conn, model, now).await?;
    }
    mark_sync_dirty_in(&mut *conn, &[model]).await?;
    Ok(())
}

async fn snapshot(conn: &mut SqliteConnection, model: ModelId) -> Result<Option<QueueSnapshot>> {
    let row = sqlx::query_as!(
        EntryRow,
        r#"SELECT model_id as "model_id!: ModelId", wanted, position, parts, note, added_at,
                  done_at, updated_at
           FROM queue_entries WHERE model_id = ?"#,
        model
    )
    .fetch_optional(&mut *conn)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let counted = sqlx::query_scalar!(
        r#"SELECT attempt_id as "a!: AttemptId" FROM queue_counted
           WHERE model_id = ? ORDER BY attempt_id"#,
        model
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(Some(QueueSnapshot {
        entry: row.into_entry(),
        counted,
    }))
}

/// What [`add`] is about to do to `model`, with the entry as it was.
async fn add_outcome(conn: &mut SqliteConnection, model: ModelId) -> Result<Queued> {
    Ok(match snapshot(conn, model).await? {
        None => Queued::New,
        Some(s) if s.entry.done_at.is_some() => Queued::Reopened(s),
        Some(s) => Queued::Updated(s),
    })
}

async fn load_entries(
    conn: &mut SqliteConnection,
    done: bool,
    limit: i64,
) -> Result<Vec<QueueEntry>> {
    let rows = if done {
        sqlx::query_as!(
            EntryRow,
            r#"SELECT model_id as "model_id!: ModelId", wanted, position, parts, note, added_at,
                      done_at, updated_at
               FROM queue_entries WHERE done_at IS NOT NULL
               ORDER BY done_at DESC, model_id LIMIT ?"#,
            limit
        )
        .fetch_all(&mut *conn)
        .await?
    } else {
        sqlx::query_as!(
            EntryRow,
            r#"SELECT model_id as "model_id!: ModelId", wanted, position, parts, note, added_at,
                      done_at, updated_at
               FROM queue_order WHERE done_at IS NULL
               ORDER BY position, tie, model_id"#
        )
        .fetch_all(&mut *conn)
        .await?
    };
    Ok(rows.into_iter().map(EntryRow::into_entry).collect())
}

impl Db {
    /// Queues `model`; see [`crate::Engine::queue_add`].
    pub async fn queue_add(&self, model: ModelId, opts: &QueueOptions) -> Result<Queued> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        ensure_model(&mut tx, model).await?;
        let outcome = add_outcome(&mut tx, model).await?;
        add(&mut tx, model, opts, now).await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Queues one print of `model` at the end unless it is actively
    /// queued (then it is left as it is); a done entry reopens.
    pub async fn queue_add_if_absent(&self, model: ModelId) -> Result<Queued> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        ensure_model(&mut tx, model).await?;
        let outcome = add_outcome(&mut tx, model).await?;
        if matches!(outcome, Queued::Updated(_)) {
            return Ok(Queued::Already);
        }
        add(&mut tx, model, &QueueOptions::default(), now).await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(outcome)
    }

    /// Puts `s`'s entry back as it was (Undo): its place, amount, parts,
    /// note, added and done times, and the counted attempts this install
    /// still has. Replaces whatever entry the model has now.
    pub async fn queue_restore(&self, s: &QueueSnapshot) -> Result<()> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        restore(&mut tx, s, now).await?;
        tx.commit().await?;
        Ok(())
    }

    /// How `model`'s entry stands now (`None`: not queued, done or not).
    pub async fn queue_mark(&self, model: ModelId) -> Result<Option<QueueMark>> {
        let mut conn = self.reader().acquire().await?;
        mark_in(&mut conn, model).await
    }

    /// [`Db::queue_restore`], only while the entry still stands as
    /// `expect` (what the change being undone left). Returns whether it
    /// put the entry back.
    pub async fn queue_restore_if(
        &self,
        s: &QueueSnapshot,
        expect: Option<QueueMark>,
    ) -> Result<bool> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        if mark_in(&mut tx, s.entry.model).await? != expect {
            return Ok(false);
        }
        restore(&mut tx, s, now).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// [`Db::queue_update`], only while the entry still stands as `expect`.
    /// Returns whether it changed the entry.
    pub async fn queue_update_if(
        &self,
        model: ModelId,
        opts: &QueueOptions,
        expect: Option<QueueMark>,
    ) -> Result<bool> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        if mark_in(&mut tx, model).await? != expect {
            return Ok(false);
        }
        update(&mut tx, model, opts, now).await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Undoes a bulk add in one go: takes the newly queued models off and
    /// puts reopened entries back as they were.
    pub async fn queue_take_back(&self, batch: &QueueBatch) -> Result<()> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        for &model in &batch.added {
            sqlx::query!("DELETE FROM queue_entries WHERE model_id = ?", model)
                .execute(&mut *tx)
                .await?;
        }
        mark_sync_dirty_in(&mut tx, &batch.added).await?;
        for s in &batch.reopened {
            restore(&mut tx, s, now).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Updates active `model`'s entry; nothing when it isn't queued.
    pub async fn queue_update(&self, model: ModelId, opts: &QueueOptions) -> Result<()> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        update(&mut tx, model, opts, now).await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Moves active `model` to `place`; nothing when it isn't queued or is
    /// already there.
    pub async fn queue_move(&self, model: ModelId, place: &Place) -> Result<()> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        move_to(&mut tx, model, place, now).await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Moves active `model` to second place (after the first of the others).
    pub async fn queue_skip(&self, model: ModelId) -> Result<()> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        let order = active_order(&mut tx).await?;
        if order.iter().any(|(id, _)| *id == model)
            && let Some(&(first, _)) = order.iter().find(|(id, _)| *id != model)
        {
            move_to(&mut tx, model, &Place::After(first), now).await?;
            mark_sync_dirty_in(&mut tx, &[model]).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Takes `model` off the queue (done or not).
    /// Returns the entry as it was, or `None` when it wasn't queued.
    pub async fn queue_remove(&self, model: ModelId) -> Result<Option<QueueSnapshot>> {
        let mut tx = self.begin_write().await?;
        let was = snapshot(&mut tx, model).await?;
        sqlx::query!("DELETE FROM queue_entries WHERE model_id = ?", model)
            .execute(&mut *tx)
            .await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(was)
    }

    /// Marks active `model` done now.
    pub async fn queue_mark_done(&self, model: ModelId) -> Result<()> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        sqlx::query!(
            "UPDATE queue_entries SET done_at = ?, updated_at = ?
             WHERE model_id = ? AND done_at IS NULL",
            now,
            now,
            model
        )
        .execute(&mut *tx)
        .await?;
        mark_sync_dirty_in(&mut tx, &[model]).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Adds one print of each of `ids` at the end, in order, skipping
    /// models already queued and ids of no model. Done entries reopen.
    /// Returns what it queued, for Undo.
    pub async fn queue_add_many(&self, ids: &[ModelId]) -> Result<QueueBatch> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        let mut batch = QueueBatch::default();
        for &id in ids {
            let exists =
                sqlx::query_scalar!(r#"SELECT 1 as "x!: i64" FROM models WHERE id = ?"#, id)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some();
            let state = entry_state(&mut tx, id).await?;
            if !exists || state == Some(false) {
                continue;
            }
            match state {
                Some(_) => batch.reopened.extend(snapshot(&mut tx, id).await?),
                None => batch.added.push(id),
            }
            add(&mut tx, id, &QueueOptions::default(), now).await?;
            mark_sync_dirty_in(&mut tx, &[id]).await?;
        }
        tx.commit().await?;
        Ok(batch)
    }

    /// Active entries, next up first.
    pub async fn queue_entries(&self) -> Result<Vec<QueueEntry>> {
        let mut conn = self.reader().acquire().await?;
        load_entries(&mut conn, false, 0).await
    }

    /// Done entries, newest done first, at most `limit`.
    pub async fn queue_done_entries(&self, limit: u32) -> Result<Vec<QueueEntry>> {
        let mut conn = self.reader().acquire().await?;
        load_entries(&mut conn, true, i64::from(limit)).await
    }

    /// `model`'s active entry and its counted prints; `None` when it isn't
    /// queued or its entry is done.
    pub async fn queue_active_entry(&self, model: ModelId) -> Result<Option<(QueueEntry, u32)>> {
        let mut conn = self.reader().acquire().await?;
        let row = sqlx::query_as!(
            EntryRow,
            r#"SELECT model_id as "model_id!: ModelId", wanted, position, parts, note, added_at,
                      done_at, updated_at
               FROM queue_entries WHERE model_id = ? AND done_at IS NULL"#,
            model
        )
        .fetch_optional(&mut *conn)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let n = sqlx::query_scalar!(
            r#"SELECT count(*) as "n!: i64" FROM queue_counted WHERE model_id = ?"#,
            model
        )
        .fetch_one(&mut *conn)
        .await?;
        Ok(Some((row.into_entry(), u32::try_from(n).unwrap_or(0))))
    }

    /// Counted attempts per queued model.
    pub async fn queue_counts(&self) -> Result<HashMap<ModelId, u32>> {
        let rows = sqlx::query!(
            r#"SELECT model_id as "model_id!: ModelId", count(*) as "n!: i64"
               FROM queue_counted GROUP BY model_id"#
        )
        .fetch_all(self.reader())
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.model_id, u32::try_from(r.n).unwrap_or(0)))
            .collect())
    }

    /// The present sliced 3MFs of each of `ids`, by path, with what the
    /// last scan saw of them (size, mtime, fingerprint): enough to tell
    /// when a grams reading is stale without opening the files.
    pub(crate) async fn threemf_stamps(
        &self,
        ids: &[ModelId],
    ) -> Result<HashMap<ModelId, Vec<ThreeMfStamp>>> {
        let mut out: HashMap<ModelId, Vec<ThreeMfStamp>> = HashMap::new();
        for chunk in ids.chunks(500) {
            let mut q = sqlx::QueryBuilder::new(
                "SELECT model_id, rel_path, size, mtime_ns, fp_hash FROM parts
                 WHERE format = '3mf' AND missing_since IS NULL AND model_id IN (",
            );
            crate::db::organize::push_ids(&mut q, chunk);
            q.push(") ORDER BY rel_path");
            let rows: Vec<(ModelId, String, i64, i64, Option<i64>)> =
                q.build_query_as().fetch_all(self.reader()).await?;
            for (model, rel_path, size, mtime_ns, fp) in rows {
                out.entry(model).or_default().push(ThreeMfStamp {
                    rel_path,
                    size,
                    mtime_ns,
                    fp,
                });
            }
        }
        Ok(out)
    }

    /// Prints that came off the queue and were printed at or after `since`
    /// (unix ms), whether their entry is still there or not.
    pub async fn queue_printed_since(&self, since: i64) -> Result<u64> {
        let n = sqlx::query_scalar!(
            r#"SELECT count(*) as "n!: i64" FROM queue_printed q
               JOIN attempts a ON a.id = q.attempt_id
               WHERE a.printed_at >= ?"#,
            since
        )
        .fetch_one(self.reader())
        .await?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Minutes one print of `model` takes: the latest successful attempt
    /// with a duration, else the latest attempt with one.
    pub async fn minutes_per_print(&self, model: ModelId) -> Result<Option<u32>> {
        let m = sqlx::query_scalar!(
            r#"SELECT duration_min as "d!: i64" FROM attempts
               WHERE model_id = ? AND duration_min IS NOT NULL
               ORDER BY result = 'success' DESC, printed_at DESC, created_at DESC LIMIT 1"#,
            model
        )
        .fetch_optional(self.reader())
        .await?;
        Ok(m.and_then(|d| u32::try_from(d).ok()))
    }

    /// `model`'s entry, done or not, and the attempts counted on it.
    pub(crate) async fn queue_entry(
        &self,
        model: ModelId,
    ) -> Result<Option<(QueueEntry, Vec<AttemptId>)>> {
        let mut conn = self.reader().acquire().await?;
        Ok(snapshot(&mut conn, model)
            .await?
            .map(|s| (s.entry, s.counted)))
    }

    /// Brings `model`'s entry to what sync says: `None` takes it off the
    /// queue; otherwise the entry gets `entry`'s fields and `counted`
    /// links attempts (`true`, when this install has the attempt) or
    /// unlinks them (`false`). Done is then settled against the links, as
    /// a local print would. Returns whether anything changed, and whether
    /// settling changed done (a change of this install's to publish).
    pub(crate) async fn apply_synced_queue(
        &self,
        model: ModelId,
        entry: Option<&QueueEntry>,
        counted: &BTreeMap<AttemptId, bool>,
    ) -> Result<(bool, bool)> {
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        let Some(e) = entry else {
            let n = sqlx::query!("DELETE FROM queue_entries WHERE model_id = ?", model)
                .execute(&mut *tx)
                .await?
                .rows_affected();
            tx.commit().await?;
            return Ok((n > 0, false));
        };
        let wanted = i64::from(clamp_wanted(e.wanted));
        let parts = serde_json::to_string(&e.parts).unwrap_or_else(|_| "[]".into());
        let cur = sqlx::query_as!(
            EntryRow,
            r#"SELECT model_id as "model_id!: ModelId", wanted, position, parts, note, added_at,
                      done_at, updated_at
               FROM queue_entries WHERE model_id = ?"#,
            model
        )
        .fetch_optional(&mut *tx)
        .await?;
        let mut changed = false;
        match cur {
            None => {
                sqlx::query!(
                    "INSERT INTO queue_entries (model_id, wanted, position, parts, note, added_at,
                       done_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    model,
                    wanted,
                    e.position,
                    parts,
                    e.note,
                    e.added_at,
                    e.done_at,
                    now
                )
                .execute(&mut *tx)
                .await?;
                changed = true;
            }
            Some(c)
                if c.wanted != wanted
                    || c.position.to_bits() != e.position.to_bits()
                    || c.parts != parts
                    || c.note != e.note
                    || c.added_at != e.added_at
                    || c.done_at != e.done_at =>
            {
                sqlx::query!(
                    "UPDATE queue_entries SET wanted = ?, position = ?, parts = ?, note = ?,
                       added_at = ?, done_at = ?, updated_at = ?
                     WHERE model_id = ?",
                    wanted,
                    e.position,
                    parts,
                    e.note,
                    e.added_at,
                    e.done_at,
                    now,
                    model
                )
                .execute(&mut *tx)
                .await?;
                changed = true;
            }
            Some(_) => {}
        }
        let mut lost = false;
        for (&attempt, &on) in counted {
            let n = if on {
                // Only an attempt of this model that this install has.
                sqlx::query!(
                    "INSERT OR IGNORE INTO queue_counted (model_id, attempt_id)
                     SELECT ?, id FROM attempts WHERE id = ? AND model_id = ?",
                    model,
                    attempt,
                    model
                )
                .execute(&mut *tx)
                .await?
                .rows_affected()
            } else {
                let n = sqlx::query!(
                    "DELETE FROM queue_counted WHERE model_id = ? AND attempt_id = ?",
                    model,
                    attempt
                )
                .execute(&mut *tx)
                .await?
                .rows_affected();
                lost |= n > 0;
                n
            };
            changed |= n > 0;
        }
        let before = done_at(&mut tx, model).await?;
        settle(&mut tx, model, now).await?;
        if lost {
            reopen(&mut tx, model, now).await?;
        }
        let settled = done_at(&mut tx, model).await? != before;
        tx.commit().await?;
        Ok((changed || settled, settled))
    }

    /// Deletes done entries finished before `cutoff`. Returns how many.
    /// Not published to sync: every install purges on its own.
    pub async fn purge_done_queue(&self, cutoff: i64) -> Result<u64> {
        let n = sqlx::query!(
            // Safe because only entries done for longer than the keep time.
            "DELETE FROM queue_entries WHERE done_at IS NOT NULL AND done_at < ?",
            cutoff
        )
        .execute(self.writer())
        .await?
        .rows_affected();
        Ok(n)
    }

    /// Stars or unstars model `id`.
    pub async fn set_favourite(&self, id: ModelId, on: bool) -> Result<()> {
        let mut tx = self.begin_write().await?;
        ensure_model(&mut tx, id).await?;
        sqlx::query!("UPDATE models SET favourite = ? WHERE id = ?", on, id)
            .execute(&mut *tx)
            .await?;
        touch(&mut tx, id, crate::time::now_ms()).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Stars or unstars every model in `ids`, in one transaction. Ids of
    /// models that don't exist are skipped. Returns the models that
    /// changed, each once.
    pub(crate) async fn set_favourite_many(
        &self,
        ids: &[ModelId],
        on: bool,
    ) -> Result<Vec<ModelId>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let now = crate::time::now_ms();
        let mut tx = self.begin_write().await?;
        let mut q = sqlx::QueryBuilder::new("SELECT id FROM models WHERE favourite <> ");
        q.push_bind(on).push(" AND id IN (");
        crate::db::organize::push_ids(&mut q, ids);
        q.push(")");
        let changed: Vec<ModelId> = q.build_query_scalar().fetch_all(&mut *tx).await?;
        if !changed.is_empty() {
            let mut q = sqlx::QueryBuilder::new("UPDATE models SET favourite = ");
            q.push_bind(on).push(" WHERE id IN (");
            crate::db::organize::push_ids(&mut q, &changed);
            q.push(")");
            q.build().execute(&mut *tx).await?;
            touch_many(&mut tx, &changed, now).await?;
            crate::db::sync::mark_sync_dirty_in(&mut tx, &changed).await?;
        }
        tx.commit().await?;
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn order(n: u128) -> Vec<(ModelId, f64)> {
        (0..n)
            .map(|i| (ModelId(uuid::Uuid::from_u128(i)), i as f64))
            .collect()
    }

    #[test]
    fn already_there_bounds() {
        let o = order(3);
        let id = |i: usize| o[i].0;
        assert!(already_there(&o, id(0), &Place::Next));
        assert!(!already_there(&o, id(1), &Place::Next));
        assert!(already_there(&o, id(2), &Place::End));
        assert!(already_there(&o, id(1), &Place::After(id(0))));
        assert!(already_there(&o, id(1), &Place::After(id(1))));
        assert!(!already_there(&o, id(0), &Place::After(id(1))));
        // After an unknown model is the end.
        assert!(already_there(&o, id(2), &Place::After(ModelId::new())));
        // Alone: every place is where it is.
        let one = order(1);
        assert!(already_there(&one, one[0].0, &Place::End));
        assert!(already_there(&one, one[0].0, &Place::Next));
    }

    #[test]
    fn wanted_clamps() {
        assert_eq!(clamp_wanted(0), 1);
        assert_eq!(clamp_wanted(7), 7);
        assert_eq!(clamp_wanted(150), 99);
    }
}
