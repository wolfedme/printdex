//! Paths a scan skipped, kept so the app can list them.

use crate::db::Db;
use crate::error::Result;
use crate::ids::LibraryId;
use crate::walk::SkipReason;

/// A path a scan could not index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedFile {
    /// Lossy display form, relative to the library root, `/`-separated.
    pub path: String,
    pub reason: SkipReason,
}

impl Db {
    /// Replaces the skipped paths of `lib`: all of them for a full scan
    /// (`subtrees` is `None`), else only those at or under `subtrees`
    /// (relative folders or files, `""` for the whole library).
    pub(crate) async fn replace_skips(
        &self,
        lib: LibraryId,
        subtrees: Option<&[String]>,
        skips: &[SkippedFile],
    ) -> Result<()> {
        let mut tx = self.writer().begin().await?;
        for s in subtrees.unwrap_or(&[String::new()]) {
            if s.is_empty() {
                sqlx::query!("DELETE FROM scan_skips WHERE library_id = ?", lib)
                    .execute(&mut *tx)
                    .await?;
            } else {
                // '0' sorts right after '/'.
                let (lo, hi) = (format!("{s}/"), format!("{s}0"));
                sqlx::query!(
                    "DELETE FROM scan_skips
                     WHERE library_id = ? AND (path = ? OR (path >= ? AND path < ?))",
                    lib,
                    s,
                    lo,
                    hi
                )
                .execute(&mut *tx)
                .await?;
            }
        }
        for s in skips {
            let reason = s.reason.as_str();
            sqlx::query!(
                "INSERT OR REPLACE INTO scan_skips (library_id, path, reason) VALUES (?, ?, ?)",
                lib,
                s.path,
                reason
            )
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// How many paths the last scans skipped in `lib`, and the first
    /// `limit` of them by path.
    pub async fn skipped_files(
        &self,
        lib: LibraryId,
        limit: u32,
    ) -> Result<(u64, Vec<SkippedFile>)> {
        let total =
            sqlx::query_scalar!("SELECT count(*) FROM scan_skips WHERE library_id = ?", lib)
                .fetch_one(self.reader())
                .await?;
        let limit = i64::from(limit);
        let rows = sqlx::query!(
            "SELECT path, reason FROM scan_skips WHERE library_id = ? ORDER BY path LIMIT ?",
            lib,
            limit
        )
        .fetch_all(self.reader())
        .await?;
        let list = rows
            .into_iter()
            .map(|r| SkippedFile {
                path: r.path,
                reason: SkipReason::from_db(&r.reason),
            })
            .collect();
        Ok((u64::try_from(total).unwrap_or(0), list))
    }
}
