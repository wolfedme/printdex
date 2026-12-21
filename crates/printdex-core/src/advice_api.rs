//! Engine commands for AI print advice (spec 2026-12-20).

use crate::advice::{PartFacts, facts_of};
use crate::engine::Engine;
use crate::error::Result;
use crate::ids::{ModelId, PartId};
use crate::walk::PrintableFormat;

/// Most triangles kept when a part too large to load whole is reduced.
const REDUCE_TO: usize = 400_000;

fn format_of(s: &str) -> PrintableFormat {
    match s {
        "3mf" => PrintableFormat::ThreeMf,
        "obj" => PrintableFormat::Obj,
        _ => PrintableFormat::Stl,
    }
}

impl Engine {
    /// Facts per present part, by path; `None` for a part that can't be
    /// read now. Cached by file content, so each file is measured once.
    pub async fn model_facts(&self, id: ModelId) -> Result<Vec<(PartId, Option<PartFacts>)>> {
        let parts = self.db.facts_parts(id).await?;
        let mut out = Vec::with_capacity(parts.len());
        for p in parts {
            if let Some(fp) = p.fp_hash
                && let Some(f) = self.db.cached_facts(p.size, fp).await?
            {
                out.push((p.id, Some(f)));
                continue;
            }
            let path = self.db.library(p.library_id).await?.path.join(&p.rel_path);
            let format = format_of(&p.format);
            let facts = tokio::task::spawn_blocking(move || {
                let (mesh, _, _) = crate::thumbs::load_or_reduce(
                    &path,
                    format,
                    printdex_mesh::Limits::default(),
                    REDUCE_TO,
                )
                .ok()?;
                facts_of(&mesh)
            })
            .await
            .ok()
            .flatten();
            if let (Some(f), Some(fp)) = (&facts, p.fp_hash) {
                self.db.put_facts(p.size, fp, f).await?;
            }
            out.push((p.id, facts));
        }
        Ok(out)
    }
}

impl Engine {
    /// What one advice request sends for `id` at `moment` (spec "Context
    /// sent to the AI"): names, numbers and the user's own text only.
    pub async fn advice_context(
        &self,
        id: ModelId,
        moment: crate::advice::Moment,
    ) -> Result<crate::advice::AdviceContext> {
        use crate::advice::{
            AdviceContext, AttemptContext, Moment, PartContext, PrinterContext, findings,
            last_component,
        };
        let detail = self
            .model(id)
            .await?
            .ok_or(crate::error::CoreError::ModelNotFound)?;
        let data = self.model_data(id).await?.unwrap_or_default();
        let facts = self.model_facts(id).await?;
        let printers: Vec<PrinterContext> = self
            .maintenance()
            .await?
            .printers
            .into_iter()
            .map(|p| PrinterContext {
                name: p.printer.name,
                model: p.printer.model,
                build_volume_mm: p.printer.build_volume.map(|v| v.0),
            })
            .collect();
        let parts: Vec<PartContext> = detail
            .parts
            .iter()
            .filter(|p| facts.iter().any(|(id, _)| *id == p.id))
            .map(|p| PartContext {
                name: last_component(&p.rel_path).to_owned(),
                facts: facts
                    .iter()
                    .find(|(id, _)| *id == p.id)
                    .and_then(|(_, f)| *f),
            })
            .collect();
        let named: Vec<(String, Option<crate::advice::PartFacts>)> =
            parts.iter().map(|p| (p.name.clone(), p.facts)).collect();
        let volumes: Vec<(String, Option<crate::fit::Volume>)> = printers
            .iter()
            .map(|p| (p.name.clone(), p.build_volume_mm.map(crate::fit::Volume)))
            .collect();
        let recipe = data.recipe.clone().unwrap_or_default();
        let material = recipe
            .settings
            .material
            .clone()
            .or_else(|| {
                data.attempts
                    .iter()
                    .find_map(|a| a.settings.material.clone())
            })
            .or_else(|| detail.parts.iter().find_map(|p| p.material.clone()));
        let attempt = match moment {
            Moment::AfterFailure(aid) => {
                data.attempts
                    .iter()
                    .find(|a| a.id == aid)
                    .map(|a| AttemptContext {
                        result: a.result.as_str().to_owned(),
                        settings: a.settings.clone(),
                        notes: a.notes.clone(),
                        parts: a
                            .parts
                            .iter()
                            .map(|p| last_component(p).to_owned())
                            .collect(),
                        duration_min: a.duration_min,
                    })
            }
            _ => None,
        };
        let fit = detail
            .parts
            .iter()
            .filter_map(|p| p.fit)
            .fold([0.0_f64; 3], |m, f| {
                [
                    m[0].max(f64::from(f[0])),
                    m[1].max(f64::from(f[1])),
                    m[2].max(f64::from(f[2])),
                ]
            });
        let history = match &material {
            Some(m) => self.db.advice_history(&m.key(), fit, 5).await?,
            None => Vec::new(),
        };
        Ok(AdviceContext {
            moment: moment.key(),
            model: last_component(&detail.name).to_owned(),
            findings: findings(&named, &volumes),
            parts,
            material: material.map(|m| m.label().to_owned()),
            printers,
            filament: recipe.settings.filament.clone(),
            recipe_notes: recipe.notes.iter().map(|n| n.text.clone()).collect(),
            recipe: recipe.settings,
            attempt,
            history,
        })
    }
}
