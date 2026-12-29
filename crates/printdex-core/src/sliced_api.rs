//! Engine commands for sliced files (slicer prefill spec §7-§9): a model's
//! sliced sources, their settings read through the local cache, and the
//! user's printer a slicer's printer name stands for.
//!
//! Scans never open a sliced file; reads happen here, on demand, on the
//! blocking pool, and are cached by (library, path) while the file's size
//! and mtime stay the same.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use printdex_mesh::{Limits, PlateInfo, SlicedKind, SlicedSettings};

use crate::db::sliced::CachedReads;
use crate::engine::Engine;
use crate::error::{CoreError, Result};
use crate::fs::{Fs, Meta};
use crate::ids::{LibraryId, ModelId};
use crate::maintenance::{name_key, presets};

/// Where a sliced file is.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SourcePath {
    /// A file in a library, by its `/`-separated path from the root.
    Library(LibraryId, String),
    /// A file outside the libraries ("Choose file…", a dropped file).
    External(PathBuf),
}

/// A sliced file of a model.
#[derive(Clone, Debug, PartialEq)]
pub struct SlicedSource {
    pub path: SourcePath,
    pub file_name: String,
    pub kind: SlicedKind,
    /// The file's modification time as the last scan saw it, unix ms.
    pub mtime_ms: i64,
    /// Its settings (default plate), once they have been read.
    pub info: Option<SlicedSettings>,
}

/// A sliced file and plate picked to fill Log a print from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlicedChoice {
    pub source: SourcePath,
    /// `None`: the file's default plate.
    pub plate: Option<u32>,
}

/// The sliced kind of a file by its name: `.gcode`, `.gcode.3mf`, or any
/// other `.3mf` as a project (sliced or not: its content says).
fn kind_of(file_name: &str) -> Option<SlicedKind> {
    printdex_mesh::sliced_kind(file_name).or_else(|| {
        let lower = file_name.to_ascii_lowercase();
        lower
            .ends_with(".3mf")
            .then_some(SlicedKind::ProjectThreeMf)
    })
}

fn file_name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Reads `path` on the calling (blocking) thread: the default plate unless
/// `prior` has it, and `plate` when asked for and not had yet. A file that
/// can't be parsed reads as empty; only a file that can't be opened is an
/// error.
fn read_file(
    fs: &dyn Fs,
    path: &Path,
    kind: SlicedKind,
    plate: Option<u32>,
    prior: Option<CachedReads>,
) -> Result<CachedReads> {
    let mut file = fs.open(path).map_err(|source| CoreError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let limits = Limits::default();
    let parsed = |r: printdex_mesh::Result<SlicedSettings>| {
        r.unwrap_or_else(|e| {
            tracing::debug!(path = %path.display(), error = %e, "sliced file reads as empty");
            SlicedSettings::default()
        })
    };
    if kind == SlicedKind::Gcode {
        // One plate: the plate asked for doesn't matter.
        return Ok(CachedReads {
            default: parsed(printdex_mesh::read_sliced_gcode(&mut file, limits)),
            plates: Vec::new(),
        });
    }
    let mut reads = match prior {
        Some(r) => r,
        None => CachedReads {
            default: parsed(printdex_mesh::read_sliced_3mf(&mut file, None, limits)),
            plates: Vec::new(),
        },
    };
    if reads.get(plate).is_none() {
        let s = parsed(printdex_mesh::read_sliced_3mf(&mut file, plate, limits));
        reads.plates.push(s);
    }
    Ok(reads)
}

/// The plate a read describes, or its first.
pub(crate) fn chosen_plate(s: &SlicedSettings) -> Option<&PlateInfo> {
    s.plates
        .iter()
        .find(|p| Some(p.index) == s.plate)
        .or_else(|| s.plates.first())
}

impl Engine {
    async fn meta(&self, path: &Path) -> Result<Meta> {
        let fs = Arc::clone(&self.fs);
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || fs.metadata(&p))
            .await
            .map_err(|e| CoreError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::other(e),
            })?
            .map_err(|source| CoreError::Io {
                path: path.to_path_buf(),
                source,
            })
    }

    async fn read_blocking(
        &self,
        path: PathBuf,
        kind: SlicedKind,
        plate: Option<u32>,
        prior: Option<CachedReads>,
    ) -> Result<CachedReads> {
        let fs = Arc::clone(&self.fs);
        let at = path.clone();
        tokio::task::spawn_blocking(move || read_file(&*fs, &path, kind, plate, prior))
            .await
            .map_err(|e| CoreError::Io {
                path: at,
                source: std::io::Error::other(e),
            })?
    }

    /// The model's sliced files, newest first: its sliced assets, and its
    /// 3MF parts that hold slice results. Sliced assets are not opened
    /// (their `info` is there once read); a 3MF part is read once to learn
    /// whether it is sliced, then answered from the cache. A 3MF that
    /// can't be read now is left out.
    pub async fn sliced_sources(&self, model: ModelId) -> Result<Vec<SlicedSource>> {
        let files = self.db.sliced_files(model).await?;
        let mut out = Vec::new();
        for f in files {
            let name = file_name_of(&f.rel_path).to_owned();
            let row = self.db.sliced_cache(f.library_id, &f.rel_path).await?;
            let cached = row
                .filter(|r| r.fresh(f.size, f.mtime_ns))
                .map(|r| r.reads.default);
            let path = SourcePath::Library(f.library_id, f.rel_path.clone());
            let (kind, info) = if f.asset {
                let kind = printdex_mesh::sliced_kind(&name).unwrap_or(SlicedKind::GcodeThreeMf);
                (kind, cached)
            } else {
                let read = match cached {
                    Some(s) => s,
                    None => {
                        let choice = SlicedChoice {
                            source: path.clone(),
                            plate: None,
                        };
                        match self.read_sliced(&choice).await {
                            Ok(s) => s,
                            Err(e) => {
                                tracing::debug!(path = %f.rel_path, error = %e, "3MF not read for slice info");
                                continue;
                            }
                        }
                    }
                };
                if read.plates.is_empty() {
                    continue;
                }
                (SlicedKind::ProjectThreeMf, Some(read))
            };
            out.push(SlicedSource {
                path,
                file_name: name,
                kind,
                mtime_ms: f.mtime_ns.div_euclid(1_000_000),
                info,
            });
        }
        out.sort_by(|a, b| {
            b.mtime_ms
                .cmp(&a.mtime_ms)
                .then_with(|| a.file_name.cmp(&b.file_name))
        });
        Ok(out)
    }

    /// The settings of a sliced file for the chosen plate. Library files
    /// are answered from the cache while their size and mtime match, else
    /// read and cached; outside files are read every time. A file from
    /// another slicer, or one that can't be parsed, reads as empty; one
    /// that can't be opened is an error.
    pub async fn read_sliced(&self, choice: &SlicedChoice) -> Result<SlicedSettings> {
        let plate = choice.plate;
        match &choice.source {
            SourcePath::External(path) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let Some(kind) = kind_of(&name) else {
                    return Ok(SlicedSettings::default());
                };
                let reads = self.read_blocking(path.clone(), kind, plate, None).await?;
                Ok(reads.get(plate).cloned().unwrap_or(reads.default))
            }
            SourcePath::Library(lib, rel) => {
                let Some(kind) = kind_of(file_name_of(rel)) else {
                    return Ok(SlicedSettings::default());
                };
                let path = self.db.library(*lib).await?.path.join(rel);
                let meta = self.meta(&path).await?;
                let prior = self
                    .db
                    .sliced_cache(*lib, rel)
                    .await?
                    .filter(|r| r.fresh(meta.len, meta.mtime_ns))
                    .map(|r| r.reads);
                if let Some(s) = prior.as_ref().and_then(|r| r.get(plate)) {
                    return Ok(s.clone());
                }
                let reads = self.read_blocking(path, kind, plate, prior).await?;
                // Stored as of the stat before the read: a file changed in
                // between reads again next time, never the other way round.
                if let Err(e) = self
                    .db
                    .put_sliced_cache(*lib, rel, meta.len, meta.mtime_ns, &reads)
                    .await
                {
                    tracing::debug!(path = %rel, error = %e, "sliced read not cached");
                }
                Ok(reads.get(plate).cloned().unwrap_or(reads.default))
            }
        }
    }

    /// The name of the user's printer that a slicer's printer name
    /// ("Bambu Lab X1 Carbon") stands for: the name must be a preset's
    /// exact name, alias or key (also after the preset maker's name, so
    /// "Bambu Lab X1 Carbon" is alias "x1 carbon"), and exactly one
    /// printer that is not archived must have that preset. Otherwise
    /// `None`: the slicer's name never becomes a printer on its own.
    pub async fn slicer_printer(&self, slicer_name: &str) -> Result<Option<String>> {
        let q = name_key(slicer_name);
        if q.is_empty() {
            return Ok(None);
        }
        let mut candidates = vec![q.clone()];
        for p in presets::all() {
            let maker = name_key(&p.maker);
            if let Some(rest) = q
                .strip_prefix(maker.as_str())
                .and_then(|r| r.strip_prefix(' '))
                .filter(|_| !maker.is_empty())
                && !candidates.iter().any(|c| c == rest)
            {
                candidates.push(rest.to_owned());
            }
        }
        for c in &candidates {
            let exact = presets::search(c).into_iter().find(|p| {
                p.key != presets::GENERIC
                    && (name_key(&p.name) == *c
                        || p.key == *c
                        || p.aliases.iter().any(|a| name_key(a) == *c))
            });
            if let Some(p) = exact {
                let mut names = self.db.printers_of_preset(&p.key).await?;
                return Ok((names.len() == 1).then(|| names.remove(0)));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_by_name() {
        assert_eq!(kind_of("a.GCODE"), Some(SlicedKind::Gcode));
        assert_eq!(kind_of("a.gcode.3mf"), Some(SlicedKind::GcodeThreeMf));
        assert_eq!(kind_of("a.3MF"), Some(SlicedKind::ProjectThreeMf));
        assert_eq!(kind_of("a.stl"), None);
        assert_eq!(file_name_of("A/b/c.gcode"), "c.gcode");
    }
}
