//! Cache of part facts for AI print advice (spec "Facts"). Local only.

use crate::advice::PartFacts;
use crate::db::Db;
use crate::error::Result;
use crate::ids::{LibraryId, ModelId, PartId};

/// Bumped when the facts rules change, so older rows are measured again.
pub(crate) const FACTS_VERSION: i64 = 1;

/// A present part of a model, with what it takes to find and key it.
#[derive(Clone, Debug)]
pub(crate) struct FactsPart {
    pub id: PartId,
    pub library_id: LibraryId,
    pub rel_path: String,
    pub format: String,
    pub size: i64,
    pub fp_hash: Option<i64>,
}

impl Db {
    /// The model's present parts, in the model view's order (by path).
    pub(crate) async fn facts_parts(&self, model: ModelId) -> Result<Vec<FactsPart>> {
        let rows = sqlx::query!(
            r#"SELECT id as "id!: PartId", library_id as "library_id!: LibraryId",
                      rel_path, format, size, fp_hash
               FROM parts WHERE model_id = ? AND missing_since IS NULL
               ORDER BY rel_path"#,
            model
        )
        .fetch_all(self.reader())
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| FactsPart {
                id: r.id,
                library_id: r.library_id,
                rel_path: r.rel_path,
                format: r.format,
                size: r.size,
                fp_hash: r.fp_hash,
            })
            .collect())
    }

    /// Cached facts of the file with this size and fingerprint.
    pub(crate) async fn cached_facts(&self, size: i64, fp_hash: i64) -> Result<Option<PartFacts>> {
        let row = sqlx::query!(
            "SELECT facts FROM advice_facts WHERE size = ? AND fp_hash = ? AND version = ?",
            size,
            fp_hash,
            FACTS_VERSION
        )
        .fetch_optional(self.reader())
        .await?;
        Ok(row.and_then(|r| serde_json::from_str(&r.facts).ok()))
    }

    pub(crate) async fn put_facts(&self, size: i64, fp_hash: i64, facts: &PartFacts) -> Result<()> {
        let json = serde_json::to_string(facts).unwrap_or_default();
        sqlx::query!(
            "INSERT INTO advice_facts (size, fp_hash, version, facts) VALUES (?, ?, ?, ?)
             ON CONFLICT (size, fp_hash) DO UPDATE SET version = excluded.version, facts = excluded.facts",
            size,
            fp_hash,
            FACTS_VERSION,
            json
        )
        .execute(self.writer())
        .await?;
        Ok(())
    }
}
