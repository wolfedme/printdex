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
