//! Sliced sources of a model and the local cache of their reads (slicer
//! prefill spec §7 "Cache", §8). The cache is keyed by library and path and
//! is good while the file's size and mtime match. It is local only: never
//! synced or backed up, since it can always be read again.

use printdex_mesh::{AdhesionRead, FilamentUse, PlateInfo, SlicedSettings, Slicer, SupportsRead};
use serde::{Deserialize, Serialize};

use crate::db::{Db, size_from_db, size_to_db};
use crate::error::Result;
use crate::ids::{LibraryId, ModelId};
use crate::time::now_ms;

/// A file of a model that may be sliced: a sliced asset, or a 3MF part
/// (sliced when it holds slice info).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SlicedFile {
    pub library_id: LibraryId,
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i64,
    /// A sliced asset (`.gcode`, `.gcode.3mf`); else a 3MF part.
    pub asset: bool,
}

/// The reads of one file: the default plate's, and any other plate asked
/// for since.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CachedReads {
    pub default: SlicedSettings,
    pub plates: Vec<SlicedSettings>,
}

impl CachedReads {
    /// The read for `plate` (`None`: the default plate), if cached. A plate
    /// the file doesn't have reads as the default one, as the reader does.
    pub fn get(&self, plate: Option<u32>) -> Option<&SlicedSettings> {
        let Some(p) = plate else {
            return Some(&self.default);
        };
        if self.default.plate == Some(p) || !self.default.plates.iter().any(|x| x.index == p) {
            return Some(&self.default);
        }
        self.plates.iter().find(|s| s.plate == Some(p))
    }
}

/// A cache row.
#[derive(Clone, Debug)]
pub(crate) struct CacheRow {
    pub size: u64,
    pub mtime_ns: i64,
    pub reads: CachedReads,
}

impl CacheRow {
    /// Whether the row describes the file as it is now.
    pub fn fresh(&self, size: u64, mtime_ns: i64) -> bool {
        self.size == size && self.mtime_ns == mtime_ns
    }
}

impl Db {
    /// The model's present sliced assets and 3MF parts.
    pub(crate) async fn sliced_files(&self, model: ModelId) -> Result<Vec<SlicedFile>> {
        let rows = sqlx::query!(
            r#"SELECT library_id as "library_id!: LibraryId", rel_path, size, mtime_ns,
                      1 as "asset!: bool"
               FROM assets WHERE model_id = ?1 AND kind = 'sliced' AND missing_since IS NULL
               UNION ALL
               SELECT library_id as "library_id!: LibraryId", rel_path, size, mtime_ns,
                      0 as "asset!: bool"
               FROM parts WHERE model_id = ?1 AND format = '3mf' AND missing_since IS NULL"#,
            model
        )
        .fetch_all(self.reader())
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| SlicedFile {
                library_id: r.library_id,
                rel_path: r.rel_path,
                size: size_from_db(r.size),
                mtime_ns: r.mtime_ns,
                asset: r.asset,
            })
            .collect())
    }

    /// The cached reads of `rel_path` in `lib`, whatever their age.
    pub(crate) async fn sliced_cache(
        &self,
        lib: LibraryId,
        rel_path: &str,
    ) -> Result<Option<CacheRow>> {
        let row = sqlx::query!(
            "SELECT size, mtime_ns, settings FROM sliced_cache WHERE library_id = ? AND rel_path = ?",
            lib,
            rel_path
        )
        .fetch_optional(self.reader())
        .await?;
        Ok(row.and_then(|r| {
            let reads = serde_json::from_str::<ReadsJson>(&r.settings).ok()?;
            Some(CacheRow {
                size: size_from_db(r.size),
                mtime_ns: r.mtime_ns,
                reads: reads.into(),
            })
        }))
    }

    /// Stores the reads of `rel_path` as of `size` and `mtime_ns`.
    pub(crate) async fn put_sliced_cache(
        &self,
        lib: LibraryId,
        rel_path: &str,
        size: u64,
        mtime_ns: i64,
        reads: &CachedReads,
    ) -> Result<()> {
        let size = size_to_db(size);
        let json = serde_json::to_string(&ReadsJson::from(reads)).unwrap_or_default();
        let now = now_ms();
        sqlx::query!(
            "INSERT INTO sliced_cache (library_id, rel_path, size, mtime_ns, read_at, settings)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (library_id, rel_path) DO UPDATE SET size = ?3, mtime_ns = ?4,
               read_at = ?5, settings = ?6",
            lib,
            rel_path,
            size,
            mtime_ns,
            now,
            json
        )
        .execute(self.writer())
        .await?;
        Ok(())
    }

    /// Forgets cached reads of `lib` whose path no present asset or part
    /// has (deleted, moved or missing files).
    pub(crate) async fn prune_sliced_cache(&self, lib: LibraryId) -> Result<u64> {
        let n = sqlx::query!(
            // Safe because the cache only holds reads that can be made again.
            "DELETE FROM sliced_cache WHERE library_id = ?1
               AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.library_id = ?1
                                 AND a.rel_path = sliced_cache.rel_path AND a.missing_since IS NULL)
               AND NOT EXISTS (SELECT 1 FROM parts p WHERE p.library_id = ?1
                                 AND p.rel_path = sliced_cache.rel_path AND p.missing_since IS NULL)",
            lib
        )
        .execute(self.writer())
        .await?
        .rows_affected();
        Ok(n)
    }

    /// Names of the printers (not archived) whose preset is `preset`.
    pub(crate) async fn printers_of_preset(&self, preset: &str) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar!(
            "SELECT name FROM printers WHERE model = ? AND archived = 0 ORDER BY name",
            preset
        )
        .fetch_all(self.reader())
        .await?)
    }
}

// The cache's JSON: a serde mirror of the mesh crate's types, which stay
// serde-free.

#[derive(Serialize, Deserialize)]
struct ReadsJson {
    default: SettingsJson,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plates: Vec<SettingsJson>,
}

impl From<&CachedReads> for ReadsJson {
    fn from(r: &CachedReads) -> Self {
        ReadsJson {
            default: (&r.default).into(),
            plates: r.plates.iter().map(Into::into).collect(),
        }
    }
}

impl From<ReadsJson> for CachedReads {
    fn from(r: ReadsJson) -> Self {
        CachedReads {
            default: r.default.into(),
            plates: r.plates.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct SettingsJson {
    slicer: Option<(SlicerJson, String)>,
    printer: Option<String>,
    plates: Vec<PlateJson>,
    plate: Option<u32>,
    layer_mm: Option<f32>,
    nozzle_mm: Option<f32>,
    nozzle_temp: Option<u16>,
    bed_temp: Option<u16>,
    infill_pct: Option<u8>,
    walls: Option<u8>,
    supports: Option<SupportsJson>,
    adhesion: Option<AdhesionJson>,
    material: Option<String>,
    filament: Option<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct PlateJson {
    index: u32,
    name: Option<String>,
    seconds: Option<u64>,
    filaments: Vec<FilamentJson>,
    objects: Vec<String>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct FilamentJson {
    material: String,
    color: Option<String>,
    grams: f32,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
enum SlicerJson {
    BambuStudio,
    OrcaSlicer,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
enum SupportsJson {
    None,
    Normal,
    Tree,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
enum AdhesionJson {
    None,
    Skirt,
    Brim,
    Raft,
}

impl From<&SlicedSettings> for SettingsJson {
    fn from(s: &SlicedSettings) -> Self {
        SettingsJson {
            slicer: s.slicer.as_ref().map(|(k, v)| {
                let k = match k {
                    Slicer::BambuStudio => SlicerJson::BambuStudio,
                    Slicer::OrcaSlicer => SlicerJson::OrcaSlicer,
                };
                (k, v.clone())
            }),
            printer: s.printer.clone(),
            plates: s
                .plates
                .iter()
                .map(|p| PlateJson {
                    index: p.index,
                    name: p.name.clone(),
                    seconds: p.seconds,
                    filaments: p
                        .filaments
                        .iter()
                        .map(|f| FilamentJson {
                            material: f.material.clone(),
                            color: f.color.clone(),
                            grams: f.grams,
                        })
                        .collect(),
                    objects: p.objects.clone(),
                })
                .collect(),
            plate: s.plate,
            layer_mm: s.layer_mm,
            nozzle_mm: s.nozzle_mm,
            nozzle_temp: s.nozzle_temp,
            bed_temp: s.bed_temp,
            infill_pct: s.infill_pct,
            walls: s.walls,
            supports: s.supports.map(|x| match x {
                SupportsRead::None => SupportsJson::None,
                SupportsRead::Normal => SupportsJson::Normal,
                SupportsRead::Tree => SupportsJson::Tree,
            }),
            adhesion: s.adhesion.map(|x| match x {
                AdhesionRead::None => AdhesionJson::None,
                AdhesionRead::Skirt => AdhesionJson::Skirt,
                AdhesionRead::Brim => AdhesionJson::Brim,
                AdhesionRead::Raft => AdhesionJson::Raft,
            }),
            material: s.material.clone(),
            filament: s.filament.clone(),
        }
    }
}

impl From<SettingsJson> for SlicedSettings {
    fn from(s: SettingsJson) -> Self {
        SlicedSettings {
            slicer: s.slicer.map(|(k, v)| {
                let k = match k {
                    SlicerJson::BambuStudio => Slicer::BambuStudio,
                    SlicerJson::OrcaSlicer => Slicer::OrcaSlicer,
                };
                (k, v)
            }),
            printer: s.printer,
            plates: s
                .plates
                .into_iter()
                .map(|p| PlateInfo {
                    index: p.index,
                    name: p.name,
                    seconds: p.seconds,
                    filaments: p
                        .filaments
                        .into_iter()
                        .map(|f| FilamentUse {
                            material: f.material,
                            color: f.color,
                            grams: f.grams,
                        })
                        .collect(),
                    objects: p.objects,
                })
                .collect(),
            plate: s.plate,
            layer_mm: s.layer_mm,
            nozzle_mm: s.nozzle_mm,
            nozzle_temp: s.nozzle_temp,
            bed_temp: s.bed_temp,
            infill_pct: s.infill_pct,
            walls: s.walls,
            supports: s.supports.map(|x| match x {
                SupportsJson::None => SupportsRead::None,
                SupportsJson::Normal => SupportsRead::Normal,
                SupportsJson::Tree => SupportsRead::Tree,
            }),
            adhesion: s.adhesion.map(|x| match x {
                AdhesionJson::None => AdhesionRead::None,
                AdhesionJson::Skirt => AdhesionRead::Skirt,
                AdhesionJson::Brim => AdhesionRead::Brim,
                AdhesionJson::Raft => AdhesionRead::Raft,
            }),
            material: s.material,
            filament: s.filament,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> SlicedSettings {
        SlicedSettings {
            slicer: Some((Slicer::OrcaSlicer, "2.1.1".into())),
            printer: Some("Voron 2.4 300".into()),
            plates: vec![PlateInfo {
                index: 2,
                name: Some("Vase run".into()),
                seconds: Some(7265),
                filaments: vec![FilamentUse {
                    material: "PETG".into(),
                    color: Some("#0A2989".into()),
                    grams: 6.4,
                }],
                objects: vec!["vase".into()],
            }],
            plate: Some(2),
            layer_mm: Some(0.2),
            nozzle_mm: Some(0.4),
            nozzle_temp: Some(250),
            bed_temp: Some(70),
            infill_pct: Some(15),
            walls: Some(3),
            supports: Some(SupportsRead::Tree),
            adhesion: Some(AdhesionRead::Brim),
            material: Some("PETG".into()),
            filament: Some("Generic PETG".into()),
        }
    }

    #[test]
    fn cache_json_round_trips() {
        let reads = CachedReads {
            default: full(),
            plates: vec![SlicedSettings {
                plate: Some(1),
                supports: Some(SupportsRead::None),
                adhesion: Some(AdhesionRead::Raft),
                ..SlicedSettings::default()
            }],
        };
        let text = serde_json::to_string(&ReadsJson::from(&reads)).unwrap();
        let back: CachedReads = serde_json::from_str::<ReadsJson>(&text).unwrap().into();
        assert_eq!(back, reads);
        let empty = CachedReads::default();
        let text = serde_json::to_string(&ReadsJson::from(&empty)).unwrap();
        let back: CachedReads = serde_json::from_str::<ReadsJson>(&text).unwrap().into();
        assert_eq!(back, empty);
    }

    #[test]
    fn plate_lookup() {
        let mut d = full();
        d.plates.push(PlateInfo {
            index: 1,
            ..PlateInfo::default()
        });
        let reads = CachedReads {
            default: d,
            plates: vec![],
        };
        assert_eq!(reads.get(None).unwrap().plate, Some(2));
        assert_eq!(reads.get(Some(2)).unwrap().plate, Some(2));
        assert_eq!(reads.get(Some(9)).unwrap().plate, Some(2), "no such plate");
        assert!(reads.get(Some(1)).is_none(), "not read yet");
    }
}
