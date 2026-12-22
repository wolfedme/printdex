//! Reads for judging fit: the measured size of each present part, and the
//! printers that can hold a model.

use std::collections::HashMap;

use sqlx::{QueryBuilder, Row, Sqlite};

use crate::db::Db;
use crate::error::Result;
use crate::fit::Volume;
use crate::ids::{ModelId, PrinterId};

impl Db {
    /// The fit size (sorted, largest first) of each present part of
    /// `ids`; `None` for a part not measured, or measured for an older
    /// version of its file. Models without present parts are absent.
    pub async fn part_fits(
        &self,
        ids: &[ModelId],
    ) -> Result<HashMap<ModelId, Vec<Option<[f32; 3]>>>> {
        let mut out: HashMap<ModelId, Vec<Option<[f32; 3]>>> = HashMap::new();
        for chunk in ids.chunks(500) {
            let mut q = QueryBuilder::<Sqlite>::new(
                "SELECT model_id, fit_a, fit_b, fit_c, measured_fp IS fp_hash AS current
                 FROM parts WHERE missing_since IS NULL AND model_id IN (",
            );
            super::organize::push_ids(&mut q, chunk);
            q.push(")");
            for row in q.build().fetch_all(self.reader()).await? {
                let abc = (
                    row.try_get::<Option<f64>, _>("fit_a")?,
                    row.try_get::<Option<f64>, _>("fit_b")?,
                    row.try_get::<Option<f64>, _>("fit_c")?,
                );
                let fit = match abc {
                    (Some(a), Some(b), Some(c)) if row.try_get("current")? => {
                        Some([to_f32(a), to_f32(b), to_f32(c)])
                    }
                    _ => None,
                };
                out.entry(row.try_get("model_id")?).or_default().push(fit);
            }
        }
        Ok(out)
    }

    /// The printers that count for fit: not archived, with a build
    /// volume, by name.
    pub async fn fit_printers(&self) -> Result<Vec<(PrinterId, String, Volume)>> {
        let rows = sqlx::query(
            "SELECT id, name, build_x, build_y, build_z FROM printers
             WHERE archived = 0 AND build_x IS NOT NULL AND build_y IS NOT NULL
               AND build_z IS NOT NULL
             ORDER BY name COLLATE NOCASE",
        )
        .fetch_all(self.reader())
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let side = |k: &str| -> Result<Option<u16>> {
                Ok(row
                    .try_get::<Option<i64>, _>(k)?
                    .and_then(|v| u16::try_from(v).ok()))
            };
            if let (Some(x), Some(y), Some(z)) =
                (side("build_x")?, side("build_y")?, side("build_z")?)
            {
                out.push((row.try_get("id")?, row.try_get("name")?, Volume([x, y, z])));
            }
        }
        Ok(out)
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "f64 to f32 rounds to the nearest f32; sizes are a few hundred mm"
)]
fn to_f32(v: f64) -> f32 {
    v as f32
}
