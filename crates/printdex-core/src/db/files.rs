//! Part and asset rows, and applying a scan's results.

use std::collections::{BTreeMap, HashMap, HashSet};

use sqlx::{QueryBuilder, Sqlite, SqliteConnection};

use crate::db::Db;
use crate::error::Result;
use crate::grouping::ModelKind;
use crate::identity::{Arrival, Candidate, Key, match_absorbed, match_moves_with};
use crate::ids::{AssetId, LibraryId, ModelId, PartId, Uuid};
use crate::model_data::Material;
use crate::scan::{ApplyStats, Moved, ScanWrite};
use crate::time::now_ms;
use crate::walk::{FileKind, PrintableFormat};

/// Rows per write transaction.
const BATCH_ROWS: usize = 5_000;

/// Rows per multi-row statement: 100 parts bind 1,300 values, well under
/// SQLite's limit of 32,766.
const ROWS_PER_STATEMENT: usize = 100;

/// Rows per query when a scan loads the stored parts and assets.
const LOAD_PAGE: i64 = 20_000;

/// What the database knows about a file from earlier scans.
#[derive(Clone, Debug)]
pub struct KnownFile {
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub fp_hash: Option<u64>,
    /// Fingerprint hash the 3MF material was read at.
    pub material_fp: Option<u64>,
    pub is_part: bool,
    /// An asset row of kind `sliced` (a sliced file attached to a model).
    pub sliced: bool,
    /// Seen by the last scan that reached it (`missing_since IS NULL`).
    pub present: bool,
    /// The part's or the asset's id (`is_part` says which).
    pub(crate) id: Uuid,
    pub(crate) model_id: ModelId,
    /// A part's stored format (`None` for an asset).
    pub(crate) format: Option<PrintableFormat>,
}

/// A model row as a scan compares and writes against it.
#[derive(Clone, Debug)]
pub(crate) struct KnownModel {
    pub(crate) id: ModelId,
    pub(crate) rel_path: String,
    pub(crate) name: String,
    pub(crate) kind: String,
    pub(crate) missing_since: Option<i64>,
}

/// The two queries of a paged load of `$cols` from `$table`: the first page
/// (`rel_path >= ?`) and the pages after it (`rel_path > ?`). Each binds the
/// library, the lower bound, the upper bound and the page size.
macro_rules! paged {
    ($cols:literal, $table:literal) => {
        [
            concat!(
                "SELECT ",
                $cols,
                " FROM ",
                $table,
                " WHERE library_id = ? AND rel_path >= ? AND rel_path < ?",
                " ORDER BY rel_path LIMIT ?"
            ),
            concat!(
                "SELECT ",
                $cols,
                " FROM ",
                $table,
                " WHERE library_id = ? AND rel_path > ? AND rel_path < ?",
                " ORDER BY rel_path LIMIT ?"
            ),
        ]
    };
}

/// A new model row.
struct NewModel<'a> {
    id: ModelId,
    rel_path: &'a str,
    name: &'a str,
    kind: &'static str,
}

/// A new part row.
struct NewPart<'a> {
    id: PartId,
    model: ModelId,
    rel_path: &'a str,
    format: &'static str,
    size: i64,
    mtime_ns: i64,
    fp_hash: Option<i64>,
    /// The 3MF material read this scan, if it was read.
    material: Option<Option<&'a str>>,
}

/// A new asset row.
struct NewAsset<'a> {
    id: AssetId,
    model: ModelId,
    rel_path: &'a str,
    size: i64,
    mtime_ns: i64,
    /// [`asset_kind`].
    kind: &'static str,
}

/// The stored `assets.kind` of a sliced file or a plain one.
fn asset_kind(sliced: bool) -> &'static str {
    if sliced { "sliced" } else { "file" }
}

/// One planned change to an existing row.
enum Update<'a> {
    Model {
        id: ModelId,
        rel_path: &'a str,
        name: &'a str,
        kind: &'static str,
    },
    Part {
        id: PartId,
        model: ModelId,
        rel_path: &'a str,
        format: &'static str,
        size: i64,
        mtime_ns: i64,
        fp_hash: Option<i64>,
        material: Option<Option<&'a str>>,
    },
    Asset {
        id: AssetId,
        model: ModelId,
        size: i64,
        mtime_ns: i64,
        kind: &'static str,
    },
}

/// Whether `a` and `b` are the same path or one lies inside the other.
/// `rel_path` key ranges that cover `scope` (everything when `None`).
/// A range also catches siblings like `Busts-old` for scope `Busts`, so
/// rows still go through [`in_scope`].
fn scope_ranges(scope: Option<&[String]>) -> Vec<(String, String)> {
    match scope {
        // Above every valid UTF-8 path.
        None => vec![(String::new(), "\u{10FFFF}".to_owned())],
        // '0' sorts right after '/'.
        Some(s) => s.iter().map(|p| (p.clone(), format!("{p}0"))).collect(),
    }
}

/// Whether `path` is one of the `scope` paths or inside one.
pub(crate) fn in_scope(path: &str, scope: Option<&[String]>) -> bool {
    scope.is_none_or(|s| {
        s.iter().any(|p| {
            path == p
                || (path.starts_with(p.as_str()) && path.as_bytes().get(p.len()) == Some(&b'/'))
        })
    })
}

fn overlaps(a: &str, b: &str) -> bool {
    let inside = |inner: &str, outer: &str| {
        inner.len() > outer.len()
            && inner.starts_with(outer)
            && inner.as_bytes().get(outer.len()) == Some(&b'/')
    };
    a == b || inside(a, b) || inside(b, a)
}

impl Db {
    /// Every part and asset of `lib` recorded so far, missing or not, under
    /// `scope`. A scan loads these once: they decide what to fingerprint
    /// and whether anything changed, and [`Db::apply_scan`] writes against
    /// them.
    pub async fn known_files(
        &self,
        lib: LibraryId,
        scope: Option<&[String]>,
    ) -> Result<Vec<KnownFile>> {
        self.known_files_paged(lib, scope, LOAD_PAGE).await
    }

    /// [`Db::known_files`], `page` rows per query.
    pub(crate) async fn known_files_paged(
        &self,
        lib: LibraryId,
        scope: Option<&[String]>,
        page: i64,
    ) -> Result<Vec<KnownFile>> {
        use sqlx::Row;
        const PARTS: [&str; 2] = paged!(
            "rel_path, size, mtime_ns, missing_since, id, model_id, fp_hash, material_fp, format",
            "parts"
        );
        const ASSETS: [&str; 2] = paged!(
            "rel_path, size, mtime_ns, missing_since, id, model_id, kind",
            "assets"
        );
        let mut out = Vec::new();
        for (lo, hi) in scope_ranges(scope) {
            for is_part in [true, false] {
                let sql = if is_part { PARTS } else { ASSETS };
                self.load_paged(sql, lib, &lo, &hi, page, |r| {
                    // Only parts have fingerprints and a format.
                    let (fp_hash, material_fp, format) = if is_part {
                        (
                            r.try_get::<Option<i64>, _>("fp_hash")?
                                .map(i64::cast_unsigned),
                            r.try_get::<Option<i64>, _>("material_fp")?
                                .map(i64::cast_unsigned),
                            PrintableFormat::from_db(r.try_get("format")?),
                        )
                    } else {
                        (None, None, None)
                    };
                    let sliced = !is_part && r.try_get::<&str, _>("kind")? == "sliced";
                    out.push(KnownFile {
                        rel_path: r.try_get("rel_path")?,
                        size: super::size_from_db(r.try_get("size")?),
                        mtime_ns: r.try_get("mtime_ns")?,
                        present: r.try_get::<Option<i64>, _>("missing_since")?.is_none(),
                        is_part,
                        sliced,
                        id: r.try_get("id")?,
                        model_id: r.try_get("model_id")?,
                        fp_hash,
                        material_fp,
                        format,
                    });
                    Ok(())
                })
                .await?;
            }
        }
        out.retain(|k| in_scope(&k.rel_path, scope));
        Ok(out)
    }

    /// Every model of `lib` under `scope`, missing or not. Loaded once per
    /// scan, like [`Db::known_files`].
    pub(crate) async fn known_models(
        &self,
        lib: LibraryId,
        scope: Option<&[String]>,
    ) -> Result<Vec<KnownModel>> {
        use sqlx::Row;
        const MODELS: [&str; 2] = paged!("id, rel_path, name, kind, missing_since", "models");
        let mut out = Vec::new();
        for (lo, hi) in scope_ranges(scope) {
            self.load_paged(MODELS, lib, &lo, &hi, LOAD_PAGE, |r| {
                out.push(KnownModel {
                    id: r.try_get("id")?,
                    rel_path: r.try_get("rel_path")?,
                    name: r.try_get("name")?,
                    kind: r.try_get("kind")?,
                    missing_since: r.try_get("missing_since")?,
                });
                Ok(())
            })
            .await?;
        }
        out.retain(|m| in_scope(&m.rel_path, scope));
        Ok(out)
    }

    /// The path of the first present part of `lib` from `from` (itself
    /// too when `inclusive`) up to `to`, in path order.
    pub(crate) async fn next_present_part(
        &self,
        lib: LibraryId,
        from: &str,
        inclusive: bool,
        to: &str,
    ) -> Result<Option<String>> {
        let sql = if inclusive {
            "SELECT rel_path FROM parts
             WHERE library_id = ?1 AND rel_path >= ?2 AND rel_path < ?3 AND missing_since IS NULL
             ORDER BY rel_path LIMIT 1"
        } else {
            "SELECT rel_path FROM parts
             WHERE library_id = ?1 AND rel_path > ?2 AND rel_path < ?3 AND missing_since IS NULL
             ORDER BY rel_path LIMIT 1"
        };
        let row: Option<String> = sqlx::query_scalar(sql)
            .bind(lib)
            .bind(from)
            .bind(to)
            .fetch_optional(self.reader())
            .await?;
        self.note_rows(usize::from(row.is_some()));
        Ok(row)
    }

    /// Runs a [`paged!`] load over `rel_path` in `lo..hi`, `page` rows per
    /// query, calling `each` on every row. Paged so sqlx's copy of the rows
    /// stays small next to the decoded ones; plain queries because these
    /// are the largest loads of a rescan, and through the `query!` macro
    /// they took ~3 s for 200k parts against ~1.2 s like this.
    async fn load_paged(
        &self,
        sql: [&'static str; 2],
        lib: LibraryId,
        lo: &str,
        hi: &str,
        page: i64,
        mut each: impl FnMut(&sqlx::sqlite::SqliteRow) -> Result<()>,
    ) -> Result<()> {
        use sqlx::Row;
        let [first, next] = sql;
        let mut after: Option<String> = None;
        loop {
            let rows = sqlx::query(if after.is_some() { next } else { first })
                .bind(lib)
                .bind(after.as_deref().unwrap_or(lo))
                .bind(hi)
                .bind(page)
                .fetch_all(self.writer())
                .await?;
            self.note_rows(rows.len());
            for r in &rows {
                each(r)?;
            }
            if i64::try_from(rows.len()).unwrap_or(i64::MAX) < page {
                return Ok(());
            }
            after = rows.last().map(|r| r.try_get("rel_path")).transpose()?;
        }
    }

    /// Writes a scan's models, parts and assets against `known` and
    /// `models`, the rows [`Db::known_files`] and [`Db::known_models`]
    /// loaded for the scan's scope. Rows are matched by relative path and
    /// keep their ids; rows the scan did not see are marked missing, never
    /// deleted. Unchanged rows are not written at all.
    pub(crate) async fn apply_scan(
        &self,
        lib: LibraryId,
        write: ScanWrite<'_>,
        known: &[KnownFile],
        models: &[KnownModel],
    ) -> Result<ApplyStats> {
        self.note_apply();
        let (parts, assets): (Vec<&KnownFile>, Vec<&KnownFile>) =
            known.iter().partition(|k| k.is_part);

        let models_by_path: HashMap<&str, &KnownModel> =
            models.iter().map(|m| (m.rel_path.as_str(), m)).collect();
        let parts_by_path: HashMap<&str, &KnownFile> =
            parts.iter().map(|p| (p.rel_path.as_str(), *p)).collect();
        let assets_by_path: HashMap<&str, &KnownFile> =
            assets.iter().map(|a| (a.rel_path.as_str(), *a)).collect();

        let mut stats = ApplyStats::default();
        let mut updates = Vec::new();
        let (mut new_models, mut new_parts, mut new_assets) = (Vec::new(), Vec::new(), Vec::new());
        let (mut missing_models, mut missing_parts, mut missing_assets) =
            (Vec::new(), Vec::new(), Vec::new());
        let mut seen_models = HashSet::new();
        let mut seen_parts = HashSet::new();
        let mut seen_assets = HashSet::new();
        // A part row now at another path (a moved model's).
        let mut parts_moved = false;

        // Models that moved: groups at a path with no model row, matched by
        // part fingerprints to models not found at their old path.
        let path_matched: HashSet<ModelId> = write
            .groups
            .iter()
            .filter_map(|g| models_by_path.get(g.rel_path.as_ref()).map(|m| m.id))
            .collect();
        let mut parts_of: HashMap<ModelId, Vec<&KnownFile>> = HashMap::new();
        for &p in &parts {
            parts_of.entry(p.model_id).or_default().push(p);
        }
        let key_of = |p: &KnownFile| p.fp_hash.map(|h| (p.size, h));
        // Both vectors are built together so `cand_rows[c]` lines up with
        // `candidates[c]`.
        let (cand_rows, candidates): (Vec<&KnownModel>, Vec<Candidate>) = models
            .iter()
            .filter(|m| !path_matched.contains(&m.id))
            .filter_map(|m| {
                let kind = ModelKind::from_db(&m.kind)?;
                let keys: Vec<Key> = parts_of
                    .get(&m.id)?
                    .iter()
                    .filter_map(|p| key_of(p))
                    .collect();
                (!keys.is_empty()).then_some((m, Candidate { kind, keys }))
            })
            .unzip();
        let file_key = |i: usize| -> Option<Key> {
            let f = write.files.get(i)?;
            write
                .fingerprints
                .get(&i)
                .map(|fp| (fp.size, fp.hash))
                .or_else(|| {
                    parts_by_path
                        .get(f.rel_path.as_str())
                        .and_then(|p| key_of(p))
                })
        };
        let arriving: Vec<(usize, _)> = write
            .groups
            .iter()
            .enumerate()
            .filter(|(_, g)| !models_by_path.contains_key(g.rel_path.as_ref()))
            .collect();
        let arrivals: Vec<Arrival> = arriving
            .iter()
            .map(|&(_, group)| Arrival {
                kind: group.kind,
                keys: group
                    .parts
                    .iter()
                    .filter(|&&i| {
                        write
                            .files
                            .get(i)
                            .is_some_and(|f| matches!(f.kind, FileKind::Printable(_)))
                    })
                    .map(|&i| file_key(i))
                    .collect(),
            })
            .collect();
        let moves = match_moves_with(&arrivals, &candidates, write.file_to_folder);
        let taken: HashSet<usize> = moves.values().copied().collect();
        let absorbed = match_absorbed(&arrivals, &candidates, &taken);
        let mut moved_to: HashMap<usize, &KnownModel> = moves
            .into_iter()
            .filter_map(|(a, c)| Some((arriving.get(a)?.0, *cand_rows.get(c)?)))
            .collect();
        // Folder models made of former single-file models: one of those
        // models carries on as the folder (the one the user wrote about,
        // if any). The others hand over their parts; those without user
        // data are dropped, the rest stay under Missing with what they hold.
        let mut absorbed_into: Vec<(ModelId, ModelId)> = Vec::new();
        let mut superseded: HashSet<ModelId> = HashSet::new();
        if !absorbed.is_empty() {
            let ids: Vec<ModelId> = absorbed
                .values()
                .flatten()
                .filter_map(|&c| cand_rows.get(c).map(|m| m.id))
                .collect();
            let with_data = self.which_have_user_data(&ids).await?;
            let mut groups: Vec<_> = absorbed.into_iter().collect();
            groups.sort_unstable();
            for (a, cands) in groups {
                let rows: Vec<&KnownModel> = cands
                    .iter()
                    .filter_map(|&c| cand_rows.get(c).copied())
                    .collect();
                let Some(primary) = rows
                    .iter()
                    .find(|m| with_data.contains(&m.id))
                    .or(rows.first())
                    .copied()
                else {
                    continue;
                };
                let Some(&(g, _)) = arriving.get(a) else {
                    continue;
                };
                moved_to.insert(g, primary);
                for m in rows.into_iter().filter(|m| m.id != primary.id) {
                    absorbed_into.push((m.id, primary.id));
                    if !with_data.contains(&m.id) {
                        superseded.insert(m.id);
                    }
                }
            }
        }
        // Old parts of moved models, by key, to carry their ids over.
        let mut reusable: HashMap<(ModelId, Key), Vec<&KnownFile>> = HashMap::new();
        let carried = moved_to
            .values()
            .map(|row| (row.id, row.id))
            .chain(absorbed_into.iter().copied());
        for (from, to) in carried {
            for p in parts_of.get(&from).into_iter().flatten() {
                if let Some(k) = key_of(p) {
                    reusable.entry((to, k)).or_default().push(p);
                }
            }
        }

        for (g, group) in write.groups.iter().enumerate() {
            let kind = group.kind.as_str();
            let (rel_path, name) = (group.rel_path.as_ref(), group.name());
            let moved = moved_to.get(&g);
            let model_id = match models_by_path.get(rel_path).or(moved) {
                Some(row) if row.rel_path != rel_path => {
                    // Moved or renamed: same model, new place.
                    stats.moved.push(Moved {
                        model: row.id,
                        kind: group.kind,
                        from_kind: ModelKind::from_db(&row.kind).unwrap_or(group.kind),
                        from: row.rel_path.clone(),
                        to: rel_path.to_owned(),
                    });
                    updates.push(Update::Model {
                        id: row.id,
                        rel_path,
                        name,
                        kind,
                    });
                    seen_models.insert(row.id);
                    row.id
                }
                Some(row) => {
                    if row.missing_since.is_some() {
                        stats.models_returned += 1;
                    }
                    let changed = row.name != name
                        || ModelKind::from_db(&row.kind) != Some(group.kind)
                        || row.missing_since.is_some();
                    if changed {
                        updates.push(Update::Model {
                            id: row.id,
                            rel_path,
                            name,
                            kind,
                        });
                    }
                    seen_models.insert(row.id);
                    row.id
                }
                None => {
                    let id = ModelId::new();
                    stats.models_added += 1;
                    new_models.push(NewModel {
                        id,
                        rel_path,
                        name,
                        kind,
                    });
                    id
                }
            };

            for &i in &group.parts {
                let Some(file) = write.files.get(i) else {
                    continue;
                };
                let FileKind::Printable(format) = file.kind else {
                    continue;
                };
                let size = super::size_to_db(file.size);
                let fp_hash = write.fingerprints.get(&i).map(|f| f.hash.cast_signed());
                let material = write.materials.get(&i).map(|m| m.as_deref());
                match parts_by_path.get(file.rel_path.as_str()) {
                    Some(row) => {
                        seen_parts.insert(row.id);
                        let row_hash = row.fp_hash.map(u64::cast_signed);
                        let new_hash = fp_hash.or(row_hash);
                        let changed = row.model_id != model_id
                            || row.format != Some(format)
                            || row.size != file.size
                            || row.mtime_ns != file.mtime_ns
                            || row_hash != new_hash
                            || material.is_some()
                            || !row.present;
                        if changed {
                            updates.push(Update::Part {
                                id: PartId(row.id),
                                model: model_id,
                                rel_path: &file.rel_path,
                                format: format.as_str(),
                                size,
                                mtime_ns: file.mtime_ns,
                                fp_hash: new_hash,
                                material,
                            });
                        }
                    }
                    None => {
                        // A moved model's part keeps its id (and thumbnail).
                        let old = file_key(i)
                            .and_then(|k| reusable.get_mut(&(model_id, k)).and_then(|v| v.pop()));
                        match old {
                            Some(row) => {
                                seen_parts.insert(row.id);
                                parts_moved = true;
                                updates.push(Update::Part {
                                    id: PartId(row.id),
                                    model: model_id,
                                    rel_path: &file.rel_path,
                                    format: format.as_str(),
                                    size,
                                    mtime_ns: file.mtime_ns,
                                    fp_hash: fp_hash.or(row.fp_hash.map(u64::cast_signed)),
                                    material,
                                });
                            }
                            None => new_parts.push(NewPart {
                                id: PartId::new(),
                                model: model_id,
                                rel_path: &file.rel_path,
                                format: format.as_str(),
                                size,
                                mtime_ns: file.mtime_ns,
                                fp_hash,
                                material,
                            }),
                        }
                    }
                }
            }

            let assets = group.assets.iter().map(|&i| (i, false));
            for (i, sliced) in assets.chain(group.sliced.iter().map(|&i| (i, true))) {
                let Some(file) = write.files.get(i) else {
                    continue;
                };
                let size = super::size_to_db(file.size);
                let kind = asset_kind(sliced);
                match assets_by_path.get(file.rel_path.as_str()) {
                    Some(row) => {
                        seen_assets.insert(row.id);
                        let changed = row.model_id != model_id
                            || row.size != file.size
                            || row.mtime_ns != file.mtime_ns
                            || row.sliced != sliced
                            || !row.present;
                        if changed {
                            updates.push(Update::Asset {
                                id: AssetId(row.id),
                                model: model_id,
                                size,
                                mtime_ns: file.mtime_ns,
                                kind,
                            });
                        }
                    }
                    None => new_assets.push(NewAsset {
                        id: AssetId::new(),
                        model: model_id,
                        rel_path: &file.rel_path,
                        size,
                        mtime_ns: file.mtime_ns,
                        kind,
                    }),
                }
            }
        }

        let kept = |path: &str| write.keep.iter().any(|k| overlaps(path, k));
        for m in models {
            if m.missing_since.is_none() && !seen_models.contains(&m.id) && !kept(&m.rel_path) {
                if !superseded.contains(&m.id) {
                    stats.models_missing += 1;
                }
                missing_models.push(m.id);
            }
        }
        for p in &parts {
            if p.present && !seen_parts.contains(&p.id) && !kept(&p.rel_path) {
                missing_parts.push(PartId(p.id));
            }
        }
        for a in &assets {
            if a.present && !seen_assets.contains(&a.id) && !kept(&a.rel_path) {
                missing_assets.push(AssetId(a.id));
            }
        }

        let now = now_ms();
        let mut w = Writer {
            db: self,
            tx: None,
            rows: 0,
        };
        // New rows go in many to a statement: one statement per row was
        // most of a first scan's time. Models first: parts and assets refer
        // to them.
        for chunk in new_models.chunks(ROWS_PER_STATEMENT) {
            let mut q = QueryBuilder::new(
                "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at) ",
            );
            q.push_values(chunk, |mut b, m| {
                b.push_bind(m.id)
                    .push_bind(lib)
                    .push_bind(m.rel_path)
                    .push_bind(m.name)
                    .push_bind(m.kind)
                    .push_bind(now)
                    .push_bind(now);
            });
            q.build().execute(w.conn(chunk.len()).await?).await?;
        }
        for chunk in new_parts.chunks(ROWS_PER_STATEMENT) {
            let mut q = QueryBuilder::new(
                "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns,
                                    fp_hash, file_material, material_fp, path_material,
                                    created_at, updated_at) ",
            );
            q.push_values(chunk, |mut b, p| {
                let (read, file_material) = (p.material.is_some(), p.material.flatten());
                b.push_bind(p.id)
                    .push_bind(p.model)
                    .push_bind(lib)
                    .push_bind(p.rel_path)
                    .push_bind(p.format)
                    .push_bind(p.size)
                    .push_bind(p.mtime_ns)
                    .push_bind(p.fp_hash)
                    .push_bind(file_material)
                    .push_bind(p.fp_hash.filter(|_| read))
                    .push_bind(path_material(p.rel_path))
                    .push_bind(now)
                    .push_bind(now);
            });
            q.build().execute(w.conn(chunk.len()).await?).await?;
        }
        for chunk in new_assets.chunks(ROWS_PER_STATEMENT) {
            let mut q = QueryBuilder::new(
                "INSERT INTO assets (id, model_id, library_id, rel_path, size, mtime_ns,
                                     kind, created_at, updated_at) ",
            );
            q.push_values(chunk, |mut b, a| {
                b.push_bind(a.id)
                    .push_bind(a.model)
                    .push_bind(lib)
                    .push_bind(a.rel_path)
                    .push_bind(a.size)
                    .push_bind(a.mtime_ns)
                    .push_bind(a.kind)
                    .push_bind(now)
                    .push_bind(now);
            });
            q.build().execute(w.conn(chunk.len()).await?).await?;
        }

        // Changed rows go many to a statement as well (a moved library
        // changes every row). A batch that trips a uniqueness check (a
        // path handed from one row to another inside it) is redone row by
        // row, in order, as before.
        for chunk in updates.chunks(ROWS_PER_STATEMENT) {
            if let Err(e) = update_batch(w.conn(chunk.len()).await?, chunk, now).await {
                tracing::debug!(error = %e, "batched row updates failed; one by one");
                for update in chunk {
                    update_row(w.conn(1).await?, update, now).await?;
                }
            }
        }

        mark_missing(&mut w, "models", &missing_models, now).await?;
        mark_missing(&mut w, "parts", &missing_parts, now).await?;
        mark_missing(&mut w, "assets", &missing_assets, now).await?;
        w.finish().await?;
        if !superseded.is_empty() {
            let ids: Vec<ModelId> = superseded.into_iter().collect();
            self.drop_superseded(&ids).await?;
        }
        // Cached sliced reads of files now gone or moved. One statement,
        // only when a file went missing or a row changed.
        if !missing_parts.is_empty() || !missing_assets.is_empty() || !updates.is_empty() {
            // The cache can be rebuilt, so a failed prune is not a failed scan.
            if let Err(e) = self.prune_sliced_cache(lib).await {
                tracing::warn!(error = %e, "pruning the sliced cache failed");
            }
            self.note_statements(1);
        }
        // Parts a file operation left unfilled (it failed before its own
        // fill; one that stopped the app is filled on the next open): one
        // indexed lookup when there are none, skipped when no part was
        // added or moved.
        if parts_moved || !new_parts.is_empty() {
            self.fill_path_materials().await?;
        }
        Ok(stats)
    }

    /// Looks up the material word in the path of every part that has not
    /// been looked at since it was added or moved: rows from before path
    /// materials were stored, and files moved by Printdex. A scan sets it
    /// as it writes the row.
    pub(crate) async fn fill_path_materials(&self) -> Result<()> {
        loop {
            // Index `parts_path_material_null` holds just these rows.
            let rows = sqlx::query!(
                r#"SELECT id as "id!: PartId", rel_path FROM parts
                   WHERE path_material IS NULL LIMIT 5000"#
            )
            .fetch_all(self.writer())
            .await?;
            self.note_statements(1);
            if rows.is_empty() {
                return Ok(());
            }
            let mut by_material: BTreeMap<String, Vec<PartId>> = BTreeMap::new();
            for r in rows {
                by_material
                    .entry(path_material(&r.rel_path))
                    .or_default()
                    .push(r.id);
            }
            let mut tx = self.begin_write().await?;
            for (material, ids) in &by_material {
                for chunk in ids.chunks(ROWS_PER_STATEMENT) {
                    let mut q = QueryBuilder::new("UPDATE parts SET path_material = ");
                    q.push_bind(material.as_str()).push(" WHERE id IN (");
                    push_list(&mut q, chunk);
                    q.push(")");
                    q.build().execute(&mut *tx).await?;
                    self.note_statements(1);
                }
            }
            tx.commit().await?;
        }
    }
}

/// One changed row, alone.
async fn update_row(conn: &mut SqliteConnection, update: &Update<'_>, now: i64) -> Result<()> {
    match *update {
        Update::Model {
            id,
            rel_path,
            name,
            kind,
        } => {
            sqlx::query!(
                "UPDATE models SET rel_path = ?, name = ?, kind = ?, missing_since = NULL,
                                           updated_at = ?
                         WHERE id = ?",
                rel_path,
                name,
                kind,
                now,
                id
            )
            .execute(conn)
            .await?;
        }
        Update::Part {
            id,
            model,
            rel_path,
            format,
            size,
            mtime_ns,
            fp_hash,
            material,
        } => {
            // Unread this scan: keep what was read before.
            let (read, file_material) = (material.is_some(), material.flatten());
            let path_material = path_material(rel_path);
            sqlx::query!(
                "UPDATE parts SET model_id = ?1, rel_path = ?2, format = ?3, size = ?4,
                                          mtime_ns = ?5, fp_hash = ?6, missing_since = NULL,
                                          updated_at = ?7,
                                          file_material = CASE WHEN ?8 THEN ?9 ELSE file_material END,
                                          material_fp = CASE WHEN ?8 THEN ?6 ELSE material_fp END,
                                          path_material = ?10
                         WHERE id = ?11",
                model, rel_path, format, size, mtime_ns, fp_hash, now, read,
                file_material, path_material, id
            )
            .execute(conn)
            .await?;
        }
        Update::Asset {
            id,
            model,
            size,
            mtime_ns,
            kind,
        } => {
            sqlx::query!(
                "UPDATE assets SET model_id = ?, size = ?, mtime_ns = ?, kind = ?,
                                           missing_since = NULL, updated_at = ?
                         WHERE id = ?",
                model,
                size,
                mtime_ns,
                kind,
                now,
                id
            )
            .execute(conn)
            .await?;
        }
    }
    Ok(())
}

/// Changed rows of one kind at a time, each kind in one statement.
async fn update_batch(conn: &mut SqliteConnection, chunk: &[Update<'_>], now: i64) -> Result<()> {
    let models: Vec<_> = chunk
        .iter()
        .filter_map(|u| match *u {
            Update::Model {
                id,
                rel_path,
                name,
                kind,
            } => Some((id, rel_path, name, kind)),
            _ => None,
        })
        .collect();
    if !models.is_empty() {
        let mut q = QueryBuilder::new("WITH v(id, rel_path, name, kind) AS (");
        q.push_values(&models, |mut b, (id, rel_path, name, kind)| {
            b.push_bind(*id)
                .push_bind(*rel_path)
                .push_bind(*name)
                .push_bind(*kind);
        });
        q.push(
            ") UPDATE models SET rel_path = v.rel_path, name = v.name, kind = v.kind,
                                 missing_since = NULL, updated_at = ",
        );
        q.push_bind(now);
        q.push(" FROM v WHERE models.id = v.id");
        q.build().execute(&mut *conn).await?;
    }
    let parts: Vec<_> = chunk
        .iter()
        .filter_map(|u| match *u {
            Update::Part {
                id,
                model,
                rel_path,
                format,
                size,
                mtime_ns,
                fp_hash,
                material,
            } => Some((
                id, model, rel_path, format, size, mtime_ns, fp_hash, material,
            )),
            _ => None,
        })
        .collect();
    if !parts.is_empty() {
        let mut q = QueryBuilder::new(
            "WITH v(id, model_id, rel_path, format, size, mtime_ns, fp_hash, rd, fm, pm) AS (",
        );
        q.push_values(
            &parts,
            |mut b, (id, model, rel_path, format, size, mtime_ns, fp_hash, material)| {
                // Unread this scan: keep what was read before.
                let (read, file_material) = (material.is_some(), material.flatten());
                b.push_bind(*id)
                    .push_bind(*model)
                    .push_bind(*rel_path)
                    .push_bind(*format)
                    .push_bind(*size)
                    .push_bind(*mtime_ns)
                    .push_bind(*fp_hash)
                    .push_bind(read)
                    .push_bind(file_material)
                    .push_bind(path_material(rel_path));
            },
        );
        q.push(
            ") UPDATE parts SET model_id = v.model_id, rel_path = v.rel_path, format = v.format,
                                size = v.size, mtime_ns = v.mtime_ns, fp_hash = v.fp_hash,
                                missing_since = NULL,
                                file_material = CASE WHEN v.rd THEN v.fm ELSE parts.file_material END,
                                material_fp = CASE WHEN v.rd THEN v.fp_hash ELSE parts.material_fp END,
                                path_material = v.pm, updated_at = ",
        );
        q.push_bind(now);
        q.push(" FROM v WHERE parts.id = v.id");
        q.build().execute(&mut *conn).await?;
    }
    let assets: Vec<_> = chunk
        .iter()
        .filter_map(|u| match *u {
            Update::Asset {
                id,
                model,
                size,
                mtime_ns,
                kind,
            } => Some((id, model, size, mtime_ns, kind)),
            _ => None,
        })
        .collect();
    if !assets.is_empty() {
        let mut q = QueryBuilder::new("WITH v(id, model_id, size, mtime_ns, kind) AS (");
        q.push_values(&assets, |mut b, (id, model, size, mtime_ns, kind)| {
            b.push_bind(*id)
                .push_bind(*model)
                .push_bind(*size)
                .push_bind(*mtime_ns)
                .push_bind(*kind);
        });
        q.push(
            ") UPDATE assets SET model_id = v.model_id, size = v.size, mtime_ns = v.mtime_ns,
                                 kind = v.kind, missing_since = NULL, updated_at = ",
        );
        q.push_bind(now);
        q.push(" FROM v WHERE assets.id = v.id");
        q.build().execute(&mut *conn).await?;
    }
    Ok(())
}

/// `path_material` for a part at `rel_path`: the material word in its path,
/// or `''` for none.
fn path_material(rel_path: &str) -> String {
    Material::infer_from_path(rel_path)
        .map(|m| m.key())
        .unwrap_or_default()
}

/// Pushes `items` as a bound, comma-separated list (the inside of `IN (…)`).
fn push_list<T>(q: &mut QueryBuilder<Sqlite>, items: &[T])
where
    T: Copy + for<'t> sqlx::Encode<'t, Sqlite> + sqlx::Type<Sqlite>,
{
    let mut list = q.separated(", ");
    for &item in items {
        list.push_bind(item);
    }
}

/// Marks rows `ids` of `table` missing since `now`.
async fn mark_missing<T>(w: &mut Writer<'_>, table: &str, ids: &[T], now: i64) -> Result<()>
where
    T: Copy + for<'t> sqlx::Encode<'t, Sqlite> + sqlx::Type<Sqlite>,
{
    for chunk in ids.chunks(ROWS_PER_STATEMENT) {
        let mut q = QueryBuilder::new(format!("UPDATE {table} SET missing_since = "));
        q.push_bind(now)
            .push(", updated_at = ")
            .push_bind(now)
            .push(" WHERE id IN (");
        push_list(&mut q, chunk);
        q.push(")");
        q.build().execute(w.conn(chunk.len()).await?).await?;
    }
    Ok(())
}

/// Runs a scan's writes in transactions of about [`BATCH_ROWS`] rows, so
/// other writers get a turn between them. A scan that fails partway leaves
/// the transactions committed so far (new rows first, then updates, then
/// missing marks); the next scan reconciles them.
struct Writer<'d> {
    db: &'d Db,
    tx: Option<sqlx::Transaction<'static, Sqlite>>,
    /// Rows written in the open transaction.
    rows: usize,
}

impl Writer<'_> {
    /// The connection for the next statement, which writes `rows` rows:
    /// the open transaction, or a new one once it is full.
    async fn conn(&mut self, rows: usize) -> Result<&mut SqliteConnection> {
        if self.rows + rows > BATCH_ROWS
            && let Some(tx) = self.tx.take()
        {
            tx.commit().await?;
            self.rows = 0;
        }
        let tx = match self.tx.take() {
            Some(tx) => tx,
            None => self.db.begin_write().await?,
        };
        self.rows += rows;
        self.db.note_statements(1);
        Ok(&mut **self.tx.insert(tx))
    }

    /// Commits the open transaction.
    async fn finish(self) -> Result<()> {
        if let Some(tx) = self.tx {
            tx.commit().await?;
        }
        Ok(())
    }
}
