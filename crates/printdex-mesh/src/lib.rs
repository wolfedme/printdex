//! Mesh loading for Printdex: STL (binary and ASCII), 3MF and OBJ.
//!
//! Everything here is synchronous and CPU-bound; callers run it on a worker
//! pool. Files are read through plain buffered reads (never memory mapped)
//! and treated as hostile: declared counts are checked against the file
//! size, archive entries are read with a size cap, indices are bounds
//! checked, and non-finite coordinates are dropped.
#![cfg_attr(
    not(test),
    warn(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap
    )
)]

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

mod clustered;
mod decimate;
mod normals;
mod obj;
mod sliced;
mod stl;
mod threemf;

pub use clustered::{CLUSTER_BYTES_PER_TRIANGLE, Reduced, load_stl_reduced};
pub use decimate::{PREVIEW_TRIANGLES, decimate};
pub use normals::{CREASE_DEGREES, PackedNormal, corner_normals, pack, unpack};
pub use sliced::{
    AdhesionRead, PlateInfo, SlicedKind, SlicedSettings, Slicer, SupportsRead, has_slice_info,
    read_sliced_3mf, read_sliced_gcode, sliced_kind,
};
pub use threemf::{
    FilamentUse, filament as threemf_filament, filament_usage as threemf_filament_usage,
    print_seconds as threemf_print_seconds, thumbnail as threemf_thumbnail,
};

/// Buffer size for file reads: large enough that slow network shares see
/// few round trips.
pub(crate) const READ_BUFFER: usize = 1 << 20;

/// A printable file format this crate can read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Stl,
    ThreeMf,
    Obj,
}

/// A triangle soup: every three positions form one triangle, in
/// millimetres, Z up (the STL and 3MF convention).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    /// Index into `positions` where each 3MF build item starts. Empty means
    /// the mesh is one object (STL, OBJ, reduced STL).
    pub object_starts: Vec<usize>,
}

/// Axis-aligned bounding box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Bounds {
    /// Extent along each axis.
    pub fn size(&self) -> [f32; 3] {
        [
            self.max[0] - self.min[0],
            self.max[1] - self.min[1],
            self.max[2] - self.min[2],
        ]
    }

    /// Middle of the box.
    pub fn center(&self) -> [f32; 3] {
        [
            (self.max[0] + self.min[0]) / 2.0,
            (self.max[1] + self.min[1]) / 2.0,
            (self.max[2] + self.min[2]) / 2.0,
        ]
    }
}

/// Bounding box of the finite points; `None` when there are none.
fn bounds_of(positions: &[[f32; 3]]) -> Option<Bounds> {
    let finite = |p: &&[f32; 3]| p.iter().all(|v| v.is_finite());
    let mut points = positions.iter().filter(finite);
    let first = *points.next()?;
    let mut b = Bounds {
        min: first,
        max: first,
    };
    for p in points {
        for ((lo, hi), v) in b.min.iter_mut().zip(&mut b.max).zip(p) {
            *lo = lo.min(*v);
            *hi = hi.max(*v);
        }
    }
    Some(b)
}

/// `size` ordered largest first, so it compares against a build volume
/// whatever way the part is turned.
pub fn sorted_size(size: [f32; 3]) -> [f32; 3] {
    let mut s = size;
    s.sort_by(|a, b| b.total_cmp(a));
    s
}

/// The size a printer's build volume must hold for every object of `mesh`:
/// each object's bounding-box size sorted largest first, then the largest
/// value per position across objects. Objects are the 3MF build items, so
/// plates laid far apart don't add up. `None` when there are no finite
/// positions.
pub fn fit_size(mesh: &Mesh) -> Option<[f32; 3]> {
    let mut ends: Vec<usize> = mesh
        .object_starts
        .iter()
        .copied()
        .filter(|&s| s > 0 && s < mesh.positions.len())
        .collect();
    ends.sort_unstable();
    ends.dedup();
    ends.push(mesh.positions.len());
    let mut start = 0;
    let mut out: Option<[f32; 3]> = None;
    for end in ends {
        let slice = mesh.positions.get(start..end).unwrap_or_default();
        start = end;
        let Some(b) = bounds_of(slice) else { continue };
        let size = sorted_size(b.size());
        out = Some(match out {
            Some(o) => [o[0].max(size[0]), o[1].max(size[1]), o[2].max(size[2])],
            None => size,
        });
    }
    out
}

impl Mesh {
    /// Number of triangles.
    pub fn triangles(&self) -> usize {
        self.positions.len() / 3
    }

    /// Bounding box of all finite positions; `None` when there are none.
    /// (The loaders never produce a non-finite one, but `positions` is
    /// public.)
    pub fn bounds(&self) -> Option<Bounds> {
        bounds_of(&self.positions)
    }

    /// Adds a triangle unless one of its coordinates is NaN or infinite.
    pub(crate) fn push_triangle(&mut self, a: [f32; 3], b: [f32; 3], c: [f32; 3]) {
        if [a, b, c].iter().flatten().all(|v| v.is_finite()) {
            self.positions.extend_from_slice(&[a, b, c]);
        }
    }
}

/// Memory one loaded triangle costs, in bytes: 36 for its positions plus
/// the parser's working copies.
pub const BYTES_PER_TRIANGLE: u64 = 48;

/// Safety limits for loading untrusted files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Files with more triangles than this are refused.
    pub max_triangles: u64,
    /// Largest decompressed size read from one archive entry, in bytes.
    pub max_entry_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_triangles: 50_000_000,
            max_entry_bytes: 2 << 30,
        }
    }
}

impl Limits {
    /// Memory a load may hold, in bytes: [`BYTES_PER_TRIANGLE`] for each
    /// allowed triangle. Loaders count 12 bytes per vertex they keep and
    /// 36 per triangle against it.
    pub fn max_bytes(&self) -> u64 {
        self.max_triangles.saturating_mul(BYTES_PER_TRIANGLE)
    }

    /// Limits that keep a load within `budget_bytes` of memory (and never
    /// above the defaults).
    pub fn for_bytes(budget_bytes: u64) -> Limits {
        Limits::for_bytes_with(budget_bytes, BYTES_PER_TRIANGLE)
    }

    /// [`Limits::for_bytes`] for a use that holds `per_triangle` bytes for
    /// each triangle (the load's [`BYTES_PER_TRIANGLE`] plus whatever it
    /// builds from the mesh, such as a render's vertex buffer). Never
    /// counts less than [`BYTES_PER_TRIANGLE`].
    pub fn for_bytes_with(budget_bytes: u64, per_triangle: u64) -> Limits {
        let d = Limits::default();
        let per = per_triangle.max(BYTES_PER_TRIANGLE);
        Limits {
            max_triangles: d.max_triangles.min(budget_bytes / per),
            max_entry_bytes: d.max_entry_bytes.min(budget_bytes),
        }
    }
}

/// Why a mesh could not be loaded.
#[derive(Debug, thiserror::Error)]
pub enum MeshError {
    #[error("could not read file: {0}")]
    Io(#[from] std::io::Error),
    #[error("not a valid file: {0}")]
    Malformed(String),
    #[error("too large to preview ({triangles} triangles)")]
    TooLarge { triangles: u64 },
}

pub type Result<T> = std::result::Result<T, MeshError>;

pub(crate) fn malformed(msg: impl Into<String>) -> MeshError {
    MeshError::Malformed(msg.into())
}

/// Makes room for `need` more items in `v`, growing by doubling but never
/// past `max_bytes` less `held` bytes kept elsewhere, so a growing buffer
/// can't overshoot the budget by half. `TooLarge { triangles }` when
/// there is no room.
pub(crate) fn reserve_within<T>(
    v: &mut Vec<T>,
    need: usize,
    held: u64,
    max_bytes: u64,
    triangles: u64,
) -> Result<()> {
    if v.capacity() - v.len() >= need {
        return Ok(());
    }
    let item = (std::mem::size_of::<T>() as u64).max(1);
    let room = max_bytes.saturating_sub(held) / item;
    let (len, need) = (v.len() as u64, need as u64);
    let too_large = MeshError::TooLarge { triangles };
    if len.saturating_add(need) > room {
        return Err(too_large);
    }
    let grow = len.max(64).max(need).min(room - len);
    let grow = usize::try_from(grow).map_err(|_| MeshError::TooLarge { triangles })?;
    v.try_reserve_exact(grow).map_err(|_| too_large)
}

/// [`reserve_within`] for `v` while `other` is also held, counting
/// `other` by its capacity. When there is no room, `other`'s growth slack
/// is given back first and the reservation tried once more.
pub(crate) fn reserve_beside<T, U>(
    v: &mut Vec<T>,
    need: usize,
    other: &mut Vec<U>,
    held: u64,
    max_bytes: u64,
    triangles: u64,
) -> Result<()> {
    let bytes = |o: &Vec<U>| (o.capacity() as u64).saturating_mul(std::mem::size_of::<U>() as u64);
    if reserve_within(
        v,
        need,
        held.saturating_add(bytes(other)),
        max_bytes,
        triangles,
    )
    .is_ok()
    {
        return Ok(());
    }
    other.shrink_to_fit();
    reserve_within(
        v,
        need,
        held.saturating_add(bytes(other)),
        max_bytes,
        triangles,
    )
}

/// Loads the mesh in the file at `path`. Blocking; run it on a worker.
pub fn load(path: &Path, format: Format, limits: Limits) -> Result<Mesh> {
    match format {
        Format::Stl => {
            let file = File::open(path)?;
            let size = file.metadata()?.len();
            stl::read(BufReader::with_capacity(READ_BUFFER, file), size, limits)
        }
        Format::ThreeMf => threemf::read(path, limits),
        Format::Obj => obj::read(
            BufReader::with_capacity(READ_BUFFER, File::open(path)?),
            limits,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_of_cube() {
        let mut m = Mesh::default();
        m.push_triangle([0.0, 0.0, 0.0], [10.0, 0.0, 0.0], [0.0, 20.0, 0.0]);
        m.push_triangle([0.0, 0.0, 5.0], [10.0, 20.0, 5.0], [-1.0, 0.0, 5.0]);
        let b = m.bounds().unwrap();
        assert_eq!(b.min, [-1.0, 0.0, 0.0]);
        assert_eq!(b.max, [10.0, 20.0, 5.0]);
        assert_eq!(b.size(), [11.0, 20.0, 5.0]);
        assert_eq!(m.triangles(), 2);
    }

    #[test]
    fn empty_mesh_has_no_bounds() {
        assert!(Mesh::default().bounds().is_none());
    }

    #[test]
    fn bounds_skip_non_finite_positions() {
        // `positions` is public, so a mesh can hold what the loaders drop.
        let m = Mesh {
            positions: vec![
                [f32::NAN, 0.0, 0.0],
                [1.0, f32::INFINITY, 2.0],
                [0.0, 0.0, 0.0],
                [2.0, -1.0, 3.0],
                [0.0, 0.0, f32::NEG_INFINITY],
            ],
            ..Mesh::default()
        };
        let b = m.bounds().unwrap();
        assert_eq!(b.min, [0.0, -1.0, 0.0]);
        assert_eq!(b.max, [2.0, 0.0, 3.0]);
        let none = Mesh {
            positions: vec![[f32::NAN; 3], [f32::INFINITY; 3]],
            ..Mesh::default()
        };
        assert_eq!(none.bounds(), None);
    }

    #[test]
    fn limits_for_bytes_with_a_cost_per_triangle() {
        // A use that holds 100 bytes per triangle gets fewer triangles.
        assert_eq!(Limits::for_bytes_with(1 << 20, 100).max_triangles, 10_485);
        assert_eq!(Limits::for_bytes_with(1 << 20, 80).max_triangles, 13_107);
        // Never cheaper than loading alone.
        assert_eq!(
            Limits::for_bytes_with(1 << 20, 1),
            Limits::for_bytes(1 << 20)
        );
        assert_eq!(Limits::for_bytes_with(u64::MAX, 100), Limits::default());
    }

    #[test]
    fn limits_for_bytes() {
        let l = Limits::for_bytes(768 << 20);
        assert_eq!(l.max_triangles, (768 << 20) / 48);
        assert_eq!(l.max_entry_bytes, 768 << 20);
        assert_eq!(Limits::for_bytes(u64::MAX), Limits::default());
    }

    #[test]
    fn drops_non_finite_vertices() {
        let mut m = Mesh::default();
        m.push_triangle([f32::NAN, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        m.push_triangle([0.0, 0.0, 0.0], [f32::INFINITY, 0.0, 0.0], [0.0, 1.0, 0.0]);
        m.push_triangle([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
        assert_eq!(m.triangles(), 1);
    }

    #[test]
    fn fit_size_of_cube_is_its_sorted_size() {
        let mut m = Mesh::default();
        // A 10 x 30 x 20 box, corners only: bounds are all that count.
        m.push_triangle([0.0, 0.0, 0.0], [10.0, 30.0, 0.0], [0.0, 0.0, 20.0]);
        assert_eq!(fit_size(&m), Some([30.0, 20.0, 10.0]));
        assert_eq!(sorted_size([10.0, 30.0, 20.0]), [30.0, 20.0, 10.0]);
    }

    #[test]
    fn fit_size_none_for_empty_mesh() {
        assert_eq!(fit_size(&Mesh::default()), None);
        let nan = Mesh {
            positions: vec![[f32::NAN; 3]; 3],
            ..Mesh::default()
        };
        assert_eq!(fit_size(&nan), None);
    }
}
