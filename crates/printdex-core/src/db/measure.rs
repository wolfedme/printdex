//! What the background measuring lane needs from the database: the parts
//! still waiting for a fit size, newest local ones first.
//!
//! A part waits when it is present, has no fit size or one measured for an
//! older version of its file (`measured_fp` ≠ `fp_hash`), and measuring
//! this version has not already failed (`measure_failed_fp` ≠ `fp_hash`).
//! A part without a fingerprint is never fed (nothing to remember a
//! failure against); the next scan fingerprints it.

use crate::db::Db;
use crate::error::Result;
use crate::ids::{LibraryId, ModelId, PartId};

/// Where a pass through the waiting parts has got to: local libraries
/// first, then the others, each newest first; `after` is the last part
/// handed out in that phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MeasureCursor {
    pub local: bool,
    pub after: Option<PartId>,
}

impl MeasureCursor {
    /// The start of a pass.
    pub const START: MeasureCursor = MeasureCursor {
        local: true,
        after: None,
    };
}

/// `ids` as a JSON array of the upper-case hex SQLite's `hex()` gives.
fn hex_list(ids: &[LibraryId]) -> String {
    let hex: Vec<String> = ids
        .iter()
        .map(|id| format!("\"{}\"", id.0.simple().to_string().to_uppercase()))
        .collect();
    format!("[{}]", hex.join(","))
}

impl Db {
    /// Up to `limit` parts waiting to be measured, in every library, in
    /// the order the idle lane takes them: local libraries first, then
    /// newest first.
    pub async fn unmeasured_parts(&self, limit: u32) -> Result<Vec<PartId>> {
        let mut out = self
            .unmeasured_after(limit, MeasureCursor::START, &[])
            .await?;
        let left = limit.saturating_sub(u32::try_from(out.len()).unwrap_or(u32::MAX));
        if left > 0 {
            let others = MeasureCursor {
                local: false,
                after: None,
            };
            out.extend(self.unmeasured_after(left, others, &[]).await?);
        }
        Ok(out)
    }

    /// Up to `limit` waiting parts of the libraries of `cursor`'s phase
    /// (local or not), newest first, after `cursor.after`, leaving out
    /// libraries in `offline`.
    ///
    /// Walks the parts by id and stops at `limit`, so a whole pass reads
    /// each part at most once per phase however many are waiting (sorting
    /// every waiting part per batch took 0.3 s at 400k parts).
    pub(crate) async fn unmeasured_after(
        &self,
        limit: u32,
        cursor: MeasureCursor,
        offline: &[LibraryId],
    ) -> Result<Vec<PartId>> {
        let offline = hex_list(offline);
        let (local, after) = (cursor.local, cursor.after);
        Ok(sqlx::query_scalar!(
            r#"SELECT p.id as "id!: PartId"
               FROM parts p JOIN libraries l ON l.id = p.library_id
               WHERE p.missing_since IS NULL AND (p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash)
                 AND p.measure_failed_fp IS NOT p.fp_hash
                 AND (l.kind = 'local') = ?1
                 AND hex(p.library_id) NOT IN (SELECT value FROM json_each(?2))
                 AND (?3 IS NULL OR p.id < ?3)
               ORDER BY p.id DESC
               LIMIT ?4"#,
            local,
            offline,
            after,
            limit
        )
        .fetch_all(self.reader())
        .await?)
    }

    /// How many parts are waiting to be measured, in every library.
    pub async fn unmeasured_count(&self) -> Result<u64> {
        self.unmeasured_count_except(&[]).await
    }

    /// Like [`Db::unmeasured_count`], leaving out libraries in `offline`.
    pub(crate) async fn unmeasured_count_except(&self, offline: &[LibraryId]) -> Result<u64> {
        let offline = hex_list(offline);
        let n = sqlx::query_scalar!(
            r#"SELECT count(*) as "n!: i64"
               FROM parts p
               WHERE p.missing_since IS NULL AND (p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash)
                 AND p.measure_failed_fp IS NOT p.fp_hash
                 AND hex(p.library_id) NOT IN (SELECT value FROM json_each(?1))"#,
            offline
        )
        .fetch_one(self.reader())
        .await?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// The model part `id` belongs to; `None` when unknown.
    pub(crate) async fn model_of_part(&self, id: PartId) -> Result<Option<ModelId>> {
        Ok(sqlx::query_scalar!(
            r#"SELECT model_id as "m!: ModelId" FROM parts WHERE id = ?"#,
            id
        )
        .fetch_optional(self.reader())
        .await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Library, LibraryKind};

    struct Fx {
        _dir: tempfile::TempDir,
        db: Db,
    }

    impl Fx {
        async fn new() -> Fx {
            let dir = tempfile::tempdir().unwrap();
            let db = Db::open(&dir.path().join("t.db")).await.unwrap();
            Fx { _dir: dir, db }
        }

        async fn library(&self, name: &str, kind: LibraryKind) -> LibraryId {
            let lib = Library {
                id: LibraryId::new(),
                path: std::path::PathBuf::from(format!("/libs/{name}")),
                display_name: name.into(),
                kind,
                change_mode: crate::db::ChangeMode::Auto,
                sidecar_enabled: true,
                last_full_scan_at: None,
                read_only: false,
                folder_count: None,
            };
            self.db.insert_library(&lib).await.unwrap();
            lib.id
        }

        /// A part with fingerprint 1 in a model of its own.
        async fn part(&self, lib: LibraryId, rel: &str) -> PartId {
            let (model, part) = (ModelId::new(), PartId::new());
            sqlx::query(
                "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'folder', 0, 0)",
            )
            .bind(model)
            .bind(lib)
            .bind(rel)
            .bind(rel)
            .execute(self.db.writer())
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns,
                                    fp_hash, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'stl', 1, 1, 1, 0, 0)",
            )
            .bind(part)
            .bind(model)
            .bind(lib)
            .bind(rel)
            .execute(self.db.writer())
            .await
            .unwrap();
            part
        }
    }

    #[tokio::test]
    async fn local_newest_first_and_paged_by_cursor() {
        let fx = Fx::new().await;
        let nas = fx.library("nas", LibraryKind::Network).await;
        let local = fx.library("local", LibraryKind::Local).await;
        let n1 = fx.part(nas, "n1.stl").await;
        let l1 = fx.part(local, "l1.stl").await;
        let n2 = fx.part(nas, "n2.stl").await;
        let l2 = fx.part(local, "l2.stl").await;
        assert_eq!(fx.db.unmeasured_parts(10).await.unwrap(), [l2, l1, n2, n1]);
        assert_eq!(fx.db.unmeasured_parts(3).await.unwrap(), [l2, l1, n2]);
        assert_eq!(fx.db.unmeasured_count().await.unwrap(), 4);

        let local = MeasureCursor::START;
        assert_eq!(fx.db.unmeasured_after(1, local, &[]).await.unwrap(), [l2]);
        let after = MeasureCursor {
            local: true,
            after: Some(l2),
        };
        assert_eq!(fx.db.unmeasured_after(9, after, &[]).await.unwrap(), [l1]);
        let others = MeasureCursor {
            local: false,
            after: Some(n2),
        };
        assert_eq!(fx.db.unmeasured_after(9, others, &[]).await.unwrap(), [n1]);
        let others = MeasureCursor {
            local: false,
            after: None,
        };
        assert!(
            fx.db
                .unmeasured_after(9, others, &[nas])
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(fx.db.unmeasured_count_except(&[nas]).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn measured_failed_and_changed_parts() {
        let fx = Fx::new().await;
        let lib = fx.library("local", LibraryKind::Local).await;
        let done = fx.part(lib, "done.stl").await;
        let bad = fx.part(lib, "bad.stl").await;
        let changed = fx.part(lib, "changed.stl").await;
        fx.db
            .set_measurements(done, Some(1), [1.0; 3], [1.0; 3], 12)
            .await
            .unwrap();
        fx.db.set_measure_failed(bad, 1).await.unwrap();
        // Measured for an older version of the file.
        fx.db
            .set_measurements(changed, Some(9), [1.0; 3], [1.0; 3], 12)
            .await
            .unwrap();
        assert_eq!(fx.db.unmeasured_parts(10).await.unwrap(), [changed]);
        // A failure for an older version doesn't count either.
        sqlx::query("UPDATE parts SET fp_hash = 2 WHERE id = ?")
            .bind(bad)
            .execute(fx.db.writer())
            .await
            .unwrap();
        assert_eq!(fx.db.unmeasured_parts(10).await.unwrap(), [changed, bad]);
        assert_eq!(fx.db.unmeasured_count().await.unwrap(), 2);
    }
}
