//! Wavefront OBJ. Only geometry is read: `v` positions and `f` faces
//! (polygons are fan-triangulated). Materials, normals and texture
//! coordinates are ignored, and no `.mtl` or other file is ever opened.

use std::io::BufRead;

use crate::{Limits, Mesh, MeshError, Result, malformed, reserve_beside};

/// Longest line read, in bytes. Real OBJ lines are short; a longer one
/// is refused rather than held.
const MAX_LINE: u64 = 4 << 20;

pub(crate) fn read<R: BufRead>(mut r: R, limits: Limits) -> Result<Mesh> {
    let mut verts: Vec<[f32; 3]> = Vec::new();
    let mut mesh = Mesh::default();
    let mut line = Vec::new();
    let max = limits.max_bytes();
    let bytes = |v: &Vec<[f32; 3]>| (v.capacity() as u64).saturating_mul(12);
    loop {
        // The line buffer shares the byte budget too.
        let room = max.saturating_sub(bytes(&verts).saturating_add(bytes(&mesh.positions)));
        let cap = MAX_LINE.min(room);
        match next_line(&mut r, &mut line, cap)? {
            Line::End => break,
            Line::Read => {}
            Line::TooLong if cap < MAX_LINE => {
                return Err(MeshError::TooLarge {
                    triangles: mesh.triangles() as u64 + 1,
                });
            }
            Line::TooLong => return Err(malformed("line too long in OBJ")),
        }
        let held = line.capacity() as u64;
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
                reserve_beside(&mut verts, 1, &mut mesh.positions, held, max, tris)?;
                verts.push(v);
            }
            Some("f") => {
                // Fanned from the first corner as the corners are read, so
                // no list of corners is held however long the face.
                let mut first = None;
                let mut prev = None;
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
                    let Some(&c) = idx.and_then(|i| verts.get(i)) else {
                        return Err(malformed("face index out of range in OBJ"));
                    };
                    match (first, prev) {
                        (None, _) => first = Some(c),
                        (Some(_), None) => prev = Some(c),
                        (Some(a), Some(b)) => {
                            let n = mesh.triangles() as u64;
                            if n >= limits.max_triangles {
                                return Err(MeshError::TooLarge { triangles: n + 1 });
                            }
                            reserve_beside(&mut mesh.positions, 3, &mut verts, held, max, n + 1)?;
                            mesh.push_triangle(a, b, c);
                            prev = Some(c);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Ok(mesh)
}

enum Line {
    End,
    Read,
    TooLong,
}

/// Reads the next line into `line`, its capacity kept within `cap` bytes
/// (a line longer than that is `TooLong`, and only `cap` of it is read).
fn next_line<R: BufRead>(r: &mut R, line: &mut Vec<u8>, cap: u64) -> std::io::Result<Line> {
    line.clear();
    let cap = usize::try_from(cap).unwrap_or(usize::MAX);
    if line.capacity() > cap {
        line.shrink_to(cap);
    }
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            return Ok(if line.is_empty() {
                Line::End
            } else {
                Line::Read
            });
        }
        let (chunk, done) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (buf.get(..=i).unwrap_or(buf), true),
            None => (buf, false),
        };
        let used = chunk.len();
        let len = line.len().saturating_add(used);
        if len > cap {
            return Ok(Line::TooLong);
        }
        if line.capacity() < len {
            // Doubling, but never past `cap`.
            let want = len.max(line.capacity().saturating_mul(2)).min(cap);
            if line.try_reserve_exact(want - line.len()).is_err() {
                return Ok(Line::TooLong);
            }
        }
        line.extend_from_slice(chunk);
        r.consume(used);
        if done {
            return Ok(Line::Read);
        }
    }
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

    /// A reader that yields `head`, then `unit` `repeat` times, without
    /// holding the whole input, counting the bytes taken from it.
    struct Endless {
        head: Vec<u8>,
        unit: &'static [u8],
        repeat: u64,
        pos: u64,
        taken: std::rc::Rc<std::cell::Cell<u64>>,
    }

    impl std::io::Read for Endless {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let unit = self.unit.len() as u64;
            let total = self.head.len() as u64 + unit * self.repeat;
            let mut n = 0;
            while n < buf.len() && self.pos < total {
                let head = self.head.len() as u64;
                buf[n] = if self.pos < head {
                    self.head[self.pos as usize]
                } else {
                    self.unit[((self.pos - head) % unit) as usize]
                };
                n += 1;
                self.pos += 1;
            }
            self.taken.set(self.taken.get() + n as u64);
            Ok(n)
        }
    }

    fn endless(
        head: &[u8],
        unit: &'static [u8],
        repeat: u64,
    ) -> (Endless, std::rc::Rc<std::cell::Cell<u64>>) {
        let taken = std::rc::Rc::new(std::cell::Cell::new(0));
        let r = Endless {
            head: head.to_vec(),
            unit,
            repeat,
            pos: 0,
            taken: taken.clone(),
        };
        (r, taken)
    }

    #[test]
    fn huge_face_line_is_refused_within_the_budget() {
        // One face with 20 million corners (40 MB of line) under a budget
        // of 1000 triangles (48 000 bytes): refused before the line is
        // held, reading little more than the budget.
        let limits = Limits {
            max_triangles: 1000,
            ..Limits::default()
        };
        let (r, taken) = endless(b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf ", b"1 ", 20_000_000);
        let got = read(std::io::BufReader::with_capacity(8192, r), limits);
        assert!(matches!(got, Err(MeshError::TooLarge { .. })), "{got:?}");
        assert!(taken.get() < 200_000, "read {} bytes", taken.get());
    }

    #[test]
    fn overlong_line_is_refused_with_room_to_spare() {
        // A 64 MiB comment under the default budget: no line is that long.
        let (r, taken) = endless(b"# ", b"xxxxxxxx", 8 << 20);
        let got = read(
            std::io::BufReader::with_capacity(8192, r),
            Limits::default(),
        );
        assert!(matches!(got, Err(MeshError::Malformed(_))), "{got:?}");
        assert!(taken.get() <= MAX_LINE + 8192, "read {} bytes", taken.get());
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
