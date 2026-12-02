//! Engine commands for the filament drawer (filament spools design §5-§7).
//! Every write emits [`EngineEvent::FilamentChanged`] and asks sync to run.

use crate::engine::Engine;
use crate::error::Result;
use crate::events::EngineEvent;
use crate::filament::{EventKind, Filament, FilamentView, Spool, SpoolEvent};
use crate::ids::{FilamentId, SpoolEventId, SpoolId};
use crate::time::now_ms;

impl Engine {
    pub(crate) fn drawer_changed(&self) {
        self.sync.poke.notify_one();
        let _ = self.events.send(EngineEvent::FilamentChanged);
    }

    /// Every filament with its spools and grams left.
    pub async fn filaments(&self) -> Result<Vec<FilamentView>> {
        self.db.drawer().await
    }

    /// How many filaments their stock rule says to reorder.
    pub async fn low_stock_count(&self) -> Result<usize> {
        Ok(self.db.drawer().await?.iter().filter(|f| f.low).count())
    }

    /// Adds or updates a filament.
    pub async fn save_filament(&self, f: &Filament) -> Result<FilamentId> {
        self.db.save_filament(f).await?;
        self.drawer_changed();
        Ok(f.id)
    }

    /// Adds `count` new spools of a filament (1 to 50).
    pub async fn add_spools(&self, id: FilamentId, count: u32) -> Result<Vec<Spool>> {
        let s = self.db.add_spools(id, count).await?;
        self.drawer_changed();
        Ok(s)
    }

    /// Saves a spool's location, weights, dried date or used-up state.
    pub async fn save_spool(&self, s: &Spool) -> Result<()> {
        self.db.save_spool(s).await?;
        self.drawer_changed();
        Ok(())
    }

    /// Marks a spool used up (`true`) or back on hand.
    pub async fn set_used_up(&self, id: SpoolId, used_up: bool) -> Result<()> {
        let mut s = self.db.spool(id).await?;
        s.used_up_at = used_up.then(now_ms);
        self.save_spool(&s).await
    }

    async fn event(&self, spool: SpoolId, at: i64, kind: EventKind, note: &str) -> Result<()> {
        self.db
            .add_spool_event(&SpoolEvent {
                id: SpoolEventId::new(),
                spool,
                at,
                kind,
                note: note.to_owned(),
                updated_at: now_ms(),
            })
            .await?;
        self.drawer_changed();
        Ok(())
    }

    /// The spool was weighed at `at`: `remaining_g` of filament were left.
    pub async fn weigh_in(&self, spool: SpoolId, remaining_g: u32, at: i64) -> Result<()> {
        self.event(spool, at, EventKind::WeighIn { remaining_g }, "")
            .await
    }

    /// Filament used without a logged print (positive) or given back.
    pub async fn adjust_spool(&self, spool: SpoolId, grams: i32, note: &str, at: i64) -> Result<()> {
        self.event(spool, at, EventKind::Adjust { grams }, note).await
    }

    /// The spool was dried at `at`.
    pub async fn mark_dried(&self, spool: SpoolId, at: i64) -> Result<()> {
        self.event(spool, at, EventKind::Dried, "").await
    }

    /// Removes a weigh-in, adjustment or drying from a spool's history.
    pub async fn delete_spool_event(&self, id: SpoolEventId) -> Result<()> {
        self.db.delete_spool_event(id).await?;
        self.drawer_changed();
        Ok(())
    }

    /// Everything that happened to a spool, newest first.
    pub async fn spool_history(&self, id: SpoolId) -> Result<Vec<SpoolEvent>> {
        self.db.spool_history(id).await
    }

    /// Deletes a spool no print used ([`crate::CoreError::SpoolInUse`]
    /// otherwise: mark it used up instead).
    pub async fn delete_spool(&self, id: SpoolId) -> Result<()> {
        self.db.delete_spool(id).await?;
        self.drawer_changed();
        Ok(())
    }

    /// Deletes a filament and its spools, if no print used them.
    pub async fn delete_filament(&self, id: FilamentId) -> Result<()> {
        self.db.delete_filament(id).await?;
        self.drawer_changed();
        Ok(())
    }
}
