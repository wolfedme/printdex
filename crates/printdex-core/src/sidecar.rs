//! `.printdex.toml` sidecars: a mirror of what the user wrote about a model,
//! kept next to the model so a library can be restored without the database
//! (v1 design §6, §8).
//!
//! * A folder model's sidecar is `<folder>/.printdex.toml`; a single-file
//!   model's is `.<file name>.printdex.toml` next to the file.
//! * Writes are debounced per model and atomic (temp file + rename). A
//!   folder that can't be written (read-only, offline) keeps the model
//!   database-only.
//! * A full disk keeps the write queued: it is tried again after the
//!   supervisor's backoff ([`crate::supervise::RESTART_BACKOFF`]: 1, 5, then
//!   every 30 seconds) and on every flush, and the disk is reported once
//!   ([`crate::disk_full`]).
//! * On scan, a sidecar whose mtime differs from the one Printdex recorded is
//!   imported record by record; the newest `updated_at` wins and nothing is
//!   deleted.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::Instant;

use crate::db::{Db, Organize, SidecarTarget};
use crate::disk_full::DiskFullNotice;
use crate::error::{CoreError, Result};
use crate::events::EngineEvent;
use crate::grouping::ModelKind;
use crate::ids::{AttemptId, ModelId, Uuid};
use crate::model_data::{
    Attempt, AttemptResult, BED_TEMP, CUSTOM_KEY_MAX_BYTES, CUSTOM_MAX_ENTRIES, DURATION_MIN,
    INFILL_PCT, LAYER_MM, ModelData, NOZZLE_MM, NOZZLE_TEMP, PartOverride, PrintSettings,
    RECIPE_MAX_NOTES, Range, Recipe, RecipeNote, SETTING_TEXT_MAX_BYTES, SlicedRef, TEXT_MAX_BYTES,
    WALLS,
};
use crate::supervise::{RESTART_BACKOFF, TaskName, spawn_supervised};
use crate::time::{now_ms, system_time_to_ns};

/// File name of a folder model's sidecar; single-file models use
/// `.<file name>` + this.
pub const FOLDER_SIDECAR: &str = ".printdex.toml";
/// Sidecar format version this build reads and writes.
pub const SCHEMA: u32 = 1;
/// Largest sidecar Printdex reads or writes.
pub const MAX_BYTES: u64 = 1024 * 1024;
/// Most tags (and most collections) one model keeps from a sidecar.
pub const MAX_TAGS: usize = 200;
/// Longest tag or collection name kept.
pub const MAX_TAG_CHARS: usize = 100;
/// Longest notes text kept (model notes, recipe notes, attempt notes).
pub const MAX_TEXT_CHARS: usize = 100_000;
/// Most attempts kept from one sidecar.
pub const MAX_ATTEMPTS: usize = 2_000;
/// How far past "now" a timestamp may be.
const FUTURE_SLACK_MS: i64 = 24 * 60 * 60 * 1000;
/// How far past "now" an attempt's print time may be before the attempt
/// is dropped: a peer's clock can run ahead, and its prints are kept
/// rather than lost.
pub(crate) const ATTEMPT_FUTURE_MS: i64 = 365 * 24 * 60 * 60 * 1000;

/// Wait after the last change to a model before its sidecar is written.
pub const DEBOUNCE: Duration = Duration::from_secs(1);

/// The sidecar file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SidecarFile {
    pub schema: u32,
    /// The Printdex install that wrote the file.
    #[serde(default)]
    pub writer: String,
    #[serde(default)]
    pub model_id: String,
    /// Catalogue number in the library (№ 0412), kept across reinstalls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// Last change to notes, source, tags or collections (unix ms).
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub collections: Vec<String>,
    /// Starred; left out when not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub favourite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe: Option<SidecarRecipe>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<SidecarAttempt>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SidecarRecipe {
    #[serde(default)]
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub required: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_attempt: Option<String>,
    #[serde(default)]
    pub settings: PrintSettings,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<RecipeNote>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PartOverride>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SidecarAttempt {
    pub id: String,
    #[serde(default)]
    pub updated_at: i64,
    pub printed_at: i64,
    pub result: AttemptResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_min: Option<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<String>,
    #[serde(default)]
    pub settings: PrintSettings,
    /// The sliced file the settings were filled from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sliced_from: Option<SlicedRef>,
}

impl SidecarFile {
    /// The file for a model's data.
    pub fn from_data(install: Uuid, model: ModelId, org: &Organize, data: &ModelData) -> Self {
        SidecarFile {
            schema: SCHEMA,
            writer: install.hyphenated().to_string(),
            model_id: model.to_string(),
            number: None,
            updated_at: org.updated_at,
            notes: org.notes.clone(),
            source: org.source.clone(),
            tags: org.tags.clone(),
            collections: org.collections.clone(),
            favourite: org.favourite,
            recipe: data.recipe.as_ref().map(|r| SidecarRecipe {
                updated_at: r.updated_at,
                required: r.required.clone(),
                from_attempt: r.from_attempt.map(|a| a.to_string()),
                settings: r.settings.clone(),
                notes: r.notes.clone(),
                parts: r.parts.clone(),
            }),
            // Oldest first, so hand edits append at the end.
            attempts: data
                .attempts
                .iter()
                .rev()
                .map(|a| SidecarAttempt {
                    id: a.id.to_string(),
                    updated_at: a.updated_at,
                    printed_at: a.printed_at,
                    result: a.result,
                    duration_min: a.duration_min,
                    notes: a.notes.clone(),
                    parts: a.parts.clone(),
                    settings: a.settings.clone(),
                    sliced_from: a.sliced_from.clone(),
                })
                .collect(),
        }
    }

    /// Whether the file carries no user data.
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty()
            && self.source.is_none()
            && self.tags.is_empty()
            && self.collections.is_empty()
            && !self.favourite
            && self.recipe.is_none()
            && self.attempts.is_empty()
    }

    /// TOML text, with a header comment.
    pub fn to_toml(&self) -> Result<String> {
        let body = toml::to_string(self).map_err(|e| CoreError::Io {
            path: PathBuf::from(FOLDER_SIDECAR),
            source: std::io::Error::other(e.to_string()),
        })?;
        Ok(format!(
            "# Printdex data for this model: tags, notes, recipe and print log.\n\
             # Printdex keeps this file up to date; edits made here are read on the next scan.\n\n{body}"
        ))
    }

    /// Parses sidecar text. Files from a newer schema are refused.
    pub fn parse(text: &str) -> std::result::Result<SidecarFile, String> {
        let file: SidecarFile = toml::from_str(text).map_err(|e| e.to_string())?;
        if file.schema == 0 || file.schema > SCHEMA {
            return Err(format!("unsupported sidecar schema {}", file.schema));
        }
        Ok(file)
    }

    /// Equal apart from who wrote it.
    fn same_data(&self, other: &SidecarFile) -> bool {
        let strip = |f: &SidecarFile| SidecarFile {
            writer: String::new(),
            model_id: String::new(),
            ..f.clone()
        };
        strip(self) == strip(other)
    }
}

fn clean_names(names: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for n in names {
        let n: String = n.trim().chars().take(MAX_TAG_CHARS).collect();
        let n = n.trim_end().to_string();
        if n.is_empty() || !seen.insert(n.clone()) {
            continue;
        }
        out.push(n);
        if out.len() == MAX_TAGS {
            break;
        }
    }
    out
}

/// Cuts `text` to `chars` characters and `bytes` bytes, at a character
/// boundary.
pub(crate) fn clip_to(text: &mut String, chars: usize, bytes: usize) {
    let end = text
        .char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
        .min(bytes);
    let mut end = end;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

/// Free text: the sidecar limit, and the database's byte limit, so one long
/// note can't fail the whole import.
pub(crate) fn clip(text: &mut String) {
    clip_to(text, MAX_TEXT_CHARS, TEXT_MAX_BYTES);
}

fn in_range(range: Range, v: f64) -> bool {
    range.check(v).is_ok()
}

/// Drops values the database would refuse (non-finite, zero, negative or
/// out of range numbers), so the rest of the record still imports.
pub(crate) fn clean_settings(s: &mut PrintSettings) {
    s.nozzle_mm = s.nozzle_mm.filter(|v| in_range(NOZZLE_MM, f64::from(*v)));
    s.layer_mm = s.layer_mm.filter(|v| in_range(LAYER_MM, f64::from(*v)));
    s.infill_pct = s.infill_pct.filter(|v| in_range(INFILL_PCT, f64::from(*v)));
    s.walls = s.walls.filter(|v| in_range(WALLS, f64::from(*v)));
    s.nozzle_temp = s
        .nozzle_temp
        .filter(|v| in_range(NOZZLE_TEMP, f64::from(*v)));
    s.bed_temp = s.bed_temp.filter(|v| in_range(BED_TEMP, f64::from(*v)));
    for t in [
        &mut s.filament,
        &mut s.supports_where,
        &mut s.orientation,
        &mut s.printer,
    ]
    .into_iter()
    .flatten()
    {
        clip_to(t, usize::MAX, SETTING_TEXT_MAX_BYTES);
    }
    // Clipped names can collide: the first one kept wins.
    let mut custom = BTreeMap::new();
    for (mut k, mut v) in std::mem::take(&mut s.custom) {
        if custom.len() == CUSTOM_MAX_ENTRIES {
            break;
        }
        clip_to(&mut k, usize::MAX, CUSTOM_KEY_MAX_BYTES);
        clip_to(&mut v, usize::MAX, SETTING_TEXT_MAX_BYTES);
        custom.entry(k).or_insert(v);
    }
    s.custom = custom;
}

/// The id an attempt with the non-UUID id `junk` gets: a UUID (version
/// 8) hashed from the model's place in its library (`model_key`: the
/// same in every install sharing the library, different for each model,
/// so templated sidecars with one junk id don't collide across models),
/// the file's model id, `junk` and the print time. A counter goes into
/// the hash too, past ids already `taken` in the file.
fn derived_id(
    model_key: &str,
    model: &str,
    junk: &str,
    printed_at: i64,
    taken: &BTreeSet<String>,
) -> Uuid {
    let mut n = 0u64;
    loop {
        let mut key = Vec::new();
        for part in [model_key.as_bytes(), model.as_bytes(), junk.as_bytes()] {
            key.extend_from_slice(&(part.len() as u64).to_le_bytes());
            key.extend_from_slice(part);
        }
        key.extend_from_slice(&printed_at.to_le_bytes());
        key.extend_from_slice(&n.to_le_bytes());
        let hash = xxhash_rust::xxh3::xxh3_128(&key).to_le_bytes();
        let id = uuid::Builder::from_custom_bytes(hash).into_uuid();
        if !taken.contains(&id.to_string()) {
            return id;
        }
        n = n.wrapping_add(1);
    }
}

/// Bounds the values of a parsed sidecar so a hand-edited or damaged file
/// can't import absurd data. Idempotent: a sanitized file is unchanged by
/// sanitizing again. `model_key` names the model the file is imported
/// for by its place in its library ([`model_key`]). `now` is unix ms.
pub(crate) fn sanitize_at(mut file: SidecarFile, model_key: &str, now: i64) -> SidecarFile {
    let stamp = |t: i64| {
        if (0..=now.saturating_add(FUTURE_SLACK_MS)).contains(&t) {
            t
        } else {
            0
        }
    };
    file.updated_at = stamp(file.updated_at);
    clip(&mut file.notes);
    file.tags = clean_names(std::mem::take(&mut file.tags));
    file.collections = clean_names(std::mem::take(&mut file.collections));
    let mut attempts = Vec::new();
    let mut derived = BTreeSet::new();
    for mut a in std::mem::take(&mut file.attempts) {
        let ok = (0..=now.saturating_add(ATTEMPT_FUTURE_MS)).contains(&a.printed_at);
        if !ok {
            continue;
        }
        if Uuid::parse_str(&a.id).is_err() {
            a.id = derived_id(model_key, &file.model_id, &a.id, a.printed_at, &derived).to_string();
            derived.insert(a.id.clone());
        }
        a.updated_at = stamp(a.updated_at);
        // The database's range (DURATION_MIN) governs: a duration outside
        // it is dropped and the rest of the attempt kept.
        a.duration_min = a
            .duration_min
            .filter(|d| in_range(DURATION_MIN, f64::from(*d)));
        clip(&mut a.notes);
        clean_settings(&mut a.settings);
        if let Some(r) = &mut a.sliced_from {
            clip_to(&mut r.file, usize::MAX, SETTING_TEXT_MAX_BYTES);
            if let Some(sl) = &mut r.slicer {
                clip_to(sl, usize::MAX, SETTING_TEXT_MAX_BYTES);
            }
        }
        attempts.push(a);
    }
    keep_newest_attempts(&mut attempts);
    if let Some(r) = &mut file.recipe {
        r.updated_at = stamp(r.updated_at);
        clean_settings(&mut r.settings);
        for p in &mut r.parts {
            clean_settings(&mut p.settings);
        }
        r.notes.truncate(RECIPE_MAX_NOTES);
        for n in &mut r.notes {
            clip(&mut n.text);
        }
        let known = r
            .from_attempt
            .as_deref()
            .and_then(|f| Uuid::parse_str(f).ok());
        if !known.is_some_and(|k| {
            attempts
                .iter()
                .any(|a| Uuid::parse_str(&a.id).is_ok_and(|u| u == k))
        }) {
            r.from_attempt = None;
        }
    }
    file.attempts = attempts;
    file
}

/// [`sanitize_at`] at the current time.
pub(crate) fn sanitize(file: SidecarFile, model_key: &str) -> SidecarFile {
    sanitize_at(file, model_key, now_ms())
}

/// A model's name for [`sanitize`]: its path in its library and kind.
/// The path is NFC, so a library seen as NFD on one system and NFC on
/// another gives its attempts the same ids (#208).
pub(crate) fn model_key(rel_path: &str, kind: ModelKind) -> String {
    format!("{}:{}", kind.as_str(), crate::paths::path_key(rel_path))
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .filter(|s| !s.is_empty())
        .fold(root.to_path_buf(), |p, s| p.join(s))
}

/// Where the sidecar of a model at `rel_path` lives.
pub fn path_for(root: &Path, rel_path: &str, kind: ModelKind) -> PathBuf {
    match kind {
        ModelKind::Folder => join_rel(root, rel_path).join(FOLDER_SIDECAR),
        ModelKind::SingleFile => {
            let (dir, file) = rel_path.rsplit_once('/').unwrap_or(("", rel_path));
            join_rel(root, dir).join(format!(".{file}{FOLDER_SIDECAR}"))
        }
    }
}

/// The model a sidecar at library-relative `rel` belongs to: its path and
/// kind.
pub fn model_for(rel: &str) -> Option<(String, ModelKind)> {
    let (dir, file) = rel.rsplit_once('/').unwrap_or(("", rel));
    if file == FOLDER_SIDECAR {
        return (!dir.is_empty()).then(|| (dir.to_owned(), ModelKind::Folder));
    }
    let name = file.strip_prefix('.')?.strip_suffix(FOLDER_SIDECAR)?;
    if name.is_empty() {
        return None;
    }
    let path = if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    };
    Some((path, ModelKind::SingleFile))
}

/// Keeps the newest [`MAX_ATTEMPTS`] attempts (by print time), in their
/// order.
fn keep_newest_attempts(attempts: &mut Vec<SidecarAttempt>) {
    if attempts.len() <= MAX_ATTEMPTS {
        return;
    }
    let mut times: Vec<i64> = attempts.iter().map(|a| a.printed_at).collect();
    times.sort_unstable_by(|a, b| b.cmp(a));
    let cut = times.get(MAX_ATTEMPTS - 1).copied().unwrap_or(i64::MIN);
    // Ties at the cut are taken from the end of the list until the cap.
    let mut at_cut = MAX_ATTEMPTS - times.iter().take_while(|t| **t > cut).count();
    let mut keep: Vec<bool> = attempts
        .iter()
        .rev()
        .map(|a| {
            if a.printed_at > cut {
                true
            } else if a.printed_at == cut && at_cut > 0 {
                at_cut -= 1;
                true
            } else {
                false
            }
        })
        .collect();
    keep.reverse();
    let mut k = keep.into_iter();
    attempts.retain(|_| k.next().unwrap_or(false));
}

/// The current data of model `id` as a sidecar file.
pub async fn snapshot(db: &Db, id: ModelId, install: Uuid) -> Result<Option<SidecarFile>> {
    let (Some(org), Some(data)) = (db.organize(id).await?, db.model_data(id).await?) else {
        return Ok(None);
    };
    let mut file = SidecarFile::from_data(install, id, &org, &data);
    // Capped like an import, so a model with more prints than that doesn't
    // read back as different and get rewritten on every scan (#208).
    keep_newest_attempts(&mut file.attempts);
    file.number = db.model_number(id).await?;
    Ok(Some(file))
}

/// Writes `text` to `path` atomically and returns the new file's mtime.
/// Blocking.
fn write_atomic(path: &Path, text: &str) -> std::io::Result<i64> {
    if text.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::other("sidecar too large"));
    }
    let dir = path
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent folder"))?;
    // Never create folders: a missing folder means the model moved or the
    // share is offline.
    if !dir.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "model folder not found",
        ));
    }
    set_aside_if_broken(path)?;
    crate::fsx::durable_write(path, text.as_bytes(), crate::fsx::Durability::UserData)?;
    Ok(std::fs::metadata(path)?
        .modified()
        .map(system_time_to_ns)
        .unwrap_or(0))
}

/// Renames an existing sidecar that cannot be read as one (bad TOML, wrong
/// schema, too large) to `.<name>.broken-<unix_ms>` beside it, so the write
/// that follows doesn't destroy the person's file. Other read errors leave
/// the file alone. Best effort: a failed rename is logged and the write
/// goes on. Blocking.
fn set_aside_if_broken(path: &Path) -> std::io::Result<()> {
    use std::io::Read;
    // Broken: too large, not UTF-8, or not a sidecar. Missing: nothing to
    // do. Any other I/O error is returned, so the write doesn't go over a
    // file that couldn't be looked at.
    let broken = match crate::fsx::open_regular(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(f) => {
            if f.metadata()?.len() > MAX_BYTES {
                true
            } else {
                let mut bytes = Vec::new();
                f.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
                match String::from_utf8(bytes) {
                    Ok(text) => bytes_too_big(&text) || SidecarFile::parse(&text).is_err(),
                    Err(_) => true,
                }
            }
        }
    };
    if !broken {
        return Ok(());
    }
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(std::io::Error::other("sidecar has no folder"));
    };
    // Sidecar names start with a dot already.
    let name = name.to_string_lossy();
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    for n in 0..100 {
        let suffix = if n == 0 {
            format!("{at}")
        } else {
            format!("{at}-{n}")
        };
        let to = dir.join(format!("{name}.broken-{suffix}"));
        match crate::fsx::rename_no_replace(path, &to) {
            Ok(()) => {
                tracing::warn!(from = %path.display(), to = %to.display(), "unreadable sidecar set aside");
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "could not set aside unreadable sidecar; not overwriting it");
                return Err(e);
            }
        }
    }
    Err(std::io::Error::other(
        "no free name to set the sidecar aside",
    ))
}

fn bytes_too_big(text: &str) -> bool {
    text.len() as u64 > MAX_BYTES
}

/// Reads a sidecar, refusing files over [`MAX_BYTES`]. Blocking.
pub(crate) fn read_capped(path: &Path) -> std::io::Result<(String, i64)> {
    use std::io::Read;
    let f = crate::fsx::open_regular(path)?;
    let meta = f.metadata()?;
    if meta.len() > MAX_BYTES {
        return Err(std::io::Error::other("sidecar too large"));
    }
    let mut text = String::new();
    f.take(MAX_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_BYTES {
        return Err(std::io::Error::other("sidecar too large"));
    }
    Ok((text, meta.modified().map(system_time_to_ns).unwrap_or(0)))
}

/// Writes the sidecar of model `id` now, when its library writes sidecars.
/// `Ok(false)` when nothing was written (sidecars off, no data and no
/// earlier sidecar, unknown model). A full disk is
/// [`CoreError::DiskFull`] with the library's root (or the database file).
pub async fn write_now(db: &Db, id: ModelId, install: Uuid) -> Result<bool> {
    let Some(target) = db.sidecar_target(id).await? else {
        return Ok(false);
    };
    if !target.enabled {
        return Ok(false);
    }
    let Some(file) = snapshot(db, id, install).await? else {
        return Ok(false);
    };
    if file.is_empty() && target.mtime_ns.is_none() {
        return Ok(false);
    }
    let text = file.to_toml()?;
    let path = sidecar_path(&target);
    let p = path.clone();
    // A single file's sidecar sits in a folder that outlives the file: if
    // the file is gone (moved or deleted by hand), write nothing there.
    let model =
        (target.kind == ModelKind::SingleFile).then(|| join_rel(&target.root, &target.rel_path));
    let mtime = tokio::task::spawn_blocking(move || {
        if model.is_some_and(|m| !m.exists()) {
            return Ok(None);
        }
        write_atomic(&p, &text).map(Some)
    })
    .await
    .map_err(|e| CoreError::Io {
        path: path.clone(),
        source: std::io::Error::other(e.to_string()),
    })?
    .map_err(|source| {
        if crate::fsx::is_storage_full(&source) {
            CoreError::DiskFull(target.root.clone())
        } else {
            CoreError::Io { path, source }
        }
    })?;
    let Some(mtime) = mtime else {
        return Ok(false);
    };
    db.set_sidecar_mtime(id, Some(mtime))
        .await
        .map_err(|e| db.classify(e))?;
    Ok(true)
}

fn sidecar_path(t: &SidecarTarget) -> PathBuf {
    path_for(&t.root, &t.rel_path, t.kind)
}

/// What importing one sidecar did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Imported {
    /// Written by another Printdex install.
    pub foreign: bool,
    /// The database has data the file lacks, so the file should be
    /// rewritten.
    pub needs_write: bool,
}

/// Imports `file` into model `id`, record by record (newest wins).
/// `predecessors` are earlier ids of this install (before a restore):
/// files they wrote count as this install's own.
pub async fn import(
    db: &Db,
    id: ModelId,
    file: &SidecarFile,
    install: Uuid,
    predecessors: &[String],
) -> Result<Imported> {
    let current = db.organize(id).await?.ok_or(CoreError::ModelNotFound)?;
    if let Some(n) = file.number.filter(|n| *n > 0) {
        // Only a model without a number takes it, and only when it is free.
        db.claim_number(id, n).await?;
    }
    if file.updated_at > current.updated_at {
        db.import_organize(
            id,
            &Organize {
                notes: file.notes.clone(),
                source: file.source.clone(),
                tags: file.tags.clone(),
                collections: file.collections.clone(),
                favourite: file.favourite,
                updated_at: file.updated_at,
            },
        )
        .await?;
    }
    if let Some(r) = &file.recipe {
        let existing = db.model_data(id).await?.and_then(|d| d.recipe);
        if existing
            .as_ref()
            .is_none_or(|e| r.updated_at > e.updated_at)
        {
            let recipe = Recipe {
                settings: r.settings.clone(),
                required: r.required.clone(),
                notes: r.notes.clone(),
                parts: r.parts.clone(),
                from_attempt: r
                    .from_attempt
                    .as_deref()
                    .and_then(|s| Uuid::parse_str(s).ok())
                    .map(AttemptId),
                // Sidecars don't name drawer filaments; keep the link.
                filament: existing.and_then(|e| e.filament),
                updated_at: r.updated_at,
            };
            if let Err(e) = db.import_recipe(id, &recipe).await {
                tracing::warn!(model = %id, error = %e, "skipping invalid recipe in sidecar");
            }
        }
    }
    for a in file.attempts.iter().take(10_000) {
        let Ok(uuid) = Uuid::parse_str(&a.id) else {
            continue;
        };
        let attempt = Attempt {
            id: AttemptId(uuid),
            printed_at: a.printed_at,
            result: a.result,
            settings: a.settings.clone(),
            duration_min: a.duration_min,
            notes: a.notes.clone(),
            parts: a.parts.clone(),
            spools: Vec::new(),
            photos: Vec::new(),
            number: 0,
            updated_at: a.updated_at,
            // Import never counts the queue down.
            queue_count: false,
            sliced_from: a.sliced_from.clone(),
            from_queue: false,
        };
        db.import_attempt(id, &attempt).await?;
    }
    let merged = snapshot(db, id, install).await?.unwrap_or_default();
    Ok(Imported {
        foreign: !file.writer.is_empty()
            && file.writer != install.hyphenated().to_string()
            && !predecessors.contains(&file.writer),
        needs_write: !merged.same_data(file),
    })
}

/// Result of importing a library's sidecars.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportSummary {
    pub imported: u64,
    pub foreign: bool,
    /// Models whose sidecar should be rewritten with merged data.
    pub rewrite: Vec<ModelId>,
}

/// Imports every sidecar in `sidecars` (library-relative path, mtime) whose
/// mtime differs from the one recorded for its model. Unreadable or broken
/// files are logged and skipped.
pub async fn import_library(
    db: &Db,
    root: &Path,
    lib: crate::ids::LibraryId,
    sidecars: &[(String, i64)],
    install: Uuid,
) -> Result<ImportSummary> {
    let mut summary = ImportSummary::default();
    if sidecars.is_empty() {
        return Ok(summary);
    }
    let predecessors = db.install_predecessors().await?;
    let states: HashMap<(String, ModelKind), _> = db
        .sidecar_states(lib)
        .await?
        .into_iter()
        .map(|s| ((s.rel_path.clone(), s.kind), s))
        .collect();
    for (rel, mtime) in sidecars {
        let Some(key) = model_for(rel) else { continue };
        let Some(state) = states.get(&key) else {
            continue;
        };
        if state.mtime_ns == Some(*mtime) {
            continue;
        }
        let path = join_rel(root, rel);
        let p = path.clone();
        let read = tokio::task::spawn_blocking(move || read_capped(&p))
            .await
            .map_err(|e| std::io::Error::other(e.to_string()));
        let (text, real_mtime) = match read {
            Ok(Ok(v)) => v,
            Ok(Err(e)) | Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "cannot read sidecar, skipping");
                continue;
            }
        };
        let parsed = match SidecarFile::parse(&text) {
            Ok(f) => f,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "cannot parse sidecar, skipping");
                continue;
            }
        };
        let file = sanitize(parsed.clone(), &model_key(&key.0, key.1));
        // A repaired file is written back, so fresh ids stay stable.
        let repaired = file != parsed;
        let own = file.writer.is_empty()
            || file.writer == install.hyphenated().to_string()
            || predecessors.contains(&file.writer);
        if !own && db.syncs_library_with(lib, &file.writer).await? {
            // That install syncs this library with us: its changes arrive
            // through the sync log, which knows which field is newer.
            db.set_sidecar_mtime(state.id, Some(real_mtime)).await?;
            continue;
        }
        let imported = import(db, state.id, &file, install, &predecessors).await?;
        db.set_sidecar_mtime(state.id, Some(real_mtime)).await?;
        summary.imported += 1;
        summary.foreign |= imported.foreign;
        if imported.needs_write || repaired {
            summary.rewrite.push(state.id);
        }
    }
    Ok(summary)
}

enum Cmd {
    Queue(ModelId),
    /// A write owed from an earlier session (the disk was full).
    Owed(ModelId),
    Flush(oneshot::Sender<()>),
}

/// Debounced background sidecar writes. Cheap to clone.
#[derive(Clone, Debug)]
pub struct SidecarWriter {
    tx: mpsc::UnboundedSender<Cmd>,
    /// Held for each write, and by file actions while they move models, so
    /// a write never lands at a path a model is being moved away from.
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl std::fmt::Debug for Cmd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Cmd::Queue(id) => write!(f, "Queue({id})"),
            Cmd::Owed(id) => write!(f, "Owed({id})"),
            Cmd::Flush(_) => f.write_str("Flush"),
        }
    }
}

impl SidecarWriter {
    /// Starts the writer task, supervised: a panic restarts it with the
    /// queue intact. Must be called inside a tokio runtime.
    pub(crate) fn start(
        db: Db,
        install: Uuid,
        delay: Duration,
        events: broadcast::Sender<EngineEvent>,
        disk_full: Arc<DiskFullNotice>,
    ) -> SidecarWriter {
        let (tx, rx) = mpsc::unbounded_channel();
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let state = Arc::new(tokio::sync::Mutex::new(WriterState {
            rx,
            pending: HashMap::new(),
            full: HashMap::new(),
        }));
        let run_gate = gate.clone();
        spawn_supervised(TaskName::SidecarWriter, events, move || {
            let w = Writer {
                db: db.clone(),
                install,
                gate: run_gate.clone(),
                disk_full: disk_full.clone(),
            };
            run(w, delay, state.clone())
        });
        SidecarWriter { tx, gate }
    }

    /// Waits for a write in progress and keeps new ones from starting until
    /// the guard is dropped. File actions hold it while they move models
    /// and update their paths.
    pub(crate) async fn hold(&self) -> tokio::sync::OwnedMutexGuard<()> {
        self.gate.clone().lock_owned().await
    }

    /// Writes model `id`'s sidecar after the debounce delay.
    pub fn queue(&self, id: ModelId) {
        let _ = self.tx.send(Cmd::Queue(id));
    }

    /// Queues the writes a full disk kept from finishing in an earlier
    /// session (flagged in the database). Called once at engine open.
    pub(crate) async fn queue_owed(&self, db: &Db) {
        match db.sidecar_pending_models().await {
            Ok(ids) => {
                for id in ids {
                    let _ = self.tx.send(Cmd::Owed(id));
                }
            }
            Err(e) => tracing::warn!(error = %e, "cannot list owed sidecar writes"),
        }
    }

    /// Writes everything queued now and waits until it is done.
    pub async fn flush(&self) {
        let (done, wait) = oneshot::channel();
        if self.tx.send(Cmd::Flush(done)).is_ok() {
            let _ = wait.await;
        }
    }
}

/// What the writer keeps across a restart: its commands and the models
/// waiting for their write.
struct WriterState {
    rx: mpsc::UnboundedReceiver<Cmd>,
    pending: HashMap<ModelId, Instant>,
    /// Models whose last write found the disk full: how many times in a
    /// row, which picks the wait before the next try. These are flagged as
    /// owed in the database (`sidecar_pending`) until written, so a write
    /// still waiting at close is queued again at the next open.
    full: HashMap<ModelId, usize>,
}

/// What each run of the writer works with.
struct Writer {
    db: Db,
    install: Uuid,
    gate: Arc<tokio::sync::Mutex<()>>,
    disk_full: Arc<DiskFullNotice>,
}

async fn run(w: Writer, delay: Duration, state: Arc<tokio::sync::Mutex<WriterState>>) {
    // Held for the whole run; a panic releases it (a tokio mutex is not
    // poisoned) for the next run.
    let mut state = state.lock().await;
    let state = &mut *state;
    loop {
        crate::fsx::faults::checkpoint(TaskName::SidecarWriter);
        let next = state.pending.values().min().copied();
        tokio::select! {
            cmd = state.rx.recv() => match cmd {
                Some(Cmd::Queue(id)) => {
                    state.pending.insert(id, Instant::now() + delay);
                }
                Some(Cmd::Owed(id)) => {
                    state.full.entry(id).or_insert(0);
                    state.pending.entry(id).or_insert(Instant::now() + delay);
                }
                Some(Cmd::Flush(done)) => {
                    w.write_due(state, None).await;
                    let _ = done.send(());
                }
                None => {
                    w.write_due(state, None).await;
                    return;
                }
            },
            () = tokio::time::sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {
                w.write_due(state, Some(Instant::now())).await;
            }
        }
    }
}

impl Writer {
    /// Writes pending models due by `now` (all of them with `None`). A
    /// write that finds the disk full stays queued, for after the backoff.
    async fn write_due(&self, state: &mut WriterState, now: Option<Instant>) {
        let due: Vec<ModelId> = state
            .pending
            .iter()
            .filter(|(_, at)| now.is_none_or(|n| **at <= n))
            .map(|(id, _)| *id)
            .collect();
        for id in due {
            state.pending.remove(&id);
            let _gate = self.gate.lock().await;
            match write_now(&self.db, id, self.install).await {
                Ok(_) => self.settled(state, id).await,
                Err(CoreError::DiskFull(folder)) => {
                    self.disk_full.report(&folder);
                    let tries = state.full.entry(id).or_insert(0);
                    *tries += 1;
                    if *tries == 1
                        && let Err(e) = self.db.set_sidecar_pending(id, true).await
                    {
                        // The database is likely on the full disk too; the
                        // write is still retried while Printdex runs.
                        tracing::warn!(model = %id, error = %e, "cannot mark a sidecar write as owed");
                    }
                    let wait = RESTART_BACKOFF
                        .get(tries.saturating_sub(1))
                        .or(RESTART_BACKOFF.last())
                        .copied()
                        .unwrap_or(Duration::from_secs(30));
                    tracing::debug!(model = %id, ?wait, "disk full; sidecar write kept for later");
                    // A newer change queued meanwhile keeps its own time.
                    state.pending.entry(id).or_insert(Instant::now() + wait);
                }
                Err(e) => {
                    tracing::warn!(model = %id, error = %e, "cannot write sidecar; keeping data in the database only");
                    self.settled(state, id).await;
                }
            }
        }
    }

    /// Model `id`'s write is done with (written, or failed for a reason
    /// other than a full disk): it is no longer owed.
    async fn settled(&self, state: &mut WriterState, id: ModelId) {
        if state.full.remove(&id).is_some()
            && let Err(e) = self.db.set_sidecar_pending(id, false).await
        {
            tracing::warn!(model = %id, error = %e, "cannot clear an owed sidecar write");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model_data::{Material, Supports};

    fn att(id: &str, printed_at: i64) -> SidecarAttempt {
        SidecarAttempt {
            id: id.into(),
            updated_at: printed_at,
            printed_at,
            result: AttemptResult::Success,
            duration_min: None,
            notes: String::new(),
            parts: vec![],
            settings: PrintSettings::default(),
            sliced_from: None,
        }
    }

    #[test]
    fn sanitize_bounds_and_is_idempotent() {
        let now = 1_000_000_000_000;
        let day = 24 * 60 * 60 * 1000;
        let good = AttemptId::new().to_string();
        let mut f = SidecarFile {
            schema: 1,
            updated_at: now + day + 1,
            tags: vec![" a ".into(), "a".into(), "".into()],
            attempts: (0..MAX_ATTEMPTS as i64 + 5)
                .map(|i| att(&good, 1000 + i))
                .collect(),
            ..SidecarFile::default()
        };
        f.recipe = Some(SidecarRecipe {
            from_attempt: Some(good.clone()),
            ..SidecarRecipe::default()
        });
        let once = sanitize_at(f.clone(), "m", now);
        assert_eq!(once.updated_at, 0);
        assert_eq!(once.tags, ["a"]);
        assert_eq!(once.attempts.len(), MAX_ATTEMPTS);
        assert_eq!(once.recipe.as_ref().unwrap().from_attempt, Some(good));
        assert_eq!(sanitize_at(once.clone(), "m", now), once);
        // An attempt from a peer whose clock runs ahead is kept up to a
        // year past now, its non-UUID id replaced; later, or before 1970,
        // it is dropped.
        let year = 365 * day;
        f.attempts = vec![
            att("junk", now + day + 1),
            att("ahead", now + year),
            att("late", now + year + 1),
            att("early", -1),
        ];
        let once = sanitize_at(f, "m", now);
        assert_eq!(once.attempts.len(), 2);
        assert_eq!(once.attempts[0].printed_at, now + day + 1);
        assert_eq!(once.attempts[1].printed_at, now + year);
        assert!(once.attempts.iter().all(|a| Uuid::parse_str(&a.id).is_ok()));
        assert_eq!(once.recipe.as_ref().unwrap().from_attempt, None);
        assert_eq!(sanitize_at(once.clone(), "m", now), once);
    }

    #[test]
    fn model_key_ignores_unicode_spelling() {
        assert_eq!(
            model_key("Bu\u{0308}cher/a.stl", ModelKind::SingleFile),
            model_key("B\u{00fc}cher/a.stl", ModelKind::SingleFile)
        );
    }

    #[test]
    fn the_newest_attempts_are_kept_in_order() {
        // Oldest first, then one very old print at the end; ties at the cut.
        let mut a: Vec<SidecarAttempt> = (0..MAX_ATTEMPTS as i64 + 3)
            .map(|i| att(&i.to_string(), 10 + i))
            .collect();
        a.push(att("old", 1));
        keep_newest_attempts(&mut a);
        assert_eq!(a.len(), MAX_ATTEMPTS);
        assert_eq!(a.first().unwrap().printed_at, 13, "the three oldest went");
        assert!(a.iter().all(|x| x.id != "old"));
        assert!(a.windows(2).all(|w| w[0].printed_at < w[1].printed_at));
        let mut tied: Vec<SidecarAttempt> = (0..MAX_ATTEMPTS + 2)
            .map(|i| att(&i.to_string(), 7))
            .collect();
        keep_newest_attempts(&mut tied);
        assert_eq!(tied.len(), MAX_ATTEMPTS);
    }

    #[test]
    fn non_uuid_attempt_ids_get_the_same_uuid_every_time() {
        let now = 1_000_000_000_000;
        let file = |model: &str| SidecarFile {
            schema: 1,
            model_id: model.into(),
            attempts: vec![
                att("junk", 5),
                att("junk", 5),
                att("other", 5),
                att("junk", 6),
            ],
            ..SidecarFile::default()
        };
        let ids_in = |f: SidecarFile, key: &str| -> Vec<String> {
            sanitize_at(f, key, now)
                .attempts
                .into_iter()
                .map(|a| a.id)
                .collect()
        };
        let ids = |f: SidecarFile| ids_in(f, "folder:Bin");
        // Two installs importing the same file make the same ids.
        let a = ids(file("m1"));
        assert_eq!(a, ids(file("m1")));
        assert!(a.iter().all(|id| Uuid::parse_str(id).is_ok()));
        // Each attempt gets its own, even with the same junk id and time.
        assert_eq!(a.iter().collect::<BTreeSet<_>>().len(), 4);
        // Another model's file makes other ids.
        assert!(ids(file("m2")).iter().all(|id| !a.contains(id)));
        // So does the same file at another model in the library.
        assert!(
            ids_in(file("m1"), "folder:Box")
                .iter()
                .all(|id| !a.contains(id))
        );
    }

    #[test]
    fn folder_and_file_model_paths() {
        let root = Path::new("/lib");
        assert_eq!(
            path_for(root, "Bins/Bin 2x3", ModelKind::Folder),
            Path::new("/lib/Bins/Bin 2x3/.printdex.toml")
        );
        assert_eq!(
            path_for(root, "Misc/hook.stl", ModelKind::SingleFile),
            Path::new("/lib/Misc/.hook.stl.printdex.toml")
        );
        assert_eq!(
            path_for(root, "hook.stl", ModelKind::SingleFile),
            Path::new("/lib/.hook.stl.printdex.toml")
        );
        assert_eq!(
            model_for("Bins/Bin 2x3/.printdex.toml"),
            Some(("Bins/Bin 2x3".into(), ModelKind::Folder))
        );
        assert_eq!(
            model_for("Misc/.hook.stl.printdex.toml"),
            Some(("Misc/hook.stl".into(), ModelKind::SingleFile))
        );
        assert_eq!(
            model_for(".hook.stl.printdex.toml"),
            Some(("hook.stl".into(), ModelKind::SingleFile))
        );
        assert_eq!(model_for(".printdex.toml"), None);
        assert_eq!(model_for("a/..printdex.toml"), None);
    }

    fn sample() -> SidecarFile {
        SidecarFile {
            schema: SCHEMA,
            writer: "w".into(),
            model_id: "m".into(),
            number: Some(7),
            updated_at: 5,
            notes: "Remixed.\n\nUse the 3MF.".into(),
            source: Some("https://printables.com/model/1".into()),
            tags: vec!["gridfinity".into(), "functional".into()],
            collections: vec!["Desk organizers".into()],
            favourite: true,
            recipe: Some(SidecarRecipe {
                updated_at: 7,
                required: ["material".to_owned()].into(),
                from_attempt: None,
                settings: PrintSettings {
                    material: Some(Material::Petg),
                    layer_mm: Some(0.2),
                    supports: Some(Supports::None),
                    bed_temp: Some(85),
                    custom: [("Ironing".to_owned(), "on".to_owned())].into(),
                    ..PrintSettings::default()
                },
                notes: vec![RecipeNote {
                    material: Some(Material::Petg),
                    text: "Warps unless the bed is at 85 °C.".into(),
                }],
                parts: vec![PartOverride {
                    part: "label.stl".into(),
                    settings: PrintSettings {
                        orientation: Some("face down".into()),
                        ..PrintSettings::default()
                    },
                }],
            }),
            attempts: vec![SidecarAttempt {
                id: AttemptId::new().to_string(),
                updated_at: 9,
                printed_at: 8,
                result: AttemptResult::Failed,
                duration_min: Some(161),
                notes: "Corners lifted".into(),
                parts: vec![],
                settings: PrintSettings {
                    material: Some(Material::Petg),
                    nozzle_mm: Some(0.4),
                    ..PrintSettings::default()
                },
                sliced_from: None,
            }],
        }
    }

    #[test]
    fn sidecar_round_trips() {
        let f = sample();
        let text = f.to_toml().unwrap();
        assert!(text.contains("layer_mm = 0.2\n"), "{text}");
        assert!(text.contains("nozzle_mm = 0.4\n"), "{text}");
        assert_eq!(SidecarFile::parse(&text).unwrap(), f);
    }

    #[test]
    fn bad_sidecars_are_refused() {
        assert!(SidecarFile::parse("garbage = [").is_err());
        assert!(SidecarFile::parse("schema = 99").is_err());
        assert!(SidecarFile::parse("schema = 1\ntags = 3").is_err());
        assert!(SidecarFile::parse("tags = []").is_err());
        assert!(SidecarFile::parse("schema = 1").unwrap().is_empty());
    }

    /// One random mutant of `good`: a truncation, printable-ASCII flips, or
    /// structural characters inserted at random places.
    fn mutate(rng: &mut fastrand::Rng, good: &str, i: usize) -> String {
        const STRUCTURAL: &[u8] = b"\"[]={}\n.,'#";
        let mut b = good.as_bytes().to_vec();
        match i % 3 {
            0 => b.truncate(rng.usize(..=b.len())),
            1 => {
                for _ in 0..rng.usize(1..=6) {
                    let k = rng.usize(..b.len());
                    b[k] = rng.u8(0x20..0x7f);
                }
            }
            _ => {
                for _ in 0..rng.usize(1..=3) {
                    let k = rng.usize(..=b.len());
                    b.insert(k, STRUCTURAL[rng.usize(..STRUCTURAL.len())]);
                }
            }
        }
        String::from_utf8_lossy(&b).into_owned()
    }

    /// Deeply nested TOML values under key `a`, in four syntaxes.
    fn deep_texts(prefix: &str) -> Vec<String> {
        let n = 10_000;
        vec![
            format!("{prefix}a = {}{}\n", "[".repeat(n), "]".repeat(n)),
            format!("{prefix}a = {}1{}\n", "{b = ".repeat(n), "}".repeat(n)),
            format!("{prefix}[[{}]]\n", vec!["a"; n].join(".")),
            format!("{prefix}[{}]\nx = 1\n", vec!["a"; n].join(".")),
        ]
    }

    /// Runs `f` on a thread with a small stack, so unbounded recursion aborts
    /// the test instead of passing by luck.
    fn on_small_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
        std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(f)
            .map_or_else(|e| panic!("spawn: {e}"), |h| h.join())
            .unwrap_or_else(|_| panic!("parser thread died"))
    }

    #[test]
    fn sidecar_parse_and_sanitize_never_panic() {
        let mut rng = fastrand::Rng::with_seed(23);
        let id = AttemptId::new().to_string();
        let mut f = SidecarFile {
            schema: 1,
            notes: "n".into(),
            tags: vec!["a".into(), "b".into()],
            attempts: vec![att(&id, 1000)],
            ..SidecarFile::default()
        };
        f.recipe = Some(SidecarRecipe {
            from_attempt: Some(id),
            ..SidecarRecipe::default()
        });
        let good = f.to_toml().unwrap();
        let now = 1_000_000_000_000;
        let (mut parsed, mut failed) = (0, 0);
        for i in 0..2000 {
            match SidecarFile::parse(&mutate(&mut rng, &good, i)) {
                Ok(file) => {
                    parsed += 1;
                    let once = sanitize_at(file, "m", now);
                    assert_eq!(sanitize_at(once.clone(), "m", now), once);
                }
                Err(_) => failed += 1,
            }
        }
        assert!(parsed > 0 && failed > 0, "parsed {parsed}, failed {failed}");
    }

    #[test]
    fn sidecar_deep_nesting_is_rejected_by_the_depth_limit() {
        for text in deep_texts("schema = 1\n") {
            let err = on_small_stack(move || SidecarFile::parse(&text)).unwrap_err();
            let shown: String = err.chars().take(200).collect();
            assert!(
                err.contains("recursion") || err.contains("depth"),
                "unexpected error: {shown}"
            );
        }
    }
}
