//! Pictures for AI models that read images: renders of the model from
//! Printdex's own CPU rasterizer, and attempt photos made smaller.

use std::path::Path;

use printdex_mesh::Mesh;

use crate::advice::Image;
use crate::advice::Turn;

/// Side of each render, px.
pub const VIEW_PX: u32 = 512;
/// Longest side of a photo sent along, px.
pub const PHOTO_PX: u32 = 1024;

/// Four renders as PNG: front, side, top, and turned by `best`.
pub fn views(mesh: &Mesh, best: Turn) -> Vec<Image> {
    use printdex_render::{Camera, RenderOptions};
    let at = |azimuth: f32, elevation: f32| Camera {
        azimuth: azimuth.to_radians(),
        elevation: elevation.to_radians(),
    };
    let turned = Mesh {
        positions: mesh
            .positions
            .iter()
            .map(|p| crate::advice::facts::rotate(*p, best))
            .collect(),
        object_starts: mesh.object_starts.clone(),
    };
    let shots = [
        (mesh, at(0.0, 5.0)),
        (mesh, at(90.0, 5.0)),
        (mesh, at(0.0, 89.0)),
        (&turned, Camera::default()),
    ];
    shots
        .into_iter()
        .filter_map(|(m, camera)| {
            let img = printdex_render::render(
                m,
                &RenderOptions {
                    width: VIEW_PX,
                    height: VIEW_PX,
                    camera,
                    ..RenderOptions::default()
                },
            );
            png(img.width, img.height, img.rgba)
        })
        .collect()
}

fn png(width: u32, height: u32, rgba: Vec<u8>) -> Option<Image> {
    let img = image::RgbaImage::from_raw(width, height, rgba)?;
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(Image {
        png: out.into_inner(),
    })
}

/// The photo at `path` scaled to at most [`PHOTO_PX`] on its longer side,
/// as PNG; `None` if it can't be read.
pub fn photo_for_ai(path: &Path) -> Option<Image> {
    let img = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let img = if img.width().max(img.height()) > PHOTO_PX {
        img.resize(PHOTO_PX, PHOTO_PX, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    png(rgba.width(), rgba.height(), rgba.into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advice::facts::AS_IS;
    use crate::advice::facts::tests::box_mesh;

    fn decode(i: &Image) -> image::RgbaImage {
        image::load_from_memory(&i.png).unwrap().to_rgba8()
    }

    #[test]
    fn views_are_four_pngs_of_512() {
        let v = views(&box_mesh([0.0; 3], [20.0, 10.0, 5.0]), AS_IS);
        assert_eq!(v.len(), 4);
        for i in &v {
            let img = decode(i);
            assert_eq!(img.dimensions(), (VIEW_PX, VIEW_PX));
            assert!(img.pixels().any(|p| p.0[3] > 0), "blank render");
        }
    }

    #[test]
    fn photo_is_downscaled() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p.jpg");
        image::RgbImage::from_pixel(2000, 1000, image::Rgb([200, 100, 50]))
            .save(&p)
            .unwrap();
        let out = decode(&photo_for_ai(&p).unwrap());
        assert_eq!(out.dimensions(), (1024, 512));
    }
}
