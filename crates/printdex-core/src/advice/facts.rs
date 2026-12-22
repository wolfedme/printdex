//! Facts about one part's shape, worked out locally from its mesh: how much
//! of it overhangs, how much touches the bed, how slender it is, and the
//! axis-aligned turn that overhangs least. Pure; run it on a worker.

use printdex_mesh::Mesh;
use serde::{Deserialize, Serialize};

/// An axis to turn a part about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    X,
    Y,
    Z,
}

/// A rotation from the file's own orientation: 0, 90, 180 or 270 degrees
/// about one axis (right-handed).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub axis: Axis,
    pub degrees: u16,
}

impl Default for Turn {
    fn default() -> Self {
        AS_IS
    }
}

/// The file's own orientation.
pub const AS_IS: Turn = Turn {
    axis: Axis::Z,
    degrees: 0,
};

/// One orientation's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrientationFacts {
    pub turn: Turn,
    /// Area facing down more than 45° (not on the bed) ÷ total area.
    pub overhang_share: f32,
    /// Area lying flat on the bed, mm².
    pub contact_mm2: f32,
    pub height_mm: f32,
}

/// Facts about one part.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartFacts {
    /// Bounding size along X, Y, Z as the file lies, mm.
    pub size_mm: [f32; 3],
    pub as_is: OrientationFacts,
    /// Least overhang; ties go to more contact, then to the file's own.
    pub best: OrientationFacts,
    /// Height ÷ the smaller footprint side, as the file lies.
    pub slenderness: f32,
    pub triangles: u64,
}

/// Faces within this height of the lowest point count as on the bed.
const BED_MM: f32 = 0.2;
/// cos 45°: a face whose normal points down more than this overhangs.
const OVERHANG_COS: f32 = std::f32::consts::FRAC_1_SQRT_2;
/// A face this close to straight down lies flat.
const FLAT_COS: f32 = 0.99;
/// Overhang shares closer than this count as equal when picking a turn.
const TIE: f32 = 0.005;

/// The six turns that put each side of the box down.
const TURNS: [Turn; 6] = [
    AS_IS,
    Turn {
        axis: Axis::X,
        degrees: 90,
    },
    Turn {
        axis: Axis::X,
        degrees: 270,
    },
    Turn {
        axis: Axis::Y,
        degrees: 90,
    },
    Turn {
        axis: Axis::Y,
        degrees: 270,
    },
    Turn {
        axis: Axis::X,
        degrees: 180,
    },
];

/// `p` turned by `t`.
pub fn rotate(p: [f32; 3], t: Turn) -> [f32; 3] {
    let [x, y, z] = p;
    match (t.axis, t.degrees % 360) {
        (Axis::X, 90) => [x, -z, y],
        (Axis::X, 180) => [x, -y, -z],
        (Axis::X, 270) => [x, z, -y],
        (Axis::Y, 90) => [z, y, -x],
        (Axis::Y, 180) => [-x, y, -z],
        (Axis::Y, 270) => [-z, y, x],
        (Axis::Z, 90) => [-y, x, z],
        (Axis::Z, 180) => [-x, -y, z],
        (Axis::Z, 270) => [y, -x, z],
        _ => p,
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn finite(p: &[f32; 3]) -> bool {
    p.iter().all(|v| v.is_finite())
}

fn orientation(mesh: &Mesh, turn: Turn) -> Option<OrientationFacts> {
    let tris = || {
        mesh.positions
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|t| t.iter().all(finite))
            .map(move |&[a, b, c]| [rotate(a, turn), rotate(b, turn), rotate(c, turn)])
    };
    let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
    for t in tris() {
        for p in &t {
            lo = lo.min(p[2]);
            hi = hi.max(p[2]);
        }
    }
    if !lo.is_finite() {
        return None;
    }
    let (mut total, mut over, mut contact) = (0.0_f32, 0.0_f32, 0.0_f32);
    for t in tris() {
        let [a, b, c] = t;
        let n = cross(sub(b, a), sub(c, a));
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len <= 0.0 || !len.is_finite() {
            continue;
        }
        let area = len / 2.0;
        let down = -n[2] / len;
        let on_bed = t.iter().all(|p| p[2] - lo <= BED_MM);
        total += area;
        if on_bed && down > FLAT_COS {
            contact += area;
        } else if !on_bed && down > OVERHANG_COS {
            over += area;
        }
    }
    if total <= 0.0 {
        return None;
    }
    Some(OrientationFacts {
        turn,
        overhang_share: over / total,
        contact_mm2: contact,
        height_mm: hi - lo,
    })
}

/// Facts about `mesh`; `None` when it has no finite, non-degenerate
/// triangle.
pub fn facts_of(mesh: &Mesh) -> Option<PartFacts> {
    let size = mesh.bounds()?.size();
    let all: Vec<OrientationFacts> = TURNS.iter().filter_map(|t| orientation(mesh, *t)).collect();
    let as_is = *all.first()?;
    let best = all.iter().copied().fold(as_is, |best, o| {
        let less = o.overhang_share < best.overhang_share - TIE;
        let tied = (o.overhang_share - best.overhang_share).abs() <= TIE;
        if less || (tied && o.contact_mm2 > best.contact_mm2 * 1.01) {
            o
        } else {
            best
        }
    });
    let side = size[0].min(size[1]).max(0.01);
    Some(PartFacts {
        size_mm: size,
        as_is,
        best,
        slenderness: size[2] / side,
        triangles: mesh.triangles() as u64,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A closed box from `lo` to `hi` with outward-facing triangles.
    pub(crate) fn box_mesh(lo: [f32; 3], hi: [f32; 3]) -> Mesh {
        let mut m = Mesh::default();
        add_box(&mut m, lo, hi);
        m
    }

    pub(crate) fn add_box(m: &mut Mesh, lo: [f32; 3], hi: [f32; 3]) {
        let v = |i: usize| {
            [
                if i & 1 == 0 { lo[0] } else { hi[0] },
                if i & 2 == 0 { lo[1] } else { hi[1] },
                if i & 4 == 0 { lo[2] } else { hi[2] },
            ]
        };
        // Quads (counter-clockwise seen from outside).
        let quads = [
            [0, 2, 3, 1], // bottom (z lo)
            [4, 5, 7, 6], // top
            [0, 1, 5, 4], // y lo
            [2, 6, 7, 3], // y hi
            [0, 4, 6, 2], // x lo
            [1, 3, 7, 5], // x hi
        ];
        for q in quads {
            m.positions.extend_from_slice(&[v(q[0]), v(q[1]), v(q[2])]);
            m.positions.extend_from_slice(&[v(q[0]), v(q[2]), v(q[3])]);
        }
    }

    #[test]
    fn cube_has_no_overhang() {
        let f = facts_of(&box_mesh([0.0; 3], [20.0; 3])).unwrap();
        assert!(f.as_is.overhang_share < 0.01);
        assert!((f.as_is.contact_mm2 - 400.0).abs() < 1.0);
        assert_eq!(f.best.turn, AS_IS);
    }

    #[test]
    fn t_shape_best_turn_flips_it() {
        // A T standing on its stem: a 60×10×5 bar on a 10×10×30 stem.
        let mut m = box_mesh([25.0, 0.0, 0.0], [35.0, 10.0, 30.0]);
        add_box(&mut m, [0.0, 0.0, 30.0], [60.0, 10.0, 35.0]);
        let f = facts_of(&m).unwrap();
        assert!(f.as_is.overhang_share > 0.15, "{f:?}");
        assert!(f.best.overhang_share < f.as_is.overhang_share);
        assert_ne!(f.best.turn, AS_IS);
    }

    #[test]
    fn pin_is_slender() {
        let f = facts_of(&box_mesh([0.0; 3], [5.0, 5.0, 60.0])).unwrap();
        assert!((f.slenderness - 12.0).abs() < 0.01);
    }

    #[test]
    fn empty_mesh_is_none() {
        assert!(facts_of(&Mesh::default()).is_none());
    }

    #[test]
    fn rotate_x90_puts_y_up() {
        assert_eq!(
            rotate(
                [0.0, 1.0, 0.0],
                Turn {
                    axis: Axis::X,
                    degrees: 90
                }
            ),
            [0.0, 0.0, 1.0]
        );
    }
}
