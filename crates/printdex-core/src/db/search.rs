//! Full-text model search and library statistics.

use std::collections::HashMap;

use sqlx::{QueryBuilder, Row, Sqlite};

use crate::db::Db;
use crate::db::numbers::{NumberQuery, parse_number_query};
use crate::error::Result;
use crate::fit::{EPSILON, FitState, Volume};
use crate::grouping::ModelKind;
use crate::ids::{CollectionId, LibraryId, ModelId, PrinterId};
use crate::model_data::{AttemptResult, LastPrint, Material, PrintSettings, Supports, name_key};
use crate::sections::SectionKey;
use crate::time::now_ms;
use crate::walk::PrintableFormat;

/// What a smart filter keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Smart {
    /// No print attempt logged.
    NeverPrinted,
    /// The latest attempt failed.
    FailedLast,
    /// First seen in the last seven days.
    AddedThisWeek,
    /// No longer found in its library (kept while it has user data).
    Missing,
    /// Starred by the user.
    Favourites,
}

/// Length of "this week" for [`Smart::AddedThisWeek`].
pub const WEEK_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Which models a search looks at (the sidebar selection).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    #[default]
    All,
    Library(LibraryId),
    Collection(CollectionId),
    /// Models with this tag (matched ignoring case).
    Tag(String),
    Smart(Smart),
    /// Models inside folder `path` of a library, at any depth. `path` is
    /// relative to the library root, without leading or trailing `/`.
    Folder(LibraryId, String),
}

/// A folder holding models, for the sidebar's folder tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderCount {
    pub library_id: LibraryId,
    /// Relative to the library root, without leading or trailing `/`.
    pub path: String,
    /// Present models inside it, at any depth.
    pub count: u64,
}

/// The recipe facts cards show.
#[derive(Clone, Debug, PartialEq)]
pub struct RecipeFacts {
    pub material: Option<Material>,
    pub supports: Option<Supports>,
    pub layer_mm: Option<f32>,
}

/// One search result.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelHit {
    pub id: ModelId,
    pub library_id: LibraryId,
    pub name: String,
    pub rel_path: String,
    pub kind: ModelKind,
    /// Catalogue number in its library (№ 0412).
    pub number: Option<u32>,
    /// Parts present on disk; a single file saved in several formats is
    /// one part.
    pub part_count: u32,
    pub missing: bool,
    /// When Printdex first saw the model, unix milliseconds.
    pub created_at: i64,
    /// The material previews are drawn in: the recipe's, else the latest
    /// attempt's.
    pub material: Option<Material>,
    /// The ramp the cover preview is drawn in: `material`, else what the
    /// cover part's 3MF settings or path name.
    pub preview_material: printdex_render::Material,
    pub recipe: Option<RecipeFacts>,
    pub last_print: Option<LastPrint>,
    /// Starred by the user.
    pub favourite: bool,
    /// Its place in the print queue, from 1 (next up); `None` when it
    /// isn't queued (or its entry is done).
    pub queue_place: Option<u32>,
    /// How it fits the printers; `Unknown` until [`crate::Engine::hits_for`]
    /// judges it.
    pub fit: FitState,
    /// The longest side of its biggest measured part, in mm; set along
    /// with `fit`.
    pub fit_largest: Option<f32>,
}

/// One model of an ordered search result, without its card facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ModelRef {
    pub id: ModelId,
    pub library_id: LibraryId,
}

/// A run of results in one folder section: `refs[start..start + len]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub key: SectionKey,
    pub start: usize,
    pub len: usize,
}

/// Every match of a search, in order, as ids (see [`Db::search_refs`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchRefs {
    pub refs: Vec<ModelRef>,
    /// Folder sections of `refs`; empty when the search isn't grouped.
    pub sections: Vec<Section>,
}

/// The section key of folder `folder` (`''`: loose) below `root`; what
/// [`crate::section_key`] gives for a model in it.
fn section_of(root: &str, library_id: LibraryId, folder: &str) -> SectionKey {
    SectionKey {
        library_id,
        path: match (root.is_empty(), folder.is_empty()) {
            (_, true) => root.to_owned(),
            (true, false) => folder.to_owned(),
            (false, false) => format!("{root}/{folder}"),
        },
        loose: folder.is_empty(),
    }
}

/// Row counts across all libraries. `models`, `parts` and `assets` count
/// rows present on disk; missing models are counted separately.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub libraries: u64,
    pub models: u64,
    pub parts: u64,
    pub assets: u64,
    pub missing_models: u64,
}

/// Model counts for the sidebar's smart filters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SmartCounts {
    pub never_printed: u64,
    pub failed_last: u64,
    pub added_this_week: u64,
    pub missing: u64,
    pub favourites: u64,
}

/// Structured narrowing of a search. The default narrows nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchFilter {
    /// Keep models with at least one present part in one of these formats.
    /// Empty keeps every model.
    pub formats: Vec<PrintableFormat>,
    /// `Some(true)`: two or more present parts; `Some(false)`: at most one.
    pub multi_part: Option<bool>,
    /// Keep models whose material (recipe, else latest attempt; without
    /// either, any part's 3MF slicer material or path word) is one of
    /// these. Empty keeps every model.
    pub materials: Vec<Material>,
    /// Keep models with at least one measured present part that fits one
    /// of these printers' build volumes (fully fitting and partly fitting
    /// models). The app passes the volumes; the db doesn't read printers.
    pub fits_on: Vec<(PrinterId, Volume)>,
}

impl SearchFilter {
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty()
            && self.multi_part.is_none()
            && self.materials.is_empty()
            && self.fits_on.is_empty()
    }
}

/// Result order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SortOrder {
    /// Relevance for text searches, name for blank searches.
    #[default]
    Name,
    RecentlyAdded,
    /// Order of adding, inside a collection; name elsewhere.
    Collection,
}

/// How results are arranged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Grouping {
    /// One run, in the sort order.
    #[default]
    Flat,
    /// In folder sections one level below the scope root (see
    /// [`crate::sections`]), loose models first; the sort order applies
    /// inside each section. A collection in its own order stays flat.
    Folder,
}

/// Counts models per ancestor folder of each `rel_path`.
fn folder_counts(rows: Vec<(LibraryId, String)>) -> Vec<FolderCount> {
    let mut counts: std::collections::BTreeMap<(LibraryId, String), u64> =
        std::collections::BTreeMap::new();
    for (lib, rel) in rows {
        let mut end = 0;
        while let Some(i) = rel[end..].find('/') {
            end += i;
            *counts.entry((lib, rel[..end].to_owned())).or_default() += 1;
            end += 1;
        }
    }
    counts
        .into_iter()
        .map(|((library_id, path), count)| FolderCount {
            library_id,
            path,
            count,
        })
        .collect()
}

/// Turns what the user typed into a safe FTS5 query: every whitespace-separated
/// token becomes a quoted prefix term, so FTS5 syntax is searched literally.
/// `None` when nothing searchable is left.
pub fn to_fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = search_tokens(input).map(|t| format!("\"{t}\"*")).collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// The searchable tokens of `input`, without quotes.
fn search_tokens(input: &str) -> impl Iterator<Item = String> {
    input
        .split_whitespace()
        .map(|t| t.replace('"', ""))
        // Tokens without a letter or digit ("*", "-", ".") match nothing
        // useful and confuse FTS5; drop them.
        .filter(|t| t.chars().any(char::is_alphanumeric))
}

/// Above this many text matches a search is listed by name instead of
/// ranked with bm25: ranking 273k matches of "s" took ~350 ms, a name-index
/// walk stops at the limit.
pub(crate) const BROAD_MATCHES: usize = 20_000;

/// Whether a text search with about `match_estimate` matches is ranked by
/// relevance (else it is listed by name). `broad` is [`BROAD_MATCHES`]
/// outside tests.
pub(crate) fn rank_by_bm25(match_estimate: usize, broad: usize) -> bool {
    match_estimate <= broad
}

/// Whether `input` is listed by name without counting its matches: every
/// token is a single character, a prefix of a large share of any library
/// and one relevance says little about. A longer token in the query (as
/// in "dragon s") may narrow it to a few models, so that is counted.
pub(crate) fn broad_without_count(input: &str) -> bool {
    let mut tokens = search_tokens(input).peekable();
    tokens.peek().is_some() && tokens.all(|t| t.chars().count() == 1)
}

/// What a search matches on.
enum Text {
    /// Blank: everything.
    All,
    Fts(String),
    /// An FTS query matching more than [`BROAD_MATCHES`] models: listed by
    /// name, since ranking them all costs more than a keystroke may.
    Broad(String),
    /// A catalogue number; plain digits also match text.
    Number(NumberQuery, Option<String>),
}

fn text_query(input: &str) -> Text {
    match (parse_number_query(input), to_fts_query(input)) {
        (Some(n), _) if n.exact => Text::Number(n, None),
        (Some(n), fts) => Text::Number(n, fts),
        (None, Some(fts)) => Text::Fts(fts),
        (None, None) => Text::All,
    }
}

/// SQL for a model's latest attempt column `col` (correlated on `m`).
fn latest(col: &str) -> String {
    format!(
        "(SELECT a.{col} FROM attempts a WHERE a.model_id = m.id ORDER BY a.printed_at DESC, a.id DESC LIMIT 1)"
    )
}

/// SQL for a model's preview material key: the recipe's, else the latest
/// print's (kept on the row by migration 0017's triggers).
fn material_sql() -> String {
    "m.own_material".to_owned()
}

/// A known material's bit in `models.part_materials` (migration 0017);
/// `None` for one only the parts table can answer.
fn part_material_bit(m: &Material) -> Option<i64> {
    Some(match m {
        Material::Pla => 1,
        Material::Petg => 2,
        Material::Abs => 4,
        Material::Asa => 8,
        Material::Tpu => 16,
        Material::Pa => 32,
        Material::Pc => 64,
        Material::Other(_) => return None,
    })
}

/// Pushes `FROM … WHERE …` for a search: present models in `scope`,
/// matching `fts` and `filter`.
fn push_from_where(
    q: &mut QueryBuilder<Sqlite>,
    scope: &Scope,
    text: &Text,
    filter: &SearchFilter,
) {
    push_from_where_with(q, scope, text, filter, false);
}

/// [`push_from_where`]; `scan` reads `models` without its indexes.
fn push_from_where_with(
    q: &mut QueryBuilder<Sqlite>,
    scope: &Scope,
    text: &Text,
    filter: &SearchFilter,
    scan: bool,
) {
    match text {
        Text::Fts(_) => q.push(" FROM models_fts f JOIN models m ON m.rowid = f.rowid"),
        _ if scan => q.push(" FROM models m NOT INDEXED"),
        _ => q.push(" FROM models m"),
    };
    if let Scope::Collection(c) = scope {
        q.push(" JOIN collection_models cm ON cm.model_id = m.id AND cm.collection_id = ")
            .push_bind(*c);
    }
    if *scope == Scope::Smart(Smart::Missing) {
        q.push(" WHERE m.missing_since IS NOT NULL");
    } else {
        q.push(" WHERE m.missing_since IS NULL");
    }
    match text {
        Text::All => {}
        Text::Fts(fts) => {
            q.push(" AND models_fts MATCH ").push_bind(fts.clone());
        }
        Text::Broad(fts) => {
            // `+` keeps the planner from driving the query by the matches
            // (then sorting them all): it walks the name index instead,
            // probing the matches, and stops at the limit.
            q.push(" AND +m.rowid IN (SELECT rowid FROM models_fts WHERE models_fts MATCH ")
                .push_bind(fts.clone())
                .push(")");
        }
        Text::Number(n, None) => {
            q.push(" AND m.number = ").push_bind(i64::from(n.number));
        }
        Text::Number(n, Some(fts)) => {
            q.push(" AND (m.number = ")
                .push_bind(i64::from(n.number))
                .push(" OR m.rowid IN (SELECT rowid FROM models_fts WHERE models_fts MATCH ")
                .push_bind(fts.clone())
                .push("))");
        }
    }
    match scope {
        Scope::All | Scope::Collection(_) => {}
        Scope::Library(id) => {
            q.push(" AND m.library_id = ").push_bind(*id);
        }
        Scope::Tag(name) => {
            q.push(
                " AND m.id IN (SELECT mt.model_id FROM model_tags mt JOIN tags t ON t.id = mt.tag_id WHERE t.name_key = ",
            )
            .push_bind(name_key(name))
            .push(")");
        }
        Scope::Smart(Smart::NeverPrinted) => {
            q.push(" AND NOT EXISTS (SELECT 1 FROM attempts a WHERE a.model_id = m.id)");
        }
        Scope::Smart(Smart::FailedLast) => {
            q.push(format!(" AND {} = 'failed'", latest("result")));
        }
        Scope::Smart(Smart::AddedThisWeek) => {
            q.push(" AND m.created_at >= ")
                .push_bind(now_ms() - WEEK_MS);
        }
        Scope::Smart(Smart::Missing) => {}
        Scope::Smart(Smart::Favourites) => {
            q.push(" AND m.favourite = 1");
        }
        Scope::Folder(id, path) => {
            // '0' sorts right after '/', so the range is everything under
            // `path/` and uses the (library_id, rel_path) index.
            q.push(" AND m.library_id = ")
                .push_bind(*id)
                .push(" AND m.rel_path >= ")
                .push_bind(format!("{path}/"))
                .push(" AND m.rel_path < ")
                .push_bind(format!("{path}0"));
        }
    }
    // Both read the model row: its present parts and their formats are
    // kept there (migration 0014's triggers).
    if !filter.formats.is_empty() {
        let mask = filter.formats.iter().fold(0, |m, f| m | i64::from(f.bit()));
        q.push(" AND m.formats & ").push_bind(mask).push(" <> 0");
    }
    if let Some(multi) = filter.multi_part {
        q.push(" AND (m.part_count >= 2) = ").push_bind(multi);
    }
    if !filter.fits_on.is_empty() {
        // A part measured for an older version of its file doesn't count.
        q.push(" AND (");
        for (i, (_, vol)) in filter.fits_on.iter().enumerate() {
            if i > 0 {
                q.push(" OR ");
            }
            let [a, b, c] = vol.sorted().map(|v| f64::from(v) + f64::from(EPSILON));
            // Every part fits whole (the model row's maxima, migration 0025)
            // before the per-part check, which runs only for the rest.
            q.push("(m.fit_max_a <= ")
                .push_bind(a)
                .push(" AND m.fit_max_b <= ")
                .push_bind(b)
                .push(" AND m.fit_max_c <= ")
                .push_bind(c)
                .push(") OR ");
            q.push(
                "EXISTS (SELECT 1 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL \
                 AND p.measured_fp IS p.fp_hash AND p.fit_a <= ",
            )
            .push_bind(a)
            .push(" AND p.fit_b <= ")
            .push_bind(b)
            .push(" AND p.fit_c <= ")
            .push_bind(c)
            .push(")");
        }
        q.push(")");
    }
    if !filter.materials.is_empty() {
        // The recipe's (else latest print's) material decides; a model
        // with neither matches by what its parts' 3MF settings or paths name.
        let mat = material_sql();
        q.push(format!(" AND CASE WHEN {mat} IS NOT NULL THEN {mat} IN ("));
        let mut sep = q.separated(", ");
        for m in &filter.materials {
            sep.push_bind(m.key());
        }
        // Known materials read the row's part bits; another one (a 3MF
        // naming something else) still looks at the parts.
        let bits: Option<Vec<i64>> = filter.materials.iter().map(part_material_bit).collect();
        if let Some(bits) = bits {
            let mask = bits.iter().fold(0, |a, b| a | b);
            q.push(") ELSE m.part_materials & ")
                .push_bind(mask)
                .push(" <> 0 END");
            return;
        }
        q.push(
            ") ELSE EXISTS (SELECT 1 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL \
             AND coalesce(p.file_material, nullif(p.path_material, '')) IN (",
        );
        let mut sep = q.separated(", ");
        for m in &filter.materials {
            sep.push_bind(m.key());
        }
        q.push(")) END");
    }
}

/// Pushes a count query (`SELECT count(*) FROM … WHERE …`) onto `q`.
///
/// A chip over the whole library (or a smart filter) counts by reading
/// every row: given `missing_since IS NULL`, the planner otherwise walks
/// the partial name index and looks up each row (a PETG count at 42k
/// models: 72 ms by the index, 54 ms by the table). A blank count keeps
/// the index (it covers the count); text, collections, tags and folders
/// narrow through their own indexes. The search query keeps it too: it
/// stops at the limit along the name order, which a common material
/// reaches early (PLA: 22 ms by the index, 75 ms by the table).
fn push_count(q: &mut QueryBuilder<Sqlite>, scope: &Scope, text: &Text, filter: &SearchFilter) {
    let scan = matches!(text, Text::All)
        && !filter.is_empty()
        && matches!(scope, Scope::All | Scope::Smart(_));
    q.push("SELECT count(*)");
    push_from_where_with(q, scope, text, filter, scan);
}

/// Whether `sort` in `scope` ranks text matches by relevance.
fn ranks(sort: SortOrder, scope: &Scope) -> bool {
    !matches!(
        (sort, scope),
        (SortOrder::RecentlyAdded, _) | (SortOrder::Collection, Scope::Collection(_))
    )
}

/// Pushes the columns [`hit_from_row`] reads (`SELECT …`, no `FROM`).
fn push_select(q: &mut QueryBuilder<Sqlite>) {
    q.push(format!(
        "SELECT m.id, m.library_id, m.name, m.rel_path, m.kind, m.created_at, m.number, m.missing_since,
                CASE WHEN m.kind = 'file' THEN min(m.part_count, 1) ELSE m.part_count END as part_count,
                (SELECT r.settings FROM recipes r WHERE r.model_id = m.id) as recipe,
                {} as last_result, {} as last_at,
                (SELECT count(*) FROM attempts a WHERE a.model_id = m.id AND a.result = 'success') as successes,
                {} as material,
                (SELECT p.rel_path FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL
                   ORDER BY p.rel_path LIMIT 1) as cover_path,
                (SELECT p.file_material FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL
                   ORDER BY p.rel_path LIMIT 1) as cover_material,
                m.favourite,
                (SELECT (SELECT count(*) FROM queue_order q2 WHERE q2.done_at IS NULL
                           AND (q2.position < q.position
                                OR (q2.position = q.position AND (q2.tie < q.tie
                                    OR (q2.tie = q.tie AND q2.model_id <= q.model_id)))))
                   FROM queue_order q WHERE q.model_id = m.id AND q.done_at IS NULL) as queue_place",
        latest("result"),
        latest("printed_at"),
        material_sql()
    ));
}

/// Whether results keep a collection's own order.
fn in_own_order(sort: SortOrder, scope: &Scope) -> bool {
    matches!((sort, scope), (SortOrder::Collection, Scope::Collection(_)))
}

/// Pushes the order keys of folder sections (ending in `, `): library by
/// name where several can show, then the first folder below the scope
/// root, `''` (loose models) first. Mirrors [`crate::section_key`].
fn push_section_order(q: &mut QueryBuilder<Sqlite>, scope: &Scope) {
    if !matches!(scope, Scope::Library(_) | Scope::Folder(..)) {
        q.push(
            "(SELECT l.display_name FROM libraries l WHERE l.id = m.library_id) \
             COLLATE NATURAL_ORDER, m.library_id, ",
        );
    }
    q.push(section_sql(scope)).push(" COLLATE NATURAL_ORDER, ");
}

/// SQL for a model's section folder below the scope root: its first
/// folder there, `''` for a loose model.
fn section_sql(scope: &Scope) -> String {
    let root = crate::scope_root(scope);
    let rest = if root.is_empty() {
        "m.rel_path".to_owned()
    } else {
        // Folder scopes only hold paths under `root/`; substr counts
        // characters, not bytes.
        format!("substr(m.rel_path, {})", root.chars().count() + 2)
    };
    format!(
        "CASE WHEN instr({rest}, '/') > 0 THEN substr({rest}, 1, instr({rest}, '/') - 1) \
         ELSE '' END"
    )
}

/// What a search query selects.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Columns {
    /// Everything [`hit_from_row`] reads.
    Hits,
    /// `x`: the id and library id in hex (64 characters).
    Refs,
}

/// Pushes a whole search query (`SELECT … LIMIT limit`) onto `q`; no
/// limit when `limit` is `None`.
#[allow(clippy::too_many_arguments)] // private; one call site per column set
fn push_search(
    q: &mut QueryBuilder<Sqlite>,
    columns: Columns,
    scope: &Scope,
    text: &Text,
    filter: &SearchFilter,
    sort: SortOrder,
    grouping: Grouping,
    limit: Option<u32>,
) {
    let sections = grouping == Grouping::Folder && !in_own_order(sort, scope);
    match columns {
        Columns::Hits => push_select(q),
        Columns::Refs => {
            q.push("SELECT hex(m.id) || hex(m.library_id) AS x");
        }
    }
    push_from_where(q, scope, text, filter);
    q.push(" ORDER BY ");
    // Sections stay whole: a numbered model leads its own section.
    if sections && columns == Columns::Refs {
        // Runs of one section, put in natural order in Rust: a natural
        // collation in the sort costs a callback per comparison (1.4 s
        // for 112k models).
        q.push("m.library_id, ").push(section_sql(scope)).push(", ");
    } else if sections {
        push_section_order(q, scope);
    }
    if let Text::Number(n, _) = text {
        // The model with that number first.
        q.push("(m.number = ")
            .push_bind(i64::from(n.number))
            .push(") DESC, ");
    }
    match (sort, scope, text) {
        (SortOrder::Collection, Scope::Collection(_), _) => q.push("cm.position, "),
        (SortOrder::RecentlyAdded, _, _) => q.push("m.created_at DESC, "),
        (_, _, Text::Fts(_)) => q.push("bm25(models_fts, 10.0, 1.0, 4.0, 1.0, 1.0), "),
        _ => q.push(""),
    };
    q.push("m.name COLLATE NOCASE, m.rel_path");
    if let Some(limit) = limit {
        q.push(" LIMIT ").push_bind(i64::from(limit));
    }
}

fn hit_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<ModelHit> {
    let kind: String = row.try_get("kind")?;
    let recipe: Option<String> = row.try_get("recipe")?;
    let last_result: Option<String> = row.try_get("last_result")?;
    let last_at: Option<i64> = row.try_get("last_at")?;
    let successes: i64 = row.try_get("successes")?;
    let material: Option<String> = row.try_get("material")?;
    let part_count: i64 = row.try_get("part_count")?;
    let number: Option<i64> = row.try_get("number")?;
    let recipe = recipe.map(|s| {
        let settings: PrintSettings = serde_json::from_str(&s).unwrap_or_default();
        RecipeFacts {
            material: settings.material,
            supports: settings.supports,
            layer_mm: settings.layer_mm,
        }
    });
    let last_print = match (
        last_result.as_deref().and_then(AttemptResult::from_db),
        last_at,
    ) {
        (Some(result), Some(at)) => Some(LastPrint {
            result,
            at,
            successes: u32::try_from(successes).unwrap_or(0),
        }),
        _ => None,
    };
    // The recipe's own spelling wins over the stored lower-case key.
    let material = recipe
        .as_ref()
        .and_then(|r| r.material.clone())
        .or_else(|| material.as_deref().and_then(Material::parse));
    // The cover part's preview material, as `Db::part_source` works it out,
    // so the well under a preview matches the preview's own colour.
    let cover_path: Option<String> = row.try_get("cover_path")?;
    let cover_material: Option<String> = row.try_get("cover_material")?;
    let preview_material = match super::thumbs::ramp(material.clone()) {
        printdex_render::Material::Unknown => super::thumbs::ramp(
            cover_material
                .as_deref()
                .and_then(Material::parse)
                .or_else(|| cover_path.as_deref().and_then(Material::infer_from_path)),
        ),
        m => m,
    };
    Ok(ModelHit {
        id: row.try_get("id")?,
        library_id: row.try_get("library_id")?,
        name: row.try_get("name")?,
        rel_path: row.try_get("rel_path")?,
        kind: ModelKind::from_db(&kind).unwrap_or(ModelKind::Folder),
        number: number.and_then(|n| u32::try_from(n).ok()),
        part_count: u32::try_from(part_count).unwrap_or(u32::MAX),
        missing: row.try_get::<Option<i64>, _>("missing_since")?.is_some(),
        created_at: row.try_get("created_at")?,
        material,
        preview_material,
        recipe,
        last_print,
        favourite: row.try_get("favourite")?,
        queue_place: row
            .try_get::<Option<i64>, _>("queue_place")?
            .and_then(|n| u32::try_from(n).ok()),
        fit: FitState::Unknown,
        fit_largest: None,
    })
}

impl Db {
    /// Models matching `input` across all libraries, by name; see
    /// [`Db::search_models_in`].
    pub async fn search_models(&self, input: &str, limit: u32) -> Result<Vec<ModelHit>> {
        self.search_models_in(
            &Scope::All,
            input,
            &SearchFilter::default(),
            SortOrder::Name,
            limit,
        )
        .await
    }

    /// Models matching `input` (prefix match on name, path, tags, notes and
    /// recipe text, name ranked highest), or all models when `input` is
    /// blank, in `scope` and narrowed by `filter`. With [`SortOrder::Name`],
    /// text searches are ranked by relevance (sorted by name when they
    /// match more than [`BROAD_MATCHES`] models across all libraries) and
    /// blank searches sorted by name; [`SortOrder::RecentlyAdded`] puts the newest first;
    /// [`SortOrder::Collection`] keeps a collection's order. Missing models
    /// are left out.
    pub async fn search_models_in(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        limit: u32,
    ) -> Result<Vec<ModelHit>> {
        self.search_models_with(
            scope,
            input,
            filter,
            sort,
            Grouping::Flat,
            limit,
            BROAD_MATCHES,
        )
        .await
    }

    /// [`Db::search_models_in`] arranged by `grouping`.
    pub async fn search_models_grouped(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        grouping: Grouping,
        limit: u32,
    ) -> Result<Vec<ModelHit>> {
        self.search_models_with(scope, input, filter, sort, grouping, limit, BROAD_MATCHES)
            .await
    }

    /// [`Db::search_models_in`] with the bm25 threshold as a parameter.
    #[allow(clippy::too_many_arguments)] // crate-private; `broad` is a test hook
    pub(crate) async fn search_models_with(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        grouping: Grouping,
        limit: u32,
        broad: usize,
    ) -> Result<Vec<ModelHit>> {
        let text = self.plan_text(scope, input, sort, broad).await?;
        let mut q = QueryBuilder::<Sqlite>::new("");
        push_search(
            &mut q,
            Columns::Hits,
            scope,
            &text,
            filter,
            sort,
            grouping,
            Some(limit),
        );
        let rows = q.build().fetch_all(self.reader()).await?;
        rows.iter().map(hit_from_row).collect()
    }

    /// Every model matching, in the order [`Db::search_models_grouped`]
    /// gives, as ids only (no card facts), with their folder sections when
    /// grouped. No limit: the app loads card facts per visible page with
    /// [`Db::hits_by_id`].
    pub async fn search_refs(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        grouping: Grouping,
    ) -> Result<SearchRefs> {
        self.search_refs_with(scope, input, filter, sort, grouping, BROAD_MATCHES)
            .await
    }

    /// [`Db::search_refs`] with the bm25 threshold as a parameter.
    pub(crate) async fn search_refs_with(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
        sort: SortOrder,
        grouping: Grouping,
        broad: usize,
    ) -> Result<SearchRefs> {
        let text = self.plan_text(scope, input, sort, broad).await?;
        let grouped = grouping == Grouping::Folder && !in_own_order(sort, scope);
        // One string, not a row per model: sqlx hands rows over one by one
        // (1.2 s for 112k rows, 0.1 s as one string). An aggregate over a
        // subquery keeps its ORDER BY (SQLite drops it only for count(),
        // min() and max()); `refs_match_hits_and_section_key` checks.
        let mut q = QueryBuilder::<Sqlite>::new("SELECT group_concat(x, '') FROM (");
        push_search(
            &mut q,
            Columns::Refs,
            scope,
            &text,
            filter,
            sort,
            grouping,
            None,
        );
        q.push(")");
        // Both reads see the same snapshot.
        let mut tx = self.reader().begin().await?;
        let packed: Option<String> = q.build_query_scalar().fetch_one(&mut *tx).await?;
        let packed = packed.unwrap_or_default();
        let mut refs = Vec::with_capacity(packed.len() / 64);
        for chunk in packed.as_bytes().chunks(64) {
            let (id, lib) = chunk.split_at(chunk.len().min(32));
            let parse = |b: &[u8]| {
                std::str::from_utf8(b)
                    .ok()
                    .and_then(|s| uuid::Uuid::try_parse(s).ok())
            };
            if let (Some(id), Some(lib)) = (parse(id), parse(lib)) {
                refs.push(ModelRef {
                    id: ModelId(id),
                    library_id: LibraryId(lib),
                });
            }
        }
        // Runs of one section, in the order the search gave them (library
        // id, then folder, byte order): (library, folder, start, len).
        let mut runs: Vec<(LibraryId, String, usize, usize)> = Vec::new();
        if grouped {
            let sec = section_sql(scope);
            let mut q = QueryBuilder::<Sqlite>::new(format!(
                "SELECT m.library_id, {sec} AS section, count(*)"
            ));
            push_from_where(&mut q, scope, &text, filter);
            q.push(" GROUP BY m.library_id, section ORDER BY m.library_id, section");
            let rows: Vec<(LibraryId, String, i64)> =
                q.build_query_as().fetch_all(&mut *tx).await?;
            let mut start = 0;
            for (lib, folder, n) in rows {
                let n = usize::try_from(n).unwrap_or(0);
                runs.push((lib, folder, start, n));
                start += n;
            }
            if start != refs.len() {
                return Err(sqlx::Error::Protocol(format!(
                    "folder sections hold {start} models, the search {}",
                    refs.len()
                ))
                .into());
            }
        }
        tx.rollback().await?;
        if runs.is_empty() {
            return Ok(SearchRefs {
                refs,
                sections: Vec::new(),
            });
        }
        // Sections in the order `push_section_order` gives: library by
        // name where several can show, then folder, loose first.
        let names: HashMap<LibraryId, String> =
            if matches!(scope, Scope::Library(_) | Scope::Folder(..)) {
                HashMap::new()
            } else {
                self.libraries()
                    .await?
                    .into_iter()
                    .map(|l| (l.id, l.display_name))
                    .collect()
            };
        let name = |id: &LibraryId| names.get(id).map_or("", String::as_str);
        runs.sort_by(|a, b| {
            crate::natural_cmp(name(&a.0), name(&b.0))
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| crate::natural_cmp(&a.1, &b.1))
        });
        let root = crate::scope_root(scope);
        let mut out = SearchRefs {
            refs: Vec::with_capacity(refs.len()),
            sections: Vec::with_capacity(runs.len()),
        };
        for (library_id, folder, start, len) in runs {
            out.sections.push(Section {
                key: section_of(root, library_id, &folder),
                start: out.refs.len(),
                len,
            });
            out.refs
                .extend_from_slice(refs.get(start..start + len).unwrap_or_default());
        }
        Ok(out)
    }

    /// How text `input` is searched: ranked when few enough models match.
    async fn plan_text(
        &self,
        scope: &Scope,
        input: &str,
        sort: SortOrder,
        broad: usize,
    ) -> Result<Text> {
        let mut text = text_query(input);
        if let Text::Fts(fts) = &text
            && ranks(sort, scope)
            && broad_without_count(input)
        {
            text = Text::Broad(fts.clone());
        }
        if let Text::Fts(fts) = &text
            && ranks(sort, scope)
        {
            // Counts at most `broad + 1` rows. FTS5 still merges every
            // matching term's doclist first; the table's `prefix='1 2 3'`
            // index keeps that to one doclist for prefixes up to three
            // characters (a few ms at 333k), longer prefixes match few terms.
            let n: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM (SELECT 1 FROM models_fts WHERE models_fts MATCH ? LIMIT ?)",
            )
            .bind(fts)
            .bind(i64::try_from(broad.saturating_add(1)).unwrap_or(i64::MAX))
            .fetch_one(self.reader())
            .await?;
            if !rank_by_bm25(usize::try_from(n).unwrap_or(0), broad) {
                text = Text::Broad(fts.clone());
            }
        }
        Ok(text)
    }

    /// Hits for models `ids`, missing ones included, in no set order.
    /// Ids of models that don't exist are left out.
    pub async fn hits_by_id(&self, ids: &[ModelId]) -> Result<Vec<ModelHit>> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(500) {
            let mut q = QueryBuilder::<Sqlite>::new("");
            push_select(&mut q);
            q.push(" FROM models m WHERE m.id IN (");
            super::organize::push_ids(&mut q, chunk);
            q.push(")");
            let rows = q.build().fetch_all(self.reader()).await?;
            for row in &rows {
                out.push(hit_from_row(row)?);
            }
        }
        Ok(out)
    }

    /// Models whose stored material columns (migration 0017) differ from
    /// what the recipes, prints and parts say.
    #[cfg(test)]
    pub(crate) async fn material_columns_drift(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM models m WHERE m.own_material IS NOT coalesce(
               (SELECT r.material FROM recipes r WHERE r.model_id = m.id),
               (SELECT a.material FROM attempts a WHERE a.model_id = m.id AND a.material IS NOT NULL
                ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
             OR m.part_materials IS NOT coalesce((
               SELECT sum(DISTINCT CASE coalesce(p.file_material, nullif(p.path_material, ''))
                 WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
                 WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END)
               FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL
                 AND coalesce(p.file_material, nullif(p.path_material, '')) IS NOT NULL), 0)",
        )
        .fetch_one(self.reader())
        .await
        .unwrap_or(-1)
    }

    /// Models whose stored fit maxima (migration 0025) differ from their
    /// present parts: the largest fit size per position, NULL when a part
    /// is unmeasured or there are none.
    #[cfg(test)]
    pub(crate) async fn fit_columns_drift(&self) -> i64 {
        sqlx::query_scalar(
            "SELECT count(*) FROM models m WHERE m.fit_max_a IS NOT (SELECT CASE WHEN count(*) = 0
                   OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0
                   THEN NULL ELSE max(p.fit_a) END
                 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL)
             OR m.fit_max_b IS NOT (SELECT CASE WHEN count(*) = 0
                   OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0
                   THEN NULL ELSE max(p.fit_b) END
                 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL)
             OR m.fit_max_c IS NOT (SELECT CASE WHEN count(*) = 0
                   OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0
                   THEN NULL ELSE max(p.fit_c) END
                 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL)",
        )
        .fetch_one(self.reader())
        .await
        .unwrap_or(-1)
    }

    /// How many present models match (all of them when `input` is blank),
    /// with the same narrowing as search and no limit.
    pub async fn count_models(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
    ) -> Result<u64> {
        let text = text_query(input);
        let mut q = QueryBuilder::<Sqlite>::new("");
        push_count(&mut q, scope, &text, filter);
        let n: i64 = q.build_query_scalar().fetch_one(self.reader()).await?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// How many present models a search matches (ignoring its `fits_on`)
    /// that have a present part waiting to be measured: not measured yet,
    /// or measured for an older version of its file, and not already
    /// failed for this version (as [`Db::unmeasured_count`] counts parts).
    pub async fn count_unmeasured(
        &self,
        scope: &Scope,
        input: &str,
        filter: &SearchFilter,
    ) -> Result<u64> {
        let text = text_query(input);
        let filter = SearchFilter {
            fits_on: Vec::new(),
            ..filter.clone()
        };
        let mut q = QueryBuilder::<Sqlite>::new("");
        push_count(&mut q, scope, &text, &filter);
        q.push(
            " AND EXISTS (SELECT 1 FROM parts p WHERE p.model_id = m.id AND p.missing_since IS NULL \
             AND (p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) \
             AND p.measure_failed_fp IS NOT p.fp_hash)",
        );
        let n: i64 = q.build_query_scalar().fetch_one(self.reader()).await?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    /// Present-model counts for the smart filters.
    pub async fn smart_counts(&self) -> Result<SmartCounts> {
        let mut out = SmartCounts::default();
        for (smart, slot) in [
            (Smart::NeverPrinted, &mut out.never_printed),
            (Smart::FailedLast, &mut out.failed_last),
            (Smart::AddedThisWeek, &mut out.added_this_week),
            (Smart::Missing, &mut out.missing),
            (Smart::Favourites, &mut out.favourites),
        ] {
            *slot = self
                .count_models(&Scope::Smart(smart), "", &SearchFilter::default())
                .await?;
        }
        Ok(out)
    }

    /// Every folder that holds present models, with how many it holds at
    /// any depth, sorted by library and path.
    pub async fn model_folders(&self) -> Result<Vec<FolderCount>> {
        let rows = sqlx::query_as::<_, (LibraryId, String)>(
            "SELECT library_id, rel_path FROM models WHERE missing_since IS NULL",
        )
        .fetch_all(self.reader())
        .await?;
        Ok(folder_counts(rows))
    }

    /// Present-model counts per library. Libraries without models are absent.
    pub async fn library_model_counts(&self) -> Result<HashMap<LibraryId, u64>> {
        let rows = sqlx::query!(
            r#"SELECT library_id as "library_id!: LibraryId", count(*) as "n!: i64"
               FROM models WHERE missing_since IS NULL GROUP BY library_id"#
        )
        .fetch_all(self.reader())
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| (r.library_id, u64::try_from(r.n).unwrap_or(0)))
            .collect())
    }

    /// Row counts.
    pub async fn stats(&self) -> Result<Stats> {
        let r = sqlx::query!(
            r#"SELECT
                 (SELECT count(*) FROM libraries) as "libraries!: i64",
                 (SELECT count(*) FROM models WHERE missing_since IS NULL) as "models!: i64",
                 (SELECT count(*) FROM parts WHERE missing_since IS NULL) as "parts!: i64",
                 (SELECT count(*) FROM assets WHERE missing_since IS NULL) as "assets!: i64",
                 (SELECT count(*) FROM models WHERE missing_since IS NOT NULL) as "missing_models!: i64""#
        )
        .fetch_one(self.reader())
        .await?;
        let n = |v: i64| u64::try_from(v).unwrap_or(0);
        Ok(Stats {
            libraries: n(r.libraries),
            models: n(r.models),
            parts: n(r.parts),
            assets: n(r.assets),
            missing_models: n(r.missing_models),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Library, LibraryKind};
    use crate::ids::{AssetId, PartId};
    use std::path::PathBuf;

    struct Fx {
        _d: tempfile::TempDir,
        db: Db,
        lib: LibraryId,
    }

    async fn fx() -> Fx {
        let d = tempfile::tempdir().unwrap();
        let db = Db::open(&d.path().join("t.db")).await.unwrap();
        let lib = Library {
            id: LibraryId::new(),
            path: PathBuf::from("/lib"),
            display_name: "lib".into(),
            kind: LibraryKind::Local,
            change_mode: crate::db::ChangeMode::Auto,
            sidecar_enabled: true,
            last_full_scan_at: None,
            read_only: false,
            folder_count: None,
        };
        db.insert_library(&lib).await.unwrap();
        Fx {
            _d: d,
            db,
            lib: lib.id,
        }
    }

    impl Fx {
        async fn model(&self, rel_path: &str, name: &str, missing: bool) -> ModelId {
            let id = ModelId::new();
            sqlx::query(
                "INSERT INTO models (id, library_id, rel_path, name, kind, missing_since, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'folder', ?, 1, 1)",
            )
            .bind(id)
            .bind(self.lib)
            .bind(rel_path)
            .bind(name)
            .bind(missing.then_some(5_i64))
            .execute(self.db.writer())
            .await
            .unwrap();
            id
        }

        async fn part(&self, model: ModelId, rel_path: &str) {
            sqlx::query(
                "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'stl', 1, 1, 1, 1)",
            )
            .bind(PartId::new())
            .bind(model)
            .bind(self.lib)
            .bind(rel_path)
            .execute(self.db.writer())
            .await
            .unwrap();
        }

        async fn asset(&self, model: ModelId, rel_path: &str) {
            sqlx::query(
                "INSERT INTO assets (id, model_id, library_id, rel_path, size, mtime_ns, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 1, 1, 1, 1)",
            )
            .bind(AssetId::new())
            .bind(model)
            .bind(self.lib)
            .bind(rel_path)
            .execute(self.db.writer())
            .await
            .unwrap();
        }

        async fn names(&self, q: &str, limit: u32) -> Vec<String> {
            self.db
                .search_models(q, limit)
                .await
                .unwrap()
                .into_iter()
                .map(|h| h.name)
                .collect()
        }
    }

    #[test]
    fn fts_query_escapes_syntax() {
        assert_eq!(
            to_fts_query("dragon (v2)").as_deref(),
            Some("\"dragon\"* \"(v2)\"*")
        );
        assert_eq!(
            to_fts_query("say \"hi\" -x AND").as_deref(),
            Some("\"say\"* \"hi\"* \"-x\"* \"AND\"*")
        );
        assert_eq!(to_fts_query("   "), None);
        assert_eq!(to_fts_query("\" \"\""), None);
    }

    #[test]
    fn symbol_only_search_tokens_are_dropped() {
        let plain = to_fts_query("dragon");
        assert_eq!(to_fts_query("dragon *"), plain);
        assert_eq!(to_fts_query("dragon -"), plain);
        assert_eq!(to_fts_query("dragon . -- **"), plain);
        assert_eq!(to_fts_query("* -"), None);
    }

    #[tokio::test]
    async fn search_prefix_matches_name() {
        let f = fx().await;
        f.model("Red Dragon", "Red Dragon", false).await;
        f.model("Orc Warrior", "Orc Warrior", false).await;
        assert_eq!(f.names("drag", 50).await, ["Red Dragon"]);
    }

    #[tokio::test]
    async fn search_matches_path_segments() {
        let f = fx().await;
        f.model("Minis/Dragons/Red", "Red", false).await;
        assert_eq!(f.names("minis", 50).await, ["Red"]);
    }

    #[tokio::test]
    async fn search_is_diacritic_insensitive() {
        let f = fx().await;
        f.model("Drachen_Ü", "Drachen_Ü", false).await;
        assert_eq!(f.names("drachen u", 50).await, ["Drachen_Ü"]);
    }

    #[tokio::test]
    async fn search_ranks_name_over_path() {
        let f = fx().await;
        f.model("Dragon Pack/Knight", "Knight", false).await;
        f.model("Misc/Dragon", "Dragon", false).await;
        assert_eq!(f.names("dragon", 50).await, ["Dragon", "Knight"]);
    }

    #[tokio::test]
    async fn blank_search_lists_all_sorted() {
        let f = fx().await;
        for n in ["beta", "Alpha", "gamma"] {
            f.model(n, n, false).await;
        }
        assert_eq!(f.names("", 50).await, ["Alpha", "beta", "gamma"]);
        assert_eq!(f.names("  ", 2).await, ["Alpha", "beta"]);
    }

    #[tokio::test]
    async fn missing_models_excluded() {
        let f = fx().await;
        f.model("Gone Dragon", "Gone Dragon", true).await;
        f.model("Red Dragon", "Red Dragon", false).await;
        assert_eq!(f.names("dragon", 50).await, ["Red Dragon"]);
        assert_eq!(f.names("", 50).await, ["Red Dragon"]);
        assert_eq!(f.db.stats().await.unwrap().missing_models, 1);
    }

    #[tokio::test]
    async fn hits_carry_part_count() {
        let f = fx().await;
        let m = f.model("Dragon", "Dragon", false).await;
        f.part(m, "Dragon/a.stl").await;
        f.part(m, "Dragon/b.stl").await;
        let hits = f.db.search_models("dragon", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, m);
        assert_eq!(hits[0].library_id, f.lib);
        assert_eq!(hits[0].rel_path, "Dragon");
        assert_eq!(hits[0].kind, ModelKind::Folder);
        assert_eq!(hits[0].part_count, 2);
        assert!(!hits[0].missing);
    }

    #[tokio::test]
    async fn stats_counts_rows() {
        let f = fx().await;
        let a = f.model("A", "A", false).await;
        let b = f.model("B", "B", false).await;
        f.part(a, "A/1.stl").await;
        f.part(a, "A/2.stl").await;
        f.part(b, "B/1.stl").await;
        f.asset(a, "A/x.jpg").await;
        assert_eq!(
            f.db.stats().await.unwrap(),
            Stats {
                libraries: 1,
                models: 2,
                parts: 3,
                assets: 1,
                missing_models: 0
            }
        );
    }

    impl Fx {
        async fn second_library(&self) -> LibraryId {
            self.second_library_named("/lib2").await
        }

        async fn model_in(&self, lib: LibraryId, rel_path: &str) -> ModelId {
            let id = ModelId::new();
            sqlx::query(
                "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'folder', 1, 1)",
            )
            .bind(id)
            .bind(lib)
            .bind(rel_path)
            .bind(rel_path)
            .execute(self.db.writer())
            .await
            .unwrap();
            id
        }
    }

    async fn grouped(f: &Fx, scope: &Scope, q: &str, limit: u32) -> Vec<String> {
        f.db.search_models_grouped(
            scope,
            q,
            &SearchFilter::default(),
            SortOrder::Name,
            Grouping::Folder,
            limit,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|h| h.name)
        .collect()
    }

    #[tokio::test]
    async fn grouped_all_orders_loose_then_folders() {
        let f = fx().await;
        f.model("Vase", "Vase", false).await;
        f.model("Part 10/Red", "Red", false).await;
        f.model("Part 2/Blue", "Blue", false).await;
        f.model("Minis/Knight", "Knight", false).await;
        assert_eq!(
            grouped(&f, &Scope::All, "", 50).await,
            ["Vase", "Knight", "Blue", "Red"]
        );
    }

    #[tokio::test]
    async fn grouped_folder_scope_sections_below_it() {
        let f = fx().await;
        f.model("Minis/Knight", "Knight", false).await;
        f.model("Minis/Dragons/Red", "Red", false).await;
        f.model("Minis/Dragons/Green", "Green", false).await;
        f.model("Minis/Bases/Round", "Round", false).await;
        f.model("Other/Vase", "Vase", false).await;
        assert_eq!(
            grouped(&f, &Scope::Folder(f.lib, "Minis".into()), "", 50).await,
            ["Knight", "Round", "Green", "Red"]
        );
    }

    #[tokio::test]
    async fn grouped_order_matches_section_key() {
        let f = fx().await;
        let other = f.second_library().await;
        for p in ["b/x/1", "a/2", "B/3", "a/b/4", "5", "c10/6", "c9/7", "A/8"] {
            f.model(p, p, false).await;
            f.model_in(other, p).await;
        }
        let hits =
            f.db.search_models_grouped(
                &Scope::All,
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                Grouping::Folder,
                100,
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 16);
        let keys: Vec<_> = hits
            .iter()
            .map(|h| crate::section_key(&Scope::All, h.library_id, &h.rel_path))
            .collect();
        let mut seen = Vec::new();
        for k in keys {
            if seen.last() != Some(&k) {
                assert!(!seen.contains(&k), "section {k:?} split in two");
                seen.push(k);
            }
        }
    }

    /// The ids search gives the hits search's order, and its sections are
    /// the runs `section_key` splits the hits into, in every scope kind.
    #[tokio::test]
    async fn refs_match_hits_and_section_key() {
        let f = fx().await;
        let other = f.second_library().await;
        for p in [
            "b/x/1", "a/2", "B/3", "a/b/4", "5", "c10/6", "c9/7", "A/8", "a/b/c/9",
        ] {
            f.model(p, p, false).await;
            f.model_in(other, p).await;
        }
        let scopes = [
            Scope::All,
            Scope::Library(f.lib),
            Scope::Folder(f.lib, "a".into()),
            Scope::Folder(f.lib, "a/b".into()),
        ];
        for scope in &scopes {
            for (grouping, sort) in [
                (Grouping::Folder, SortOrder::Name),
                (Grouping::Folder, SortOrder::RecentlyAdded),
                (Grouping::Flat, SortOrder::Name),
            ] {
                for q in ["", "a", "1"] {
                    let filter = SearchFilter::default();
                    let hits =
                        f.db.search_models_grouped(scope, q, &filter, sort, grouping, 1_000)
                            .await
                            .unwrap();
                    let refs =
                        f.db.search_refs(scope, q, &filter, sort, grouping)
                            .await
                            .unwrap();
                    let ids: Vec<ModelId> = refs.refs.iter().map(|r| r.id).collect();
                    let want: Vec<ModelId> = hits.iter().map(|h| h.id).collect();
                    assert_eq!(ids, want, "{scope:?} {grouping:?} {q:?}");
                    assert!(
                        refs.refs
                            .iter()
                            .zip(&hits)
                            .all(|(r, h)| r.library_id == h.library_id)
                    );
                    let mut runs: Vec<Section> = Vec::new();
                    if grouping == Grouping::Folder {
                        for (i, h) in hits.iter().enumerate() {
                            let key = crate::section_key(scope, h.library_id, &h.rel_path);
                            match runs.last_mut() {
                                Some(last) if last.key == key => last.len += 1,
                                _ => runs.push(Section {
                                    key,
                                    start: i,
                                    len: 1,
                                }),
                            }
                        }
                    }
                    assert_eq!(refs.sections, runs, "{scope:?} {grouping:?} {q:?}");
                }
            }
        }
    }

    /// No cap: every match comes back.
    #[tokio::test]
    async fn refs_are_not_capped() {
        let f = fx().await;
        for i in 0..120 {
            f.model(&format!("F{}/m{i}", i % 7), &format!("m{i}"), false)
                .await;
        }
        let refs =
            f.db.search_refs(
                &Scope::All,
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                Grouping::Folder,
            )
            .await
            .unwrap();
        assert_eq!(refs.refs.len(), 120);
        assert_eq!(refs.sections.len(), 7);
        assert_eq!(refs.sections.iter().map(|s| s.len).sum::<usize>(), 120);
    }

    #[tokio::test]
    async fn grouped_text_search_keeps_relevance_inside_sections() {
        let f = fx().await;
        f.model("A/dragon/Aa", "Aa", false).await;
        f.model("A/Zz dragon", "Zz dragon", false).await;
        f.model("B/dragon/Bb", "Bb", false).await;
        f.model("B/Zy dragon", "Zy dragon", false).await;
        f.model("C/Vase", "Vase", false).await;
        assert_eq!(
            grouped(&f, &Scope::All, "dragon", 50).await,
            ["Zz dragon", "Aa", "Zy dragon", "Bb"]
        );
    }

    #[tokio::test]
    async fn grouped_number_search_keeps_sections_whole() {
        let f = fx().await;
        f.model("A/one", "part 2 one", false).await;
        let b = f.model("B/two", "part 2 two", false).await;
        f.model("A/three", "part 2 three", false).await;
        sqlx::query("UPDATE models SET number = 2 WHERE id = ?")
            .bind(b)
            .execute(f.db.writer())
            .await
            .unwrap();
        // №2 lives in B: it leads B, not the whole page.
        assert_eq!(
            grouped(&f, &Scope::All, "2", 50).await,
            ["part 2 one", "part 2 three", "part 2 two"]
        );
    }

    #[tokio::test]
    async fn grouped_cap_drops_trailing_sections_only() {
        let f = fx().await;
        f.model("B/One", "One", false).await;
        f.model("B/Two", "Two", false).await;
        f.model("A/Three", "Three", false).await;
        f.model("A/Four", "Four", false).await;
        assert_eq!(
            grouped(&f, &Scope::All, "", 3).await,
            ["Four", "Three", "One"]
        );
    }

    #[tokio::test]
    async fn grouped_several_libraries_by_library_name() {
        let f = fx().await;
        // "/lib2" sorts before "lib".
        let other = f.second_library().await;
        f.model("A/Mine", "Mine", false).await;
        f.model_in(other, "Z/Theirs").await;
        assert_eq!(grouped(&f, &Scope::All, "", 50).await, ["Z/Theirs", "Mine"]);
    }

    #[tokio::test]
    async fn flat_unchanged() {
        let f = fx().await;
        for p in ["b/x/1", "a/2", "B/3", "5", "c10/6"] {
            f.model(p, p, false).await;
        }
        let flat =
            f.db.search_models_grouped(
                &Scope::All,
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                Grouping::Flat,
                50,
            )
            .await
            .unwrap();
        let before =
            f.db.search_models_in(
                &Scope::All,
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                50,
            )
            .await
            .unwrap();
        assert_eq!(flat, before);
    }

    #[tokio::test]
    async fn search_filters_by_library() {
        let f = fx().await;
        let other = f.second_library().await;
        let a = f.model_in(f.lib, "Dragon").await;
        f.model_in(other, "Dragon").await;
        let hits =
            f.db.search_models_in(
                &Scope::Library(f.lib),
                "dragon",
                &SearchFilter::default(),
                SortOrder::Name,
                50,
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, a);
        let all =
            f.db.search_models_in(
                &Scope::Library(other),
                "",
                &SearchFilter::default(),
                SortOrder::Name,
                50,
            )
            .await
            .unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(
            f.db.search_models_in(
                &Scope::All,
                "dragon",
                &SearchFilter::default(),
                SortOrder::Name,
                50
            )
            .await
            .unwrap()
            .len(),
            2
        );
    }

    #[tokio::test]
    async fn count_matches_search() {
        let f = fx().await;
        let other = f.second_library().await;
        for n in ["Red Dragon", "Blue Dragon", "Orc"] {
            f.model(n, n, false).await;
        }
        f.model("Gone Dragon", "Gone Dragon", true).await;
        f.model_in(other, "Green Dragon").await;
        assert_eq!(
            f.db.count_models(&Scope::All, "drag", &SearchFilter::default())
                .await
                .unwrap(),
            3
        );
        assert_eq!(
            f.db.count_models(&Scope::Library(f.lib), "drag", &SearchFilter::default())
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            f.db.count_models(&Scope::All, "  ", &SearchFilter::default())
                .await
                .unwrap(),
            4
        );
        assert_eq!(
            f.db.count_models(&Scope::Library(other), "", &SearchFilter::default())
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn missing_filter_lists_missing_models() {
        let f = fx().await;
        f.model("Red Dragon", "Red Dragon", false).await;
        f.model("Gone Dragon", "Gone Dragon", true).await;
        let missing = Scope::Smart(Smart::Missing);
        let hits =
            f.db.search_models_in(
                &missing,
                "",
                &SearchFilter::default(),
                SortOrder::default(),
                10,
            )
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "Gone Dragon");
        assert!(hits[0].missing);
        // Search narrows the Missing scope like any other.
        assert_eq!(
            f.db.count_models(&missing, "red", &SearchFilter::default())
                .await
                .unwrap(),
            0
        );
        assert_eq!(f.db.smart_counts().await.unwrap().missing, 1);
        // Everywhere else, missing models stay hidden.
        assert_eq!(
            f.db.count_models(&Scope::All, "dragon", &SearchFilter::default())
                .await
                .unwrap(),
            1
        );
    }

    #[tokio::test]
    async fn library_counts_per_library() {
        let f = fx().await;
        let other = f.second_library().await;
        let _empty = f.second_library_named("/lib3").await;
        f.model("A", "A", false).await;
        f.model("B", "B", false).await;
        f.model("C", "C", true).await;
        f.model_in(other, "X").await;
        let counts = f.db.library_model_counts().await.unwrap();
        assert_eq!(counts.len(), 2);
        assert_eq!(counts[&f.lib], 2);
        assert_eq!(counts[&other], 1);
    }

    impl Fx {
        async fn second_library_named(&self, path: &str) -> LibraryId {
            let lib = Library {
                id: LibraryId::new(),
                path: PathBuf::from(path),
                display_name: path.into(),
                kind: LibraryKind::Local,
                change_mode: crate::db::ChangeMode::Auto,
                sidecar_enabled: true,
                last_full_scan_at: None,
                read_only: false,
                folder_count: None,
            };
            self.db.insert_library(&lib).await.unwrap();
            lib.id
        }
    }

    impl Fx {
        async fn part_fmt(&self, model: ModelId, rel_path: &str, format: &str) {
            sqlx::query(
                "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, 1, 1, 1, 1)",
            )
            .bind(PartId::new())
            .bind(model)
            .bind(self.lib)
            .bind(rel_path)
            .bind(format)
            .execute(self.db.writer())
            .await
            .unwrap();
        }

        async fn hits(&self, q: &str, filter: &SearchFilter, sort: SortOrder) -> Vec<String> {
            self.db
                .search_models_in(&Scope::All, q, filter, sort, 50)
                .await
                .unwrap()
                .into_iter()
                .map(|h| h.name)
                .collect()
        }
    }

    #[tokio::test]
    async fn search_filters_by_format_and_parts() {
        let f = fx().await;
        let bin = f.model("Bin", "Bin", false).await;
        f.part_fmt(bin, "Bin/a.stl", "stl").await;
        f.part_fmt(bin, "Bin/b.3mf", "3mf").await;
        let hook = f.model("Hook", "Hook", false).await;
        f.part_fmt(hook, "Hook/h.stl", "stl").await;
        let vase = f.model("Vase", "Vase", false).await;
        f.part_fmt(vase, "Vase/v.obj", "obj").await;

        let three_mf = SearchFilter {
            formats: vec![PrintableFormat::ThreeMf],
            multi_part: None,
            ..SearchFilter::default()
        };
        assert_eq!(f.hits("", &three_mf, SortOrder::Name).await, ["Bin"]);
        let stl_or_obj = SearchFilter {
            formats: vec![PrintableFormat::Stl, PrintableFormat::Obj],
            multi_part: None,
            ..SearchFilter::default()
        };
        assert_eq!(
            f.hits("", &stl_or_obj, SortOrder::Name).await,
            ["Bin", "Hook", "Vase"]
        );
        let multi = SearchFilter {
            formats: vec![],
            multi_part: Some(true),
            ..SearchFilter::default()
        };
        assert_eq!(f.hits("", &multi, SortOrder::Name).await, ["Bin"]);
        let single = SearchFilter {
            formats: vec![PrintableFormat::Stl],
            multi_part: Some(false),
            ..SearchFilter::default()
        };
        assert_eq!(f.hits("", &single, SortOrder::Name).await, ["Hook"]);
        assert_eq!(f.hits("ho", &single, SortOrder::Name).await, ["Hook"]);
        assert_eq!(
            f.db.count_models(&Scope::All, "", &single).await.unwrap(),
            1
        );
        assert_eq!(f.db.count_models(&Scope::All, "", &multi).await.unwrap(), 1);
    }

    /// Time limit for the 20k-part trigger tests below. They catch a trigger
    /// that reads the whole model again for every changed part, which takes
    /// minutes (about 50 s at best on a fast machine). O(1) per part takes
    /// 1-2 s, but 11 s was seen on a busy Windows CI runner, so the limit
    /// sits well clear of both.
    const NOT_QUADRATIC: std::time::Duration = std::time::Duration::from_secs(30);

    /// The triggers keeping `models.fit_max_*` (migration 0025) follow a
    /// 20k-part model changed one statement at a time (going missing,
    /// coming back, sizes going stale and fresh, parts deleted): the
    /// maxima stay right and the whole run stays fast.
    #[tokio::test]
    async fn fit_maxima_follow_a_big_model_in_one_pass() {
        let f = fx().await;
        let m = f.model("M", "M", false).await;
        let db = f.db.writer();
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, fp_hash,
                                measured_fp, fit_a, fit_b, fit_c, created_at, updated_at)
             SELECT randomblob(16), ?1, ?2, 'M/p' || i, 'stl', 1, 1, i, i, i, i, i, 1, 1 FROM n",
        )
        .bind(m)
        .bind(f.lib)
        .execute(db)
        .await
        .unwrap();
        let started = std::time::Instant::now();
        assert_eq!(f.db.fit_columns_drift().await, 0);
        let max_a = || async move {
            sqlx::query_scalar::<_, Option<f64>>("SELECT fit_max_a FROM models WHERE id = ?")
                .bind(m)
                .fetch_one(db)
                .await
                .unwrap()
        };
        assert_eq!(max_a().await, Some(20_000.0));
        let set = |sql: &'static str| async move {
            sqlx::query(sql).bind(m).execute(db).await.unwrap();
        };
        set("UPDATE parts SET missing_since = 9 WHERE model_id = ?").await;
        assert_eq!(max_a().await, None);
        set("UPDATE parts SET missing_since = NULL WHERE model_id = ?").await;
        assert_eq!(max_a().await, Some(20_000.0));
        set("UPDATE parts SET measured_fp = NULL WHERE model_id = ?").await;
        assert_eq!(max_a().await, None);
        set("UPDATE parts SET measured_fp = fp_hash WHERE model_id = ?").await;
        assert_eq!(max_a().await, Some(20_000.0));
        set("DELETE FROM parts WHERE model_id = ? AND fit_a > 19000").await;
        assert_eq!(max_a().await, Some(19_000.0));
        assert_eq!(f.db.fit_columns_drift().await, 0);
        let took = started.elapsed();
        assert!(took < NOT_QUADRATIC, "{took:?}");
    }

    /// The triggers keeping `models.part_count` and `models.formats` cost
    /// O(1) per changed part: a 20k-part model going missing and coming
    /// back (one statement each, as a scan writes them) stays fast, and
    /// the columns stay right part by part.
    #[tokio::test]
    async fn part_columns_follow_a_big_model_in_constant_time() {
        let f = fx().await;
        let m = f.model("M", "M", false).await;
        let db = f.db.writer();
        let cols = || async move {
            sqlx::query_as::<_, (i64, i64)>("SELECT part_count, formats FROM models WHERE id = ?")
                .bind(m)
                .fetch_one(db)
                .await
                .unwrap()
        };
        sqlx::query(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000)
             INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns, created_at, updated_at)
             SELECT randomblob(16), ?1, ?2, 'M/p' || i, CASE WHEN i % 1000 = 0 THEN 'obj' ELSE 'stl' END,
                    1, 1, 1, 1 FROM n",
        )
        .bind(m)
        .bind(f.lib)
        .execute(f.db.writer())
        .await
        .unwrap();
        assert_eq!(cols().await, (20_000, 1 | 4));

        let started = std::time::Instant::now();
        let set = |sql: &'static str| async move {
            sqlx::query(sql).bind(m).execute(db).await.unwrap();
        };
        set("UPDATE parts SET missing_since = 9 WHERE model_id = ?").await;
        assert_eq!(cols().await, (0, 0));
        set("UPDATE parts SET missing_since = NULL WHERE model_id = ?").await;
        assert_eq!(cols().await, (20_000, 1 | 4));
        let took = started.elapsed();
        assert!(took < NOT_QUADRATIC, "{took:?}");

        // Part by part: the last obj leaving clears its bit, a format
        // change moves a part between bits, a delete counts down.
        set("UPDATE parts SET missing_since = 9 WHERE model_id = ? AND format = 'obj' AND rel_path <> 'M/p1000'").await;
        assert_eq!(cols().await, (19_981, 1 | 4));
        set("UPDATE parts SET missing_since = 9 WHERE model_id = ? AND rel_path = 'M/p1000'").await;
        assert_eq!(cols().await, (19_980, 1));
        set("UPDATE parts SET format = '3mf' WHERE model_id = ? AND rel_path = 'M/p1'").await;
        assert_eq!(cols().await, (19_980, 1 | 2));
        set("DELETE FROM parts WHERE model_id = ? AND rel_path = 'M/p1'").await;
        assert_eq!(cols().await, (19_979, 1));
        set("DELETE FROM parts WHERE model_id = ? AND missing_since IS NOT NULL").await;
        assert_eq!(cols().await, (19_979, 1));
        let other = f.model("N", "N", false).await;
        sqlx::query("UPDATE parts SET model_id = ?1 WHERE rel_path = 'M/p2'")
            .bind(other)
            .execute(f.db.writer())
            .await
            .unwrap();
        assert_eq!(cols().await, (19_978, 1));
        let n: (i64, i64) = sqlx::query_as("SELECT part_count, formats FROM models WHERE id = ?")
            .bind(other)
            .fetch_one(f.db.writer())
            .await
            .unwrap();
        assert_eq!(n, (1, 1));
    }

    /// The format and multi-part chips read `models.formats` and
    /// `models.part_count`: no subquery on `parts` per model.
    #[test]
    fn format_and_part_chips_read_model_columns() {
        let filter = SearchFilter {
            formats: vec![PrintableFormat::Stl, PrintableFormat::ThreeMf],
            multi_part: Some(true),
            ..SearchFilter::default()
        };
        let mut q = QueryBuilder::new("SELECT m.id");
        push_from_where(&mut q, &Scope::All, &Text::All, &filter);
        let sql = q.sql().as_str().to_owned();
        assert!(!sql.contains("parts p"), "{sql}");
        assert!(sql.contains("m.formats"), "{sql}");
        assert!(sql.contains("m.part_count"), "{sql}");
    }

    /// A chip count over the library reads the table, not the partial
    /// name index; a blank or narrowed count keeps its indexes.
    #[test]
    fn chip_counts_read_the_table() {
        let petg = SearchFilter {
            materials: vec![Material::Petg],
            ..SearchFilter::default()
        };
        let sql = |scope: &Scope, text: &Text, filter: &SearchFilter| {
            let mut q = QueryBuilder::new("");
            push_count(&mut q, scope, text, filter);
            q.sql().as_str().to_owned()
        };
        assert!(sql(&Scope::All, &Text::All, &petg).contains("NOT INDEXED"));
        assert!(sql(&Scope::Smart(Smart::NeverPrinted), &Text::All, &petg).contains("NOT INDEXED"));
        assert!(!sql(&Scope::All, &Text::All, &SearchFilter::default()).contains("NOT INDEXED"));
        assert!(!sql(&Scope::Tag("x".into()), &Text::All, &petg).contains("NOT INDEXED"));
        assert!(
            !sql(
                &Scope::Folder(LibraryId::new(), "a".into()),
                &Text::All,
                &petg
            )
            .contains("NOT INDEXED")
        );
    }

    #[tokio::test]
    async fn sort_by_recently_added() {
        let f = fx().await;
        for (name, at) in [("Old", 1_i64), ("New", 3), ("Mid", 2)] {
            sqlx::query(
                "INSERT INTO models (id, library_id, rel_path, name, kind, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'folder', ?, ?)",
            )
            .bind(ModelId::new())
            .bind(f.lib)
            .bind(name)
            .bind(name)
            .bind(at)
            .bind(at)
            .execute(f.db.writer())
            .await
            .unwrap();
        }
        let none = SearchFilter::default();
        assert_eq!(
            f.hits("", &none, SortOrder::RecentlyAdded).await,
            ["New", "Mid", "Old"]
        );
        assert_eq!(
            f.hits("", &none, SortOrder::Name).await,
            ["Mid", "New", "Old"]
        );
    }

    fn log(
        at: i64,
        result: crate::model_data::AttemptResult,
        mat: Material,
    ) -> crate::model_data::NewAttempt {
        crate::model_data::NewAttempt {
            printed_at: at,
            result,
            settings: PrintSettings {
                material: Some(mat),
                ..PrintSettings::default()
            },
            duration_min: None,
            notes: String::new(),
            parts: vec![],
            spools: vec![],
            queue_count: false,
            sliced_from: None,
        }
    }

    async fn scoped(f: &Fx, scope: Scope, sort: SortOrder) -> Vec<String> {
        let names: Vec<String> =
            f.db.search_models_in(&scope, "", &SearchFilter::default(), sort, 50)
                .await
                .unwrap()
                .into_iter()
                .map(|h| h.name)
                .collect();
        let n =
            f.db.count_models(&scope, "", &SearchFilter::default())
                .await
                .unwrap();
        assert_eq!(
            n as usize,
            names.len(),
            "count matches search for {scope:?}"
        );
        names
    }

    #[tokio::test]
    async fn scope_folder_keeps_models_below_it() {
        let f = fx().await;
        f.model("Minis/Knight", "Knight", false).await;
        f.model("Minis/Dragons/Red", "Red", false).await;
        f.model("Minis-old/Goblin", "Goblin", false).await;
        f.model("Minis/Gone", "Gone", true).await;
        f.model("Vase", "Vase", false).await;
        assert_eq!(
            scoped(&f, Scope::Folder(f.lib, "Minis".into()), SortOrder::Name).await,
            ["Knight", "Red"]
        );
        assert_eq!(
            scoped(
                &f,
                Scope::Folder(f.lib, "Minis/Dragons".into()),
                SortOrder::Name
            )
            .await,
            ["Red"]
        );
        assert!(
            scoped(
                &f,
                Scope::Folder(LibraryId::new(), "Minis".into()),
                SortOrder::Name
            )
            .await
            .is_empty()
        );
        let folders: Vec<(String, u64)> =
            f.db.model_folders()
                .await
                .unwrap()
                .into_iter()
                .map(|c| (c.path, c.count))
                .collect();
        assert_eq!(
            folders,
            [
                ("Minis".to_owned(), 2),
                ("Minis-old".to_owned(), 1),
                ("Minis/Dragons".to_owned(), 1),
            ]
        );
    }

    #[tokio::test]
    async fn scope_collection_in_collection_order() {
        let f = fx().await;
        let c = f.db.create_collection("Gifts").await.unwrap();
        let z = f.model("Zebra", "Zebra", false).await;
        let a = f.model("Ant", "Ant", false).await;
        f.model("Other", "Other", false).await;
        f.db.add_to_collection(c.id, z).await.unwrap();
        f.db.add_to_collection(c.id, a).await.unwrap();
        assert_eq!(
            scoped(&f, Scope::Collection(c.id), SortOrder::Collection).await,
            ["Zebra", "Ant"]
        );
        assert_eq!(
            scoped(&f, Scope::Collection(c.id), SortOrder::Name).await,
            ["Ant", "Zebra"]
        );
    }

    #[tokio::test]
    async fn scope_tag() {
        let f = fx().await;
        let a = f.model("A", "A", false).await;
        f.model("B", "B", false).await;
        f.db.add_tag(a, "Gridfinity").await.unwrap();
        assert_eq!(
            scoped(&f, Scope::Tag("gridfinity".into()), SortOrder::Name).await,
            ["A"]
        );
        assert!(
            scoped(&f, Scope::Tag("nope".into()), SortOrder::Name)
                .await
                .is_empty()
        );
    }

    #[tokio::test]
    async fn smart_filters() {
        use crate::model_data::AttemptResult::*;
        let f = fx().await;
        let printed = f.model("Printed", "Printed", false).await;
        let failed = f.model("Failed", "Failed", false).await;
        f.model("Never", "Never", false).await;
        f.db.log_attempt(printed, &log(1, Failed, Material::Pla))
            .await
            .unwrap();
        f.db.log_attempt(printed, &log(2, Success, Material::Pla))
            .await
            .unwrap();
        f.db.log_attempt(failed, &log(5, Failed, Material::Petg))
            .await
            .unwrap();
        assert_eq!(
            scoped(&f, Scope::Smart(Smart::NeverPrinted), SortOrder::Name).await,
            ["Never"]
        );
        assert_eq!(
            scoped(&f, Scope::Smart(Smart::FailedLast), SortOrder::Name).await,
            ["Failed"]
        );
        // Fixture models were created at t=1: long ago.
        assert!(
            scoped(&f, Scope::Smart(Smart::AddedThisWeek), SortOrder::Name)
                .await
                .is_empty()
        );
        sqlx::query("UPDATE models SET created_at = ? WHERE id = ?")
            .bind(now_ms() - 1000)
            .bind(failed)
            .execute(f.db.writer())
            .await
            .unwrap();
        assert_eq!(
            scoped(&f, Scope::Smart(Smart::AddedThisWeek), SortOrder::Name).await,
            ["Failed"]
        );
        assert_eq!(
            f.db.smart_counts().await.unwrap(),
            SmartCounts {
                never_printed: 1,
                failed_last: 1,
                added_this_week: 1,
                missing: 0,
                favourites: 0
            }
        );
    }

    #[tokio::test]
    async fn hits_carry_recipe_and_last_print() {
        use crate::model_data::AttemptResult::*;
        let f = fx().await;
        let a = f.model("A", "A", false).await;
        let b = f.model("B", "B", false).await;
        f.db.log_attempt(a, &log(10, Success, Material::Tpu))
            .await
            .unwrap();
        f.db.log_attempt(a, &log(20, Success, Material::Tpu))
            .await
            .unwrap();
        f.db.log_attempt(a, &log(30, Partial, Material::Tpu))
            .await
            .unwrap();
        let recipe = crate::model_data::Recipe {
            settings: PrintSettings {
                material: Some(Material::Petg),
                supports: Some(Supports::Tree),
                layer_mm: Some(0.2),
                ..PrintSettings::default()
            },
            ..crate::model_data::Recipe::default()
        };
        f.db.set_recipe(b, Some(&recipe)).await.unwrap();
        let hits = f.db.search_models("", 10).await.unwrap();
        assert_eq!(hits[0].material, Some(Material::Tpu));
        assert_eq!(
            hits[0].last_print,
            Some(LastPrint {
                result: Partial,
                at: 30,
                successes: 2
            })
        );
        assert_eq!(hits[0].recipe, None);
        assert_eq!(hits[1].material, Some(Material::Petg));
        assert_eq!(
            hits[1].recipe,
            Some(RecipeFacts {
                material: Some(Material::Petg),
                supports: Some(Supports::Tree),
                layer_mm: Some(0.2)
            })
        );
        assert_eq!(hits[1].last_print, None);
    }

    #[tokio::test]
    async fn material_filter() {
        use crate::model_data::AttemptResult::*;
        let f = fx().await;
        let a = f.model("A", "A", false).await;
        let b = f.model("B", "B", false).await;
        f.model("C", "C", false).await;
        f.db.log_attempt(a, &log(1, Success, Material::Petg))
            .await
            .unwrap();
        f.db.log_attempt(b, &log(1, Success, Material::Other("Wood fill".into())))
            .await
            .unwrap();
        let petg = SearchFilter {
            materials: vec![Material::Petg],
            ..SearchFilter::default()
        };
        assert_eq!(f.hits("", &petg, SortOrder::Name).await, ["A"]);
        let wood = SearchFilter {
            materials: vec![Material::Other("wood FILL".into())],
            ..SearchFilter::default()
        };
        assert_eq!(f.hits("", &wood, SortOrder::Name).await, ["B"]);
        assert_eq!(f.db.count_models(&Scope::All, "", &petg).await.unwrap(), 1);
    }

    /// `EXPLAIN QUERY PLAN` details of the outer query (not its
    /// subqueries) for a search run as the app runs it.
    async fn plan(f: &Fx, text: &Text) -> Vec<String> {
        let mut q = QueryBuilder::<Sqlite>::new("EXPLAIN QUERY PLAN ");
        push_search(
            &mut q,
            Columns::Refs,
            &Scope::All,
            text,
            &SearchFilter::default(),
            SortOrder::Name,
            Grouping::Flat,
            None,
        );
        q.build()
            .fetch_all(f.db.reader())
            .await
            .unwrap()
            .iter()
            .filter(|r| r.get::<i64, _>("parent") == 0)
            .map(|r| r.get::<String, _>("detail"))
            .collect()
    }

    #[tokio::test]
    async fn blank_query_uses_name_index() {
        let f = fx().await;
        for n in ["beta", "Alpha", "gamma"] {
            f.model(n, n, false).await;
        }
        let plan = plan(&f, &Text::All).await;
        assert!(
            plan.iter().any(|d| d.contains("models_name_nocase")),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|d| d.contains("TEMP B-TREE FOR ORDER BY")),
            "{plan:?}"
        );
    }

    #[test]
    fn rank_by_bm25_up_to_broad_matches() {
        assert!(rank_by_bm25(0, BROAD_MATCHES));
        assert!(rank_by_bm25(BROAD_MATCHES, BROAD_MATCHES));
        assert!(!rank_by_bm25(BROAD_MATCHES + 1, BROAD_MATCHES));
    }

    async fn broad_names(f: &Fx, broad: usize) -> Vec<String> {
        f.db.search_models_with(
            &Scope::All,
            "st",
            &SearchFilter::default(),
            SortOrder::Name,
            Grouping::Flat,
            50,
            broad,
        )
        .await
        .unwrap()
        .into_iter()
        .map(|h| h.name)
        .collect()
    }

    #[test]
    fn single_letter_queries_are_broad_without_counting() {
        assert!(broad_without_count("s"));
        assert!(broad_without_count(" s  t "));
        assert!(broad_without_count("Ü"));
        // A longer token narrows enough to be worth counting.
        assert!(!broad_without_count("st"));
        assert!(!broad_without_count("dragon s"));
        assert!(!broad_without_count("s dragon"));
        // Nothing searchable: not a text search at all.
        assert!(!broad_without_count(""));
        assert!(!broad_without_count("* -"));
    }

    #[tokio::test]
    async fn fts_table_indexes_short_prefixes() {
        let f = fx().await;
        let sql: String =
            sqlx::query_scalar("SELECT sql FROM sqlite_master WHERE name = 'models_fts'")
                .fetch_one(f.db.reader())
                .await
                .unwrap();
        assert!(sql.contains("prefix = '1 2 3'"), "{sql}");
        assert!(
            sql.contains("tokenize = \"unicode61 remove_diacritics 2\""),
            "{sql}"
        );
    }

    #[tokio::test]
    async fn single_letter_search_lists_by_name() {
        let f = fx().await;
        f.model("Stuff/Alpha", "Alpha", false).await;
        f.model("Misc/Stand", "Stand", false).await;
        // Under the threshold, yet one letter is listed by name ...
        assert_eq!(f.names("s", 50).await, ["Alpha", "Stand"]);
        // ... while two are ranked (the name match first).
        assert_eq!(f.names("st", 50).await, ["Stand", "Alpha"]);
    }

    #[tokio::test]
    async fn broad_prefix_orders_by_name() {
        let f = fx().await;
        // Matched by path only, but first by name.
        f.model("Stuff/Alpha", "Alpha", false).await;
        f.model("Misc/Stand", "Stand", false).await;
        f.model("Misc/Other", "Other", false).await;
        // Few matches: relevance (the name match first).
        assert_eq!(broad_names(&f, BROAD_MATCHES).await, ["Stand", "Alpha"]);
        // More than the threshold: name order, no bm25.
        assert_eq!(broad_names(&f, 1).await, ["Alpha", "Stand"]);
        // The broad form walks the name index rather than sorting.
        let plan = plan(&f, &Text::Broad(to_fts_query("st").unwrap())).await;
        assert!(
            plan.iter().any(|d| d.contains("models_name_nocase")),
            "{plan:?}"
        );
        assert!(
            !plan.iter().any(|d| d.contains("TEMP B-TREE FOR ORDER BY")),
            "{plan:?}"
        );
    }
}
