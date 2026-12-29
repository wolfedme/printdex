//! The one-time merge of "fake" sliced models (slicer prefill spec §5.1).
//!
//! Older versions made a single-file model of every Bambu `.gcode.3mf`
//! export. Grouping now attaches such a file to the model it belongs to, so
//! on the first full scan after the upgrade each fake model hands its user
//! data to that model and goes away (its catalogue number retired, as for
//! any removed model). A fake model no model takes is kept while it holds
//! user data, and the scan keeps it present while its file is there.

use std::collections::HashMap;

use sqlx::{Row, SqliteConnection};

use crate::db::Db;
use crate::error::Result;
use crate::filament::Filament;
use crate::grouping::{ModelGroup, ModelKind};
use crate::ids::{FilamentId, LibraryId, ModelId};
use crate::model_data::{Material, Recipe, TEXT_MAX_BYTES};
use crate::time::now_ms;
use crate::walk::FileEntry;

/// What [`Db::merge_fake_sliced_models`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeReport {
    /// Fake models whose data moved to the model their file joins.
    pub merged: u32,
    /// Fake models kept for their user data: no model takes them, or
    /// their notes would not fit the target's.
    pub kept: u32,
    /// Missing single-file models whose file is now a part of a folder
    /// model (a folder that held a `.gcode.3mf` was split into single-file
    /// models before): their data moved to the folder model.
    pub folded: u32,
    /// Models removed (merged, folded, or fake with nothing to keep):
    /// their sidecars go to the trash.
    pub removed: Vec<RemovedFake>,
    /// Models that took data: their sidecars are owed a rewrite.
    pub targets: Vec<ModelId>,
}

/// A model [`Db::merge_fake_sliced_models`] removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemovedFake {
    pub id: ModelId,
    pub name: String,
    /// The model's file path, relative to the library.
    pub rel_path: String,
}

/// Whether a single-file model at `rel_path` is one an older version made
/// of a sliced export (`.gcode.3mf`, any ASCII case).
pub(crate) fn is_fake_sliced_path(rel_path: &str) -> bool {
    let n = rel_path.len();
    n > ".gcode.3mf".len()
        && rel_path
            .get(n - ".gcode.3mf".len()..)
            .is_some_and(|ext| ext.eq_ignore_ascii_case(".gcode.3mf"))
}

impl Db {
    /// Whether library `lib` has had its fake sliced models merged.
    pub async fn sliced_merge_done(&self, lib: LibraryId) -> Result<bool> {
        let done: Option<i64> =
            sqlx::query_scalar("SELECT sliced_merge_done FROM libraries WHERE id = ?")
                .bind(lib)
                .fetch_optional(self.writer())
                .await?;
        Ok(done.unwrap_or(1) != 0)
    }

    /// Moves the user data of every fake sliced model of `lib` (a
    /// single-file model at a `.gcode.3mf` with no other part, present or
    /// missing) to the model whose `sliced` files in `groups` hold its
    /// file, then removes it; one transaction per fake model. A fake model
    /// no group takes is kept when it holds user data and removed when it
    /// holds none, and so is one whose notes would not fit the target's
    /// ([`TEXT_MAX_BYTES`]): it stays present. Before the fake models,
    /// each missing single-file model whose file is now a part of a folder
    /// model holding a sliced file is folded into that model the same way
    /// (lowest number first); a folder model new since that model went
    /// missing takes over its catalogue number. `groups` and `files` are a
    /// full scan's grouping; the target models must already be written
    /// (run after `apply_scan`).
    ///
    /// Marks the library's merge done only when the scan read `whole` the
    /// library (every path that held a model's file). A folder it could
    /// not read has no groups, so nothing under it was merged or folded:
    /// the merge stays pending (and with it the scan's single-file →
    /// folder carry-over) for the next full scan. What this pass merged is
    /// gone by then, so that scan only does the rest.
    pub async fn merge_fake_sliced_models(
        &self,
        lib: LibraryId,
        groups: &[ModelGroup<'_>],
        files: &[FileEntry],
        whole: bool,
    ) -> Result<MergeReport> {
        // User data as `purge_missing` and file actions count it, plus a
        // star and a queue entry.
        let rows = sqlx::query(
            "SELECT m.id, m.rel_path, m.name, (
               m.notes != '' OR m.source_url IS NOT NULL OR m.favourite != 0
               OR EXISTS (SELECT 1 FROM model_tags t WHERE t.model_id = m.id)
               OR EXISTS (SELECT 1 FROM collection_models c WHERE c.model_id = m.id)
               OR EXISTS (SELECT 1 FROM recipes r WHERE r.model_id = m.id)
               OR EXISTS (SELECT 1 FROM attempts a WHERE a.model_id = m.id)
               OR EXISTS (SELECT 1 FROM queue_entries q WHERE q.model_id = m.id)
             ) AS has_data
             FROM models m
             WHERE m.library_id = ? AND m.kind = 'file'
               AND lower(m.rel_path) LIKE '%.gcode.3mf'
               AND NOT EXISTS (SELECT 1 FROM parts p WHERE p.model_id = m.id
                               AND lower(p.rel_path) NOT LIKE '%.gcode.3mf')
             ORDER BY m.rel_path",
        )
        .bind(lib)
        .fetch_all(self.writer())
        .await?;
        let mut fakes = Vec::with_capacity(rows.len());
        for r in &rows {
            let rel_path: String = r.try_get("rel_path")?;
            if is_fake_sliced_path(&rel_path) {
                fakes.push(Donor {
                    id: r.try_get("id")?,
                    name: r.try_get("name")?,
                    rel_path,
                    has_data: r.try_get::<bool, _>("has_data")?,
                });
            }
        }

        // The model each sliced file now joins, by the file's path.
        let mut joins: HashMap<&str, &str> = HashMap::new();
        for g in groups {
            for f in g.sliced.iter().filter_map(|&i| files.get(i)) {
                // A kept fake model holds its own file; it doesn't join itself.
                if f.rel_path != g.rel_path.as_ref() {
                    joins.insert(f.rel_path.as_str(), g.rel_path.as_ref());
                }
            }
        }

        let mut report = MergeReport::default();
        // Real models first, so their numbers are the ones kept.
        self.fold_split_models(lib, groups, files, &mut report)
            .await?;
        for fake in fakes {
            let target = match joins.get(fake.rel_path.as_str()) {
                Some(path) => self.present_model_at(lib, path).await?,
                None => None,
            };
            match target {
                Some(target) if target != fake.id => {
                    let mut tx = self.begin_write().await?;
                    if !move_user_data(&mut tx, &fake, target).await? {
                        // Rolled back: kept present, holding its file
                        // (`keep_fake_models`), so nothing is cut.
                        tx.rollback().await?;
                        tracing::warn!(
                            path = %fake.rel_path,
                            "kept a model made of a sliced file: its notes don't fit the model it joins"
                        );
                        sqlx::query("UPDATE models SET missing_since = NULL WHERE id = ?")
                            .bind(fake.id)
                            .execute(self.writer())
                            .await?;
                        report.kept += 1;
                        continue;
                    }
                    remove_fake(&mut tx, fake.id).await?;
                    tx.commit().await?;
                    report.merged += 1;
                    report.targets.push(target);
                }
                _ if fake.has_data => {
                    report.kept += 1;
                    continue;
                }
                _ => {
                    let mut tx = self.begin_write().await?;
                    remove_fake(&mut tx, fake.id).await?;
                    tx.commit().await?;
                }
            }
            report.removed.push(RemovedFake {
                id: fake.id,
                name: fake.name,
                rel_path: fake.rel_path,
            });
        }
        if whole {
            sqlx::query("UPDATE libraries SET sliced_merge_done = 1 WHERE id = ?")
                .bind(lib)
                .execute(self.writer())
                .await?;
        }
        Ok(report)
    }

    /// Folds each missing single-file model of `lib` whose file is now a
    /// part of a folder model holding a sliced file into that model (see
    /// [`Db::merge_fake_sliced_models`]). Before the upgrade such a folder
    /// counted its `.gcode.3mf` as a 3MF and was split into single-file
    /// models; the scan carries one over as the folder model when the
    /// files match (`match_moves_with`), and these are the rest.
    async fn fold_split_models(
        &self,
        lib: LibraryId,
        groups: &[ModelGroup<'_>],
        files: &[FileEntry],
        report: &mut MergeReport,
    ) -> Result<()> {
        // Only a folder holding a sliced file was grouped differently
        // before: the sliced file was a 3MF then.
        let mut folder_of: HashMap<&str, &str> = HashMap::new();
        for g in groups {
            if g.kind == ModelKind::Folder && !g.sliced.is_empty() {
                for f in g.parts.iter().filter_map(|&i| files.get(i)) {
                    folder_of.insert(f.rel_path.as_str(), g.rel_path.as_ref());
                }
            }
        }
        if folder_of.is_empty() {
            return Ok(());
        }
        let rows = sqlx::query(
            "SELECT id, rel_path, name, number, missing_since FROM models
             WHERE library_id = ? AND kind = 'file' AND missing_since IS NOT NULL
             ORDER BY number IS NULL, number, rel_path",
        )
        .bind(lib)
        .fetch_all(self.writer())
        .await?;
        for r in &rows {
            let rel_path: String = r.try_get("rel_path")?;
            let Some(folder) = folder_of.get(rel_path.as_str()) else {
                continue;
            };
            if is_fake_sliced_path(&rel_path) {
                continue;
            }
            let Some(target) = self.present_model_at(lib, folder).await? else {
                continue;
            };
            let gone = Donor {
                id: r.try_get("id")?,
                name: r.try_get("name")?,
                rel_path,
                has_data: true,
            };
            let number: Option<i64> = r.try_get("number")?;
            let missing_since: i64 = r.try_get("missing_since")?;
            let mut tx = self.begin_write().await?;
            if !move_user_data(&mut tx, &gone, target).await? {
                // Rolled back: it stays missing with all its data (never
                // purged while it holds some).
                tx.rollback().await?;
                tracing::warn!(
                    path = %gone.rel_path,
                    "left a model's data under Missing: its notes don't fit the folder model it is part of now"
                );
                continue;
            }
            remove_fake(&mut tx, gone.id).await?;
            // The folder model, new since this one went missing, is this
            // one to the user: it keeps the number they know (the lowest,
            // when several were folded in).
            if let Some(number) = number {
                sqlx::query(
                    "UPDATE models SET number = ? WHERE id = ? AND created_at >= ?
                       AND (number IS NULL OR number > ?)",
                )
                .bind(number)
                .bind(target)
                .bind(missing_since)
                .bind(number)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            report.folded += 1;
            report.targets.push(target);
            report.removed.push(RemovedFake {
                id: gone.id,
                name: gone.name,
                rel_path: gone.rel_path,
            });
        }
        Ok(())
    }

    async fn present_model_at(&self, lib: LibraryId, rel_path: &str) -> Result<Option<ModelId>> {
        Ok(sqlx::query_scalar(
            "SELECT id FROM models WHERE library_id = ? AND rel_path = ? AND missing_since IS NULL",
        )
        .bind(lib)
        .bind(rel_path)
        .fetch_optional(self.writer())
        .await?)
    }
}

/// A model whose data moves to another: a fake sliced model, or a
/// single-file model now a part of a folder model.
struct Donor {
    id: ModelId,
    name: String,
    rel_path: String,
    has_data: bool,
}

/// Moves everything the user wrote about `fake` to `target`. Returns false,
/// having written part of it, when the merged notes (the model's or its
/// queue entry's) would be over [`TEXT_MAX_BYTES`]: the caller rolls the
/// transaction back and keeps `fake`.
async fn move_user_data(
    conn: &mut SqliteConnection,
    fake: &Donor,
    target: ModelId,
) -> Result<bool> {
    let now = now_ms();
    // Print attempts keep their ids: their photos (stored by attempt id),
    // spool uses and queue counts come along. Numbers follow the dates.
    sqlx::query("UPDATE attempts SET model_id = ? WHERE model_id = ?")
        .bind(target)
        .bind(fake.id)
        .execute(&mut *conn)
        .await?;
    // Tags and collections: the union; the target keeps its place.
    sqlx::query(
        "INSERT OR IGNORE INTO model_tags (model_id, tag_id, created_at)
         SELECT ?, tag_id, created_at FROM model_tags WHERE model_id = ?",
    )
    .bind(target)
    .bind(fake.id)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO collection_models (collection_id, model_id, position, created_at)
         SELECT collection_id, ?, position, created_at FROM collection_models WHERE model_id = ?",
    )
    .bind(target)
    .bind(fake.id)
    .execute(&mut *conn)
    .await?;
    // The recipe moves only to a target without one; otherwise it becomes
    // a note.
    let target_has_recipe: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM recipes WHERE model_id = ?)")
            .bind(target)
            .fetch_one(&mut *conn)
            .await?;
    let recipe_note = if target_has_recipe {
        match super::prints::load_recipe(conn, fake.id).await? {
            Some(r) => {
                let filament = match r.filament {
                    Some(id) => filament_name(conn, id).await?,
                    None => None,
                };
                Some(recipe_text(&r, filament.as_deref())).filter(|t| !t.is_empty())
            }
            None => None,
        }
    } else {
        sqlx::query("UPDATE recipes SET model_id = ? WHERE model_id = ?")
            .bind(target)
            .bind(fake.id)
            .execute(&mut *conn)
            .await?;
        None
    };
    let row = sqlx::query(
        "SELECT f.notes AS f_notes, f.source_url AS f_source, f.favourite AS f_fav,
                t.notes AS t_notes, t.source_url AS t_source, t.favourite AS t_fav
         FROM models f, models t WHERE f.id = ? AND t.id = ?",
    )
    .bind(fake.id)
    .bind(target)
    .fetch_one(&mut *conn)
    .await?;
    let file_name = fake.rel_path.rsplit('/').next().unwrap_or(&fake.rel_path);
    let Some(notes) = merged_notes(
        &row.try_get::<String, _>("t_notes")?,
        &row.try_get::<String, _>("f_notes")?,
        recipe_note.as_deref(),
        file_name,
    ) else {
        return Ok(false);
    };
    let source: Option<String> = row
        .try_get::<Option<String>, _>("t_source")?
        .or(row.try_get("f_source")?);
    let favourite = row.try_get::<bool, _>("t_fav")? || row.try_get::<bool, _>("f_fav")?;
    // The sidecar rewrite is owed until written (a crash before it is done
    // queues it again at the next open).
    sqlx::query(
        "UPDATE models SET notes = ?, source_url = ?, favourite = ?, data_updated_at = ?,
           sidecar_pending = sidecar_pending
             OR (SELECT sidecar_enabled FROM libraries l WHERE l.id = models.library_id)
         WHERE id = ?",
    )
    .bind(&notes)
    .bind(source)
    .bind(favourite)
    .bind(now)
    .bind(target)
    .execute(&mut *conn)
    .await?;
    if !move_queue_entry(conn, fake.id, target, file_name, now).await? {
        return Ok(false);
    }
    // Edits that lost to another install's stay listed with the model.
    sqlx::query("UPDATE edit_history SET model_id = ? WHERE model_id = ?")
        .bind(target)
        .bind(fake.id)
        .execute(&mut *conn)
        .await?;
    // Sync: the fake model's ids become aliases of the target's, the way a
    // model published under two ids is merged, so a change another install
    // still sends under them lands on the target. `merged` tells sync to
    // republish the target under them once (`Db::alias_leftovers`).
    // The alias points fake -> target here even when the fake's id is the
    // smaller one; other installs, matching by identity, pick the smaller
    // id instead. Both resolve the two ids to the same local model.
    sqlx::query(
        "UPDATE sync_models SET merged = 1, alias_of = coalesce(
           (SELECT min(s.sync_id) FROM sync_models s
            WHERE s.space = sync_models.space AND s.lib_sync_id = sync_models.lib_sync_id
              AND s.model_id = ? AND s.alias_of IS NULL), ?)
         WHERE model_id = ? AND alias_of IS NULL",
    )
    .bind(target)
    .bind(target.0)
    .bind(fake.id)
    .execute(&mut *conn)
    .await?;
    super::organize::refresh_fts(conn, target).await?;
    super::sync::mark_sync_dirty_in(conn, &[target]).await?;
    Ok(true)
}

/// The drawer filament `id`'s name ("Prusament PETG Galaxy Black"), if it
/// is still there.
async fn filament_name(conn: &mut SqliteConnection, id: FilamentId) -> Result<Option<String>> {
    let row = sqlx::query("SELECT brand, name, material FROM filaments WHERE id = ?")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let material: String = row.try_get("material")?;
    let filament = Filament {
        brand: row.try_get("brand")?,
        name: row.try_get("name")?,
        ..Filament::new(Material::parse(&material).unwrap_or(Material::Other(material)))
    };
    Ok(Some(filament.display_name()).filter(|n| !n.is_empty()))
}

/// Moves `fake`'s queue entry to `target`: as it is when the target has
/// none, else the wanted counts add up, the counted prints join, and the
/// fake entry's note (and its parts, when they differ) joins the target
/// entry's note under a "From <file>" line; the target's parts stay.
/// Returns false, having written part of it, when that note would be over
/// [`TEXT_MAX_BYTES`].
async fn move_queue_entry(
    conn: &mut SqliteConnection,
    fake: ModelId,
    target: ModelId,
    file_name: &str,
    now: i64,
) -> Result<bool> {
    let Some(fake_row) =
        sqlx::query("SELECT wanted, parts, note FROM queue_entries WHERE model_id = ?")
            .bind(fake)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(true);
    };
    let fake_wanted: i64 = fake_row.try_get("wanted")?;
    let moved = sqlx::query(
        "INSERT OR IGNORE INTO queue_entries
           (model_id, wanted, position, parts, note, added_at, done_at, updated_at)
         SELECT ?, wanted, position, parts, note, added_at, done_at, ?
         FROM queue_entries WHERE model_id = ?",
    )
    .bind(target)
    .bind(now)
    .bind(fake)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if moved == 0 {
        let (t_parts, t_note): (String, String) =
            sqlx::query_as("SELECT parts, note FROM queue_entries WHERE model_id = ?")
                .bind(target)
                .fetch_one(&mut *conn)
                .await?;
        let parts_line = parts_line(&t_parts, &fake_row.try_get::<String, _>("parts")?);
        let Some(note) = merged_notes(
            &t_note,
            &fake_row.try_get::<String, _>("note")?,
            parts_line.as_deref(),
            file_name,
        ) else {
            return Ok(false);
        };
        let max = i64::from(super::queue::WANTED_MAX);
        sqlx::query(
            "UPDATE queue_entries SET wanted = min(wanted + ?, ?), note = ?, updated_at = ?
             WHERE model_id = ?",
        )
        .bind(fake_wanted)
        .bind(max)
        .bind(&note)
        .bind(now)
        .bind(target)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query(
        "INSERT OR IGNORE INTO queue_counted (model_id, attempt_id)
         SELECT ?, attempt_id FROM queue_counted WHERE model_id = ?",
    )
    .bind(target)
    .bind(fake)
    .execute(&mut *conn)
    .await?;
    // Safe because the entry's counts were copied to the target above.
    sqlx::query("DELETE FROM queue_entries WHERE model_id = ?")
        .bind(fake)
        .execute(&mut *conn)
        .await?;
    if moved == 0 {
        super::queue::reopen(conn, target, now).await?;
        super::queue::settle(conn, target, now).await?;
    }
    Ok(true)
}

/// Removes fake model `id` and its rows, as forgetting a model does. Its
/// catalogue number is retired: the library's counter never goes back.
async fn remove_fake(conn: &mut SqliteConnection, id: ModelId) -> Result<()> {
    // Safe because its user data was moved to the model its file joins, or
    // it held none.
    sqlx::query("DELETE FROM models WHERE id = ?")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    super::organize::drop_unused_tags(conn).await?;
    Ok(())
}

/// The fake queue entry's parts as a note line (`Parts: a.stl, b.stl`,
/// or `Parts: all` for the whole model), when they differ from the
/// target entry's. Both are the stored JSON lists.
fn parts_line(target: &str, fake: &str) -> Option<String> {
    let list = |s: &str| serde_json::from_str::<Vec<String>>(s).unwrap_or_default();
    let (t, f) = (list(target), list(fake));
    (t != f).then(|| match f.as_slice() {
        [] => "Parts: all".to_owned(),
        f => format!("Parts: {}", f.join(", ")),
    })
}

/// The target's notes (model or queue entry) after a merge: the fake
/// model's, and `extra` (its recipe when it could not move, or its queue
/// parts), under a "From <file>" line. A target without notes takes the
/// fake model's as they are when nothing else comes with them. `None` when
/// the result would be over [`TEXT_MAX_BYTES`]: nothing is ever cut.
fn merged_notes(target: &str, fake: &str, extra: Option<&str>, file_name: &str) -> Option<String> {
    let parts: Vec<&str> = [Some(fake.trim_end()), extra]
        .into_iter()
        .flatten()
        .filter(|s| !s.is_empty())
        .collect();
    let notes = match (target.is_empty(), parts.as_slice()) {
        (_, []) => target.to_owned(),
        (true, [only]) if extra.is_none() => (*only).to_owned(),
        (empty, parts) => {
            let block = format!("From {file_name}\n{}", parts.join("\n\n"));
            if empty {
                block
            } else {
                format!("{}\n\n{block}", target.trim_end())
            }
        }
    };
    (notes.len() <= TEXT_MAX_BYTES).then_some(notes)
}

/// A recipe as plain text, one setting per line (`layer_mm: 0.12`), its
/// drawer filament (`filament_name`, looked up by the caller), then its
/// part overrides and notes.
fn recipe_text(r: &Recipe, filament_name: Option<&str>) -> String {
    let mut lines = settings_lines(&r.settings, &r.required);
    if let Some(name) = filament_name {
        lines.push(format!("drawer filament: {name}"));
    }
    for p in &r.parts {
        let s = settings_lines(&p.settings, &Default::default());
        if !s.is_empty() {
            lines.push(format!("{}: {}", p.part, s.join(", ")));
        }
    }
    for n in &r.notes {
        match &n.material {
            Some(m) => lines.push(format!("{m}: {}", n.text)),
            None => lines.push(n.text.clone()),
        }
    }
    lines.join("\n")
}

fn settings_lines(
    s: &crate::model_data::PrintSettings,
    required: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    fn text(v: &serde_json::Value) -> String {
        match v {
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
    let Ok(serde_json::Value::Object(map)) = serde_json::to_value(s) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (k, v) in &map {
        match v {
            serde_json::Value::Object(custom) => {
                out.extend(custom.iter().map(|(ck, cv)| format!("{ck}: {}", text(cv))));
            }
            v => {
                let mark = if required.contains(k) {
                    " (required)"
                } else {
                    ""
                };
                out.push(format!("{k}: {}{mark}", text(v)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_paths_ignore_case() {
        assert!(is_fake_sliced_path("Benchy.gcode.3mf"));
        assert!(is_fake_sliced_path("a/B.GCODE.3MF"));
        assert!(!is_fake_sliced_path("Benchy.3mf"));
        assert!(!is_fake_sliced_path(".gcode.3mf"));
        assert!(!is_fake_sliced_path("x.gcode"));
    }

    #[test]
    fn notes_join_under_a_from_line() {
        let m = |t, f, e, n| merged_notes(t, f, e, n).unwrap();
        assert_eq!(m("", "", None, "B.gcode.3mf"), "");
        assert_eq!(m("Mine.", "", None, "B.gcode.3mf"), "Mine.");
        assert_eq!(m("", "Theirs.", None, "B.gcode.3mf"), "Theirs.");
        assert_eq!(
            m("Mine.", "Theirs.", None, "B.gcode.3mf"),
            "Mine.\n\nFrom B.gcode.3mf\nTheirs."
        );
        assert_eq!(
            m("", "", Some("layer_mm: 0.2"), "B.gcode.3mf"),
            "From B.gcode.3mf\nlayer_mm: 0.2"
        );
        assert_eq!(
            m("Mine.", "Theirs.", Some("layer_mm: 0.2"), "B.gcode.3mf"),
            "Mine.\n\nFrom B.gcode.3mf\nTheirs.\n\nlayer_mm: 0.2"
        );
        // Nothing is ever cut: over the limit, there is no merged text.
        let long = "x".repeat(TEXT_MAX_BYTES);
        assert_eq!(merged_notes(&long, "é", None, "B"), None);
        assert_eq!(merged_notes(&long, "", None, "B").as_deref(), Some(&*long));
        let half = "x".repeat(TEXT_MAX_BYTES / 2);
        assert_eq!(merged_notes(&half, &half, None, "B"), None);
    }

    #[test]
    fn queue_parts_noted_only_when_different() {
        assert_eq!(parts_line("[]", "[]"), None);
        assert_eq!(parts_line(r#"["a.stl"]"#, r#"["a.stl"]"#), None);
        assert_eq!(
            parts_line("[]", r#"["a.stl","b.stl"]"#).as_deref(),
            Some("Parts: a.stl, b.stl")
        );
        assert_eq!(
            parts_line(r#"["a.stl"]"#, "[]").as_deref(),
            Some("Parts: all")
        );
    }

    #[test]
    fn recipe_renders_as_text() {
        use crate::model_data::{Material, PrintSettings, RecipeNote};
        let r = Recipe {
            settings: PrintSettings {
                layer_mm: Some(0.12),
                material: Some(Material::Petg),
                ..PrintSettings::default()
            },
            required: ["layer_mm".to_string()].into(),
            notes: vec![RecipeNote {
                material: None,
                text: "slow outer walls".into(),
            }],
            ..Recipe::default()
        };
        let t = recipe_text(&r, Some("Prusament PETG Galaxy Black"));
        assert!(t.contains("layer_mm: 0.12 (required)"), "{t}");
        assert!(
            t.contains("drawer filament: Prusament PETG Galaxy Black"),
            "{t}"
        );
        assert!(!recipe_text(&r, None).contains("drawer filament"));
        assert!(t.contains("material: PETG"), "{t}");
        assert!(t.ends_with("slow outer walls"), "{t}");
    }
}
