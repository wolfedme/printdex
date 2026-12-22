//! What the thumbnail service needs from the database: where a part's or
//! a model's preview comes from, and part measurements.

use std::path::PathBuf;

use crate::db::Db;
use crate::error::Result;
use crate::ids::{LibraryId, ModelId, PartId};
use crate::walk::PrintableFormat;

/// A printable file to preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartSource {
    pub id: PartId,
    pub library_id: LibraryId,
    pub path: PathBuf,
    pub format: PrintableFormat,
    pub size: u64,
    pub mtime_ns: i64,
    pub fp_hash: Option<u64>,
    /// The model's material, which colours the render.
    pub material: printdex_render::Material,
}

/// An image file in a model folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageSource {
    pub path: PathBuf,
    pub rel_path: String,
    pub size: u64,
    pub mtime_ns: i64,
}

/// Everything a model's cover can come from, parts and images sorted by
/// path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelSources {
    pub parts: Vec<PartSource>,
    pub images: Vec<ImageSource>,
}

/// File extensions that count as images for model covers.
pub const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp"];

pub(crate) fn is_image(rel_path: &str) -> bool {
    rel_path
        .rsplit_once('.')
        .is_some_and(|(_, ext)| IMAGE_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

fn format_from_db(s: &str) -> PrintableFormat {
    match s {
        "3mf" => PrintableFormat::ThreeMf,
        "obj" => PrintableFormat::Obj,
        _ => PrintableFormat::Stl,
    }
}

fn join(root: &str, rel: &str) -> PathBuf {
    let mut p = PathBuf::from(root);
    p.extend(rel.split('/'));
    p
}

/// The preview ramp for a stored material key (see `Material::key`).
pub fn render_material(key: Option<&str>) -> printdex_render::Material {
    ramp(key.and_then(crate::model_data::Material::parse))
}

/// The preview ramp for a model's recipe (or last print) material, else
/// the part's own: what its 3MF slicer settings name, else a material word
/// in its path, so a fresh library still reads by material.
fn preview_material(
    key: Option<&str>,
    file_material: Option<&str>,
    rel_path: &str,
) -> printdex_render::Material {
    ramp(
        key.or(file_material)
            .and_then(crate::model_data::Material::parse)
            .or_else(|| crate::model_data::Material::infer_from_path(rel_path)),
    )
}

/// The preview ramp for a material.
pub fn ramp(m: Option<crate::model_data::Material>) -> printdex_render::Material {
    match m {
        Some(crate::model_data::Material::Petg) => printdex_render::Material::Petg,
        Some(crate::model_data::Material::Pla) => printdex_render::Material::Pla,
        Some(crate::model_data::Material::Tpu) => printdex_render::Material::Tpu,
        Some(crate::model_data::Material::Asa | crate::model_data::Material::Abs) => {
            printdex_render::Material::Asa
        }
        _ => printdex_render::Material::Unknown,
    }
}

impl Db {
    /// Part `id` as a preview source; `None` when unknown or missing.
    pub async fn part_source(&self, id: PartId) -> Result<Option<PartSource>> {
        let row = sqlx::query!(
            r#"SELECT l.path as lib_path, p.library_id as "library_id!: LibraryId",
                      p.rel_path, p.format, p.size, p.mtime_ns, p.fp_hash, p.file_material,
                      coalesce((SELECT r.material FROM recipes r WHERE r.model_id = p.model_id),
                               (SELECT a.material FROM attempts a WHERE a.model_id = p.model_id
                                  AND a.material IS NOT NULL ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
                        as "material?: String"
               FROM parts p JOIN libraries l ON l.id = p.library_id
               WHERE p.id = ? AND p.missing_since IS NULL"#,
            id
        )
        .fetch_optional(self.reader())
        .await?;
        Ok(row.map(|r| PartSource {
            id,
            library_id: r.library_id,
            path: join(&r.lib_path, &r.rel_path),
            format: format_from_db(&r.format),
            size: u64::try_from(r.size).unwrap_or(0),
            mtime_ns: r.mtime_ns,
            fp_hash: r.fp_hash.map(i64::cast_unsigned),
            material: preview_material(
                r.material.as_deref(),
                r.file_material.as_deref(),
                &r.rel_path,
            ),
        }))
    }

    /// Present parts and images of model `id`; `None` when unknown or
    /// missing.
    pub async fn model_sources(&self, id: ModelId) -> Result<Option<ModelSources>> {
        let Some(lib) = sqlx::query!(
            r#"SELECT l.path as lib_path,
                      coalesce((SELECT r.material FROM recipes r WHERE r.model_id = m.id),
                               (SELECT a.material FROM attempts a WHERE a.model_id = m.id
                                  AND a.material IS NOT NULL ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
                        as "material?: String"
               FROM models m JOIN libraries l ON l.id = m.library_id
               WHERE m.id = ? AND m.missing_since IS NULL"#,
            id
        )
        .fetch_optional(self.reader())
        .await?
        else {
            return Ok(None);
        };
        let parts = sqlx::query!(
            r#"SELECT id as "id!: PartId", library_id as "library_id!: LibraryId", rel_path,
                      format, size, mtime_ns, fp_hash, file_material
               FROM parts
               WHERE model_id = ? AND missing_since IS NULL ORDER BY rel_path"#,
            id
        )
        .fetch_all(self.reader())
        .await?
        .into_iter()
        .map(|r| PartSource {
            id: r.id,
            library_id: r.library_id,
            path: join(&lib.lib_path, &r.rel_path),
            format: format_from_db(&r.format),
            size: u64::try_from(r.size).unwrap_or(0),
            mtime_ns: r.mtime_ns,
            fp_hash: r.fp_hash.map(i64::cast_unsigned),
            material: preview_material(
                lib.material.as_deref(),
                r.file_material.as_deref(),
                &r.rel_path,
            ),
        })
        .collect();
        let images = sqlx::query!(
            r#"SELECT rel_path, size, mtime_ns FROM assets
               WHERE model_id = ? AND missing_since IS NULL ORDER BY rel_path"#,
            id
        )
        .fetch_all(self.reader())
        .await?
        .into_iter()
        .filter(|r| is_image(&r.rel_path))
        .map(|r| ImageSource {
            path: join(&lib.lib_path, &r.rel_path),
            rel_path: r.rel_path,
            size: u64::try_from(r.size).unwrap_or(0),
            mtime_ns: r.mtime_ns,
        })
        .collect();
        Ok(Some(ModelSources { parts, images }))
    }

    /// Stores part `id`'s size in mm, its fit size (see
    /// [`printdex_mesh::fit_size`]) and triangle count, measured from the
    /// file with fingerprint hash `fp`. A measured part is no longer a
    /// failed one. Returns the part's model (`None`: no such part).
    pub async fn set_measurements(
        &self,
        id: PartId,
        fp: Option<u64>,
        dims: [f32; 3],
        fit: [f32; 3],
        triangles: u64,
    ) -> Result<Option<ModelId>> {
        let (x, y, z) = (f64::from(dims[0]), f64::from(dims[1]), f64::from(dims[2]));
        let tris = i64::try_from(triangles).unwrap_or(i64::MAX);
        let (fa, fb, fc) = (f64::from(fit[0]), f64::from(fit[1]), f64::from(fit[2]));
        let fp = fp.map(u64::cast_signed);
        Ok(sqlx::query_scalar!(
            r#"UPDATE parts SET dim_x = ?, dim_y = ?, dim_z = ?, fit_a = ?, fit_b = ?, fit_c = ?,
                    triangles = ?, measured_fp = ?, measure_failed_fp = NULL
             WHERE id = ?
             RETURNING model_id as "m!: ModelId""#,
            x,
            y,
            z,
            fa,
            fb,
            fc,
            tris,
            fp,
            id
        )
        .fetch_optional(self.writer())
        .await?)
    }

    /// Remembers that measuring part `id` failed for the file with
    /// fingerprint hash `fp`, so the idle lane skips it until it changes.
    pub async fn set_measure_failed(&self, id: PartId, fp: u64) -> Result<()> {
        let fp = fp.cast_signed();
        sqlx::query!(
            "UPDATE parts SET measure_failed_fp = ? WHERE id = ?",
            fp,
            id
        )
        .execute(self.writer())
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::Row;
    use sqlx::sqlite::SqlitePoolOptions;

    async fn insert_part(pool: &sqlx::SqlitePool, id: u8, rel: &str, format: &str, dims: bool) {
        let d = dims.then_some(1.0_f64);
        sqlx::query(
            "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns,
                                created_at, updated_at, dim_x, dim_y, dim_z)
             VALUES (?, x'01', x'01', ?, ?, 1, 1, 0, 0, ?, ?, ?)",
        )
        .bind(vec![id])
        .bind(rel)
        .bind(format)
        .bind(d.map(|_| 10.0_f64))
        .bind(d.map(|_| 30.0_f64))
        .bind(d.map(|_| 20.0_f64))
        .execute(pool)
        .await
        .unwrap();
    }

    /// Runs the real migrations up to 0023, inserts parts, then runs 0024.
    #[tokio::test]
    async fn migration_backfills_fit_for_stl_and_clears_3mf() {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                "sqlite::memory:"
                    .parse::<sqlx::sqlite::SqliteConnectOptions>()
                    .unwrap()
                    .foreign_keys(false),
            )
            .await
            .unwrap();
        let all = sqlx::migrate!("./migrations");
        let (before, after): (Vec<_>, Vec<_>) = all.iter().cloned().partition(|m| m.version < 24);
        assert!(
            after.iter().any(|m| m.version == 24),
            "0024 is in the second half"
        );
        let mk = |ms: Vec<sqlx::migrate::Migration>| sqlx::migrate::Migrator {
            migrations: ms.into(),
            ..sqlx::migrate::Migrator::DEFAULT
        };
        mk(before).run(&pool).await.unwrap();
        insert_part(&pool, 1, "a.stl", "stl", true).await;
        insert_part(&pool, 2, "b.3mf", "3mf", true).await;
        insert_part(&pool, 3, "c.stl", "stl", false).await;
        mk(all.iter().cloned().collect()).run(&pool).await.unwrap();

        let rows = sqlx::query("SELECT fit_a, fit_b, fit_c FROM parts ORDER BY rel_path")
            .fetch_all(&pool)
            .await
            .unwrap();
        let get =
            |i: usize| -> [Option<f64>; 3] { [0, 1, 2].map(|c| rows[i].get::<Option<f64>, _>(c)) };
        assert_eq!(get(0), [Some(30.0), Some(20.0), Some(10.0)]);
        assert_eq!(
            get(1),
            [None, None, None],
            "3MF waits for its per-object size"
        );
        assert_eq!(get(2), [None, None, None], "unmeasured stays unmeasured");
    }

    #[tokio::test]
    async fn set_measurements_stores_fit_and_clears_failure() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("t.db")).await.unwrap();
        let id = PartId(crate::ids::Uuid::from_bytes([7; 16]));
        let model = ModelId(crate::ids::Uuid::from_bytes([1; 16]));
        // The part needs no model or library for this.
        sqlx::query("PRAGMA foreign_keys = OFF")
            .execute(db.writer())
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO parts (id, model_id, library_id, rel_path, format, size, mtime_ns,
                                created_at, updated_at)
             VALUES (?, ?, x'01', 'a.3mf', '3mf', 1, 1, 0, 0)",
        )
        .bind(id)
        .bind(model)
        .execute(db.writer())
        .await
        .unwrap();
        db.set_measure_failed(id, 5).await.unwrap();
        let measured = db
            .set_measurements(id, Some(5), [100.0, 20.0, 10.0], [60.0, 20.0, 10.0], 12)
            .await
            .unwrap();
        assert_eq!(measured, Some(model), "the part's model comes back");
        let r = sqlx::query("SELECT fit_a, fit_b, fit_c, measure_failed_fp FROM parts")
            .fetch_one(db.reader())
            .await
            .unwrap();
        assert_eq!(r.get::<f64, _>(0), 60.0);
        assert_eq!(r.get::<f64, _>(1), 20.0);
        assert_eq!(r.get::<f64, _>(2), 10.0);
        assert_eq!(r.get::<Option<i64>, _>(3), None);
    }

    #[test]
    fn images_by_extension() {
        assert!(is_image("a/cover.JPG"));
        assert!(is_image("x.webp"));
        assert!(!is_image("model.stl"));
        assert!(!is_image("png"));
    }
}
