//! Previews of binary STLs too large to load whole: the file is read
//! twice in chunks (once for its bounds, once clustering corners into a
//! grid as in [`crate::decimate`]), so memory follows the size of the
//! preview, not the file. Dense sculpts with tens of millions of
//! triangles then get a thumbnail instead of "too large to preview".

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use crate::decimate::{Fx, MAX_CELLS, to_u32};
use crate::{Bounds, Mesh, MeshError, READ_BUFFER, Result, decimate, malformed, stl};

/// A reduced preview of a file too large to load whole.
#[derive(Debug)]
pub struct Reduced {
    pub mesh: Mesh,
    /// The file's own triangle count.
    pub triangles: u64,
    /// The file's exact bounds (the preview's are a little inside them).
    pub bounds: Option<Bounds>,
}

/// Memory one preview triangle costs while clustering, in bytes: its
/// corner ids and duplicate check, its share of the clusters (about half
/// a cluster per triangle on a closed surface), and the built mesh.
pub const CLUSTER_BYTES_PER_TRIANGLE: u64 = 120;

/// Loads the binary STL at `path` reduced to at most `target` triangles
/// while holding at most `max_bytes`. Not for ASCII STLs (they are refused as malformed).
/// `TooLarge` when even a coarse grid would not fit `max_bytes`.
/// Blocking.
pub fn load_stl_reduced(path: &Path, target: usize, max_bytes: u64) -> Result<Reduced> {
    let mut file = File::open(path)?;
    let size = file.metadata()?.len();
    let mut head = [0u8; 84];
    file.read_exact(&mut head)
        .map_err(|_| malformed("file too short for a binary STL"))?;
    let count = stl::binary_count(&head, size).ok_or_else(|| malformed("not a binary STL"))?;
    let fits = usize::try_from(max_bytes / CLUSTER_BYTES_PER_TRIANGLE).unwrap_or(usize::MAX);
    let target = target.min(fits);
    if target == 0 {
        return Err(MeshError::TooLarge { triangles: count });
    }

    // Pass 1: bounds.
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    stl::each_binary_triangle(
        BufReader::with_capacity(READ_BUFFER, &mut file),
        count,
        |a, b, c| {
            if [a, b, c].iter().flatten().all(|v| v.is_finite()) {
                for p in [a, b, c] {
                    for ((lo, hi), v) in min.iter_mut().zip(&mut max).zip(p) {
                        *lo = lo.min(v);
                        *hi = hi.max(v);
                    }
                }
            }
            true
        },
    )?;
    let longest = min
        .iter()
        .zip(&max)
        .map(|(lo, hi)| hi - lo)
        .fold(0.0f32, f32::max);
    if !longest.is_finite() || longest <= 0.0 {
        return Ok(Reduced {
            mesh: Mesh::default(),
            triangles: count,
            bounds: None,
        });
    }
    let bounds = Some(Bounds { min, max });

    // Pass 2: cluster. Surface triangles grow with the square of the grid,
    // so this grid lands near the target for a flat part; a round or
    // folded one has more surface per cell, and a grid that overshoots the
    // memory is coarsened and read again. The result is decimated to the
    // target.
    let max_tris = usize::try_from(max_bytes / CLUSTER_BYTES_PER_TRIANGLE).unwrap_or(usize::MAX);
    let mut cells = to_u32((target as f64 / 2.0).sqrt()).clamp(1, MAX_CELLS);
    let mut passes = 0;
    let (tris, sums) = loop {
        file.seek(SeekFrom::Start(84))?;
        let reader = BufReader::with_capacity(READ_BUFFER, &mut file);
        if let Some(found) = cluster(reader, count, min, longest, cells, max_tris)? {
            break found;
        }
        passes += 1;
        if cells == 1 || passes == MAX_PASSES {
            return Err(MeshError::TooLarge { triangles: count });
        }
        cells = to_u32(f64::from(cells) * 0.6).clamp(1, cells - 1);
    };
    let centers: Vec<[f32; 3]> = sums
        .iter()
        .map(|(s, n)| {
            let n = f64::from((*n).max(1));
            #[expect(
                clippy::cast_possible_truncation,
                reason = "the mean of f32 values fits in f32; narrowing back is the intent"
            )]
            let c = s.map(|v| (v / n) as f32);
            c
        })
        .collect();
    drop(sums);
    let mut mesh = Mesh::default();
    mesh.positions.reserve(tris.len() * 3);
    for t in &tris {
        let at = |k: u32| centers.get(k as usize).copied();
        if let (Some(a), Some(b), Some(c)) = (at(t[0]), at(t[1]), at(t[2])) {
            mesh.positions.extend_from_slice(&[a, b, c]);
        }
    }
    Ok(Reduced {
        mesh: decimate(mesh, target),
        triangles: count,
        bounds,
    })
}

/// Grid passes before giving up.
const MAX_PASSES: usize = 5;

/// Corner sums and counts per cluster.
type Sums = Vec<([f64; 3], u32)>;

/// One clustering pass over the triangles in `r` with `cells` cubes along
/// the longest side: the kept triangles as cluster ids, and the clusters.
/// `None` when more than `max_tris` triangles or clusters would be kept
/// (the read stops there).
fn cluster<R: Read>(
    r: R,
    count: u64,
    min: [f32; 3],
    longest: f32,
    cells: u32,
    max_tris: usize,
) -> Result<Option<(Vec<[u32; 3]>, Sums)>> {
    let inv = cells as f32 / longest;
    let top = u64::from(cells - 1);
    let mut index: HashMap<u64, u32, Fx> = HashMap::default();
    let mut sums: Sums = Vec::new();
    let mut seen: HashSet<[u32; 3], Fx> = HashSet::default();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut over = false;
    stl::each_binary_triangle(r, count, |a, b, c| {
        if ![a, b, c].iter().flatten().all(|v| v.is_finite()) {
            return true;
        }
        let mut id = |p: [f32; 3]| {
            let [x, y, z] = [0, 1, 2].map(|i| {
                let (v, lo) = (
                    p.get(i).copied().unwrap_or(0.0),
                    min.get(i).copied().unwrap_or(0.0),
                );
                u64::from(to_u32(f64::from((v - lo) * inv))).min(top)
            });
            let key = x | (y << 21) | (z << 42);
            let next = u32::try_from(sums.len()).unwrap_or(u32::MAX);
            let k = *index.entry(key).or_insert(next);
            if k == next {
                sums.push(([0.0; 3], 0));
            }
            if let Some(s) = sums.get_mut(k as usize) {
                for (acc, v) in s.0.iter_mut().zip(p) {
                    *acc += f64::from(v);
                }
                s.1 += 1;
            }
            k
        };
        let t = [id(a), id(b), id(c)];
        if t[0] == t[1] || t[1] == t[2] || t[0] == t[2] {
            return true;
        }
        let mut key = t;
        key.sort_unstable();
        if seen.insert(key) {
            tris.push(t);
        }
        // Collapsed triangles still add clusters: both count.
        over = tris.len() > max_tris || sums.len() > max_tris;
        !over
    })?;
    Ok((!over).then_some((tris, sums)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A binary STL of a finely tessellated square sheet (two triangles
    /// per grid cell, `n` × `n` cells).
    fn sheet(path: &Path, n: u32) -> u64 {
        let count = 2 * n * n;
        let mut out = vec![0u8; 80];
        out.extend_from_slice(&count.to_le_bytes());
        let mut tri = |a: [f32; 3], b: [f32; 3], c: [f32; 3]| {
            out.extend_from_slice(&[0u8; 12]);
            for v in [a, b, c].iter().flatten() {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&[0u8; 2]);
        };
        for x in 0..n {
            for y in 0..n {
                let (x0, y0, x1, y1) = (x as f32, y as f32, x as f32 + 1.0, y as f32 + 1.0);
                tri([x0, y0, 0.0], [x1, y0, 0.0], [x1, y1, 0.0]);
                tri([x0, y0, 0.0], [x1, y1, 0.0], [x0, y1, 0.0]);
            }
        }
        std::fs::write(path, out).unwrap();
        u64::from(count)
    }

    #[test]
    fn reduces_a_dense_stl_within_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dense.stl");
        let count = sheet(&path, 300);
        let Reduced {
            mesh,
            triangles,
            bounds,
        } = load_stl_reduced(&path, 10_000, 64 << 20).unwrap();
        assert_eq!(triangles, count);
        assert_eq!(bounds.unwrap().size(), [300.0, 300.0, 0.0]);
        assert!(mesh.triangles() <= 10_000, "{}", mesh.triangles());
        assert!(mesh.triangles() > 1_000, "{}", mesh.triangles());
        let b = mesh.bounds().unwrap();
        assert!(b.size()[0] > 290.0 && b.size()[1] > 290.0, "{b:?}");
    }

    #[test]
    fn the_target_shrinks_to_the_memory_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dense.stl");
        sheet(&path, 200);
        let mesh = load_stl_reduced(&path, 1_000_000, 2_000 * CLUSTER_BYTES_PER_TRIANGLE)
            .unwrap()
            .mesh;
        assert!(mesh.triangles() <= 2_000, "{}", mesh.triangles());
        assert!(matches!(
            load_stl_reduced(&path, 1_000, 10),
            Err(MeshError::TooLarge { .. })
        ));
    }

    #[test]
    fn ascii_and_short_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let ascii = dir.path().join("a.stl");
        std::fs::write(&ascii, "solid x\nendsolid x\n").unwrap();
        assert!(matches!(
            load_stl_reduced(&ascii, 1_000, 1 << 20),
            Err(MeshError::Malformed(_))
        ));
        let short = dir.path().join("b.stl");
        let mut bytes = vec![0u8; 80];
        bytes.extend_from_slice(&1_000u32.to_le_bytes());
        std::fs::write(&short, bytes).unwrap();
        assert!(load_stl_reduced(&short, 1_000, 1 << 20).is_err());
    }
}
