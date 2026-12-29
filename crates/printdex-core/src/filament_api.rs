//! Engine commands for the filament drawer (filament spools design §5-§7).
//! Every write emits [`EngineEvent::FilamentChanged`] and asks sync to run.

use crate::engine::Engine;
use crate::error::Result;
use crate::events::EngineEvent;
use crate::filament::{
    EventKind, Filament, FilamentView, Spool, SpoolEvent, color_distance, parse_color,
};
use crate::ids::{FilamentId, ModelId, SpoolEventId, SpoolId};
use crate::model_data::Material;
use crate::sliced_api::{SlicedChoice, chosen_plate};
use crate::time::now_ms;
use crate::walk::PrintableFormat;

/// Colours closer than this count as the same filament colour.
const SAME_COLOR: f32 = 40.0;

/// A spool row Log a print can start with.
#[derive(Clone, Debug, PartialEq)]
pub struct PrefillRow {
    pub material: Option<Material>,
    pub color: Option<[u8; 3]>,
    /// From the 3MF; 0 when unknown (the user types it).
    pub grams: u32,
    pub spool: Option<SpoolId>,
}

/// Whether the part at `rel_path` is among `parts` (file names or paths;
/// empty: the whole model).
pub(crate) fn part_chosen(rel_path: &str, parts: &[String]) -> bool {
    parts.is_empty()
        || parts
            .iter()
            .any(|n| rel_path.rsplit('/').next() == Some(n.as_str()) || rel_path == n)
}

/// Grams as a whole number, kept to 0–100 kg.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "rounded, clamped grams"
)]
pub(crate) fn round_grams(g: f32) -> u32 {
    g.round().clamp(0.0, 100_000.0) as u32
}

/// Picks the spool for filament of `material` and `color`: the recipe's
/// filament first, then the closest colour, then an opened spool (use up
/// what's open first), else none.
fn pick_spool(
    drawer: &[FilamentView],
    material: Option<&Material>,
    color: Option<[u8; 3]>,
    recipe: Option<FilamentId>,
    taken: &[SpoolId],
) -> Option<SpoolId> {
    let candidates: Vec<(&FilamentView, &crate::filament::SpoolView)> = drawer
        .iter()
        .filter(|f| !f.filament.archived)
        .filter(|f| material.is_none_or(|m| &f.filament.material == m))
        .flat_map(|f| f.on_hand().map(move |s| (f, s)))
        .filter(|(_, s)| !taken.contains(&s.spool.id) && s.remaining_g > 0)
        .collect();
    // Prefer opened spools, then the least left, so open ones get used up.
    let best = |mut v: Vec<(&FilamentView, &crate::filament::SpoolView)>| {
        v.sort_by_key(|(_, s)| (!s.spool.opened, s.remaining_g, s.spool.number));
        v.first().map(|(_, s)| s.spool.id)
    };
    if let Some(r) = recipe {
        let of_recipe: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|(f, _)| f.filament.id == r)
            .collect();
        if !of_recipe.is_empty() && color.is_none() {
            return best(of_recipe);
        }
    }
    if let Some(c) = color {
        let mut by_color: Vec<_> = candidates
            .iter()
            .copied()
            .filter_map(|(f, s)| {
                let d = color_distance(f.filament.color?, c);
                (d < SAME_COLOR).then_some((f, s))
            })
            .collect();
        if !by_color.is_empty() {
            by_color.sort_by(|(fa, _), (fb, _)| {
                let da = fa.filament.color.map_or(f32::MAX, |x| color_distance(x, c));
                let db = fb.filament.color.map_or(f32::MAX, |x| color_distance(x, c));
                da.total_cmp(&db)
            });
            let nearest = by_color.first().map(|(f, _)| f.filament.id);
            return best(
                by_color
                    .into_iter()
                    .filter(|(f, _)| Some(f.filament.id) == nearest)
                    .collect(),
            );
        }
        return None;
    }
    if recipe.is_some() {
        return None;
    }
    candidates
        .iter()
        .any(|(_, s)| s.spool.opened)
        .then(|| {
            best(
                candidates
                    .into_iter()
                    .filter(|(_, s)| s.spool.opened)
                    .collect(),
            )
        })
        .flatten()
}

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
        self.user_write(async {
            self.db.save_filament(f).await?;
            self.drawer_changed();
            Ok(f.id)
        })
        .await
    }

    /// Adds `count` new spools of a filament (1 to 50).
    pub async fn add_spools(&self, id: FilamentId, count: u32) -> Result<Vec<Spool>> {
        self.user_write(async {
            let s = self.db.add_spools(id, count).await?;
            self.drawer_changed();
            Ok(s)
        })
        .await
    }

    /// Saves a spool's location, weights, dried date or used-up state.
    pub async fn save_spool(&self, s: &Spool) -> Result<()> {
        self.user_write(async {
            self.db.save_spool(s).await?;
            self.drawer_changed();
            Ok(())
        })
        .await
    }

    /// Marks a spool used up (`true`) or back on hand.
    pub async fn set_used_up(&self, id: SpoolId, used_up: bool) -> Result<()> {
        let mut s = self.db.spool(id).await?;
        s.used_up_at = used_up.then(now_ms);
        self.save_spool(&s).await
    }

    async fn event(&self, spool: SpoolId, at: i64, kind: EventKind, note: &str) -> Result<()> {
        self.user_write(async {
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
        })
        .await
    }

    /// The spool was weighed at `at`: `remaining_g` of filament were left.
    pub async fn weigh_in(&self, spool: SpoolId, remaining_g: u32, at: i64) -> Result<()> {
        self.event(spool, at, EventKind::WeighIn { remaining_g }, "")
            .await
    }

    /// Filament used without a logged print (positive) or given back.
    pub async fn adjust_spool(
        &self,
        spool: SpoolId,
        grams: i32,
        note: &str,
        at: i64,
    ) -> Result<()> {
        self.event(spool, at, EventKind::Adjust { grams }, note)
            .await
    }

    /// The spool was dried at `at`.
    pub async fn mark_dried(&self, spool: SpoolId, at: i64) -> Result<()> {
        self.event(spool, at, EventKind::Dried, "").await
    }

    /// Removes a weigh-in, adjustment or drying from a spool's history.
    pub async fn delete_spool_event(&self, id: SpoolEventId) -> Result<()> {
        self.user_write(async {
            self.db.delete_spool_event(id).await?;
            self.drawer_changed();
            Ok(())
        })
        .await
    }

    /// Everything that happened to a spool, newest first.
    pub async fn spool_history(&self, id: SpoolId) -> Result<Vec<SpoolEvent>> {
        self.db.spool_history(id).await
    }

    /// Deletes a spool no print used ([`crate::CoreError::SpoolInUse`]
    /// otherwise: mark it used up instead).
    pub async fn delete_spool(&self, id: SpoolId) -> Result<()> {
        self.user_write(async {
            self.db.delete_spool(id).await?;
            self.drawer_changed();
            Ok(())
        })
        .await
    }

    /// What the sliced 3MFs at `files` use, one row per material and
    /// colour (grams added up across files). Files that can't be read are
    /// left out. Reads on the blocking pool.
    pub(crate) async fn threemf_usage(
        &self,
        files: Vec<std::path::PathBuf>,
    ) -> Vec<printdex_mesh::FilamentUse> {
        let fs = self.fs.clone();
        tokio::task::spawn_blocking(move || {
            let mut all: Vec<printdex_mesh::FilamentUse> = Vec::new();
            for path in files {
                let read = fs
                    .open(&path)
                    .map_err(printdex_mesh::MeshError::from)
                    .and_then(|f| {
                        printdex_mesh::threemf_filament_usage(f, printdex_mesh::Limits::default())
                    });
                match read {
                    Ok(u) => {
                        for x in u {
                            match all
                                .iter_mut()
                                .find(|a| a.material == x.material && a.color == x.color)
                            {
                                Some(a) => a.grams += x.grams,
                                None => all.push(x),
                            }
                        }
                    }
                    Err(e) => {
                        tracing::debug!(path = %path.display(), error = %e, "no 3MF filament usage");
                    }
                }
            }
            all
        })
        .await
        .unwrap_or_default()
    }

    /// What the chosen plate of a sliced file uses, one entry per filament
    /// slot; empty when the file can't be read or says nothing.
    async fn sliced_usage(&self, c: &SlicedChoice) -> Vec<printdex_mesh::FilamentUse> {
        match self.read_sliced(c).await {
            Ok(s) => chosen_plate(&s)
                .map(|p| p.filaments.clone())
                .unwrap_or_default(),
            Err(e) => {
                tracing::debug!(error = %e, "no sliced filament usage");
                Vec::new()
            }
        }
    }

    /// Spool rows to start Log a print with, for model `model` printing
    /// `parts` (file names; empty: the whole model): one row per filament
    /// the chosen sliced file's plate uses (`from`), else its sliced 3MFs
    /// use, with grams and a matching spool. Without either, one row for
    /// the recipe's filament when it has one.
    pub async fn usage_prefill(
        &self,
        model: ModelId,
        parts: &[String],
        from: Option<&SlicedChoice>,
    ) -> Result<Vec<PrefillRow>> {
        let Some(detail) = self.db.model_detail(model).await? else {
            return Ok(Vec::new());
        };
        let lib = self.db.library(detail.library_id).await?;
        let recipe = self
            .db
            .model_data(model)
            .await?
            .and_then(|d| d.recipe)
            .and_then(|r| r.filament);
        let files: Vec<std::path::PathBuf> = detail
            .parts
            .iter()
            .filter(|p| p.format == PrintableFormat::ThreeMf && part_chosen(&p.rel_path, parts))
            .map(|p| lib.path.join(&p.rel_path))
            .collect();
        let mut uses = match from {
            Some(c) => self.sliced_usage(c).await,
            None => Vec::new(),
        };
        if uses.is_empty() {
            uses = self.threemf_usage(files).await;
        }
        let drawer = self.db.drawer().await?;
        let mut taken = Vec::new();
        let mut rows = Vec::new();
        for u in uses {
            let material = Material::parse(&u.material);
            let color = u.color.as_deref().and_then(parse_color);
            let spool = pick_spool(&drawer, material.as_ref(), color, recipe, &taken);
            taken.extend(spool);
            let grams = round_grams(u.grams);
            rows.push(PrefillRow {
                material,
                color,
                grams,
                spool,
            });
        }
        if rows.is_empty()
            && let Some(f) = recipe.and_then(|r| drawer.iter().find(|f| f.filament.id == r))
        {
            rows.push(PrefillRow {
                material: Some(f.filament.material.clone()),
                color: f.filament.color,
                grams: 0,
                spool: pick_spool(&drawer, None, None, recipe, &[]),
            });
        }
        Ok(rows)
    }

    /// Deletes a filament and its spools, if no print used them.
    pub async fn delete_filament(&self, id: FilamentId) -> Result<()> {
        self.user_write(async {
            self.db.delete_filament(id).await?;
            self.drawer_changed();
            Ok(())
        })
        .await
    }
}
