//! Slicer preset history tables: config folders, presets, their versions
//! and alerts (slicer presets design §6, §7).

use std::path::PathBuf;

use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::db::Db;
use crate::error::Result;
use crate::ids::{PresetAlertId, PresetId, PresetRootId, PresetVersionId};
use crate::presets::{PresetKind, PresetMeta, Slicer};

/// How a config folder came to be watched.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RootOrigin {
    Detected,
    User,
}

impl RootOrigin {
    fn as_str(self) -> &'static str {
        match self {
            RootOrigin::Detected => "detected",
            RootOrigin::User => "user",
        }
    }
}

/// A slicer config folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootRow {
    pub id: PresetRootId,
    pub slicer: Slicer,
    pub path: PathBuf,
    pub added_by: RootOrigin,
    pub enabled: bool,
    pub gone_since: Option<i64>,
}

/// Where a preset lives inside a config folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PresetKey {
    pub root: PresetRootId,
    pub account: String,
    pub kind: PresetKind,
    /// Inside the kind folder, `/`-separated, without `.json`.
    pub rel_path: String,
}

/// A preset as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetRow {
    pub id: PresetId,
    pub key: PresetKey,
    pub name: String,
    pub inherits: Option<String>,
    pub first_seen: i64,
    pub last_seen: i64,
    pub deleted_at: Option<i64>,
    pub file_size: i64,
    pub file_mtime: i64,
}

/// Where a version came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VersionSource {
    Capture,
    Restore,
}

impl VersionSource {
    fn as_str(self) -> &'static str {
        match self {
            VersionSource::Capture => "capture",
            VersionSource::Restore => "restore",
        }
    }
}

/// One stored version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionRow {
    pub id: PresetVersionId,
    pub preset: PresetId,
    pub seen_at: i64,
    pub json_hash: String,
    pub info_hash: Option<String>,
    pub json_size: i64,
    pub source: VersionSource,
}

/// A preset file as read now.
#[derive(Clone, Debug)]
pub struct NewVersion<'a> {
    pub key: &'a PresetKey,
    pub meta: &'a PresetMeta,
    pub json_hash: &'a str,
    pub info_hash: Option<&'a str>,
    pub json_size: i64,
    pub file_size: i64,
    pub file_mtime: i64,
    pub source: VersionSource,
    pub now: i64,
}

/// What the Presets page lists.
#[derive(Clone, Debug, Default)]
pub struct PresetFilter {
    pub slicer: Option<Slicer>,
    pub kind: Option<PresetKind>,
    /// `Some(true)`: only deleted; `Some(false)`: only present.
    pub deleted: Option<bool>,
    /// Matched against the name, ignoring case.
    pub search: String,
    pub ids: Option<Vec<PresetId>>,
}

/// One row of the Presets page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetListRow {
    pub id: PresetId,
    pub slicer: Slicer,
    pub root: PresetRootId,
    pub root_path: PathBuf,
    pub account: String,
    pub kind: PresetKind,
    pub rel_path: String,
    pub name: String,
    pub inherits: Option<String>,
    /// When its newest version was seen.
    pub last_changed: i64,
    pub versions: i64,
    pub deleted_at: Option<i64>,
}

/// The kind of a preset alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertKind {
    /// Several presets of one account were deleted at once.
    Deleted,
    /// The slicer moved to another account folder and left presets behind.
    LeftBehind,
    /// A detected config folder disappeared.
    RootGone,
}

impl AlertKind {
    fn as_str(self) -> &'static str {
        match self {
            AlertKind::Deleted => "deleted",
            AlertKind::LeftBehind => "left_behind",
            AlertKind::RootGone => "root_gone",
        }
    }

    fn parse(s: &str) -> AlertKind {
        match s {
            "left_behind" => AlertKind::LeftBehind,
            "root_gone" => AlertKind::RootGone,
            _ => AlertKind::Deleted,
        }
    }
}

/// A preset alert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlertRow {
    pub id: PresetAlertId,
    pub kind: AlertKind,
    pub root: PresetRootId,
    pub from_account: Option<String>,
    pub to_account: Option<String>,
    pub presets: Vec<PresetId>,
    pub raised_at: i64,
    pub closed_at: Option<i64>,
}

/// A folder path as stored: separators made uniform (on Windows `/` and
/// `\` both separate), so one folder is always one row.
fn path_text(path: &std::path::Path) -> String {
    path.components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .into_owned()
}

fn root_from(r: &SqliteRow) -> Result<RootRow> {
    let slicer: String = r.try_get("slicer")?;
    let added: String = r.try_get("added_by")?;
    let path: String = r.try_get("path")?;
    Ok(RootRow {
        id: r.try_get("id")?,
        slicer: Slicer::parse(&slicer).unwrap_or(Slicer::BambuStudio),
        path: PathBuf::from(path),
        added_by: if added == "user" {
            RootOrigin::User
        } else {
            RootOrigin::Detected
        },
        enabled: r.try_get("enabled")?,
        gone_since: r.try_get("gone_since")?,
    })
}

fn preset_from(r: &SqliteRow) -> Result<PresetRow> {
    let kind: String = r.try_get("kind")?;
    Ok(PresetRow {
        id: r.try_get("id")?,
        key: PresetKey {
            root: r.try_get("root_id")?,
            account: r.try_get("account")?,
            kind: PresetKind::parse(&kind).unwrap_or(PresetKind::Process),
            rel_path: r.try_get("rel_path")?,
        },
        name: r.try_get("name")?,
        inherits: r.try_get("inherits")?,
        first_seen: r.try_get("first_seen")?,
        last_seen: r.try_get("last_seen")?,
        deleted_at: r.try_get("deleted_at")?,
        file_size: r.try_get("file_size")?,
        file_mtime: r.try_get("file_mtime")?,
    })
}

fn version_from(r: &SqliteRow) -> Result<VersionRow> {
    let source: String = r.try_get("source")?;
    Ok(VersionRow {
        id: r.try_get("id")?,
        preset: r.try_get("preset_id")?,
        seen_at: r.try_get("seen_at")?,
        json_hash: r.try_get("json_hash")?,
        info_hash: r.try_get("info_hash")?,
        json_size: r.try_get("json_size")?,
        source: if source == "restore" {
            VersionSource::Restore
        } else {
            VersionSource::Capture
        },
    })
}

fn alert_from(r: &SqliteRow) -> Result<AlertRow> {
    let kind: String = r.try_get("kind")?;
    let presets: String = r.try_get("presets")?;
    let ids: Vec<uuid::Uuid> = serde_json::from_str(&presets).unwrap_or_default();
    Ok(AlertRow {
        id: r.try_get("id")?,
        kind: AlertKind::parse(&kind),
        root: r.try_get("root_id")?,
        from_account: r.try_get("from_account")?,
        to_account: r.try_get("to_account")?,
        presets: ids.into_iter().map(PresetId).collect(),
        raised_at: r.try_get("raised_at")?,
        closed_at: r.try_get("closed_at")?,
    })
}

impl Db {
    /// Adds a config folder, or returns the one at `path`.
    pub async fn upsert_preset_root(
        &self,
        slicer: Slicer,
        path: &std::path::Path,
        added_by: RootOrigin,
    ) -> Result<RootRow> {
        let p = path_text(path);
        sqlx::query(
            "INSERT INTO preset_roots (id, slicer, path, added_by) VALUES (?, ?, ?, ?)
             ON CONFLICT(path) DO NOTHING",
        )
        .bind(PresetRootId::new())
        .bind(slicer.as_str())
        .bind(&p)
        .bind(added_by.as_str())
        .execute(self.writer())
        .await?;
        let row = sqlx::query(
            "SELECT id, slicer, path, added_by, enabled, gone_since FROM preset_roots
             WHERE path = ?",
        )
        .bind(&p)
        .fetch_one(self.writer())
        .await?;
        root_from(&row)
    }

    /// Every config folder.
    pub async fn preset_roots(&self) -> Result<Vec<RootRow>> {
        sqlx::query(
            "SELECT id, slicer, path, added_by, enabled, gone_since FROM preset_roots
             ORDER BY slicer, path",
        )
        .fetch_all(self.reader())
        .await?
        .iter()
        .map(root_from)
        .collect()
    }

    pub async fn set_preset_root_enabled(&self, id: PresetRootId, on: bool) -> Result<()> {
        sqlx::query("UPDATE preset_roots SET enabled = ? WHERE id = ?")
            .bind(on)
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    pub async fn set_preset_root_gone(&self, id: PresetRootId, since: Option<i64>) -> Result<()> {
        sqlx::query("UPDATE preset_roots SET gone_since = ? WHERE id = ?")
            .bind(since)
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Forgets a config folder and its history.
    pub async fn delete_preset_root(&self, id: PresetRootId) -> Result<()> {
        sqlx::query("DELETE FROM preset_roots WHERE id = ?")
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Moves a config folder's history to `path` (a new computer).
    pub async fn repoint_preset_root(
        &self,
        id: PresetRootId,
        path: &std::path::Path,
    ) -> Result<()> {
        sqlx::query("UPDATE preset_roots SET path = ? WHERE id = ?")
            .bind(path_text(path))
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }

    /// Every preset of one config folder.
    pub async fn presets_of(&self, root: PresetRootId) -> Result<Vec<PresetRow>> {
        sqlx::query(
            "SELECT id, root_id, account, kind, rel_path, name, inherits, first_seen,
             last_seen, deleted_at, file_size, file_mtime
             FROM presets WHERE root_id = ?",
        )
        .bind(root)
        .fetch_all(self.writer())
        .await?
        .iter()
        .map(preset_from)
        .collect()
    }

    pub async fn preset(&self, id: PresetId) -> Result<Option<PresetRow>> {
        sqlx::query(
            "SELECT id, root_id, account, kind, rel_path, name, inherits, first_seen,
             last_seen, deleted_at, file_size, file_mtime
             FROM presets WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.writer())
        .await?
        .as_ref()
        .map(preset_from)
        .transpose()
    }

    /// Stores what a preset file holds now: adds the preset if new, keeps
    /// its name, size, time and last-seen current, clears a deleted mark,
    /// and adds a version unless the newest one has the same hashes.
    /// Returns the preset and the new version, if any.
    pub async fn record_preset_version(
        &self,
        v: &NewVersion<'_>,
    ) -> Result<(PresetId, Option<PresetVersionId>)> {
        let mut tx = self.writer().begin().await?;
        sqlx::query(
            "INSERT INTO presets (id, root_id, account, kind, rel_path, name, inherits,
               first_seen, last_seen, file_size, file_mtime)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(root_id, account, kind, rel_path) DO UPDATE SET
               name = excluded.name, inherits = excluded.inherits,
               last_seen = excluded.last_seen, deleted_at = NULL,
               file_size = excluded.file_size, file_mtime = excluded.file_mtime",
        )
        .bind(PresetId::new())
        .bind(v.key.root)
        .bind(&v.key.account)
        .bind(v.key.kind.dir())
        .bind(&v.key.rel_path)
        .bind(&v.meta.name)
        .bind(&v.meta.inherits)
        .bind(v.now)
        .bind(v.now)
        .bind(v.file_size)
        .bind(v.file_mtime)
        .execute(&mut *tx)
        .await?;
        let id: PresetId = sqlx::query_scalar(
            "SELECT id FROM presets WHERE root_id = ? AND account = ? AND kind = ? AND rel_path = ?",
        )
        .bind(v.key.root)
        .bind(&v.key.account)
        .bind(v.key.kind.dir())
        .bind(&v.key.rel_path)
        .fetch_one(&mut *tx)
        .await?;
        let newest: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT json_hash, info_hash FROM preset_versions WHERE preset_id = ?
             ORDER BY seen_at DESC, id DESC LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
        let same = newest.is_some_and(|(j, i)| j == v.json_hash && i.as_deref() == v.info_hash);
        let version = if same {
            None
        } else {
            let vid = PresetVersionId::new();
            sqlx::query(
                "INSERT INTO preset_versions (id, preset_id, seen_at, json_hash, info_hash,
                   json_size, source) VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(vid)
            .bind(id)
            .bind(v.now)
            .bind(v.json_hash)
            .bind(v.info_hash)
            .bind(v.json_size)
            .bind(v.source.as_str())
            .execute(&mut *tx)
            .await?;
            Some(vid)
        };
        tx.commit().await?;
        Ok((id, version))
    }

    /// Marks presets as seen now (their file didn't change).
    pub async fn mark_presets_seen(&self, ids: &[PresetId], now: i64) -> Result<()> {
        let mut tx = self.writer().begin().await?;
        for id in ids {
            sqlx::query("UPDATE presets SET last_seen = ?, deleted_at = NULL WHERE id = ?")
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Marks presets deleted at `now` (ones already marked keep their time).
    pub async fn mark_presets_deleted(&self, ids: &[PresetId], now: i64) -> Result<()> {
        let mut tx = self.writer().begin().await?;
        for id in ids {
            sqlx::query("UPDATE presets SET deleted_at = ? WHERE id = ? AND deleted_at IS NULL")
                .bind(now)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Every version of a preset, oldest first.
    pub async fn preset_versions(&self, preset: PresetId) -> Result<Vec<VersionRow>> {
        sqlx::query(
            "SELECT id, preset_id, seen_at, json_hash, info_hash, json_size, source
             FROM preset_versions WHERE preset_id = ? ORDER BY seen_at, id",
        )
        .bind(preset)
        .fetch_all(self.writer())
        .await?
        .iter()
        .map(version_from)
        .collect()
    }

    pub async fn preset_version(&self, id: PresetVersionId) -> Result<Option<VersionRow>> {
        sqlx::query(
            "SELECT id, preset_id, seen_at, json_hash, info_hash, json_size, source
             FROM preset_versions WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(self.writer())
        .await?
        .as_ref()
        .map(version_from)
        .transpose()
    }

    pub async fn drop_preset_versions(&self, ids: &[PresetVersionId]) -> Result<()> {
        let mut tx = self.writer().begin().await?;
        for id in ids {
            sqlx::query("DELETE FROM preset_versions WHERE id = ?")
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Every blob hash a version still points to.
    pub async fn preset_blob_hashes(&self) -> Result<std::collections::HashSet<String>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT json_hash FROM preset_versions
             UNION SELECT info_hash FROM preset_versions WHERE info_hash IS NOT NULL",
        )
        .fetch_all(self.writer())
        .await?;
        Ok(rows.into_iter().collect())
    }

    /// The presets the Presets page shows, by slicer, account, kind, name.
    pub async fn list_presets(&self, f: &PresetFilter) -> Result<Vec<PresetListRow>> {
        let rows = sqlx::query(
            "SELECT p.id, r.slicer, p.root_id, r.path, p.account, p.kind, p.rel_path, p.name,
                    p.inherits, p.deleted_at,
                    (SELECT max(seen_at) FROM preset_versions v WHERE v.preset_id = p.id) AS last_changed,
                    (SELECT count(*) FROM preset_versions v WHERE v.preset_id = p.id) AS versions
             FROM presets p JOIN preset_roots r ON r.id = p.root_id
             WHERE (?1 IS NULL OR r.slicer = ?1)
               AND (?2 IS NULL OR p.kind = ?2)
               AND (?3 IS NULL OR (?3 = 1 AND p.deleted_at IS NOT NULL)
                                OR (?3 = 0 AND p.deleted_at IS NULL))
               AND (?4 = '' OR instr(lower(p.name), lower(?4)) > 0)
             ORDER BY r.slicer, p.account, p.kind, p.name COLLATE NOCASE",
        )
        .bind(f.slicer.map(Slicer::as_str))
        .bind(f.kind.map(PresetKind::dir))
        .bind(f.deleted)
        .bind(f.search.trim())
        .fetch_all(self.reader())
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: PresetId = r.try_get("id")?;
            if f.ids.as_ref().is_some_and(|ids| !ids.contains(&id)) {
                continue;
            }
            let slicer: String = r.try_get("slicer")?;
            let kind: String = r.try_get("kind")?;
            let path: String = r.try_get("path")?;
            out.push(PresetListRow {
                id,
                slicer: Slicer::parse(&slicer).unwrap_or(Slicer::BambuStudio),
                root: r.try_get("root_id")?,
                root_path: PathBuf::from(path),
                account: r.try_get("account")?,
                kind: PresetKind::parse(&kind).unwrap_or(PresetKind::Process),
                rel_path: r.try_get("rel_path")?,
                name: r.try_get("name")?,
                inherits: r.try_get("inherits")?,
                last_changed: r.try_get::<Option<i64>, _>("last_changed")?.unwrap_or(0),
                versions: r.try_get("versions")?,
                deleted_at: r.try_get("deleted_at")?,
            });
        }
        Ok(out)
    }

    pub async fn open_preset_alert(
        &self,
        kind: AlertKind,
        root: PresetRootId,
        from: Option<&str>,
        to: Option<&str>,
        presets: &[PresetId],
        now: i64,
    ) -> Result<AlertRow> {
        let alert = AlertRow {
            id: PresetAlertId::new(),
            kind,
            root,
            from_account: from.map(str::to_owned),
            to_account: to.map(str::to_owned),
            presets: presets.to_vec(),
            raised_at: now,
            closed_at: None,
        };
        let ids: Vec<uuid::Uuid> = presets.iter().map(|p| p.0).collect();
        sqlx::query(
            "INSERT INTO preset_alerts (id, kind, root_id, from_account, to_account, presets,
               raised_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(alert.id)
        .bind(kind.as_str())
        .bind(root)
        .bind(from)
        .bind(to)
        .bind(serde_json::to_string(&ids).unwrap_or_else(|_| "[]".into()))
        .bind(now)
        .execute(self.writer())
        .await?;
        Ok(alert)
    }

    /// Alerts not yet closed, oldest first.
    pub async fn open_preset_alerts(&self) -> Result<Vec<AlertRow>> {
        sqlx::query(
            "SELECT id, kind, root_id, from_account, to_account, presets, raised_at, closed_at
             FROM preset_alerts WHERE closed_at IS NULL ORDER BY raised_at, id",
        )
        .fetch_all(self.writer())
        .await?
        .iter()
        .map(alert_from)
        .collect()
    }

    /// Every alert of a config folder, closed ones too.
    pub async fn preset_alerts_of(&self, root: PresetRootId) -> Result<Vec<AlertRow>> {
        sqlx::query(
            "SELECT id, kind, root_id, from_account, to_account, presets, raised_at, closed_at
             FROM preset_alerts WHERE root_id = ? ORDER BY raised_at, id",
        )
        .bind(root)
        .fetch_all(self.writer())
        .await?
        .iter()
        .map(alert_from)
        .collect()
    }

    pub async fn close_preset_alert(&self, id: PresetAlertId, now: i64) -> Result<()> {
        sqlx::query("UPDATE preset_alerts SET closed_at = ? WHERE id = ? AND closed_at IS NULL")
            .bind(now)
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).await.unwrap();
        (dir, db)
    }

    fn meta(name: &str) -> PresetMeta {
        PresetMeta {
            name: name.into(),
            inherits: Some("Base".into()),
        }
    }

    #[tokio::test]
    async fn db_records_versions_only_on_change() {
        let (_d, db) = db().await;
        let root = db
            .upsert_preset_root(
                Slicer::BambuStudio,
                std::path::Path::new("/c/B"),
                RootOrigin::Detected,
            )
            .await
            .unwrap();
        let again = db
            .upsert_preset_root(
                Slicer::BambuStudio,
                std::path::Path::new("/c/B"),
                RootOrigin::Detected,
            )
            .await
            .unwrap();
        assert_eq!(root.id, again.id);
        let key = PresetKey {
            root: root.id,
            account: "default".into(),
            kind: PresetKind::Filament,
            rel_path: "My PLA".into(),
        };
        let m = meta("My PLA");
        let v = |json: &'static str, info: Option<&'static str>, now| NewVersion {
            key: &key,
            meta: &m,
            json_hash: json,
            info_hash: info,
            json_size: 10,
            file_size: 10,
            file_mtime: now,
            source: VersionSource::Capture,
            now,
        };
        let (id, first) = db
            .record_preset_version(&v("h1", Some("i1"), 1))
            .await
            .unwrap();
        assert!(first.is_some());
        let (id2, same) = db
            .record_preset_version(&v("h1", Some("i1"), 2))
            .await
            .unwrap();
        assert_eq!(id, id2);
        assert!(same.is_none(), "identical content adds no version");
        let (_, info_changed) = db
            .record_preset_version(&v("h1", Some("i2"), 3))
            .await
            .unwrap();
        assert!(info_changed.is_some());
        assert_eq!(db.preset_versions(id).await.unwrap().len(), 2);
        assert_eq!(db.preset(id).await.unwrap().unwrap().last_seen, 3);

        db.mark_presets_deleted(&[id], 4).await.unwrap();
        let deleted = db
            .list_presets(&PresetFilter {
                deleted: Some(true),
                ..PresetFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].versions, 2);
        assert_eq!(deleted[0].last_changed, 3);
        assert_eq!(deleted[0].slicer, Slicer::BambuStudio);
        let present = db
            .list_presets(&PresetFilter {
                deleted: Some(false),
                ..PresetFilter::default()
            })
            .await
            .unwrap();
        assert!(present.is_empty());
        // Seen again: no longer deleted.
        db.record_preset_version(&v("h1", Some("i2"), 5))
            .await
            .unwrap();
        assert_eq!(db.preset(id).await.unwrap().unwrap().deleted_at, None);
        assert_eq!(
            db.preset_blob_hashes().await.unwrap(),
            ["h1", "i1", "i2"].into_iter().map(String::from).collect()
        );
    }

    #[tokio::test]
    async fn list_filters_by_kind_and_search() {
        let (_d, db) = db().await;
        let root = db
            .upsert_preset_root(
                Slicer::OrcaSlicer,
                std::path::Path::new("/c/O"),
                RootOrigin::User,
            )
            .await
            .unwrap();
        for (kind, name) in [
            (PresetKind::Filament, "PETG fast"),
            (PresetKind::Process, "0.2 fine"),
        ] {
            let key = PresetKey {
                root: root.id,
                account: "default".into(),
                kind,
                rel_path: name.into(),
            };
            let m = meta(name);
            db.record_preset_version(&NewVersion {
                key: &key,
                meta: &m,
                json_hash: name,
                info_hash: None,
                json_size: 1,
                file_size: 1,
                file_mtime: 1,
                source: VersionSource::Capture,
                now: 1,
            })
            .await
            .unwrap();
        }
        let f = |kind, search: &str| PresetFilter {
            kind,
            search: search.into(),
            ..PresetFilter::default()
        };
        assert_eq!(
            db.list_presets(&f(Some(PresetKind::Process), ""))
                .await
                .unwrap()
                .len(),
            1
        );
        let hit = db.list_presets(&f(None, "petg")).await.unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].name, "PETG fast");
        assert_eq!(hit[0].root_path, PathBuf::from("/c/O"));
        let roots = db.preset_roots().await.unwrap();
        assert_eq!(roots[0].added_by, RootOrigin::User);
    }

    #[tokio::test]
    async fn alerts_open_and_close() {
        let (_d, db) = db().await;
        let root = db
            .upsert_preset_root(
                Slicer::BambuStudio,
                std::path::Path::new("/c/B"),
                RootOrigin::Detected,
            )
            .await
            .unwrap();
        let ids = [PresetId::new(), PresetId::new()];
        let a = db
            .open_preset_alert(
                AlertKind::LeftBehind,
                root.id,
                Some("default"),
                Some("123"),
                &ids,
                7,
            )
            .await
            .unwrap();
        let open = db.open_preset_alerts().await.unwrap();
        assert_eq!(open, vec![a.clone()]);
        assert_eq!(open[0].presets, ids.to_vec());
        db.close_preset_alert(a.id, 8).await.unwrap();
        assert!(db.open_preset_alerts().await.unwrap().is_empty());
        db.repoint_preset_root(root.id, std::path::Path::new("/n/B"))
            .await
            .unwrap();
        db.set_preset_root_gone(root.id, Some(9)).await.unwrap();
        let r = &db.preset_roots().await.unwrap()[0];
        assert_eq!(
            (r.path.clone(), r.gone_since),
            (PathBuf::from("/n/B"), Some(9))
        );
    }
}
