//! Engine commands for what the user writes about a model: tags,
//! collections, notes, source, recipe, print log and photos.
//!
//! Every command writes the database, queues the model's sidecar and emits
//! [`EngineEvent::ModelDataChanged`] (plus [`EngineEvent::OrganizeChanged`]
//! when tag or collection lists change).

use std::path::{Path, PathBuf};

use crate::db::Library;
use crate::engine::Engine;
use crate::error::{CoreError, Result};
use crate::events::EngineEvent;
use crate::ids::{AttemptId, CollectionId, LibraryId, ModelId, PhotoId};
use crate::model_data::{
    Attempt, AttemptResult, CollectionInfo, Material, ModelData, NewAttempt, PhotoRef, Recipe,
    RecipeNote, TagCount,
};

/// Most models a bulk edit writes in one transaction.
pub(crate) const BULK_CHUNK: usize = 1_000;

/// How long [`Engine::close`] waits for queued sidecar writes.
const CLOSE_FLUSH_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

impl Engine {
    fn changed(&self, id: ModelId) {
        self.sidecars.queue(id);
        self.mark_sync_dirty(id);
        let _ = self.events.send(EngineEvent::ModelDataChanged(id));
    }

    fn lists_changed(&self) {
        self.sync.poke.notify_one();
        let _ = self.events.send(EngineEvent::OrganizeChanged);
    }

    /// Forgets a missing model and everything recorded about it (the
    /// Missing filter's Forget). Fails for a model that is present.
    pub async fn forget_model(&self, id: ModelId) -> Result<()> {
        self.user_write(async {
            self.db.forget_model(id).await?;
            let _ = self.events.send(EngineEvent::ModelForgotten(id));
            self.lists_changed();
            Ok(())
        })
        .await
    }

    /// Everything the user wrote about model `id`.
    pub async fn model_data(&self, id: ModelId) -> Result<Option<ModelData>> {
        self.db.model_data(id).await
    }

    /// Sets the Markdown notes of model `id`.
    pub async fn set_notes(&self, id: ModelId, notes: &str) -> Result<()> {
        self.user_write(async {
            self.db.set_notes(id, notes).await?;
            self.changed(id);
            Ok(())
        })
        .await
    }

    /// Stars (`true`) or unstars model `id`.
    pub async fn set_favourite(&self, id: ModelId, on: bool) -> Result<()> {
        self.user_write(async {
            self.db.set_favourite(id, on).await?;
            self.changed(id);
            let _ = self.events.send(EngineEvent::QueueChanged);
            Ok(())
        })
        .await
    }

    /// Stars or unstars every model in `ids`, a thousand per transaction.
    /// Ids of models that don't exist are skipped. Returns how many
    /// models changed.
    pub async fn set_favourites(&self, ids: &[ModelId], on: bool) -> Result<usize> {
        self.user_write(async {
            let n = self
                .bulk(ids, |chunk| self.db.set_favourite_many(chunk, on))
                .await?;
            let _ = self.events.send(EngineEvent::QueueChanged);
            Ok(n)
        })
        .await
    }

    /// Sets or clears (`None`, blank) the source link of model `id`.
    pub async fn set_source(&self, id: ModelId, url: Option<&str>) -> Result<()> {
        self.user_write(async {
            self.db.set_source(id, url).await?;
            self.changed(id);
            Ok(())
        })
        .await
    }

    /// Tags model `id` with `name`.
    pub async fn add_tag(&self, id: ModelId, name: &str) -> Result<()> {
        self.user_write(async {
            if self.db.add_tag(id, name).await? {
                self.changed(id);
                self.lists_changed();
            }
            Ok(())
        })
        .await
    }

    /// Removes tag `name` from model `id`.
    pub async fn remove_tag(&self, id: ModelId, name: &str) -> Result<()> {
        self.user_write(async {
            if self.db.remove_tag(id, name).await? {
                self.changed(id);
                self.lists_changed();
            }
            Ok(())
        })
        .await
    }

    /// Tags every model in `ids` with `name` ("Add tag" on a selection),
    /// a thousand models per transaction. Ids of models that don't
    /// exist are skipped. Returns how many models gained the tag.
    pub async fn add_tag_many(&self, ids: &[ModelId], name: &str) -> Result<usize> {
        self.user_write(async {
            let n = self
                .bulk(ids, |chunk| self.db.add_tag_many(chunk, name))
                .await?;
            if n > 0 {
                self.lists_changed();
            }
            Ok(n)
        })
        .await
    }

    /// Removes tag `name` from every model in `ids`, a thousand models
    /// per transaction. Returns how many models lost the tag.
    pub async fn remove_tag_many(&self, ids: &[ModelId], name: &str) -> Result<usize> {
        self.user_write(async {
            let n = self
                .bulk(ids, |chunk| self.db.remove_tag_many(chunk, name))
                .await?;
            if n > 0 {
                self.lists_changed();
            }
            Ok(n)
        })
        .await
    }

    /// Runs `write` on `ids` a thousand at a time, one transaction each,
    /// and notes every model a chunk changed once it is committed. The
    /// writer is free between chunks, so a scan can get in. Returns how
    /// many models changed; an error stops at its chunk, earlier chunks
    /// stay written.
    async fn bulk<'a, F, Fut>(&self, ids: &'a [ModelId], write: F) -> Result<usize>
    where
        F: Fn(&'a [ModelId]) -> Fut,
        Fut: std::future::Future<Output = Result<Vec<ModelId>>>,
    {
        let mut n = 0;
        for (i, chunk) in ids.chunks(BULK_CHUNK).enumerate() {
            if i > 0 {
                tokio::task::yield_now().await;
            }
            let changed = write(chunk).await?;
            for &id in &changed {
                // The chunk's transaction already marked them for sync.
                self.sidecars.queue(id);
                self.sync.mark(id);
                let _ = self.events.send(EngineEvent::ModelDataChanged(id));
            }
            n += changed.len();
        }
        Ok(n)
    }

    /// Write transactions begun on the database so far (tests).
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_transactions(&self) -> u64 {
        self.db.write_transactions()
    }

    /// Statements the scan's write path ran so far (tests); see
    /// [`crate::db::Db::write_statements`] for what is counted.
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn write_statements(&self) -> u64 {
        self.db.write_statements()
    }

    /// Rows scans loaded so far (tests); see
    /// [`crate::db::Db::rows_loaded`] for what is counted.
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn rows_loaded(&self) -> u64 {
        self.db.rows_loaded()
    }

    /// Times a scan regrouped and wrote rows (entered `apply_scan`) so far
    /// (tests).
    #[doc(hidden)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn scan_applies(&self) -> u64 {
        self.db.scan_applies()
    }

    /// Tags in use, most used first.
    pub async fn tags(&self) -> Result<Vec<TagCount>> {
        self.db.tags().await
    }

    /// All collections by name.
    pub async fn collections(&self) -> Result<Vec<CollectionInfo>> {
        self.db.collections().await
    }

    /// Creates an empty collection.
    pub async fn create_collection(&self, name: &str) -> Result<CollectionInfo> {
        self.user_write(async {
            let c = self.db.create_collection(name).await?;
            self.lists_changed();
            Ok(c)
        })
        .await
    }

    /// Renames collection `id`.
    pub async fn rename_collection(&self, id: CollectionId, name: &str) -> Result<()> {
        self.user_write(async {
            self.db.rename_collection(id, name).await?;
            for m in self.db.collection_members(id).await? {
                self.changed(m);
            }
            self.lists_changed();
            Ok(())
        })
        .await
    }

    /// Deletes collection `id`; its models stay.
    pub async fn delete_collection(&self, id: CollectionId) -> Result<()> {
        self.user_write(async {
            let members = self.db.collection_members(id).await?;
            self.db.delete_collection(id).await?;
            for m in members {
                self.changed(m);
            }
            self.lists_changed();
            Ok(())
        })
        .await
    }

    /// Adds model `model` to the end of collection `id`.
    pub async fn add_to_collection(&self, id: CollectionId, model: ModelId) -> Result<()> {
        self.user_write(async {
            if self.db.add_to_collection(id, model).await? {
                self.changed(model);
                self.lists_changed();
            }
            Ok(())
        })
        .await
    }

    /// Takes model `model` out of collection `id`.
    pub async fn remove_from_collection(&self, id: CollectionId, model: ModelId) -> Result<()> {
        self.user_write(async {
            if self.db.remove_from_collection(id, model).await? {
                self.changed(model);
                self.lists_changed();
            }
            Ok(())
        })
        .await
    }

    /// Sets or removes the recipe of model `id`.
    pub async fn set_recipe(&self, id: ModelId, recipe: Option<&Recipe>) -> Result<()> {
        self.user_write(async {
            self.db.set_recipe(id, recipe).await?;
            self.changed(id);
            Ok(())
        })
        .await
    }

    /// Sets (or clears) the recipe material of every model in `ids`,
    /// keeping the rest of each recipe ("Set material" on a selection),
    /// a thousand models per transaction. A recipe left with nothing in
    /// it is removed; ids of models that don't exist are skipped. Returns
    /// how many models changed.
    pub async fn set_material(&self, ids: &[ModelId], material: Option<Material>) -> Result<usize> {
        self.user_write(self.bulk(ids, |chunk| {
            self.db.set_material_many(chunk, material.as_ref())
        }))
        .await
    }

    /// Records a print of model `id`.
    pub async fn log_attempt(&self, id: ModelId, attempt: &NewAttempt) -> Result<AttemptId> {
        self.user_write(async {
            let a = self.db.log_attempt(id, attempt).await?;
            // It may have counted the queue down (or no longer).
            let _ = self.events.send(EngineEvent::QueueChanged);
            self.changed(id);
            if !attempt.spools.is_empty() {
                let _ = self.events.send(EngineEvent::FilamentChanged);
            }
            Ok(a)
        })
        .await
    }

    /// Saves changes to an attempt.
    pub async fn update_attempt(&self, attempt: &Attempt) -> Result<()> {
        self.user_write(async {
            let model = self.db.update_attempt(attempt).await?;
            // It may have counted the queue down (or no longer).
            let _ = self.events.send(EngineEvent::QueueChanged);
            self.changed(model);
            // Its spool use may have changed or gone.
            let _ = self.events.send(EngineEvent::FilamentChanged);
            Ok(())
        })
        .await
    }

    /// Deletes an attempt and its photos.
    pub async fn delete_attempt(&self, id: AttemptId) -> Result<()> {
        self.user_write(async {
            let (model, photos) = self.db.delete_attempt(id).await?;
            let paths: Vec<_> = photos.into_iter().map(|p| p.path).collect();
            let _ = tokio::task::spawn_blocking(move || crate::photos::delete_files(&paths)).await;
            // It may have counted the queue down (or no longer).
            let _ = self.events.send(EngineEvent::QueueChanged);
            self.changed(model);
            // Grams it took go back to its spools.
            let _ = self.events.send(EngineEvent::FilamentChanged);
            Ok(())
        })
        .await
    }

    /// Copies attempt `id`'s settings into its model's recipe ("Save as
    /// recipe"). Recipe notes and per-part overrides are kept.
    pub async fn recipe_from_attempt(&self, id: AttemptId) -> Result<()> {
        self.user_write(async {
            let (model, attempt) = self.db.attempt(id).await?;
            let mut recipe = self
                .db
                .model_data(model)
                .await?
                .and_then(|d| d.recipe)
                .unwrap_or_default();
            recipe.settings = attempt.settings;
            recipe.from_attempt = Some(id);
            self.set_recipe(model, Some(&recipe)).await
        })
        .await
    }

    /// Makes a successful attempt the model's recipe when the recipe has
    /// no settings yet ("Save as recipe" ticked in Log a print). Notes,
    /// required fields and part settings already there stay. When the
    /// recipe names no filament and the print used exactly one spool, that
    /// spool's filament becomes the recipe's. Returns whether it saved:
    /// a failed print or a recipe with settings changes nothing.
    pub async fn recipe_from_first_success(&self, id: AttemptId) -> Result<bool> {
        self.user_write(async {
            let (model, attempt) = self.db.attempt(id).await?;
            if attempt.result != AttemptResult::Success {
                return Ok(false);
            }
            let mut recipe = self
                .db
                .model_data(model)
                .await?
                .and_then(|d| d.recipe)
                .unwrap_or_default();
            if !recipe.settings.is_empty() {
                return Ok(false);
            }
            recipe.settings = attempt.settings;
            recipe.from_attempt = Some(id);
            if recipe.filament.is_none()
                && let [one] = attempt.spools.as_slice()
            {
                recipe.filament = Some(self.db.spool(one.spool).await?.filament);
            }
            self.set_recipe(model, Some(&recipe)).await?;
            Ok(true)
        })
        .await
    }

    /// Adds `text` as a recipe note, scoped to the attempt's material ("Add
    /// as note" on a failed print).
    pub async fn note_from_attempt(&self, id: AttemptId, text: &str) -> Result<()> {
        self.user_write(async {
            let text = text.trim();
            if text.is_empty() {
                return Err(CoreError::TextTooLong);
            }
            let (model, attempt) = self.db.attempt(id).await?;
            let mut recipe = self
                .db
                .model_data(model)
                .await?
                .and_then(|d| d.recipe)
                .unwrap_or_default();
            recipe.notes.push(RecipeNote {
                material: attempt.settings.material,
                text: text.to_owned(),
            });
            self.set_recipe(model, Some(&recipe)).await
        })
        .await
    }

    /// Copies an image into Printdex's data folder and attaches it to
    /// attempt `id`.
    pub async fn add_photo(&self, id: AttemptId, src: &Path) -> Result<PhotoRef> {
        self.user_write(async {
            let photo = PhotoId::new();
            let dir = self.db.photo_dir().to_path_buf();
            let src = src.to_path_buf();
            let name = tokio::task::spawn_blocking(move || {
                crate::photos::store_photo(&dir, id, photo, &src)
            })
            .await
            .map_err(|_| CoreError::PhotoInvalid)??;
            let path = self.db.photo_dir().join(id.to_string()).join(&name);
            match self.db.add_photo_row(id, photo, &name).await {
                Ok(model) => {
                    self.changed(model);
                    Ok(PhotoRef { id: photo, path })
                }
                Err(e) => {
                    let p = vec![path];
                    let _ =
                        tokio::task::spawn_blocking(move || crate::photos::delete_files(&p)).await;
                    Err(e)
                }
            }
        })
        .await
    }

    /// Removes display copies no photo row claims, in the background, once
    /// they are older than [`ORPHAN_GRACE`] (#208). Runs at open: the rows
    /// are read here, and the files are looked at on the blocking pool,
    /// which holds nothing of the engine.
    ///
    /// [`ORPHAN_GRACE`]: crate::photos::ORPHAN_GRACE
    pub(crate) async fn sweep_display_copies(&self) {
        let stored = match self.db.photo_files().await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "could not sweep unused photo display copies");
                return;
            }
        };
        let dir = self.db.photo_dir().join(crate::photos::DISPLAY_DIR);
        drop(tokio::task::spawn_blocking(move || {
            let removed =
                crate::photos::sweep_display_copies(&dir, &stored, crate::photos::ORPHAN_GRACE);
            if removed > 0 {
                tracing::info!(removed, "removed unused photo display copies");
            }
        }));
    }

    /// [`Engine::sweep_display_copies`] now, with `grace`; returns how many
    /// copies went (tests).
    #[doc(hidden)]
    pub async fn sweep_display_copies_now(&self, grace: std::time::Duration) -> Result<usize> {
        let stored = self.db.photo_files().await?;
        let dir = self.db.photo_dir().join(crate::photos::DISPLAY_DIR);
        let removed = tokio::task::spawn_blocking(move || {
            crate::photos::sweep_display_copies(&dir, &stored, grace)
        })
        .await
        .map_err(|e| CoreError::Io {
            path: PathBuf::new(),
            source: std::io::Error::other(e.to_string()),
        })?;
        if removed > 0 {
            tracing::info!(removed, "removed unused photo display copies");
        }
        Ok(removed)
    }

    /// The file the app should show for the photo at `path`: the photo
    /// itself when small, otherwise a copy scaled to [`DISPLAY_EDGE`] on
    /// the long edge, cached under `photos/display/` and made on first
    /// call (on the CPU pool).
    ///
    /// [`DISPLAY_EDGE`]: crate::photos::DISPLAY_EDGE
    ///
    /// At most two copies are made at once, engine-wide; a small photo or
    /// one already copied doesn't wait for them.
    pub async fn photo_display(&self, path: &Path) -> Result<PathBuf> {
        let dir = self.db.photo_dir().join(crate::photos::DISPLAY_DIR);
        let src = path.to_path_buf();
        let (d, s) = (dir.clone(), src.clone());
        if let Some(ready) =
            crate::cpu::run_cpu(move || crate::photos::display_ready(&d, &s)).await?
        {
            return Ok(ready);
        }
        // The semaphore is never closed.
        let permit = self
            .photo_decodes
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| CoreError::Cancelled)?;
        // The copy owns the slot: when the caller drops this future the
        // decode goes on, and stays counted until it ends.
        crate::cpu::run_cpu(move || {
            let made = crate::diagnostics::recovering(|| crate::photos::display_copy(&dir, &src));
            drop(permit);
            made
        })
        .await
    }

    /// Tests: takes every display-copy decode slot until the permit drops,
    /// so [`Engine::photo_display`] calls that need a decode wait. `None`
    /// never happens (the gate is never closed).
    #[doc(hidden)]
    pub async fn hold_photo_decodes(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.photo_decodes
            .clone()
            .acquire_many_owned(crate::photos::DISPLAY_DECODES)
            .await
            .ok()
    }

    /// Removes a photo.
    pub async fn remove_photo(&self, id: PhotoId) -> Result<()> {
        self.user_write(async {
            let (model, photo) = self.db.remove_photo_row(id).await?;
            let p = vec![photo.path];
            let _ = tokio::task::spawn_blocking(move || crate::photos::delete_files(&p)).await;
            self.changed(model);
            Ok(())
        })
        .await
    }

    /// Printer names used so far, for autocomplete.
    pub async fn printers(&self) -> Result<Vec<String>> {
        self.db.printers().await
    }

    /// Turns sidecar files on or off for library `id`. Turning them on
    /// writes sidecars for every model with data, in the background.
    pub async fn set_sidecars(&self, id: LibraryId, enabled: bool) -> Result<Library> {
        self.user_write(async {
            self.db.set_sidecar_enabled(id, enabled).await?;
            if enabled {
                for m in self.db.models_with_data(id).await? {
                    self.sidecars.queue(m);
                }
            }
            let lib = self.db.library(id).await?;
            let _ = self.events.send(EngineEvent::LibraryChanged(lib.clone()));
            Ok(lib)
        })
        .await
    }

    /// Writes all queued sidecars now (tests, shutdown).
    pub async fn flush_sidecars(&self) {
        self.sidecars.flush().await;
    }

    /// Writes queued sidecars, then checkpoints and closes the database so
    /// its file can be moved (Windows refuses to move an open file). Call
    /// it before handing the data folder to another `Engine` or process,
    /// such as the restart after a restore; every clone of this engine
    /// stops working.
    pub async fn close(&self) {
        // A writer restarting after a panic can wait up to 30 s before it
        // takes the flush: closing (the restore "Restart") waits a few
        // seconds at most (#165). Everything is in the database; a sidecar
        // left behind is rewritten when the next scan finds it older.
        if tokio::time::timeout(CLOSE_FLUSH_WAIT, self.sidecars.flush())
            .await
            .is_err()
        {
            tracing::warn!("sidecar writes still pending at close; the next scan catches up");
        }
        // No more measuring into a closed database.
        self.thumbnails().set_measuring(false);
        self.db.close().await;
        // Hand the data folder over: the next open may come before every
        // clone of this engine is dropped.
        drop(
            self.instance
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .take(),
        );
    }
}
