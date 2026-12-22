//! Engine commands for printer maintenance (printer maintenance design §9,
//! §11). Every write emits [`EngineEvent::PrintersChanged`] and asks sync to
//! run.

use std::collections::HashMap;

use crate::db::maintenance::{LoggedPrint, MaintenanceData};
use crate::engine::Engine;
use crate::error::{CoreError, Result};
use crate::events::EngineEvent;
use crate::fit::Volume;
use crate::ids::{DoneId, JobId, ModelId, PrinterId, ReadingId};
use crate::maintenance::{
    Done, Job, JobStatus, PrintUse, Printer, Reading, State, Usage, job_status, name_key,
    period_start, presets, usage_between,
};
use crate::sliced_api::{SlicedChoice, chosen_plate};
use crate::time::now_ms;
use crate::walk::PrintableFormat;

/// Where a new printer's jobs start counting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LastMaintained {
    /// Freshly maintained: count from now.
    Today,
    /// Unknown: count every print already logged on it.
    Unknown,
}

/// A job with where it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct JobView {
    pub job: Job,
    pub status: JobStatus,
    /// Print usage in the current period.
    pub used: Usage,
    pub last_done: Option<i64>,
}

/// A printer with its usage and jobs, most urgent first.
#[derive(Clone, Debug, PartialEq)]
pub struct PrinterView {
    pub printer: Printer,
    /// Everything it printed (hours follow the counter).
    pub total: Usage,
    /// Filament and prints since it was added.
    pub since_added: Usage,
    pub last_reading: Option<Reading>,
    pub jobs: Vec<JobView>,
    /// The shipped list for its model is newer than the one it was copied
    /// from.
    pub preset_updated: bool,
}

impl PrinterView {
    pub fn count(&self, state: State) -> usize {
        self.jobs.iter().filter(|j| j.status.state == state).count()
    }
}

/// A printer name from the print log that isn't added yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnaddedPrinter {
    pub name: String,
    pub prints: u32,
    /// The preset it most likely is.
    pub guess: Option<String>,
}

/// The whole Printers page.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Maintenance {
    /// Printers not archived, by name.
    pub printers: Vec<PrinterView>,
    pub archived: Vec<Printer>,
    pub unadded: Vec<UnaddedPrinter>,
}

impl Maintenance {
    /// Due jobs on all printers, for the sidebar badge.
    pub fn due_count(&self) -> usize {
        self.printers.iter().map(|p| p.count(State::Due)).sum()
    }
}

/// A job that just became due, for a toast.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewlyDue {
    pub printer: String,
    pub job: JobId,
    pub title: String,
}

/// One line of a printer's history.
#[derive(Clone, Debug, PartialEq)]
pub enum HistoryEntry {
    Done { done: Done, title: String },
    Reading(Reading),
}

impl HistoryEntry {
    pub fn at(&self) -> i64 {
        match self {
            HistoryEntry::Done { done, .. } => done.at,
            HistoryEntry::Reading(r) => r.at,
        }
    }
}

fn prints_of(prints: &[LoggedPrint], key: &str) -> Vec<PrintUse> {
    prints
        .iter()
        .filter(|p| p.printer_key == key)
        .map(|p| p.usage)
        .collect()
}

/// Computes the page from the stored rows at `now`.
pub fn build(data: &MaintenanceData, now: i64) -> Maintenance {
    let mut out = Maintenance::default();
    let mut keys = Vec::new();
    for p in &data.printers {
        let key = name_key(&p.name);
        keys.push(key.clone());
        if p.archived {
            out.archived.push(p.clone());
            continue;
        }
        let prints = prints_of(&data.prints, &key);
        let readings: Vec<Reading> = data
            .readings
            .iter()
            .filter(|r| r.printer == p.id)
            .cloned()
            .collect();
        let mut jobs: Vec<JobView> = data
            .jobs
            .iter()
            .filter(|j| j.printer == p.id)
            .map(|j| {
                let start = period_start(j, &data.done);
                let used = usage_between(&prints, &readings, start, now);
                let last_done = data
                    .done
                    .iter()
                    .filter(|d| d.job == j.id)
                    .map(|d| d.at)
                    .max();
                JobView {
                    job: j.clone(),
                    status: job_status(j, start, &used, now),
                    used,
                    last_done,
                }
            })
            .collect();
        jobs.sort_by(|a, b| {
            a.status
                .state
                .cmp(&b.status.state)
                .then(b.status.progress.total_cmp(&a.status.progress))
                .then(a.job.position.cmp(&b.job.position))
        });
        let preset_updated = p
            .model
            .as_deref()
            .and_then(presets::get)
            .is_some_and(|pre| p.preset_revision.is_some_and(|r| pre.revision > r));
        out.printers.push(PrinterView {
            total: usage_between(&prints, &readings, i64::MIN, now),
            since_added: usage_between(&prints, &[], p.added_at, now),
            last_reading: readings.iter().max_by_key(|r| r.at).cloned(),
            printer: p.clone(),
            jobs,
            preset_updated,
        });
    }
    let mut seen: HashMap<String, UnaddedPrinter> = HashMap::new();
    for lp in data
        .prints
        .iter()
        .filter(|lp| !keys.contains(&lp.printer_key))
    {
        seen.entry(lp.printer_key.clone())
            .or_insert_with(|| UnaddedPrinter {
                name: lp.printer.trim().to_owned(),
                prints: 0,
                guess: presets::guess(&lp.printer).map(|p| p.key.clone()),
            })
            .prints += 1;
    }
    out.unadded = seen.into_values().collect();
    out.unadded
        .sort_by(|a, b| b.prints.cmp(&a.prints).then(a.name.cmp(&b.name)));
    out
}

impl Engine {
    fn printers_changed(&self) {
        let _ = self.events.send(EngineEvent::PrintersChanged);
        self.sync.poke.notify_one();
    }

    /// The Printers page.
    pub async fn maintenance(&self) -> Result<Maintenance> {
        Ok(build(&self.db.maintenance_data().await?, now_ms()))
    }

    /// Adds a printer named `name`, with the jobs of preset `model` (none:
    /// no jobs).
    pub async fn add_printer(
        &self,
        name: &str,
        model: Option<&str>,
        last: LastMaintained,
    ) -> Result<PrinterId> {
        self.user_write(async {
            let now = now_ms();
            let mut p = Printer::new(name);
            p.validate()?;
            if self.db.printer_name_taken(&p.name, p.id).await? {
                return Err(CoreError::NameTaken(p.name.clone()));
            }
            p.added_at = now;
            let preset = match model {
                Some(k) => Some(presets::get(k).ok_or(CoreError::PrinterValueInvalid("model"))?),
                None => None,
            };
            p.model = preset.map(|pre| pre.key.clone());
            p.preset_revision = preset.map(|pre| pre.revision);
            p.build_volume = preset.and_then(|pre| pre.volume).map(Volume);
            let since = match last {
                LastMaintained::Today => now,
                LastMaintained::Unknown => {
                    let data = self.db.maintenance_data().await?;
                    let key = name_key(&p.name);
                    data.prints
                        .iter()
                        .filter(|lp| lp.printer_key == key)
                        .map(|lp| lp.usage.at - 1)
                        .min()
                        .unwrap_or(now)
                        .min(now)
                }
            };
            let jobs = preset
                .map(|pre| pre.jobs_for(p.id, since))
                .unwrap_or_default();
            self.db.save_printer(&p, &jobs).await?;
            self.printers_changed();
            Ok(p.id)
        })
        .await
    }

    /// Saves a printer's notes, model or archived flag. Use
    /// [`Engine::rename_printer`] to change its name.
    pub async fn update_printer(&self, p: &Printer) -> Result<()> {
        self.user_write(async {
            let old = self.db.printer(p.id).await?;
            let mut p = p.clone();
            p.name = old.name.clone();
            // A new model brings its volume, unless the volume was set by
            // hand (before, or in this same call).
            if p.model != old.model && p.build_volume == old.build_volume {
                let of = |m: &Option<String>| {
                    m.as_deref()
                        .and_then(presets::get)
                        .and_then(|pre| pre.volume)
                        .map(Volume)
                };
                let untouched = old.build_volume.is_none() || old.build_volume == of(&old.model);
                if untouched && let Some(v) = of(&p.model) {
                    p.build_volume = Some(v);
                }
            }
            self.db.save_printer(&p, &[]).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    /// Renames a printer; with `rewrite`, past prints that name the old
    /// name are changed to the new one, so they stay counted.
    pub async fn rename_printer(&self, id: PrinterId, name: &str, rewrite: bool) -> Result<()> {
        let mut p = self.db.printer(id).await?;
        let old_key = name_key(&p.name);
        p.name = name.trim().to_owned();
        p.validate()?;
        if self.db.printer_name_taken(&p.name, id).await? {
            return Err(CoreError::NameTaken(p.name.clone()));
        }
        self.user_write(self.db.save_printer(&p, &[])).await?;
        if rewrite && name_key(&p.name) != old_key {
            let data = self.db.maintenance_data().await?;
            for lp in data.prints.iter().filter(|lp| lp.printer_key == old_key) {
                let (_, mut a) = self.db.attempt(lp.attempt).await?;
                a.settings.printer = Some(p.name.clone());
                // Through the normal path: sidecar marked pending, synced.
                self.update_attempt(&a).await?;
            }
        }
        self.printers_changed();
        Ok(())
    }

    /// Deletes a printer with its jobs and history. Its prints stay.
    pub async fn delete_printer(&self, id: PrinterId) -> Result<()> {
        self.user_write(async {
            self.db.delete_printer(id).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    /// Adds or saves a job. A new job starts counting from now.
    pub async fn save_job(&self, job: &Job) -> Result<()> {
        self.user_write(async {
            self.db.save_job(job).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    pub async fn remove_job(&self, id: JobId) -> Result<()> {
        self.user_write(async {
            self.db.delete_job(id).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    /// Puts the maker's list back: re-adds jobs that were removed and
    /// restores edited intervals. Jobs the user added stay.
    pub async fn reset_to_preset(&self, id: PrinterId) -> Result<()> {
        self.user_write(async {
            let mut p = self.db.printer(id).await?;
            let pre = p
                .model
                .as_deref()
                .and_then(presets::get)
                .ok_or(CoreError::PrinterValueInvalid("model"))?;
            let data = self.db.maintenance_data().await?;
            let mine: Vec<&Job> = data.jobs.iter().filter(|j| j.printer == id).collect();
            let now = now_ms();
            for (i, pj) in pre.jobs.iter().enumerate() {
                let pos = i64::try_from(i).unwrap_or(0);
                let fresh = pre.job_for(pj, id, now, pos);
                let job = match mine
                    .iter()
                    .find(|j| j.preset_job.as_deref() == Some(pj.key.as_str()))
                {
                    Some(j) => Job {
                        id: j.id,
                        since: j.since,
                        ..fresh
                    },
                    None => fresh,
                };
                self.db.save_job(&job).await?;
            }
            p.preset_revision = Some(pre.revision);
            self.db.save_printer(&p, &[]).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    /// Records `job` as done at `at` (now, or earlier).
    pub async fn mark_done(&self, job: JobId, at: i64, note: &str) -> Result<DoneId> {
        self.user_write(async {
            self.db.job(job).await?;
            let d = Done {
                id: DoneId::new(),
                job,
                at: at.min(now_ms()),
                note: note.trim().to_owned(),
                updated_at: 0,
            };
            self.db.save_done(&d).await?;
            self.printers_changed();
            Ok(d.id)
        })
        .await
    }

    /// Removes a done record (undo, or a mistake in the history).
    pub async fn undo_done(&self, id: DoneId) -> Result<()> {
        self.user_write(async {
            self.db.delete_done(id).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    /// Records that the printer's own counter showed `minutes` of printing
    /// at `at`.
    pub async fn add_reading(
        &self,
        printer: PrinterId,
        minutes: u64,
        at: i64,
    ) -> Result<ReadingId> {
        self.user_write(async {
            self.db.printer(printer).await?;
            if minutes > 10_000_000 {
                return Err(CoreError::PrinterValueInvalid("hours"));
            }
            let r = Reading {
                id: ReadingId::new(),
                printer,
                at: at.min(now_ms()),
                minutes,
                updated_at: 0,
            };
            self.db.save_reading(&r).await?;
            self.printers_changed();
            Ok(r.id)
        })
        .await
    }

    pub async fn remove_reading(&self, id: ReadingId) -> Result<()> {
        self.user_write(async {
            self.db.delete_reading(id).await?;
            self.printers_changed();
            Ok(())
        })
        .await
    }

    /// Done records and counter readings of a printer, newest first.
    pub async fn printer_history(&self, id: PrinterId) -> Result<Vec<HistoryEntry>> {
        let data = self.db.maintenance_data().await?;
        let titles: HashMap<JobId, &str> = data
            .jobs
            .iter()
            .filter(|j| j.printer == id)
            .map(|j| (j.id, j.title.as_str()))
            .collect();
        let mut out: Vec<HistoryEntry> = data
            .done
            .iter()
            .filter_map(|d| {
                titles.get(&d.job).map(|t| HistoryEntry::Done {
                    done: d.clone(),
                    title: (*t).to_owned(),
                })
            })
            .chain(
                data.readings
                    .iter()
                    .filter(|r| r.printer == id)
                    .cloned()
                    .map(HistoryEntry::Reading),
            )
            .collect();
        out.sort_by_key(|e| std::cmp::Reverse(e.at()));
        Ok(out)
    }

    /// Jobs that are due and that this install hasn't announced for their
    /// current period yet; they count as announced from now on.
    pub async fn newly_due(&self) -> Result<Vec<NewlyDue>> {
        let data = self.db.maintenance_data().await?;
        let page = build(&data, now_ms());
        let told: HashMap<JobId, i64> = data.notified.iter().copied().collect();
        let mut out = Vec::new();
        for pv in &page.printers {
            for jv in pv.jobs.iter().filter(|j| j.status.state == State::Due) {
                let start = jv.status.period_start;
                if told.get(&jv.job.id) == Some(&start) {
                    continue;
                }
                self.db.set_notified(jv.job.id, start).await?;
                out.push(NewlyDue {
                    printer: pv.printer.name.clone(),
                    job: jv.job.id,
                    title: jv.job.title.clone(),
                });
            }
        }
        Ok(out)
    }
}

/// Where a prefilled print duration comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurationSource {
    /// The slicer's estimate in the model's sliced 3MF.
    Slicer,
    /// The model's last print with a duration.
    LastPrint,
}

impl Engine {
    /// A duration to start Log a print with, for model `model` printing
    /// `parts` (file names; empty: the whole model): the chosen sliced
    /// file's plate (`from`), else the sliced 3MFs' estimate, else the
    /// model's last print with a duration.
    pub async fn duration_estimate(
        &self,
        model: ModelId,
        parts: &[String],
        from: Option<&SlicedChoice>,
    ) -> Result<Option<(u32, DurationSource)>> {
        let Some(detail) = self.db.model_detail(model).await? else {
            return Ok(None);
        };
        if let Some(c) = from {
            match self.read_sliced(c).await {
                Ok(s) => {
                    if let Some(secs) = chosen_plate(&s).and_then(|p| p.seconds).filter(|s| *s > 0)
                    {
                        let min = u32::try_from(secs.div_ceil(60)).unwrap_or(u32::MAX);
                        return Ok(Some((min, DurationSource::Slicer)));
                    }
                }
                Err(e) => tracing::debug!(error = %e, "no sliced print time"),
            }
        }
        let lib = self.db.library(detail.library_id).await?;
        let files: Vec<std::path::PathBuf> = detail
            .parts
            .iter()
            .filter(|p| {
                p.format == PrintableFormat::ThreeMf
                    && crate::filament_api::part_chosen(&p.rel_path, parts)
            })
            .map(|p| lib.path.join(&p.rel_path))
            .collect();
        if !files.is_empty() {
            let fs = self.fs.clone();
            let secs = tokio::task::spawn_blocking(move || {
                let mut total: Option<u64> = None;
                for path in files {
                    let read = fs
                        .open(&path)
                        .map_err(printdex_mesh::MeshError::from)
                        .and_then(|f| {
                            printdex_mesh::threemf_print_seconds(f, printdex_mesh::Limits::default())
                        });
                    match read {
                        Ok(Some(s)) => total = Some(total.unwrap_or(0) + s),
                        Ok(None) => {}
                        Err(e) => {
                            tracing::debug!(path = %path.display(), error = %e, "no 3MF print time");
                        }
                    }
                }
                total
            })
            .await
            .unwrap_or_default();
            if let Some(s) = secs.filter(|s| *s > 0) {
                let min = u32::try_from(s.div_ceil(60)).unwrap_or(u32::MAX);
                return Ok(Some((min, DurationSource::Slicer)));
            }
        }
        let last = self.db.model_data(model).await?.and_then(|d| {
            d.attempts
                .iter()
                .filter(|a| a.duration_min.is_some())
                .max_by_key(|a| a.printed_at)
                .and_then(|a| a.duration_min)
        });
        Ok(last.map(|m| (m, DurationSource::LastPrint)))
    }
}
