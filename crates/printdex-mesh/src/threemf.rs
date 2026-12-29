//! 3MF: a zip package with XML model parts.
//!
//! Supports mesh objects, components (including the production extension's
//! components in other model files, which Bambu Studio and OrcaSlicer
//! write), build item transforms, model units, and the package thumbnail.

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use quick_xml::events::{BytesStart, Event};

use crate::{Limits, Mesh, MeshError, READ_BUFFER, Result, malformed, reserve_beside};

/// Component nesting deeper than this is treated as a cycle.
const MAX_DEPTH: u32 = 16;
/// Most model files one package may reference.
const MAX_MODEL_FILES: usize = 4096;
/// Largest embedded thumbnail read, in bytes.
const MAX_THUMBNAIL: u64 = 16 << 20;
const MODEL_REL: &str = "/3dmodel";
const THUMB_REL: &str = "/thumbnail";

/// Affine transform in 3MF's row-vector layout: `m00 m01 m02 m10 … m32`.
type Mat = [f32; 12];
const IDENTITY: Mat = [1., 0., 0., 0., 1., 0., 0., 0., 1., 0., 0., 0.];

fn apply(m: &Mat, p: [f32; 3]) -> [f32; 3] {
    [
        p[0] * m[0] + p[1] * m[3] + p[2] * m[6] + m[9],
        p[0] * m[1] + p[1] * m[4] + p[2] * m[7] + m[10],
        p[0] * m[2] + p[1] * m[5] + p[2] * m[8] + m[11],
    ]
}

/// `a` then `b`.
#[expect(
    clippy::indexing_slicing,
    reason = "row < 4, col < 3 and k < 3 index 12-element matrices at most at 11"
)]
fn then(a: &Mat, b: &Mat) -> Mat {
    let mut out = [0f32; 12];
    for row in 0..4 {
        for col in 0..3 {
            let mut v = if row == 3 { b[9 + col] } else { 0.0 };
            for k in 0..3 {
                v += a[row * 3 + k] * b[k * 3 + col];
            }
            out[row * 3 + col] = v;
        }
    }
    out
}

enum Object {
    Mesh {
        verts: Vec<[f32; 3]>,
        tris: Vec<[u32; 3]>,
    },
    Components(Vec<Component>),
}

struct Component {
    /// Model file holding the object; `None` is the referencing file.
    path: Option<String>,
    id: u32,
    transform: Mat,
}

#[derive(Default)]
struct ModelFile {
    objects: HashMap<u32, Object>,
    build: Vec<(u32, Mat)>,
    /// Millimetres per model unit.
    scale: f32,
}

/// Reads an entry with a size cap, so a zip bomb fails instead of filling
/// memory.
struct Capped<R> {
    inner: R,
    left: u64,
    /// Set when a read went past the cap.
    over: bool,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if n as u64 > self.left {
            self.over = true;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "archive entry larger than the limit",
            ));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

fn open(path: &Path) -> Result<zip::ZipArchive<BufReader<File>>> {
    let file = BufReader::with_capacity(READ_BUFFER, File::open(path)?);
    zip::ZipArchive::new(file).map_err(zip_err)
}

pub(crate) fn zip_err(e: zip::result::ZipError) -> MeshError {
    match e {
        zip::result::ZipError::Io(e) => MeshError::Io(e),
        other => malformed(format!("bad 3MF package: {other}")),
    }
}

/// Entry name for a package path such as `/3D/3dmodel.model`.
pub(crate) fn entry_name<R: Read + Seek>(zip: &zip::ZipArchive<R>, target: &str) -> Option<String> {
    let want = target.trim_start_matches('/');
    if zip.index_for_name(want).is_some() {
        return Some(want.to_owned());
    }
    zip.file_names()
        .flatten()
        .find(|n| n.eq_ignore_ascii_case(want))
        .map(|n| n.into_owned())
}

pub(crate) fn read_entry<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    cap: u64,
) -> Result<Vec<u8>> {
    let entry = zip.by_name(name).map_err(zip_err)?;
    let mut out = Vec::new();
    Capped {
        inner: entry,
        left: cap,
        over: false,
    }
    .read_to_end(&mut out)
    .map_err(|e| malformed(e.to_string()))?;
    Ok(out)
}

pub(crate) fn attr(e: &BytesStart<'_>, name: &[u8]) -> Option<String> {
    e.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name)
        .and_then(|a| String::from_utf8(a.value.into_owned()).ok())
}

fn num<T: std::str::FromStr>(e: &BytesStart<'_>, name: &[u8]) -> Option<T> {
    attr(e, name).and_then(|v| v.trim().parse().ok())
}

fn transform(e: &BytesStart<'_>) -> Result<Mat> {
    let Some(s) = attr(e, b"transform") else {
        return Ok(IDENTITY);
    };
    let vals: Vec<f32> = s
        .split_ascii_whitespace()
        .map(|t| t.parse::<f32>())
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| malformed("bad transform in 3MF"))?;
    let m: Mat = vals
        .try_into()
        .map_err(|_| malformed("transform needs 12 values"))?;
    if m.iter().all(|v| v.is_finite()) {
        Ok(m)
    } else {
        Err(malformed("non-finite transform in 3MF"))
    }
}

/// Relationship targets of the package: (model part, thumbnail).
fn package_rels<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    limits: Limits,
) -> Result<(Option<String>, Option<String>)> {
    let Some(name) = entry_name(zip, "_rels/.rels") else {
        return Ok((None, None));
    };
    let bytes = read_entry(zip, &name, limits.max_entry_bytes.min(1 << 20))?;
    let mut reader = quick_xml::Reader::from_reader(bytes.as_slice());
    let mut buf = Vec::new();
    let (mut model, mut thumb) = (None, None);
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"Relationship" => {
                let kind = attr(&e, b"Type").unwrap_or_default();
                let target = attr(&e, b"Target");
                if kind.ends_with(MODEL_REL) && model.is_none() {
                    model = target;
                } else if kind.ends_with(THUMB_REL) && thumb.is_none() {
                    thumb = target;
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(malformed(format!("bad 3MF relationships: {e}"))),
            _ => {}
        }
        buf.clear();
    }
    Ok((model, thumb))
}

fn unit_scale(unit: Option<String>) -> f32 {
    match unit.as_deref() {
        Some("micron") => 0.001,
        Some("centimeter") => 10.0,
        Some("inch") => 25.4,
        Some("foot") => 304.8,
        Some("meter") => 1000.0,
        _ => 1.0,
    }
}

/// What the model files of one package may still use, shared by all of
/// them: one model file each under the entry cap must not add up to more
/// than it.
struct ParseBudget {
    /// Decompressed model XML still allowed, in bytes.
    xml_left: u64,
    /// Triangles read so far.
    triangles: u64,
    /// Bytes held by finished mesh objects (12 per vertex, 12 per
    /// triangle). The object being read adds its buffers' capacity, and
    /// the flattened mesh 36 bytes a triangle; all of it stays within
    /// [`Limits::max_bytes`].
    bytes: u64,
}

impl ParseBudget {
    fn new(limits: Limits) -> ParseBudget {
        ParseBudget {
            xml_left: limits.max_entry_bytes,
            triangles: 0,
            bytes: 0,
        }
    }
}

fn parse_model<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    name: &str,
    limits: Limits,
    budget: &mut ParseBudget,
) -> Result<ModelFile> {
    let entry = zip.by_name(name).map_err(zip_err)?;
    let capped = Capped {
        inner: entry,
        left: budget.xml_left,
        over: false,
    };
    let mut reader = quick_xml::Reader::from_reader(BufReader::with_capacity(1 << 16, capped));
    let result = parse_xml(&mut reader, limits, budget);
    let capped = reader.get_ref().get_ref();
    budget.xml_left = capped.left;
    if capped.over {
        return Err(MeshError::TooLarge {
            triangles: budget.triangles,
        });
    }
    result
}

fn parse_xml<B: std::io::BufRead>(
    reader: &mut quick_xml::Reader<B>,
    limits: Limits,
    budget: &mut ParseBudget,
) -> Result<ModelFile> {
    let mut buf = Vec::new();
    let mut file = ModelFile {
        scale: 1.0,
        ..ModelFile::default()
    };
    // Object being read: id, vertices, triangles, components.
    let mut current: Option<u32> = None;
    let mut verts: Vec<[f32; 3]> = Vec::new();
    let mut tris: Vec<[u32; 3]> = Vec::new();
    let mut comps: Vec<Component> = Vec::new();
    let mut in_build = false;
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| malformed(format!("bad 3MF model: {e}")))?;
        match event {
            Event::Start(ref e) | Event::Empty(ref e) => match e.local_name().as_ref() {
                b"model" => file.scale = unit_scale(attr(e, b"unit")),
                b"object" => {
                    current = num(e, b"id");
                    verts.clear();
                    tris.clear();
                    comps.clear();
                }
                b"vertex" if current.is_some() => {
                    let v = [num(e, b"x"), num(e, b"y"), num(e, b"z")];
                    match v {
                        [Some(x), Some(y), Some(z)] => {
                            let (held, max) = (budget.bytes, limits.max_bytes());
                            let n = budget.triangles;
                            reserve_beside(&mut verts, 1, &mut tris, held, max, n)?;
                            verts.push([x, y, z]);
                        }
                        _ => return Err(malformed("bad vertex in 3MF")),
                    }
                }
                b"triangle" if current.is_some() => {
                    let t = [num(e, b"v1"), num(e, b"v2"), num(e, b"v3")];
                    let [Some(a), Some(b), Some(c)] = t else {
                        return Err(malformed("bad triangle in 3MF"));
                    };
                    budget.triangles += 1;
                    if budget.triangles > limits.max_triangles {
                        return Err(MeshError::TooLarge {
                            triangles: budget.triangles,
                        });
                    }
                    let (held, max) = (budget.bytes, limits.max_bytes());
                    let n = budget.triangles;
                    reserve_beside(&mut tris, 1, &mut verts, held, max, n)?;
                    tris.push([a, b, c]);
                }
                b"component" if current.is_some() => {
                    let Some(id) = num(e, b"objectid") else {
                        return Err(malformed("component without object id"));
                    };
                    comps.push(Component {
                        path: attr(e, b"path"),
                        id,
                        transform: transform(e)?,
                    });
                }
                b"build" => in_build = true,
                b"item" if in_build => {
                    if let Some(id) = num(e, b"objectid") {
                        file.build.push((id, transform(e)?));
                    }
                }
                _ => {}
            },
            Event::End(ref e) => match e.local_name().as_ref() {
                b"object" => {
                    if let Some(id) = current.take() {
                        let n = verts.len();
                        if tris.iter().flatten().any(|&i| i as usize >= n) {
                            return Err(malformed("triangle index out of range in 3MF"));
                        }
                        let obj = if comps.is_empty() {
                            // Kept objects hold no growth slack.
                            let (mut v, mut t) =
                                (std::mem::take(&mut verts), std::mem::take(&mut tris));
                            v.shrink_to_fit();
                            t.shrink_to_fit();
                            let held = (v.len() as u64 + t.len() as u64).saturating_mul(12);
                            budget.bytes = budget.bytes.saturating_add(held);
                            Object::Mesh { verts: v, tris: t }
                        } else {
                            Object::Components(std::mem::take(&mut comps))
                        };
                        file.objects.insert(id, obj);
                    }
                }
                b"build" => in_build = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(file)
}

/// A component's transform, converted from its parent's units into the
/// units of the model file it points at.
fn component_transform(
    files: &HashMap<String, ModelFile>,
    parent_scale: f32,
    c: &Component,
    target: &str,
) -> Mat {
    let mut local = c.transform;
    let child_scale = files.get(target).map_or(1.0, |f| f.scale);
    if child_scale != 0.0 && parent_scale != child_scale {
        for v in local.iter_mut().skip(9) {
            *v *= parent_scale / child_scale;
        }
    }
    local
}

/// Triangles and object instances one object expands to, both
/// saturating. Components can reuse an object many times at every level,
/// so a small file can describe more geometry than any memory holds; this
/// counts it without building it. `memo` holds finished objects.
fn expansion(
    files: &HashMap<String, ModelFile>,
    file: &str,
    id: u32,
    depth: u32,
    memo: &mut HashMap<(String, u32), (u64, u64)>,
) -> Result<(u64, u64)> {
    if depth > MAX_DEPTH {
        return Err(malformed("components nested too deep in 3MF"));
    }
    if let Some(&hit) = memo.get(&(file.to_owned(), id)) {
        return Ok(hit);
    }
    let Some(model) = files.get(file) else {
        return Err(malformed(format!("missing model file {file}")));
    };
    let Some(obj) = model.objects.get(&id) else {
        return Err(malformed(format!("missing object {id} in 3MF")));
    };
    let total = match obj {
        Object::Mesh { tris, .. } => (tris.len() as u64, 1),
        Object::Components(comps) => {
            let (mut tris, mut instances) = (0u64, 1u64);
            for c in comps {
                let target = c.path.as_deref().map_or(file.to_owned(), normalize);
                let (t, i) = expansion(files, &target, c.id, depth + 1, memo)?;
                tris = tris.saturating_add(t);
                instances = instances.saturating_add(i);
            }
            (tris, instances)
        }
    };
    memo.insert((file.to_owned(), id), total);
    Ok(total)
}

fn flatten(
    files: &HashMap<String, ModelFile>,
    file: &str,
    id: u32,
    mat: &Mat,
    depth: u32,
    limits: Limits,
    out: &mut Mesh,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(malformed("components nested too deep in 3MF"));
    }
    let Some(model) = files.get(file) else {
        return Err(malformed(format!("missing model file {file}")));
    };
    let Some(obj) = model.objects.get(&id) else {
        return Err(malformed(format!("missing object {id} in 3MF")));
    };
    match obj {
        Object::Mesh { verts, tris } => {
            let total = (out.triangles() as u64).saturating_add(tris.len() as u64);
            if total > limits.max_triangles {
                return Err(MeshError::TooLarge { triangles: total });
            }
            let s = model.scale;
            // Indices were checked when the object was read.
            let p = |i: u32| {
                let v = verts.get(i as usize)?;
                Some(apply(mat, [v[0] * s, v[1] * s, v[2] * s]))
            };
            for t in tris {
                if let (Some(a), Some(b), Some(c)) = (p(t[0]), p(t[1]), p(t[2])) {
                    out.push_triangle(a, b, c);
                }
            }
        }
        Object::Components(comps) => {
            for c in comps {
                let target = c.path.as_deref().map_or(file.to_owned(), normalize);
                // A component's transform is in its parent's units.
                let local = component_transform(files, model.scale, c, &target);
                flatten(
                    files,
                    &target,
                    c.id,
                    &then(&local, mat),
                    depth + 1,
                    limits,
                    out,
                )?;
            }
        }
    }
    Ok(())
}

fn normalize(p: &str) -> String {
    p.trim_start_matches('/').to_owned()
}

/// Reads all build items of the 3MF at `path` into one mesh.
pub(crate) fn read(path: &Path, limits: Limits) -> Result<Mesh> {
    read_from(open(path)?, limits)
}

fn read_from<R: Read + Seek>(mut zip: zip::ZipArchive<R>, limits: Limits) -> Result<Mesh> {
    let (model_rel, _) = package_rels(&mut zip, limits)?;
    let root = model_rel
        .as_deref()
        .and_then(|t| entry_name(&zip, t))
        .or_else(|| entry_name(&zip, "3D/3dmodel.model"))
        .ok_or_else(|| malformed("3MF has no model part"))?;

    let mut budget = ParseBudget::new(limits);
    let mut files: HashMap<String, ModelFile> = HashMap::new();
    let mut queue = VecDeque::from([root.clone()]);
    while let Some(name) = queue.pop_front() {
        if files.contains_key(&name) {
            continue;
        }
        if files.len() >= MAX_MODEL_FILES {
            return Err(malformed("too many model files in 3MF"));
        }
        let Some(entry) = entry_name(&zip, &name) else {
            return Err(malformed(format!("missing model file {name}")));
        };
        let file = parse_model(&mut zip, &entry, limits, &mut budget)?;
        for obj in file.objects.values() {
            if let Object::Components(comps) = obj {
                for c in comps {
                    if let Some(p) = &c.path {
                        queue.push_back(normalize(p));
                    }
                }
            }
        }
        files.insert(name, file);
    }

    let build = files
        .get(&root)
        .map(|f| f.build.clone())
        .unwrap_or_default();
    // Count what the build expands to before building any of it.
    let mut memo = HashMap::new();
    let (mut total, mut instances) = (0u64, 0u64);
    for (id, _) in &build {
        let (t, i) = expansion(&files, &root, *id, 0, &mut memo)?;
        total = total.saturating_add(t);
        instances = instances.saturating_add(i);
    }
    // The parsed objects stay alive while the output is built.
    let output = total.saturating_mul(36);
    if total > limits.max_triangles || budget.bytes.saturating_add(output) > limits.max_bytes() {
        return Err(MeshError::TooLarge { triangles: total });
    }
    // Empty objects cost nothing to count but still take a walk each.
    if instances > limits.max_triangles.max(1 << 20) {
        return Err(malformed("too many component instances in 3MF"));
    }
    let mut mesh = Mesh::default();
    let positions = usize::try_from(total.saturating_mul(3))
        .map_err(|_| MeshError::TooLarge { triangles: total })?;
    mesh.positions
        .try_reserve_exact(positions)
        .map_err(|_| MeshError::TooLarge { triangles: total })?;
    for (id, mat) in build {
        mesh.object_starts.push(mesh.positions.len());
        flatten(&files, &root, id, &mat, 0, limits, &mut mesh)?;
    }
    Ok(mesh)
}

/// The package thumbnail of the 3MF at `path` (PNG or JPEG bytes): the
/// one its relationships name, else a slicer plate image. `None` when the
/// package has none.
pub fn thumbnail(path: &Path, limits: Limits) -> Result<Option<Vec<u8>>> {
    thumbnail_from(open(path)?, limits)
}

fn thumbnail_from<R: Read + Seek>(
    mut zip: zip::ZipArchive<R>,
    limits: Limits,
) -> Result<Option<Vec<u8>>> {
    let (_, rel) = package_rels(&mut zip, limits)?;
    let candidates = rel.into_iter().chain([
        "Metadata/plate_1.png".into(),
        "Metadata/thumbnail.png".into(),
    ]);
    for c in candidates {
        if let Some(name) = entry_name(&zip, &c) {
            let cap = limits.max_entry_bytes.min(MAX_THUMBNAIL);
            return read_entry(&mut zip, &name, cap).map(Some);
        }
    }
    Ok(None)
}

/// Largest slicer config entry read for the filament, in bytes.
pub(crate) const MAX_CONFIG: u64 = 8 << 20;

/// The filament type a slicer saved in the 3MF package `reader` ("PLA",
/// "PETG-CF", as written), for the first object's extruder. Reads only
/// small config entries, never the model:
///
/// - Bambu Studio / OrcaSlicer: the sliced plate's filaments in
///   `Metadata/slice_info.config`, else `filament_type` in
///   `Metadata/project_settings.config`;
/// - PrusaSlicer: `filament_type` in `Metadata/Slic3r_PE.config`.
///
/// `None` when the package names no filament.
pub fn filament<R: Read + Seek>(reader: R, limits: Limits) -> Result<Option<String>> {
    let mut zip =
        zip::ZipArchive::new(BufReader::with_capacity(1 << 16, reader)).map_err(zip_err)?;
    let cap = limits.max_entry_bytes.min(MAX_CONFIG);
    let entry = |zip: &mut zip::ZipArchive<_>, name: &str| -> Result<Option<Vec<u8>>> {
        match entry_name(zip, name) {
            Some(n) => read_entry(zip, &n, cap).map(Some),
            None => Ok(None),
        }
    };
    if let Some(bytes) = entry(&mut zip, "Metadata/slice_info.config")?
        && let Some(t) = slice_info_filament(&bytes)
    {
        return Ok(Some(t));
    }
    if let Some(bytes) = entry(&mut zip, "Metadata/project_settings.config")? {
        let extruder = entry(&mut zip, "Metadata/model_settings.config")?
            .and_then(|b| first_object_extruder(&b))
            .unwrap_or(1);
        if let Some(t) = project_filament(&bytes, extruder) {
            return Ok(Some(t));
        }
    }
    if let Some(bytes) = entry(&mut zip, "Metadata/Slic3r_PE.config")? {
        let extruder = entry(&mut zip, "Metadata/Slic3r_PE_model.config")?
            .and_then(|b| first_object_extruder(&b))
            .unwrap_or(1);
        if let Some(t) = prusa_filament(&bytes, extruder) {
            return Ok(Some(t));
        }
    }
    Ok(None)
}

/// Filament a sliced 3MF uses, per filament slot over all its plates.
#[derive(Clone, Debug, PartialEq)]
pub struct FilamentUse {
    /// Material as the slicer wrote it ("PETG", "PLA-CF").
    pub material: String,
    /// `#rrggbb` (Bambu writes `#RRGGBB` or `#RRGGBBAA`), as written.
    pub color: Option<String>,
    pub grams: f32,
}

/// Grams of filament the sliced plates in the 3MF package `reader` use,
/// from Bambu Studio / OrcaSlicer's `Metadata/slice_info.config`, summed
/// per filament slot over all plates, in slot order. Empty when the
/// package was not sliced by those slicers.
pub fn filament_usage<R: Read + Seek>(reader: R, limits: Limits) -> Result<Vec<FilamentUse>> {
    let mut zip =
        zip::ZipArchive::new(BufReader::with_capacity(1 << 16, reader)).map_err(zip_err)?;
    let cap = limits.max_entry_bytes.min(MAX_CONFIG);
    let Some(name) = entry_name(&zip, "Metadata/slice_info.config") else {
        return Ok(Vec::new());
    };
    let bytes = read_entry(&mut zip, &name, cap)?;
    Ok(slice_info_usage(&bytes))
}

fn slice_info_usage(xml: &[u8]) -> Vec<FilamentUse> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    // Slot id -> use, kept in first-seen order.
    let mut out: Vec<(String, FilamentUse)> = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"filament" => {
                let id = attr(&e, b"id").unwrap_or_default();
                let grams = attr(&e, b"used_g")
                    .and_then(|g| g.trim().parse::<f32>().ok())
                    .filter(|g| g.is_finite() && *g > 0.0)
                    .unwrap_or(0.0);
                let material = attr(&e, b"type").and_then(|t| clean(&t));
                let color = attr(&e, b"color").and_then(|c| clean(&c));
                match out.iter_mut().find(|(k, _)| *k == id) {
                    Some((_, u)) => u.grams += grams,
                    None => {
                        if let Some(material) = material {
                            out.push((
                                id,
                                FilamentUse {
                                    material,
                                    color,
                                    grams,
                                },
                            ));
                        }
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out.into_iter()
        .map(|(_, u)| u)
        .filter(|u| u.grams > 0.0)
        .collect()
}

/// The slicer's print-time estimate of a sliced 3MF (Bambu Studio, Orca
/// Slicer), in seconds, added up across its sliced plates. `None` when the
/// file isn't sliced or has no estimate.
pub fn print_seconds<R: Read + Seek>(reader: R, limits: Limits) -> Result<Option<u64>> {
    let mut zip =
        zip::ZipArchive::new(BufReader::with_capacity(1 << 16, reader)).map_err(zip_err)?;
    let cap = limits.max_entry_bytes.min(MAX_CONFIG);
    let Some(name) = entry_name(&zip, "Metadata/slice_info.config") else {
        return Ok(None);
    };
    let bytes = read_entry(&mut zip, &name, cap)?;
    Ok(slice_info_seconds(&bytes))
}

/// Sum of `<metadata key="prediction" value="…"/>` over the plates.
fn slice_info_seconds(xml: &[u8]) -> Option<u64> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut total: Option<u64> = None;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"metadata" => {
                if attr(&e, b"key").as_deref() == Some("prediction")
                    && let Some(s) = attr(&e, b"value")
                        .and_then(|v| v.trim().parse::<f64>().ok())
                        .filter(|v| v.is_finite() && *v > 0.0 && *v < 1e8)
                {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "checked positive and bounded"
                    )]
                    let s = s.round() as u64;
                    total = Some(total.unwrap_or(0) + s);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    total
}

/// A usable filament name: trimmed, not blank.
fn clean(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_owned())
}

/// The `n`th (1-based) entry, else the first.
fn pick(list: Vec<String>, n: usize) -> Option<String> {
    let i = if n >= 1 && n <= list.len() { n - 1 } else { 0 };
    list.into_iter().nth(i).and_then(|s| clean(&s))
}

/// `type` of the first `<filament>` a sliced plate uses.
fn slice_info_filament(xml: &[u8]) -> Option<String> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) if e.local_name().as_ref() == b"filament" => {
                if let Some(t) = attr(&e, b"type").and_then(|t| clean(&t)) {
                    return Some(t);
                }
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// The extruder (1-based) set on the first object, not on one of its parts:
/// `<object><metadata key="extruder" value="2"/>…`.
fn first_object_extruder(xml: &[u8]) -> Option<usize> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut in_object = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e) | Event::Empty(e)) => match e.local_name().as_ref() {
                b"object" => in_object = true,
                // Past the object's own settings.
                b"part" | b"volume" if in_object => return None,
                b"metadata" if in_object && attr(&e, b"key").as_deref() == Some("extruder") => {
                    return num::<usize>(&e, b"value").map(|n| n.max(1));
                }
                _ => {}
            },
            Ok(Event::End(e)) if e.local_name().as_ref() == b"object" => return None,
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
    }
}

/// `filament_type` from Bambu/Orca's JSON project settings.
fn project_filament(json: &[u8], extruder: usize) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let list = match v.get("filament_type")? {
        serde_json::Value::Array(a) => a
            .iter()
            .filter_map(|x| x.as_str().map(str::to_owned))
            .collect(),
        serde_json::Value::String(s) => vec![s.clone()],
        _ => return None,
    };
    pick(list, extruder)
}

/// `; filament_type = PLA;PETG` from PrusaSlicer's config.
fn prusa_filament(text: &[u8], extruder: usize) -> Option<String> {
    let text = String::from_utf8_lossy(text);
    let value = text.lines().find_map(|l| {
        let (k, v) = l.trim_start_matches(';').split_once('=')?;
        (k.trim() == "filament_type").then_some(v)
    })?;
    pick(value.split(';').map(str::to_owned).collect(), extruder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    const RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel0" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
 <Relationship Target="/Metadata/thumbnail.png" Id="rel1" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/thumbnail"/>
</Relationships>"#;

    fn tetra(id: u32) -> String {
        format!(
            r#"<object id="{id}" type="model"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="10" y="0" z="0"/><vertex x="0" y="10" z="0"/><vertex x="0" y="0" z="10"/>
</vertices><triangles>
<triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="3"/><triangle v1="0" v2="3" v3="2"/>
</triangles></mesh></object>"#
        )
    }

    fn model(resources: &str, build: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02" xmlns:p="http://schemas.microsoft.com/3dmanufacturing/production/2015/06">
<resources>{resources}</resources><build>{build}</build></model>"#
        )
    }

    fn package(entries: &[(&str, &[u8])]) -> zip::ZipArchive<Cursor<Vec<u8>>> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(bytes).unwrap();
        }
        let cursor = w.finish().unwrap();
        zip::ZipArchive::new(Cursor::new(cursor.into_inner())).unwrap()
    }

    fn simple(m: &str) -> zip::ZipArchive<Cursor<Vec<u8>>> {
        package(&[
            ("_rels/.rels", RELS.as_bytes()),
            ("3D/3dmodel.model", m.as_bytes()),
        ])
    }

    #[test]
    fn reads_mesh_object() {
        let m = read_from(
            simple(&model(&tetra(1), r#"<item objectid="1"/>"#)),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(m.triangles(), 4);
        assert_eq!(m.bounds().unwrap().size(), [10.0, 10.0, 10.0]);
    }

    #[test]
    fn applies_build_item_transform() {
        let m = read_from(
            simple(&model(
                &tetra(1),
                r#"<item objectid="1" transform="2 0 0 0 1 0 0 0 1 100 0 5"/>"#,
            )),
            Limits::default(),
        )
        .unwrap();
        let b = m.bounds().unwrap();
        assert_eq!(b.min, [100.0, 0.0, 5.0]);
        assert_eq!(b.size(), [20.0, 10.0, 10.0]);
    }

    #[test]
    fn resolves_components() {
        let res = format!(
            r#"{}<object id="2"><components><component objectid="1"/><component objectid="1" transform="1 0 0 0 1 0 0 0 1 50 0 0"/></components></object>"#,
            tetra(1)
        );
        let m = read_from(
            simple(&model(&res, r#"<item objectid="2"/>"#)),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(m.triangles(), 8);
        assert_eq!(m.bounds().unwrap().size()[0], 60.0);
    }

    #[test]
    fn resolves_components_in_other_model_files() {
        let root = model(
            r#"<object id="5"><components><component p:path="/3D/Objects/object_1.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 0 0 20"/></components></object>"#,
            r#"<item objectid="5"/>"#,
        );
        let child = model(&tetra(1), "");
        let m = read_from(
            package(&[
                ("_rels/.rels", RELS.as_bytes()),
                ("3D/3dmodel.model", root.as_bytes()),
                ("3D/Objects/object_1.model", child.as_bytes()),
            ]),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(m.triangles(), 4);
        assert_eq!(m.bounds().unwrap().min[2], 20.0);
    }

    #[test]
    fn component_cycles_fail() {
        let res = r#"<object id="1"><components><component objectid="2"/></components></object><object id="2"><components><component objectid="1"/></components></object>"#;
        assert!(
            read_from(
                simple(&model(res, r#"<item objectid="1"/>"#)),
                Limits::default()
            )
            .is_err()
        );
    }

    #[test]
    fn honours_model_units() {
        let m = model(&tetra(1), r#"<item objectid="1"/>"#).replace("millimeter", "centimeter");
        let mesh = read_from(simple(&m), Limits::default()).unwrap();
        assert_eq!(mesh.bounds().unwrap().size(), [100.0, 100.0, 100.0]);
    }

    #[test]
    fn finds_thumbnail_via_rels() {
        let zip = package(&[
            ("_rels/.rels", RELS.as_bytes()),
            ("Metadata/thumbnail.png", b"PNGDATA"),
            ("Metadata/plate_1.png", b"PLATE"),
        ]);
        assert_eq!(
            thumbnail_from(zip, Limits::default()).unwrap().as_deref(),
            Some(b"PNGDATA".as_slice())
        );
    }

    #[test]
    fn finds_bambu_plate_thumbnail() {
        let zip = package(&[("Metadata/plate_1.png", b"PLATE")]);
        assert_eq!(
            thumbnail_from(zip, Limits::default()).unwrap().as_deref(),
            Some(b"PLATE".as_slice())
        );
        let none = package(&[("3D/3dmodel.model", b"<model/>")]);
        assert_eq!(thumbnail_from(none, Limits::default()).unwrap(), None);
    }

    #[test]
    fn rejects_missing_model_part() {
        let zip = package(&[("_rels/.rels", RELS.as_bytes())]);
        assert!(matches!(
            read_from(zip, Limits::default()),
            Err(MeshError::Malformed(_))
        ));
    }

    #[test]
    fn caps_decompressed_size() {
        let big = model(&tetra(1), r#"<item objectid="1"/>"#) + &" ".repeat(100_000);
        let limits = Limits {
            max_entry_bytes: 10_000,
            ..Limits::default()
        };
        // Model XML past the budget is too large, not broken.
        let r = read_from(simple(&big), limits);
        assert!(matches!(r, Err(MeshError::TooLarge { .. })), "{r:?}");
    }

    #[test]
    fn rejects_bad_indices() {
        let res = tetra(1).replace(
            r#"v3="3"/><triangle v1="0" v2="3""#,
            r#"v3="9"/><triangle v1="0" v2="3""#,
        );
        assert!(
            read_from(
                simple(&model(&res, r#"<item objectid="1"/>"#)),
                Limits::default()
            )
            .is_err()
        );
    }

    #[test]
    fn refuses_more_triangles_than_the_limit() {
        let limits = Limits {
            max_triangles: 3,
            ..Limits::default()
        };
        assert!(matches!(
            read_from(simple(&model(&tetra(1), r#"<item objectid="1"/>"#)), limits),
            Err(MeshError::TooLarge { .. })
        ));
    }

    #[test]
    fn component_expansion_is_counted() {
        // One triangle, then 16 levels that each use the level below 10
        // times: 10^16 triangles from a few KB.
        let mut res = String::from(
            r#"<object id="1" type="model"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/><vertex x="0" y="1" z="0"/>
</vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>"#,
        );
        for id in 2..=17 {
            res.push_str(&format!(r#"<object id="{id}"><components>"#));
            for _ in 0..10 {
                res.push_str(&format!(r#"<component objectid="{}"/>"#, id - 1));
            }
            res.push_str("</components></object>");
        }
        let zip = simple(&model(&res, r#"<item objectid="17"/>"#));
        let start = std::time::Instant::now();
        let r = read_from(zip, Limits::default());
        assert!(matches!(r, Err(MeshError::TooLarge { .. })), "{r:?}");
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn model_files_share_the_decompressed_budget() {
        // Three model files of about 4 KB each: every one fits a 10 KB
        // entry cap, together they don't.
        let pad = " ".repeat(4000);
        let child = model(&tetra(1), "") + &pad;
        let comps: String = (0..3)
            .map(|i| format!(r#"<component p:path="/3D/Objects/o{i}.model" objectid="1"/>"#))
            .collect();
        let root = model(
            &format!(r#"<object id="5"><components>{comps}</components></object>"#),
            r#"<item objectid="5"/>"#,
        );
        let names: Vec<String> = (0..3).map(|i| format!("3D/Objects/o{i}.model")).collect();
        let pkg = || {
            let mut entries: Vec<(&str, &[u8])> = vec![
                ("_rels/.rels", RELS.as_bytes()),
                ("3D/3dmodel.model", root.as_bytes()),
            ];
            for n in &names {
                entries.push((n, child.as_bytes()));
            }
            package(&entries)
        };
        let limits = Limits {
            max_entry_bytes: 10_000,
            ..Limits::default()
        };
        let r = read_from(pkg(), limits);
        assert!(matches!(r, Err(MeshError::TooLarge { .. })), "{r:?}");
        assert_eq!(read_from(pkg(), Limits::default()).unwrap().triangles(), 12);
    }

    #[test]
    fn vertices_count_against_the_byte_budget() {
        // One triangle but 2000 vertices: 24 KB against the 4800 bytes
        // that 100 triangles allow.
        let verts = r#"<vertex x="0" y="0" z="0"/>"#.repeat(2000);
        let res = format!(
            r#"<object id="1" type="model"><mesh><vertices>{verts}</vertices><triangles><triangle v1="0" v2="1" v3="2"/></triangles></mesh></object>"#
        );
        let limits = Limits {
            max_triangles: 100,
            ..Limits::default()
        };
        let r = read_from(simple(&model(&res, r#"<item objectid="1"/>"#)), limits);
        assert!(matches!(r, Err(MeshError::TooLarge { .. })), "{r:?}");
    }

    #[test]
    fn flattened_output_counts_against_the_byte_budget() {
        // 200 vertices and 4 triangles (2448 bytes parsed), placed 25
        // times: 100 triangles, within the count, but their 3600 bytes of
        // positions on top of the parsed data pass 4800.
        let verts = r#"<vertex x="0" y="0" z="0"/><vertex x="1" y="0" z="0"/>"#.repeat(100);
        let tris = r#"<triangle v1="0" v2="1" v3="2"/>"#.repeat(4);
        let comps = r#"<component objectid="1"/>"#.repeat(25);
        let res = format!(
            r#"<object id="1" type="model"><mesh><vertices>{verts}</vertices><triangles>{tris}</triangles></mesh></object><object id="2"><components>{comps}</components></object>"#
        );
        let limits = Limits {
            max_triangles: 100,
            ..Limits::default()
        };
        let pkg = || simple(&model(&res, r#"<item objectid="2"/>"#));
        let r = read_from(pkg(), limits);
        assert!(matches!(r, Err(MeshError::TooLarge { .. })), "{r:?}");
        let m = read_from(pkg(), Limits::default()).unwrap();
        assert_eq!(m.triangles(), 100);
        // Built to the exact size, with no growth slack.
        assert_eq!(m.positions.capacity(), 300);
    }

    #[test]
    fn threemf_never_panics() {
        let mut rng = fastrand::Rng::with_seed(3);
        let good = model(&tetra(1), r#"<item objectid="1"/>"#).into_bytes();
        for _ in 0..500 {
            let mut b = good.clone();
            for _ in 0..4 {
                let k = rng.usize(..b.len());
                b[k] = rng.u8(..);
            }
            b.truncate(rng.usize(b.len() / 2..=b.len()));
            let _ = read_from(
                package(&[("_rels/.rels", RELS.as_bytes()), ("3D/3dmodel.model", &b)]),
                Limits::default(),
            );
        }
        // Not a zip at all.
        let junk: Vec<u8> = (0..500).map(|_| rng.u8(..)).collect();
        assert!(zip::ZipArchive::new(Cursor::new(junk)).is_err());
    }

    fn filament_of(entries: &[(&str, &[u8])]) -> Option<String> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, bytes) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(bytes).unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        filament(Cursor::new(bytes), Limits::default()).unwrap()
    }

    #[test]
    fn filament_from_bambu_project_uses_object_extruder() {
        let settings = br#"{"filament_type": ["PLA", "PETG", "TPU"], "layer_height": "0.2"}"#;
        let model = br#"<config><object id="2"><metadata key="name" value="Clip"/><metadata key="extruder" value="2"/>
<part id="1"><metadata key="extruder" value="3"/></part></object></config>"#;
        assert_eq!(
            filament_of(&[
                ("Metadata/project_settings.config", settings),
                ("Metadata/model_settings.config", model),
            ]),
            Some("PETG".into())
        );
        assert_eq!(
            filament_of(&[("Metadata/project_settings.config", settings)]),
            Some("PLA".into())
        );
    }

    fn usage_of(entries: &[(&str, &[u8])]) -> Vec<FilamentUse> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, bytes) in entries {
            w.start_file(*name, opts).unwrap();
            w.write_all(bytes).unwrap();
        }
        let bytes = w.finish().unwrap().into_inner();
        filament_usage(Cursor::new(bytes), Limits::default()).unwrap()
    }

    #[test]
    fn usage_single_plate() {
        let slice = br##"<config><plate><metadata key="index" value="1"/>
<filament id="1" type="PETG" color="#2BB3B9" used_m="28.1" used_g="84.21"/></plate></config>"##;
        let u = usage_of(&[("Metadata/slice_info.config", slice)]);
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].material, "PETG");
        assert_eq!(u[0].color.as_deref(), Some("#2BB3B9"));
        assert!((u[0].grams - 84.21).abs() < 0.01);
    }

    #[test]
    fn usage_multi_plate_sums_and_multi_filament() {
        let slice = br##"<config>
<plate><filament id="1" type="PLA" color="#FFFFFF" used_g="10.5"/><filament id="2" type="PLA" color="#000000" used_g="2"/></plate>
<plate><filament id="1" type="PLA" color="#FFFFFF" used_g="4.5"/><filament id="3" type="TPU" color="#FF00FF" used_g="0"/></plate>
</config>"##;
        let u = usage_of(&[("Metadata/slice_info.config", slice)]);
        assert_eq!(u.len(), 2);
        assert!((u[0].grams - 15.0).abs() < 0.01);
        assert_eq!(u[1].color.as_deref(), Some("#000000"));
    }

    #[test]
    fn usage_without_slice_info_is_empty() {
        let settings = br#"{"filament_type": ["PLA"]}"#;
        assert!(usage_of(&[("Metadata/project_settings.config", settings)]).is_empty());
    }

    #[test]
    fn sliced_plate_filament_wins() {
        let settings = br#"{"filament_type": ["PLA"]}"#;
        let slice = br##"<config><plate><metadata key="index" value="1"/>
<filament id="1" tray_info_idx="GFL99" type="ASA" color="#FFFFFF" used_m="1.2" used_g="3.4"/></plate></config>"##;
        assert_eq!(
            filament_of(&[
                ("Metadata/project_settings.config", settings),
                ("Metadata/slice_info.config", slice),
            ]),
            Some("ASA".into())
        );
    }

    #[test]
    fn filament_from_prusaslicer_config() {
        let config = b"; generated by PrusaSlicer\n; filament_settings_id = \"Prusament PETG\"\n; filament_type = PETG;PLA\n; layer_height = 0.2\n";
        let model = br#"<config><object id="1" instances_count="1"><metadata type="object" key="extruder" value="2"/>
<volume firstid="0" lastid="3"><metadata type="volume" key="extruder" value="1"/></volume></object></config>"#;
        assert_eq!(
            filament_of(&[("Metadata/Slic3r_PE.config", config)]),
            Some("PETG".into())
        );
        assert_eq!(
            filament_of(&[
                ("Metadata/Slic3r_PE.config", config),
                ("Metadata/Slic3r_PE_model.config", model),
            ]),
            Some("PLA".into())
        );
    }

    #[test]
    fn no_filament_without_slicer_config() {
        assert_eq!(filament_of(&[("3D/3dmodel.model", b"<model/>")]), None);
        assert_eq!(
            filament_of(&[("Metadata/project_settings.config", b"not json")]),
            None
        );
        assert!(filament(Cursor::new(b"not a zip".to_vec()), Limits::default()).is_err());
    }

    #[test]
    fn print_seconds_add_up_across_plates() {
        let xml = br#"<config><plate><metadata key="index" value="1"/><metadata key="prediction" value="3164"/></plate><plate><metadata key="prediction" value="600"/></plate></config>"#;
        assert_eq!(slice_info_seconds(xml), Some(3764));
        assert_eq!(slice_info_seconds(b"<config><plate/></config>"), None);
    }

    fn cuboid(id: u32, x: f32, y: f32, z: f32) -> String {
        format!(
            r#"<object id="{id}" type="model"><mesh><vertices>
<vertex x="0" y="0" z="0"/><vertex x="{x}" y="0" z="0"/><vertex x="0" y="{y}" z="0"/><vertex x="0" y="0" z="{z}"/><vertex x="{x}" y="{y}" z="{z}"/>
</vertices><triangles>
<triangle v1="0" v2="2" v3="1"/><triangle v1="0" v2="1" v3="3"/><triangle v1="1" v2="2" v3="4"/><triangle v1="0" v2="3" v3="2"/>
</triangles></mesh></object>"#
        )
    }

    #[test]
    fn fit_size_of_two_build_items_is_per_object() {
        let res = format!(
            "{}{}",
            cuboid(1, 100.0, 100.0, 10.0),
            cuboid(2, 100.0, 100.0, 10.0)
        );
        let m = read_from(
            simple(&model(
                &res,
                r#"<item objectid="1"/><item objectid="2" transform="1 0 0 0 1 0 0 0 1 400 0 0"/>"#,
            )),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(m.object_starts.len(), 2);
        assert!(m.bounds().unwrap().size()[0] > 400.0);
        assert_eq!(crate::fit_size(&m), Some([100.0, 100.0, 10.0]));
    }

    #[test]
    fn fit_size_takes_largest_per_position() {
        let res = format!(
            "{}{}",
            cuboid(1, 300.0, 10.0, 10.0),
            cuboid(2, 50.0, 200.0, 50.0)
        );
        let m = read_from(
            simple(&model(&res, r#"<item objectid="1"/><item objectid="2"/>"#)),
            Limits::default(),
        )
        .unwrap();
        assert_eq!(crate::fit_size(&m), Some([300.0, 50.0, 50.0]));
    }
}
