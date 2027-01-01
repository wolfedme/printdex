//! The build plate a model stands on in the interactive viewer: a grid
//! with a line every 10 mm (wider or finer for very large or small
//! models) that fades out around the model, and a soft contact shadow
//! under its footprint. The camera is orthographic, so every screen pixel
//! meets the plate at one point and both renderers can draw it without
//! geometry: the GPU in the viewer's composite shader, the CPU here over
//! a finished picture. Seen from below, the plate is not there.

use glam::{Vec2, Vec3};
use printdex_mesh::Bounds;

use crate::camera::{Basis, Fit, View};
use crate::material::Material;
use crate::raster::{Image, Sphere};

/// Strength of a thin grid line, of every fifth line, and of the shadow.
pub(crate) const LINE: f32 = 0.20;
pub(crate) const MAJOR: f32 = 0.42;
pub(crate) const SHADOW: f32 = 0.26;
/// The plate reaches this many bounding-sphere radii from the centre.
const REACH: f32 = 1.9;
/// The thinnest footprint the shadow is drawn for, of the sphere radius.
const MIN_FOOT: f32 = 0.08;

/// Where the plate is and how it is ruled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bed {
    /// Middle of the model's footprint.
    pub center: Vec2,
    /// Height of the plate: the model's lowest point.
    pub z: f32,
    /// Half the footprint's size.
    pub half: Vec2,
    /// Distance between lines, mm.
    pub step: f32,
    /// Where the plate has faded to nothing, from the centre.
    pub reach: f32,
}

impl Bed {
    /// The plate under a model with these `bounds` and bounding `sphere`.
    /// `None` when its size is not drawable (a point, or not finite).
    pub fn under(bounds: Bounds, sphere: Sphere) -> Option<Bed> {
        let (min, max) = (Vec3::from_array(bounds.min), Vec3::from_array(bounds.max));
        let r = sphere.radius;
        let center = min.truncate() / 2.0 + max.truncate() / 2.0;
        // Past a kilometre the grid math runs out of f32 digits.
        if !(1e-3..1e6).contains(&r) || !center.is_finite() || !min.z.is_finite() {
            return None;
        }
        // 10 mm reads as real size; a model needs roughly 4 to 40 lines.
        let step = match r {
            r if r < 8.0 => 1.0,
            r if r < 180.0 => 10.0,
            r if r < 1800.0 => 100.0,
            _ => r / 10.0,
        };
        Some(Bed {
            center,
            z: min.z,
            half: ((max - min).truncate() / 2.0).max(Vec2::splat(r * MIN_FOOT)),
            step,
            reach: r * REACH,
        })
    }

    /// How much of the plate shows from this camera: all of it from
    /// above, none of it at a grazing angle or from below.
    pub(crate) fn presence(basis: &Basis) -> f32 {
        smoothstep(0.03, 0.2, basis.toward_eye.z)
    }

    /// Draws the plate behind the model in `image`, which was rendered
    /// from `view` around `sphere`.
    pub fn draw(&self, image: &mut Image, sphere: Sphere, view: &View, material: Material) {
        let basis = view.camera.basis();
        let presence = Bed::presence(&basis);
        if presence <= 0.0 || image.width == 0 {
            return;
        }
        let (c, _) = basis.project(sphere.center);
        let fit = Fit::orbit(
            c,
            sphere.radius,
            image.width,
            image.height,
            view.zoom,
            view.pan,
        );
        let per_px = 1.0 / fit.scale.max(1e-9);
        let gap = self.line_gap(&basis, per_px);
        let ink = material.ramp().side.map(|c| f32::from(c) / 255.0);
        let width = image.width as usize;
        for (i, px) in image.rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let cover = f32::from(px[3]) / 255.0;
            if cover >= 1.0 {
                continue;
            }
            let at = Vec2::new((i % width) as f32 + 0.5, (i / width) as f32 + 0.5);
            let s = (at - fit.offset) * per_px;
            let (line, shadow) = self.sample(&basis, Vec2::new(s.x, -s.y), gap);
            let (line, shadow) = (line * presence, shadow * presence);
            let plate = line + shadow * (1.0 - line);
            let alpha = cover + plate * (1.0 - cover);
            if alpha <= 0.0 {
                continue;
            }
            for (c, ink) in px.iter_mut().zip(ink) {
                let model = f32::from(*c) / 255.0;
                let v = (model * cover + ink * line * (1.0 - cover)) / alpha;
                *c = byte(v);
            }
            px[3] = byte(alpha);
        }
    }

    /// World distance one pixel spans along X and along Y on the plate.
    fn line_gap(&self, basis: &Basis, per_px: f32) -> Vec2 {
        let e = basis.toward_eye;
        let along = |s: Vec3| s.truncate() - e.truncate() * (s.z / e.z);
        let (r, u) = (along(basis.right), along(basis.up));
        Vec2::new(r.x.hypot(u.x), r.y.hypot(u.y)) * per_px
    }

    /// Line and shadow strength where the screen point `s` (world units,
    /// y up) meets the plate.
    fn sample(&self, basis: &Basis, s: Vec2, gap: Vec2) -> (f32, f32) {
        let flat = basis.right * s.x + basis.up * s.y;
        let p = flat + basis.toward_eye * ((self.z - flat.z) / basis.toward_eye.z);
        let d = p.truncate() - self.center;
        let fade = 1.0 - smoothstep(0.35, 1.0, d.length() / self.reach);
        let ruled = |step: f32| {
            let off = d - (d / step).round() * step;
            let cover = Vec2::ONE - (off.abs() / gap).min(Vec2::ONE);
            cover.x.max(cover.y)
        };
        let line = (ruled(self.step) * LINE).max(ruled(self.step * 5.0) * MAJOR) * fade;
        let q = (d / self.half).abs();
        let r = (q.x * q.x * q.x + q.y * q.y * q.y).cbrt();
        (line, SHADOW * (1.0 - smoothstep(0.7, 1.35, r)))
    }
}

fn smoothstep(from: f32, to: f32, v: f32) -> f32 {
    let t = ((v - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=255"
)]
fn byte(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bed(size: [f32; 3]) -> (Bed, Sphere) {
        let bounds = Bounds {
            min: [0.0; 3],
            max: size,
        };
        let half = Vec3::from_array(size) / 2.0;
        let sphere = Sphere {
            center: half,
            radius: half.length(),
        };
        (Bed::under(bounds, sphere).unwrap(), sphere)
    }

    fn blank() -> Image {
        Image {
            width: 200,
            height: 150,
            rgba: vec![0; 200 * 150 * 4],
        }
    }

    #[test]
    fn grid_follows_the_models_size() {
        assert_eq!(bed([80.0, 80.0, 120.0]).0.step, 10.0);
        assert_eq!(bed([4.0, 4.0, 4.0]).0.step, 1.0);
        assert_eq!(bed([600.0, 600.0, 400.0]).0.step, 100.0);
    }

    #[test]
    fn no_plate_for_a_point_or_broken_bounds() {
        let b = |max: f32| Bounds {
            min: [0.0; 3],
            max: [max; 3],
        };
        let s = |radius| Sphere {
            center: Vec3::ZERO,
            radius,
        };
        assert_eq!(Bed::under(b(0.0), s(0.0)), None);
        assert_eq!(Bed::under(b(f32::MAX), s(f32::MAX)), None);
        assert_eq!(Bed::under(b(1.0), s(f32::NAN)), None);
    }

    #[test]
    fn plate_shows_from_above_only_and_keeps_the_model() {
        let (bed, sphere) = bed([40.0, 40.0, 40.0]);
        let mut view = View::default();
        let mut img = blank();
        // One opaque model pixel stays exactly as it was.
        img.rgba[..4].copy_from_slice(&[10, 20, 30, 255]);
        bed.draw(&mut img, sphere, &view, Material::Pla);
        assert_eq!(img.rgba[..4], [10, 20, 30, 255]);
        let drawn = img.rgba.chunks(4).filter(|p| p[3] > 0).count();
        assert!(drawn > 2000, "{drawn}");
        // The corner far from the model is past the plate's edge.
        assert_eq!(img.rgba[200 * 150 * 4 - 1], 0);

        view.camera.elevation = -0.5;
        let mut img = blank();
        bed.draw(&mut img, sphere, &view, Material::Pla);
        assert!(img.rgba.iter().all(|&c| c == 0));
    }
}
