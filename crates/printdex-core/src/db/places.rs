//! Places: where backups and sync data go (migration 0027).
//!
//! `places` owns the address and whether the place is encrypted.
//! `backup_targets` (same id as its place) and `sync_spaces` hold copies,
//! which only [`Db::update_place`] changes, together with the original.
//!
//! Runtime-checked queries, like `db::sync`.

use sqlx::Row;

use crate::db::{Db, SpaceKind};
use crate::error::Result;
use crate::ids::LibraryId;
use crate::time::now_ms;

/// A place as stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaceRow {
    pub id: i64,
    pub kind: SpaceKind,
    /// The target as JSON (target places).
    pub target: Option<String>,
    pub library_id: Option<LibraryId>,
    pub encrypted: bool,
}

fn place_row(r: &sqlx::sqlite::SqliteRow) -> PlaceRow {
    PlaceRow {
        id: r.get("id"),
        kind: SpaceKind::parse(r.get::<String, _>("kind").as_str()),
        target: r.get("target"),
        library_id: r.get("library_id"),
        encrypted: r.get::<i64, _>("encrypted") != 0,
    }
}

impl Db {
    pub(crate) async fn places(&self) -> Result<Vec<PlaceRow>> {
        let rows = sqlx::query("SELECT * FROM places ORDER BY id")
            .fetch_all(self.writer())
            .await?;
        Ok(rows.iter().map(place_row).collect())
    }

    pub(crate) async fn place(&self, id: i64) -> Result<Option<PlaceRow>> {
        let row = sqlx::query("SELECT * FROM places WHERE id = ?")
            .bind(id)
            .fetch_optional(self.writer())
            .await?;
        Ok(row.as_ref().map(place_row))
    }

    pub(crate) async fn insert_place(
        &self,
        target: Option<&str>,
        library: Option<LibraryId>,
        encrypted: bool,
    ) -> Result<i64> {
        let kind = if library.is_some() {
            SpaceKind::Library
        } else {
            SpaceKind::Target
        };
        Ok(sqlx::query(
            "INSERT INTO places (kind, target, library_id, encrypted, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(kind.as_str())
        .bind(target)
        .bind(library)
        .bind(encrypted)
        .bind(now_ms())
        .execute(self.writer())
        .await?
        .last_insert_rowid())
    }

    /// Changes a target place's address and name, here and in the backup
    /// target and space that use it.
    pub(crate) async fn update_place(
        &self,
        id: i64,
        kind: &str,
        target: &str,
        name: &str,
    ) -> Result<()> {
        let mut tx = self.begin_write().await?;
        sqlx::query("UPDATE places SET target = ? WHERE id = ?")
            .bind(target)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE backup_targets SET kind = ?, settings = ? WHERE id = ?")
            .bind(kind)
            .bind(target)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE sync_spaces SET target = ?, name = ? WHERE place_id = ?")
            .bind(target)
            .bind(name)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Notes whether a place has a passphrase, for both jobs.
    pub(crate) async fn set_place_encrypted(&self, id: i64, encrypted: bool) -> Result<()> {
        let mut tx = self.begin_write().await?;
        for sql in [
            "UPDATE places SET encrypted = ? WHERE id = ?",
            "UPDATE backup_targets SET encrypted = ? WHERE id = ?",
            "UPDATE sync_spaces SET encrypted = ? WHERE place_id = ?",
        ] {
            sqlx::query(sql)
                .bind(encrypted)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Forgets a place with its backup target and space.
    pub(crate) async fn delete_place(&self, id: i64) -> Result<()> {
        let mut tx = self.begin_write().await?;
        // Safe because the user removed this place; its files stay there.
        sqlx::query("DELETE FROM backup_targets WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM places WHERE id = ?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Gives place `to` the space of place `from`, and forgets `from`.
    pub(crate) async fn join_places(&self, from: i64, to: i64) -> Result<()> {
        let mut tx = self.begin_write().await?;
        sqlx::query("UPDATE sync_spaces SET place_id = ? WHERE place_id = ?")
            .bind(to)
            .bind(from)
            .execute(&mut *tx)
            .await?;
        // Safe because everything that used this place now uses `to`.
        sqlx::query("DELETE FROM places WHERE id = ?")
            .bind(from)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The Sync switch of a space.
    pub(crate) async fn set_space_active(&self, id: i64, active: bool) -> Result<()> {
        sqlx::query("UPDATE sync_spaces SET active = ? WHERE id = ?")
            .bind(active)
            .bind(id)
            .execute(self.writer())
            .await?;
        Ok(())
    }
}
