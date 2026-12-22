//! Printer maintenance tables: printers, jobs, done records and hour-counter
//! readings (printer maintenance design §10).

use sqlx::{Row, SqliteConnection};

use crate::db::Db;
use crate::error::{CoreError, Result};
use crate::fit::Volume;
use crate::ids::{AttemptId, DoneId, JobId, PrinterId, ReadingId};
use crate::maintenance::{Done, Intervals, Job, PrintUse, Printer, Reading, name_key, presets};
use crate::time::now_ms;

/// `meta` key set once the preset volumes were filled in at open.
const PRESET_VOLUMES_FILLED: &str = "preset_volumes_filled";

fn opt_u32(v: Option<i64>) -> Option<u32> {
    v.and_then(|v| u32::try_from(v).ok())
}

fn printer_from(row: &sqlx::sqlite::SqliteRow) -> Result<Printer> {
    Ok(Printer {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        model: row.try_get("model")?,
        notes: row.try_get("notes")?,
        added_at: row.try_get("added_at")?,
        preset_revision: opt_u32(row.try_get("preset_revision")?),
        archived: row.try_get("archived")?,
        build_volume: build_volume_from(row)?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn build_volume_from(row: &sqlx::sqlite::SqliteRow) -> Result<Option<Volume>> {
    let side = |k: &str| -> Result<Option<u16>> {
        Ok(row
            .try_get::<Option<i64>, _>(k)?
            .and_then(|v| u16::try_from(v).ok()))
    };
    Ok(
        match (side("build_x")?, side("build_y")?, side("build_z")?) {
            (Some(x), Some(y), Some(z)) => Some(Volume([x, y, z])),
            _ => None,
        },
    )
}

fn job_from(row: &sqlx::sqlite::SqliteRow) -> Result<Job> {
    Ok(Job {
        id: row.try_get("id")?,
        printer: row.try_get("printer_id")?,
        title: row.try_get("title")?,
        how_to: row.try_get("how_to")?,
        source_url: row.try_get("source_url")?,
        every: Intervals {
            hours: opt_u32(row.try_get("every_hours")?),
            days: opt_u32(row.try_get("every_days")?),
            grams: opt_u32(row.try_get("every_grams")?),
        },
        as_needed: row.try_get("as_needed")?,
        position: row.try_get("position")?,
        preset_job: row.try_get("preset_job")?,
        since: row.try_get("since")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// A logged print with its printer text, as maintenance counts it.
#[derive(Clone, Debug)]
pub struct LoggedPrint {
    pub attempt: AttemptId,
    /// `name_key` of the attempt's printer text.
    pub printer_key: String,
    pub printer: String,
    pub usage: PrintUse,
}

/// Everything the Printers page is computed from.
#[derive(Clone, Debug, Default)]
pub struct MaintenanceData {
    pub printers: Vec<Printer>,
    pub jobs: Vec<Job>,
    pub done: Vec<Done>,
    pub readings: Vec<Reading>,
    pub prints: Vec<LoggedPrint>,
    /// Job id → the period start this install last announced as due.
    pub notified: Vec<(JobId, i64)>,
}

pub(crate) async fn save_job_on(conn: &mut SqliteConnection, j: &Job, now: i64) -> Result<()> {
    j.validate()?;
    sqlx::query(
        "INSERT INTO maintenance_jobs (id, printer_id, title, how_to, source_url, every_hours,
           every_days, every_grams, as_needed, position, preset_job, since, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(id) DO UPDATE SET title = excluded.title, how_to = excluded.how_to,
           source_url = excluded.source_url, every_hours = excluded.every_hours,
           every_days = excluded.every_days, every_grams = excluded.every_grams,
           as_needed = excluded.as_needed, position = excluded.position,
           preset_job = excluded.preset_job, since = excluded.since,
           updated_at = excluded.updated_at",
    )
    .bind(j.id)
    .bind(j.printer)
    .bind(j.title.trim())
    .bind(&j.how_to)
    .bind(j.source_url.as_deref().map(str::trim))
    .bind(j.every.hours.map(i64::from))
    .bind(j.every.days.map(i64::from))
    .bind(j.every.grams.map(i64::from))
    .bind(j.as_needed)
    .bind(j.position)
    .bind(&j.preset_job)
    .bind(j.since)
    .bind(now)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

impl Db {
    /// Every printer, job, done record, reading and printer-named print.
    pub async fn maintenance_data(&self) -> Result<MaintenanceData> {
        let mut conn = self.reader().acquire().await?;
        let printers = sqlx::query(
            "SELECT id, name, model, notes, added_at, preset_revision, archived, updated_at,
                    build_x, build_y, build_z
             FROM printers ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(printer_from)
        .collect::<Result<Vec<_>>>()?;
        let jobs = sqlx::query(
            "SELECT id, printer_id, title, how_to, source_url, every_hours, every_days,
                    every_grams, as_needed, position, preset_job, since, updated_at
             FROM maintenance_jobs ORDER BY position, created_at",
        )
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(job_from)
        .collect::<Result<Vec<_>>>()?;
        let done = sqlx::query(
            "SELECT id, job_id, at, note, updated_at FROM maintenance_done ORDER BY at DESC",
        )
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| {
            Ok(Done {
                id: r.try_get("id")?,
                job: r.try_get("job_id")?,
                at: r.try_get("at")?,
                note: r.try_get("note")?,
                updated_at: r.try_get("updated_at")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
        let readings = sqlx::query(
            "SELECT id, printer_id, at, minutes, updated_at FROM printer_readings ORDER BY at DESC",
        )
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| {
            let minutes: i64 = r.try_get("minutes")?;
            Ok(Reading {
                id: r.try_get("id")?,
                printer: r.try_get("printer_id")?,
                at: r.try_get("at")?,
                minutes: u64::try_from(minutes).unwrap_or(0),
                updated_at: r.try_get("updated_at")?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
        let prints = sqlx::query(
            "SELECT a.id, a.printed_at, a.duration_min, json_extract(a.settings, '$.printer') AS p,
                    (SELECT sum(e.grams) FROM spool_events e
                      WHERE e.attempt_id = a.id AND e.kind = 'used') AS g
             FROM attempts a
             WHERE json_extract(a.settings, '$.printer') IS NOT NULL
             ORDER BY a.printed_at",
        )
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .filter_map(|r| {
            let printer: String = r.try_get("p").ok()?;
            let key = name_key(&printer);
            if key.is_empty() {
                return None;
            }
            Some(LoggedPrint {
                attempt: r.try_get("id").ok()?,
                printer_key: key,
                printer,
                usage: PrintUse {
                    at: r.try_get("printed_at").ok()?,
                    minutes: opt_u32(r.try_get("duration_min").ok()?),
                    grams: opt_u32(r.try_get("g").ok()?),
                },
            })
        })
        .collect();
        let notified = sqlx::query("SELECT job_id, period_start FROM maintenance_notified")
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| Ok((r.try_get("job_id")?, r.try_get("period_start")?)))
            .collect::<Result<Vec<_>>>()?;
        Ok(MaintenanceData {
            printers,
            jobs,
            done,
            readings,
            prints,
            notified,
        })
    }

    pub async fn printer(&self, id: PrinterId) -> Result<Printer> {
        let row = sqlx::query(
            "SELECT id, name, model, notes, added_at, preset_revision, archived, updated_at,
                    build_x, build_y, build_z
             FROM printers WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::PrinterNotFound)?;
        printer_from(&row)
    }

    pub async fn job(&self, id: JobId) -> Result<Job> {
        let row = sqlx::query(
            "SELECT id, printer_id, title, how_to, source_url, every_hours, every_days,
                    every_grams, as_needed, position, preset_job, since, updated_at
             FROM maintenance_jobs WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.reader())
        .await?
        .ok_or(CoreError::JobNotFound)?;
        job_from(&row)
    }

    /// Whether another printer already has this name (ignoring case).
    pub async fn printer_name_taken(&self, name: &str, except: PrinterId) -> Result<bool> {
        let key = name_key(name);
        let names: Vec<(PrinterId, String)> = sqlx::query_as("SELECT id, name FROM printers")
            .fetch_all(self.reader())
            .await?;
        Ok(names
            .iter()
            .any(|(id, n)| *id != except && name_key(n) == key))
    }

    /// Inserts or updates a printer, with `jobs` added in the same
    /// transaction (a new printer's preset list).
    pub async fn save_printer(&self, p: &Printer, jobs: &[Job]) -> Result<()> {
        p.validate()?;
        let now = now_ms();
        let mut tx = self.writer().begin().await?;
        sqlx::query(
            "INSERT INTO printers (id, name, model, notes, added_at, preset_revision, archived,
               build_x, build_y, build_z, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, model = excluded.model,
               notes = excluded.notes, added_at = excluded.added_at,
               preset_revision = excluded.preset_revision, archived = excluded.archived,
               build_x = excluded.build_x, build_y = excluded.build_y,
               build_z = excluded.build_z, updated_at = excluded.updated_at",
        )
        .bind(p.id)
        .bind(p.name.trim())
        .bind(&p.model)
        .bind(&p.notes)
        .bind(p.added_at)
        .bind(p.preset_revision.map(i64::from))
        .bind(p.archived)
        .bind(p.build_volume.map(|v| i64::from(v.0[0])))
        .bind(p.build_volume.map(|v| i64::from(v.0[1])))
        .bind(p.build_volume.map(|v| i64::from(v.0[2])))
        .bind(now)
        .bind(now)
        .execute(&mut *tx)
        .await?;
        for j in jobs {
            save_job_on(&mut tx, j, now).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Once per database: gives printers that have a preset but no build
    /// volume the preset's volume (printers from before build volumes;
    /// later ones get it when added or when their model changes). A
    /// volume cleared afterwards stays cleared. Returns how many were
    /// filled.
    pub async fn fill_preset_volumes(&self) -> Result<u64> {
        let mut tx = self.writer().begin().await?;
        let done: Option<String> = sqlx::query_scalar("SELECT value FROM meta WHERE key = ?")
            .bind(PRESET_VOLUMES_FILLED)
            .fetch_optional(&mut *tx)
            .await?;
        if done.is_some() {
            return Ok(0);
        }
        let rows: Vec<(PrinterId, String)> = sqlx::query_as(
            "SELECT id, model FROM printers WHERE model IS NOT NULL AND build_x IS NULL",
        )
        .fetch_all(&mut *tx)
        .await?;
        let now = now_ms();
        let mut filled = 0;
        for (id, model) in rows {
            let Some(v) = presets::get(&model).and_then(|p| p.volume) else {
                continue;
            };
            let done = sqlx::query(
                "UPDATE printers SET build_x = ?, build_y = ?, build_z = ?, updated_at = ?
                 WHERE id = ? AND build_x IS NULL",
            )
            .bind(i64::from(v[0]))
            .bind(i64::from(v[1]))
            .bind(i64::from(v[2]))
            .bind(now)
            .bind(id)
            .execute(&mut *tx)
            .await?;
            filled += done.rows_affected();
        }
        sqlx::query("INSERT INTO meta (key, value) VALUES (?, '1')")
            .bind(PRESET_VOLUMES_FILLED)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(filled)
    }

    pub async fn delete_printer(&self, id: PrinterId) -> Result<()> {
        sqlx::query("DELETE FROM printers WHERE id = ?")
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    pub async fn save_job(&self, j: &Job) -> Result<()> {
        let mut conn = self.writer().acquire().await?;
        let found = sqlx::query("SELECT 1 FROM printers WHERE id = ?")
            .bind(j.printer)
            .fetch_optional(&mut *conn)
            .await?;
        if found.is_none() {
            return Err(CoreError::PrinterNotFound);
        }
        save_job_on(&mut conn, j, now_ms()).await
    }

    pub async fn delete_job(&self, id: JobId) -> Result<()> {
        sqlx::query("DELETE FROM maintenance_jobs WHERE id = ?")
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    pub async fn save_done(&self, d: &Done) -> Result<()> {
        if d.note.chars().count() > crate::maintenance::TEXT_MAX_CHARS {
            return Err(CoreError::TextTooLong);
        }
        let now = now_ms();
        sqlx::query(
            "INSERT INTO maintenance_done (id, job_id, at, note, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET at = excluded.at, note = excluded.note,
               updated_at = excluded.updated_at",
        )
        .bind(d.id)
        .bind(d.job)
        .bind(d.at)
        .bind(&d.note)
        .bind(now)
        .bind(now)
        .execute(self.writer())
        .await?;
        Ok(())
    }

    pub async fn delete_done(&self, id: DoneId) -> Result<()> {
        sqlx::query("DELETE FROM maintenance_done WHERE id = ?")
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    pub async fn save_reading(&self, r: &Reading) -> Result<()> {
        let now = now_ms();
        let minutes = i64::try_from(r.minutes).unwrap_or(i64::MAX);
        sqlx::query(
            "INSERT INTO printer_readings (id, printer_id, at, minutes, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET at = excluded.at, minutes = excluded.minutes,
               updated_at = excluded.updated_at",
        )
        .bind(r.id)
        .bind(r.printer)
        .bind(r.at)
        .bind(minutes)
        .bind(now)
        .bind(now)
        .execute(self.writer())
        .await?;
        Ok(())
    }

    pub async fn delete_reading(&self, id: ReadingId) -> Result<()> {
        sqlx::query("DELETE FROM printer_readings WHERE id = ?")
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Printer rows deleted on this install.
    pub(crate) async fn printer_tombstones(&self) -> Result<std::collections::HashSet<uuid::Uuid>> {
        let ids: Vec<uuid::Uuid> = sqlx::query_scalar("SELECT id FROM printer_tombstones")
            .fetch_all(self.reader())
            .await?;
        Ok(ids.into_iter().collect())
    }

    /// Records that this install announced `job` as due for the period
    /// starting at `period_start`.
    pub async fn set_notified(&self, job: JobId, period_start: i64) -> Result<()> {
        sqlx::query(
            "INSERT INTO maintenance_notified (job_id, period_start) VALUES (?, ?)
             ON CONFLICT(job_id) DO UPDATE SET period_start = excluded.period_start",
        )
        .bind(job)
        .bind(period_start)
        .execute(self.writer())
        .await?;
        Ok(())
    }
}
