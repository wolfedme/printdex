//! Wavefront OBJ. Only geometry is read: `v` positions and `f` faces
//! (polygons are fan-triangulated). Materials, normals and texture
//! coordinates are ignored, and no `.mtl` or other file is ever opened.

use std::io::BufRead;

use crate::{Limits, Mesh, MeshError, Result, malformed, reserve_beside};

pub(crate) fn read<R: BufRead>(mut r: R, limits: Limits) -> Result<Mesh> {
    let mut verts: Vec<[f32; 3]> = Vec::new();
    let mut mesh = Mesh::default();
    let mut face: Vec<[f32; 3]> = Vec::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        if r.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        // OBJ is ASCII; tolerate stray non-UTF-8 bytes in comments.
        let text = String::from_utf8_lossy(&line);
        let mut tokens = text.split_ascii_whitespace();
        match tokens.next() {
            Some("v") => {
                let mut v = [0f32; 3];
                for c in &mut v {
                    *c = tokens
                        .next()
                        .and_then(|t| t.parse().ok())
                        .ok_or_else(|| malformed("bad vertex in OBJ"))?;
                }
                // Vertices and triangle positions share the byte budget,
                // counted by what they have allocated.
                let tris = mesh.triangles() as u64;
                let max = limits.max_bytes();
                reserve_beside(&mut verts, 1, &mut mesh.positions, 0, max, tris)?;
                verts.push(v);
            }
            Some("f") => {
                face.clear();
                for t in tokens {
                    // "7", "7/1", "7//3", "7/1/3"; negative is relative.
                    let raw: i64 = t
                        .split('/')
                        .next()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| malformed("bad face in OBJ"))?;
                    let idx = if raw > 0 {
                        usize::try_from(raw - 1).ok()
                    } else if raw < 0 {
                        usize::try_from(raw.unsigned_abs())
                            .ok()
                            .and_then(|back| verts.len().checked_sub(back))
                    } else {
                        None
                    };
                    match idx.and_then(|i| verts.get(i)) {
                        Some(v) => face.push(*v),
                        None => return Err(malformed("face index out of range in OBJ")),
                    }
                }
                // Fan from the first corner.
                let Some((&first, rest)) = face.split_first() else {
                    continue;
                };
                for pair in rest.windows(2) {
                    let n = mesh.triangles() as u64;
                    if n >= limits.max_triangles {
                        return Err(MeshError::TooLarge { triangles: n + 1 });
                    }
                    let max = limits.max_bytes();
                    reserve_beside(&mut mesh.positions, 3, &mut verts, 0, max, n + 1)?;
                    if let [b, c] = *pair {
                        mesh.push_triangle(first, b, c);
                    }
                }
            }
            _ => {}
        }
    }
    Ok(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(s: &[u8]) -> Result<Mesh> {
        read(s, Limits::default())
    }

    #[test]
    fn reads_triangles() {
        let m = load(b"# cube corner\nv 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n").unwrap();
        assert_eq!(m.triangles(), 1);
        assert_eq!(m.positions[1], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn triangulates_quads() {
        let m = load(b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1/1 2/2/1 3//1 4\n").unwrap();
        assert_eq!(m.triangles(), 2);
    }

    #[test]
    fn negative_indices_are_relative() {
        let m = load(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf -3 -2 -1\n").unwrap();
        assert_eq!(m.triangles(), 1);
        assert_eq!(m.positions[0], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn rejects_out_of_range_index() {
        assert!(load(b"v 0 0 0\nv 1 0 0\nf 1 2 3\n").is_err());
        assert!(load(b"v 0 0 0\nf 0 1 1\n").is_err());
        assert!(load(b"v 0 0 0\nf -4 1 1\n").is_err());
        // Relative indices far past the start, and past i64.
        assert!(load(b"v 0 0 0\nf -9223372036854775808 1 1\n").is_err());
        assert!(load(b"v 0 0 0\nf -99999999999999999999 1 1\n").is_err());
        assert!(load(b"v 0 0 0\nf 99999999999999999 1 1\n").is_err());
    }

    #[test]
    fn huge_and_zero_indices_are_malformed() {
        for src in [
            &b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 4000000000\n"[..],
            b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 0 1 2\n",
        ] {
            assert!(matches!(load(src), Err(crate::MeshError::Malformed(_))));
        }
    }

    #[test]
    fn missing_mtl_still_loads() {
        let m =
            load(b"mtllib missing.mtl\nv 0 0 0\nv 1 0 0\nv 0 1 0\nusemtl x\nf 1 2 3\n").unwrap();
        assert_eq!(m.triangles(), 1);
    }

    #[test]
    fn faces_with_fewer_than_three_corners_add_nothing() {
        let m = load(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf\nf 1\nf 1 2\nf 1 2 3\n").unwrap();
        assert_eq!(m.triangles(), 1);
        // A pentagon fans into three triangles from its first corner.
        let m = load(b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv -1 1 0\nf 1 2 3 4 5\n").unwrap();
        assert_eq!(m.triangles(), 3);
        assert!(m.positions.chunks(3).all(|t| t[0] == [0.0, 0.0, 0.0]));
    }

    #[test]
    fn vertices_count_against_the_byte_budget() {
        // 100 triangles allow 4800 bytes: 300 vertices (3600) and 40
        // faces (1440) are over it, though each count alone is within.
        let limits = Limits {
            max_triangles: 100,
            ..Limits::default()
        };
        let mut s = "v 0 0 0\nv 1 0 0\nv 0 1 0\n".repeat(100);
        s += &"f 1 2 3\n".repeat(40);
        assert!(matches!(
            read(s.as_bytes(), limits),
            Err(MeshError::TooLarge { .. })
        ));
        // Within budget it loads.
        let mut s = "v 0 0 0\nv 1 0 0\nv 0 1 0\n".repeat(50);
        s += &"f 1 2 3\n".repeat(80);
        let m = read(s.as_bytes(), limits).unwrap();
        assert_eq!(m.triangles(), 80);
    }

    #[test]
    fn obj_never_panics() {
        let mut rng = fastrand::Rng::with_seed(11);
        let good = b"v 0 0 0\nv 1 0 0\nv 0 1 0\nv 1 1 1\nf 1 2 3 4\nf -1 -2 -3\n".to_vec();
        for i in 0..1000 {
            let mut b = good.clone();
            if i % 2 == 0 {
                b.truncate(rng.usize(..=b.len()));
            } else {
                for _ in 0..6 {
                    let k = rng.usize(..b.len());
                    b[k] = rng.u8(..);
                }
            }
            let _ = load(&b);
        }
    }
}
