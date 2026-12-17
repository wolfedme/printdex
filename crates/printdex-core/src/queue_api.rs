//! Engine commands for the print queue (print queue design §5-§9). Every
//! write emits [`EngineEvent::QueueChanged`]. Favourites live with the
//! other model data in `user_data.rs`.

use std::collections::HashMap;

use crate::db::ModelHit;
use crate::db::queue::ThreeMfStamp;
use crate::engine::{Engine, LibraryStatus, folder_status};
use crate::error::Result;
use crate::events::EngineEvent;
use crate::filament_api::{part_chosen, round_grams};
use crate::ids::{LibraryId, ModelId};
use crate::model_data::Material;
use crate::queue::{
    Place, QueueBatch, QueueEntry, QueueMark, QueueOptions, QueueSnapshot, Queued, covers, left,
};

/// A queue entry with what the queue page shows about it.
#[derive(Clone, Debug, PartialEq)]
pub struct QueueItem {
    pub entry: QueueEntry,
    /// Place among the active entries, from 1; 0 for a done entry.
    pub place: u32,
    /// Prints still to do.
    pub left: u32,
    /// Successful prints that took one off.
    pub counted: u32,
    pub hit: ModelHit,
    /// Its library's folder can't be reached: actions that need the files
    /// are off.
    pub offline: bool,
    /// From the latest successful attempt with a duration, else the latest
    /// attempt with one.
    pub minutes_per_print: Option<u32>,
    /// Filament one print uses, from the sliced 3MFs of its parts; `None`
    /// when unknown (and always for done entries).
    pub grams_per_print: Option<u32>,
}

/// What a grams reading was read from: the entry's parts and its 3MFs as
/// the last scan saw them.
type GramsKey = (Vec<String>, Vec<ThreeMfStamp>);

/// Grams per print by model, with what each was read from.
pub(crate) type GramsCache = HashMap<ModelId, (GramsKey, Option<u32>)>;

/// The queue line of the "Log a print" form: "Takes one off the queue".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueLine {
    /// Prints still to do.
    pub left: u32,
    pub wanted: u32,
    /// Whether the switch starts on: the attempt's parts cover the
    /// entry's. The form turns it off for outcomes other than Success.
    pub default_on: bool,
}

/// Filament of one material on hand in the drawer.
#[derive(Clone, Debug, PartialEq)]
pub struct MaterialStock {
    pub material: Material,
    /// Grams left on its spools that aren't used up.
    pub total_g: u32,
    /// Spools that aren't used up.
    pub spools: u32,
}

impl Engine {
    /// After a write: the page refreshes and sync runs soon (the write
    /// marked its models for sync).
    fn queue_changed(&self) {
        self.sync.poke.notify_one();
        let _ = self.events.send(EngineEvent::QueueChanged);
    }

    /// Queues `model` with `opts`. An active entry gets the new amount,
    /// parts and note and moves to the place; a done one reopens with its
    /// counted prints cleared. Amounts are kept to 1–99. Says which it was,
    /// with the entry as it was for Undo.
    pub async fn queue_add(&self, model: ModelId, opts: &QueueOptions) -> Result<Queued> {
        self.user_write(async {
            let q = self.db.queue_add(model, opts).await?;
            self.queue_changed();
            Ok(q)
        })
        .await
    }

    /// Quick add: one print of `model` at the end, unless it is already
    /// actively queued ([`Queued::Already`], nothing changes). A done
    /// entry reopens.
    pub async fn queue_add_if_absent(&self, model: ModelId) -> Result<Queued> {
        self.user_write(async {
            let q = self.db.queue_add_if_absent(model).await?;
            if q != Queued::Already {
                self.queue_changed();
            }
            Ok(q)
        })
        .await
    }

    /// Puts an entry back exactly as `s` holds it (Undo of a remove or of
    /// a reopen), counted prints included.
    pub async fn queue_restore(&self, s: &QueueSnapshot) -> Result<()> {
        self.user_write(async {
            self.db.queue_restore(s).await?;
            self.queue_changed();
            Ok(())
        })
        .await
    }

    /// How `model`'s entry stands now, for a guarded Undo
    /// ([`Engine::queue_restore_if`], [`Engine::queue_update_if`]).
    pub async fn queue_mark(&self, model: ModelId) -> Result<Option<QueueMark>> {
        self.db.queue_mark(model).await
    }

    /// Undo of a remove or reopen that leaves alone an entry changed since
    /// (`expect` is how the change left it). Returns whether it undid.
    pub async fn queue_restore_if(
        &self,
        s: &QueueSnapshot,
        expect: Option<QueueMark>,
    ) -> Result<bool> {
        self.user_write(async {
            let done = self.db.queue_restore_if(s, expect).await?;
            if done {
                self.queue_changed();
            }
            Ok(done)
        })
        .await
    }

    /// Undo of an edit that leaves alone an entry changed since. Returns
    /// whether it undid.
    pub async fn queue_update_if(
        &self,
        model: ModelId,
        opts: &QueueOptions,
        expect: Option<QueueMark>,
    ) -> Result<bool> {
        self.user_write(async {
            let done = self.db.queue_update_if(model, opts, expect).await?;
            if done {
                self.queue_changed();
            }
            Ok(done)
        })
        .await
    }

    /// Changes the amount, parts and note of `model`'s active entry and
    /// moves it to the place (unless it is already there). Nothing when
    /// it isn't queued.
    pub async fn queue_update(&self, model: ModelId, opts: &QueueOptions) -> Result<()> {
        self.user_write(async {
            self.db.queue_update(model, opts).await?;
            self.queue_changed();
            Ok(())
        })
        .await
    }

    /// Moves `model` to `place`. Nothing when it is already there, alone,
    /// or not queued.
    pub async fn queue_move(&self, model: ModelId, place: Place) -> Result<()> {
        self.user_write(async {
            self.db.queue_move(model, &place).await?;
            self.queue_changed();
            Ok(())
        })
        .await
    }

    /// "Skip for now": moves `model` to second place.
    pub async fn queue_skip(&self, model: ModelId) -> Result<()> {
        self.user_write(async {
            self.db.queue_skip(model).await?;
            self.queue_changed();
            Ok(())
        })
        .await
    }

    /// Takes `model` off the queue. Returns the entry as it was (for
    /// [`Engine::queue_restore`]), `None` when it wasn't queued.
    pub async fn queue_remove(&self, model: ModelId) -> Result<Option<QueueSnapshot>> {
        self.user_write(async {
            let was = self.db.queue_remove(model).await?;
            self.queue_changed();
            Ok(was)
        })
        .await
    }

    /// Marks `model`'s entry done, however many are left.
    pub async fn queue_mark_done(&self, model: ModelId) -> Result<()> {
        self.user_write(async {
            self.db.queue_mark_done(model).await?;
            self.queue_changed();
            Ok(())
        })
        .await
    }

    /// Adds one print of each of `ids` at the end. Models already queued
    /// are left as they are. Returns what it queued, for Undo.
    pub async fn queue_add_many(&self, ids: &[ModelId]) -> Result<QueueBatch> {
        self.user_write(async {
            let batch = self.db.queue_add_many(ids).await?;
            self.queue_changed();
            Ok(batch)
        })
        .await
    }

    /// Undoes a bulk add: the models it queued come off, the done entries
    /// it reopened go back to done, counted prints included.
    pub async fn queue_take_back(&self, batch: &QueueBatch) -> Result<()> {
        self.user_write(async {
            self.db.queue_take_back(batch).await?;
            self.queue_changed();
            Ok(())
        })
        .await
    }

    /// The queue line for logging a print of `attempt_parts` of `model`;
    /// `None` when it isn't actively queued.
    pub async fn queue_line(
        &self,
        model: ModelId,
        attempt_parts: &[String],
    ) -> Result<Option<QueueLine>> {
        let Some((entry, counted)) = self.db.queue_active_entry(model).await? else {
            return Ok(None);
        };
        Ok(Some(QueueLine {
            left: left(entry.wanted, counted),
            wanted: entry.wanted,
            default_on: covers(&entry.parts, attempt_parts),
        }))
    }

    /// The active queue, next up first, with per-print time and grams.
    /// Reads sliced 3MFs for the grams: for the queue page, not the grid.
    pub async fn queue(&self) -> Result<Vec<QueueItem>> {
        let entries = self.db.queue_entries().await?;
        self.queue_items(entries, true).await
    }

    /// The active queue as [`Engine::queue`] gives it, but without grams,
    /// so no model file is read: for the model page and the entry popover.
    pub async fn queue_order(&self) -> Result<Vec<QueueItem>> {
        let entries = self.db.queue_entries().await?;
        self.queue_items(entries, false).await
    }

    /// How many entries are active, for the sidebar. Reads no files.
    pub async fn queue_count(&self) -> Result<u64> {
        Ok(self.db.queue_entries().await?.len() as u64)
    }

    /// Successful prints that took one off the queue, printed at or after
    /// `since` (unix ms): "3 printed from the queue this week". Entries
    /// marked done by hand add nothing.
    pub async fn queue_printed_since(&self, since: i64) -> Result<u64> {
        self.db.queue_printed_since(since).await
    }

    /// Done entries, newest done first, at most `limit`.
    pub async fn queue_done(&self, limit: u32) -> Result<Vec<QueueItem>> {
        let entries = self.db.queue_done_entries(limit).await?;
        self.queue_items(entries, false).await
    }

    /// Filament on hand per material, from spools not used up.
    pub async fn queue_stock(&self) -> Result<Vec<MaterialStock>> {
        let mut out: Vec<MaterialStock> = Vec::new();
        for f in self.db.drawer().await? {
            let (grams, spools) = f.on_hand().fold((0_u64, 0_u32), |(g, n), s| {
                (g + u64::from(s.remaining_g), n + 1)
            });
            if spools == 0 {
                continue;
            }
            let grams = u32::try_from(grams).unwrap_or(u32::MAX);
            match out.iter_mut().find(|s| s.material == f.filament.material) {
                Some(s) => {
                    s.total_g = s.total_g.saturating_add(grams);
                    s.spools += spools;
                }
                None => out.push(MaterialStock {
                    material: f.filament.material.clone(),
                    total_g: grams,
                    spools,
                }),
            }
        }
        out.sort_by(|a, b| a.material.cmp(&b.material));
        Ok(out)
    }

    async fn queue_items(&self, entries: Vec<QueueEntry>, grams: bool) -> Result<Vec<QueueItem>> {
        let ids: Vec<ModelId> = entries.iter().map(|e| e.model).collect();
        let mut hits: HashMap<ModelId, ModelHit> = self
            .db
            .hits_by_id(&ids)
            .await?
            .into_iter()
            .map(|h| (h.id, h))
            .collect();
        let counts = self.db.queue_counts().await?;
        let offline = self
            .offline_libraries(hits.values().map(|h| h.library_id))
            .await?;
        // Grams only for entries whose files are in reach.
        let weigh: Vec<(&QueueEntry, LibraryId)> = if grams {
            entries
                .iter()
                .filter_map(|e| {
                    let h = hits.get(&e.model)?;
                    (!h.missing && !offline.contains(&h.library_id)).then_some((e, h.library_id))
                })
                .collect()
        } else {
            Vec::new()
        };
        let grams_of = self.grams_per_print(&weigh).await?;
        let mut out = Vec::with_capacity(entries.len());
        let mut place = 0_u32;
        for entry in entries {
            // Forgotten while we read: its entry went with it.
            let Some(hit) = hits.remove(&entry.model) else {
                continue;
            };
            let active = entry.done_at.is_none();
            if active {
                place += 1;
            }
            let counted = counts.get(&entry.model).copied().unwrap_or(0);
            let offline = offline.contains(&hit.library_id);
            out.push(QueueItem {
                place: if active { place } else { 0 },
                left: left(entry.wanted, counted),
                counted,
                offline,
                minutes_per_print: self.db.minutes_per_print(entry.model).await?,
                grams_per_print: grams_of.get(&entry.model).copied().flatten(),
                hit,
                entry,
            });
        }
        Ok(out)
    }

    /// Libraries among `ids` whose folder can't be reached now.
    async fn offline_libraries(
        &self,
        ids: impl Iterator<Item = LibraryId>,
    ) -> Result<Vec<LibraryId>> {
        let mut ids: Vec<LibraryId> = ids.collect();
        ids.sort();
        ids.dedup();
        let mut checks = Vec::with_capacity(ids.len());
        for id in ids {
            let lib = self.db.library(id).await?;
            checks.push((id, tokio::spawn(folder_status(self.fs.clone(), lib.path))));
        }
        let mut out = Vec::new();
        for (id, check) in checks {
            if check.await.unwrap_or(LibraryStatus::Offline) == LibraryStatus::Offline {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// Grams one print of each entry's parts uses, from its sliced 3MFs
    /// (`None`: no 3MF says). A reading is kept until the entry's parts or
    /// its 3MFs (as the last scan saw them) change, so reordering the
    /// queue opens no file.
    async fn grams_per_print(
        &self,
        entries: &[(&QueueEntry, LibraryId)],
    ) -> Result<HashMap<ModelId, Option<u32>>> {
        let mut out = HashMap::new();
        if entries.is_empty() {
            return Ok(out);
        }
        let ids: Vec<ModelId> = entries.iter().map(|(e, _)| e.model).collect();
        // Models no longer queued (or out of reach) are forgotten.
        self.grams_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|m, _| ids.contains(m));
        let mut stamps = self.db.threemf_stamps(&ids).await?;
        let mut roots: HashMap<LibraryId, std::path::PathBuf> = HashMap::new();
        for &(entry, lib) in entries {
            let files: Vec<ThreeMfStamp> = stamps
                .remove(&entry.model)
                .unwrap_or_default()
                .into_iter()
                .filter(|f| part_chosen(&f.rel_path, &entry.parts))
                .collect();
            let key: GramsKey = (entry.parts.clone(), files);
            let cached = self
                .grams_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&entry.model)
                .filter(|(k, _)| *k == key)
                .map(|(_, g)| *g);
            let g = match cached {
                Some(g) => g,
                None if key.1.is_empty() => None,
                None => {
                    let root = match roots.get(&lib) {
                        Some(r) => r.clone(),
                        None => {
                            let r = self.db.library(lib).await?.path;
                            roots.insert(lib, r.clone());
                            r
                        }
                    };
                    let paths = key.1.iter().map(|f| root.join(&f.rel_path)).collect();
                    let total = self
                        .threemf_usage(paths)
                        .await
                        .iter()
                        .fold(0_u32, |sum, u| sum.saturating_add(round_grams(u.grams)));
                    let g = (total > 0).then_some(total);
                    self.grams_cache
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(entry.model, (key, g));
                    g
                }
            };
            out.insert(entry.model, g);
        }
        Ok(out)
    }
}
