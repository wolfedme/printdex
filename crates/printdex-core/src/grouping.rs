//! Groups scanned files into models (v1 design §6).
//!
//! A model is either a folder (with all printable parts and assets in its
//! subtree) or a single printable file. A folder model that would hold a
//! 3MF project file is not made: each part in it becomes a single-file
//! model instead (Max, 2026-12-02). Single-file models take in files in
//! the same folder with the same name and another extension (`a.3mf` and
//! `a.stl` are one part in two formats). The rule:
//!
//! ```text
//! "printable dir" = a directory that directly contains ≥1 printable file
//! "has printables" = its subtree contains ≥1 printable file
//! "part folder"   = a directory whose name is in PART_FOLDER_NAMES
//!
//! visit(dir, is_library_root):
//!   P = printable files directly in dir
//!   C = child dirs that have printables
//!   if is_library_root:
//!       each file in P → SingleFile model; visit each child in C
//!   else if P non-empty:
//!       if C contains any non-part folder:            # container with loose files
//!           each file in P → SingleFile model; visit each child in C
//!       else:
//!           Folder model rooted at dir (whole subtree)  (*)
//!   else (P empty):
//!       if C non-empty and every child in C is a part folder:
//!           Folder model rooted at dir (whole subtree)
//!       else:
//!           visit each child in C
//! ```
//!
//! (*) unless the subtree holds a 3MF: then single-file models for all its
//! printables, merged by folder and name.
//!
//! Non-printable files outside any folder model are ignored.
//!
//! Sliced files (`.gcode`, `.gcode.3mf`) are never parts and never make a
//! folder hold printables. Once models are formed, each is attached to
//! one (slicer prefill design §6): the folder model whose subtree holds
//! it, else the single-file model in its own folder with the same stem,
//! else the one whose stem is the longest start of its stem followed by
//! `_`, ` `, `-` or `.`, else the only model in its folder. Otherwise no
//! model holds it.

use std::borrow::Cow;
use std::collections::BTreeMap;

use crate::walk::{FileEntry, FileKind, PrintableFormat};

/// How a model maps onto the file system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelKind {
    Folder,
    SingleFile,
}

impl ModelKind {
    /// Stable name, as stored in the database.
    pub fn as_str(self) -> &'static str {
        match self {
            ModelKind::Folder => "folder",
            ModelKind::SingleFile => "file",
        }
    }

    /// Parses the stored name.
    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "folder" => Some(ModelKind::Folder),
            "file" => Some(ModelKind::SingleFile),
            _ => None,
        }
    }
}

/// One model found in a scan. `parts` and `assets` index into the input
/// slice, ascending. The path borrows from an input file's path where it
/// can, so a large library's groups don't copy every path again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelGroup<'a> {
    pub rel_path: Cow<'a, str>,
    pub kind: ModelKind,
    pub parts: Vec<usize>,
    pub assets: Vec<usize>,
    /// Sliced files (`.gcode`, `.gcode.3mf`) attached to the model, stored
    /// as assets of kind `sliced`. They take no part in its identity.
    pub sliced: Vec<usize>,
}

impl ModelGroup<'_> {
    /// The model's name: a folder's own name, or a file's name without
    /// its extension.
    pub fn name(&self) -> &str {
        let last = self.rel_path.rsplit('/').next().unwrap_or_default();
        match self.kind {
            ModelKind::Folder => last,
            ModelKind::SingleFile => stem(last),
        }
    }
}

/// Folder names that hold a model's parts rather than separate models
/// (matched ignoring ASCII case).
pub const PART_FOLDER_NAMES: &[&str] = &[
    "stl",
    "stls",
    "3mf",
    "obj",
    "files",
    "parts",
    "print files",
    "printfiles",
    "supported",
    "unsupported",
    "presupported",
    "pre-supported",
    "pre supported",
    "lychee",
    "chitubox",
];

/// Groups `files` into models, sorted by `rel_path`. Pure, no I/O.
pub fn group_models(files: &[FileEntry]) -> Vec<ModelGroup<'_>> {
    group_models_with(files, &[])
}

/// A path the walk could not read this time. Grouping treats it as it was
/// (holding printables or not), so a flaky folder on a share never turns a
/// container into a folder model or the other way round.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opaque {
    pub rel_path: String,
    /// A single file (stat failed) rather than a folder.
    pub is_file: bool,
    /// The last scan saw printable files there.
    pub had_printables: bool,
}

/// [`group_models`] with paths that could not be read this time.
pub fn group_models_with<'a>(files: &'a [FileEntry], opaque: &'a [Opaque]) -> Vec<ModelGroup<'a>> {
    let mut root = DirNode::default();
    for o in opaque.iter().filter(|o| o.had_printables) {
        let dirs = if o.is_file {
            o.rel_path.rsplit_once('/').map(|(d, _)| d)
        } else {
            Some(o.rel_path.as_str())
        };
        let mut node = &mut root;
        node.has_printables = true;
        for seg in dirs.into_iter().flat_map(|d| d.split('/')) {
            node = node.children.entry(seg).or_default();
            node.has_printables = true;
        }
        if o.is_file {
            node.phantom_printable = true;
        } else {
            node.opaque = true;
        }
    }
    for (i, f) in files.iter().enumerate() {
        if f.kind == FileKind::Sidecar {
            continue;
        }
        let (dirs, _file) = match f.rel_path.rsplit_once('/') {
            Some((dirs, file)) => (Some(dirs), file),
            None => (None, f.rel_path.as_str()),
        };
        let mut node = &mut root;
        let printable = matches!(f.kind, FileKind::Printable(_));
        node.has_printables |= printable;
        for seg in dirs.into_iter().flat_map(|d| d.split('/')) {
            node = node.children.entry(seg).or_default();
            node.has_printables |= printable;
        }
        if printable {
            node.printables.push(i);
        } else if f.kind == FileKind::Sliced {
            node.sliced.push(i);
        } else {
            node.others.push(i);
        }
    }

    let mut out = Vec::new();
    visit(&root, "", true, files, &mut out);
    out.sort_unstable_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

#[derive(Default)]
struct DirNode<'a> {
    children: BTreeMap<&'a str, DirNode<'a>>,
    /// Printable files directly in this directory.
    printables: Vec<usize>,
    /// Sliced files directly in this directory.
    sliced: Vec<usize>,
    /// Other files directly in this directory.
    others: Vec<usize>,
    /// Whether the subtree holds at least one printable file.
    has_printables: bool,
    /// Unreadable this scan; its files are kept as they were.
    opaque: bool,
    /// Holds a printable file that could not be read this scan.
    phantom_printable: bool,
}

pub(crate) fn is_part_folder(name: &str) -> bool {
    PART_FOLDER_NAMES
        .iter()
        .any(|p| p.eq_ignore_ascii_case(name))
}

/// The outermost folder at or above `dir` (relative, `/`-joined) whose own
/// grouping never makes its parent a folder model: `dir` cut short before
/// its first part folder below the top level. Grouping only the files
/// under the result gives them the models a whole-library grouping does,
/// as long as no folder above it is a folder model.
pub(crate) fn grouping_root(dir: &str) -> &str {
    let mut end = 0;
    for (n, seg) in dir.split('/').enumerate() {
        if n > 0 && is_part_folder(seg) {
            return &dir[..end];
        }
        end += seg.len() + usize::from(n > 0);
    }
    dir
}

fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn visit<'a>(
    node: &DirNode<'_>,
    path: &str,
    is_root: bool,
    files: &'a [FileEntry],
    out: &mut Vec<ModelGroup<'a>>,
) {
    let mut children = node
        .children
        .iter()
        .filter(|(_, c)| c.has_printables)
        .peekable();
    let has_children = children.peek().is_some();
    let all_part_folders = node
        .children
        .iter()
        .filter(|(_, c)| c.has_printables)
        .all(|(name, _)| is_part_folder(name));

    let folder_model = !is_root
        && if node.printables.is_empty() && !node.phantom_printable {
            has_children && all_part_folders
        } else {
            all_part_folders
        };

    if folder_model {
        let mut parts = Vec::new();
        let mut assets = Vec::new();
        let mut sliced = Vec::new();
        collect(node, &mut parts, &mut assets, &mut sliced);
        parts.sort_unstable();
        assets.sort_unstable();
        sliced.sort_unstable();
        if parts
            .iter()
            .any(|&i| format_of(files, i) == Some(PrintableFormat::ThreeMf))
        {
            // Project files are the models, not the folder.
            let start = out.len();
            single_files(&parts, files, out);
            attach_sliced(&sliced, files, out.get_mut(start..).unwrap_or_default());
            return;
        }
        // The folder's path is the start of each of its files' paths.
        let rel_path = parts
            .iter()
            .chain(&assets)
            .find_map(|&i| {
                let p = files.get(i)?.rel_path.as_str();
                p.as_bytes()
                    .get(path.len())
                    .filter(|&&b| b == b'/')
                    .and_then(|_| p.get(..path.len()))
                    .filter(|dir| *dir == path)
            })
            .map_or_else(|| Cow::Owned(path.to_owned()), Cow::Borrowed);
        out.push(ModelGroup {
            rel_path,
            kind: ModelKind::Folder,
            parts,
            assets,
            sliced,
        });
        return;
    }

    let start = out.len();
    single_files(&node.printables, files, out);
    attach_sliced(
        &node.sliced,
        files,
        out.get_mut(start..).unwrap_or_default(),
    );
    for (name, child) in children {
        if !child.opaque {
            visit(child, &join(path, name), false, files, out);
        }
    }
}

fn format_of(files: &[FileEntry], i: usize) -> Option<PrintableFormat> {
    match files.get(i)?.kind {
        FileKind::Printable(f) => Some(f),
        _ => None,
    }
}

/// Which file of a part saved in several formats is the model's own file.
fn format_rank(f: Option<PrintableFormat>) -> u8 {
    match f {
        Some(PrintableFormat::ThreeMf) => 0,
        Some(PrintableFormat::Stl) => 1,
        Some(PrintableFormat::Obj) => 2,
        None => 3,
    }
}

/// One single-file model per part: files in the same folder with the same
/// name (ignoring case) and different extensions are one part saved in
/// several formats, and become one model whose own file is the 3MF, else
/// the STL, else the OBJ.
fn single_files<'a>(printables: &[usize], files: &'a [FileEntry], out: &mut Vec<ModelGroup<'a>>) {
    let mut by_part: BTreeMap<(&str, String), Vec<usize>> = BTreeMap::new();
    for &i in printables {
        let Some(file) = files.get(i) else {
            continue;
        };
        let (dir, file_name) = file
            .rel_path
            .rsplit_once('/')
            .unwrap_or(("", file.rel_path.as_str()));
        by_part
            .entry((dir, stem(file_name).to_lowercase()))
            .or_default()
            .push(i);
    }
    let path = |i: usize| files.get(i).map_or("", |f| f.rel_path.as_str());
    for (_, mut group) in by_part {
        group.sort_by_key(|&i| (format_rank(format_of(files, i)), path(i)));
        let Some(primary) = group.first().map(|&i| path(i)) else {
            continue;
        };
        group.sort_unstable();
        out.push(ModelGroup {
            rel_path: Cow::Borrowed(primary),
            kind: ModelKind::SingleFile,
            parts: group,
            assets: Vec::new(),
            sliced: Vec::new(),
        });
    }
}

/// A file name without its extension.
pub fn stem(file_name: &str) -> &str {
    file_name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or(file_name, |(stem, _)| stem)
}

fn collect(
    node: &DirNode<'_>,
    parts: &mut Vec<usize>,
    assets: &mut Vec<usize>,
    sliced: &mut Vec<usize>,
) {
    parts.extend(&node.printables);
    assets.extend(&node.others);
    sliced.extend(&node.sliced);
    for child in node.children.values() {
        collect(child, parts, assets, sliced);
    }
}

/// The folder `rel_path` is in (`""` for the root).
fn dir_of(rel_path: &str) -> &str {
    rel_path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// A sliced file's name without `.gcode` or `.gcode.3mf` (any case).
pub(crate) fn sliced_stem(file_name: &str) -> &str {
    let lower = file_name.to_ascii_lowercase();
    let cut = [".gcode.3mf", ".gcode"]
        .iter()
        .find(|ext| lower.ends_with(*ext))
        .map_or(0, |ext| ext.len());
    file_name.get(..file_name.len() - cut).unwrap_or(file_name)
}

/// Which of the single-file models with stems `stems` (all in one folder)
/// a sliced file named `file_name` in that folder joins: the same stem,
/// else the longest stem its own starts with followed by `_`, ` `, `-`
/// or `.`, else the only one. Stems match ignoring case.
pub(crate) fn sliced_target(file_name: &str, stems: &[&str]) -> Option<usize> {
    let own = sliced_stem(file_name).to_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for (n, s) in stems.iter().enumerate() {
        let s = s.to_lowercase();
        if s == own {
            return Some(n);
        }
        if stem_prefix_of(&own, &s) && best.is_none_or(|(len, _)| s.len() > len) {
            best = Some((s.len(), n));
        }
    }
    best.map(|(_, n)| n)
        .or_else(|| (stems.len() == 1).then_some(0))
}

/// Whether sliced stem `own` starts with model stem `stem` followed by a
/// separator (`_`, ` `, `-`, `.`). Both lower case.
pub(crate) fn stem_prefix_of(own: &str, stem: &str) -> bool {
    own.starts_with(stem)
        && matches!(
            own.as_bytes().get(stem.len()),
            Some(b'_' | b' ' | b'-' | b'.')
        )
}

/// Attaches each of the `sliced` files to the single-file model of
/// `models` in its folder that [`sliced_target`] picks.
fn attach_sliced(sliced: &[usize], files: &[FileEntry], models: &mut [ModelGroup<'_>]) {
    if sliced.is_empty() || models.is_empty() {
        return;
    }
    let mut picks = Vec::new();
    {
        // Models by folder, as indexes into `models`.
        let mut by_dir: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (n, m) in models.iter().enumerate() {
            by_dir.entry(dir_of(&m.rel_path)).or_default().push(n);
        }
        for &i in sliced {
            let Some(file) = files.get(i) else {
                continue;
            };
            let (dir, name) = file
                .rel_path
                .rsplit_once('/')
                .unwrap_or(("", file.rel_path.as_str()));
            let Some(candidates) = by_dir.get(dir) else {
                continue;
            };
            let stems: Vec<&str> = candidates
                .iter()
                .filter_map(|&n| models.get(n).map(ModelGroup::name))
                .collect();
            if let Some(&n) = sliced_target(name, &stems).and_then(|k| candidates.get(k)) {
                picks.push((n, i));
            }
        }
    }
    for (n, i) in picks {
        if let Some(m) = models.get_mut(n) {
            m.sliced.push(i);
        }
    }
    for m in models {
        m.sliced.sort_unstable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::walk::classify;

    #[test]
    fn grouping_root_stops_above_part_folders() {
        assert_eq!(grouping_root("Minis/Orc"), "Minis/Orc");
        assert_eq!(grouping_root("Minis/Orc/STLs/sup"), "Minis/Orc");
        assert_eq!(grouping_root("Minis/stl/Orc/parts"), "Minis");
        assert_eq!(grouping_root("stl/Orc"), "stl/Orc");
        assert_eq!(grouping_root("stl"), "stl");
    }

    #[test]
    fn unreadable_subfolder_does_not_reroot_container() {
        let all = entries(&["Box/a.stl", "Box/Sub/b.stl"]);
        let before = group_models(&all);
        assert_eq!(
            summary(&before)
                .iter()
                .map(|s| (s.0, s.2))
                .collect::<Vec<_>>(),
            [
                ("Box/Sub", ModelKind::Folder),
                ("Box/a.stl", ModelKind::SingleFile)
            ]
        );
        // Box/Sub cannot be read this time.
        let some = entries(&["Box/a.stl"]);
        let opaque = [Opaque {
            rel_path: "Box/Sub".into(),
            is_file: false,
            had_printables: true,
        }];
        let g = group_models_with(&some, &opaque);
        assert_eq!(
            summary(&g).iter().map(|s| (s.0, s.2)).collect::<Vec<_>>(),
            [("Box/a.stl", ModelKind::SingleFile)]
        );
    }

    #[test]
    fn unreadable_part_keeps_folder_model() {
        // Dragon/body.stl cannot be stat'ed; Dragon/parts/wing.stl can.
        let some = entries(&["Dragon/parts/wing.stl"]);
        let opaque = [Opaque {
            rel_path: "Dragon/body.stl".into(),
            is_file: true,
            had_printables: true,
        }];
        let g = group_models_with(&some, &opaque);
        assert_eq!(summary(&g)[0].0, "Dragon");
        assert_eq!(summary(&g)[0].2, ModelKind::Folder);
    }

    fn entries(paths: &[&str]) -> Vec<FileEntry> {
        let mut v: Vec<FileEntry> = paths
            .iter()
            .map(|p| FileEntry {
                rel_path: (*p).to_string(),
                size: 1,
                mtime_ns: 1,
                kind: classify(p.rsplit('/').next().unwrap()),
            })
            .collect();
        v.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        v
    }

    fn summary<'a>(
        groups: &'a [ModelGroup<'_>],
    ) -> Vec<(&'a str, &'a str, ModelKind, usize, usize)> {
        groups
            .iter()
            .map(|g| {
                (
                    g.rel_path.as_ref(),
                    g.name(),
                    g.kind,
                    g.parts.len(),
                    g.assets.len(),
                )
            })
            .collect()
    }

    use ModelKind::{Folder, SingleFile};

    #[test]
    fn folder_with_files_is_one_model() {
        let f = entries(&["Dragon/a.stl", "Dragon/b.obj", "Dragon/cover.jpg"]);
        assert_eq!(
            summary(&group_models(&f)),
            [("Dragon", "Dragon", Folder, 2, 1)]
        );
    }

    #[test]
    fn project_files_are_models_not_their_folder() {
        let f = entries(&[
            "Benchy/benchy.3mf",
            "Benchy/Benchy.stl",
            "Benchy/flag.stl",
            "Benchy/photo.jpg",
            "Benchy/stls/hull.stl",
        ]);
        assert_eq!(
            summary(&group_models(&f)),
            [
                ("Benchy/benchy.3mf", "benchy", SingleFile, 2, 0),
                ("Benchy/flag.stl", "flag", SingleFile, 1, 0),
                ("Benchy/stls/hull.stl", "hull", SingleFile, 1, 0),
            ]
        );
    }

    #[test]
    fn same_part_in_several_formats_is_one_model() {
        let f = entries(&[
            "a.obj",
            "a.stl",
            "b.STL",
            "Misc/c.3mf",
            "Misc/c.obj",
            "Misc/Orc/orc.stl",
        ]);
        let g = group_models(&f);
        assert_eq!(
            summary(&g),
            [
                ("Misc/Orc", "Orc", Folder, 1, 0),
                ("Misc/c.3mf", "c", SingleFile, 2, 0),
                ("a.stl", "a", SingleFile, 2, 0),
                ("b.STL", "b", SingleFile, 1, 0),
            ]
        );
        // Parts stay in input order.
        let a = g.iter().find(|m| m.rel_path == "a.stl").unwrap();
        assert_eq!(a.parts, [3, 4]);
    }

    #[test]
    fn part_subfolders_merge_into_parent() {
        let f = entries(&[
            "Dragon/STLs/a.stl",
            "Dragon/Supported/a_sup.stl",
            "Dragon/readme.txt",
        ]);
        assert_eq!(
            summary(&group_models(&f)),
            [("Dragon", "Dragon", Folder, 2, 1)]
        );
    }

    #[test]
    fn printable_dir_absorbs_any_subfolders_when_all_are_part_folders() {
        let f = entries(&["Dragon/body.stl", "Dragon/supported/body.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [("Dragon", "Dragon", Folder, 2, 0)]
        );
    }

    #[test]
    fn category_folders_are_not_models() {
        let f = entries(&["Minis/Dragons/Red/a.stl", "Minis/Dragons/Blue/b.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [
                ("Minis/Dragons/Blue", "Blue", Folder, 1, 0),
                ("Minis/Dragons/Red", "Red", Folder, 1, 0),
            ]
        );
    }

    #[test]
    fn loose_file_next_to_model_folders_is_single_file_model() {
        let f = entries(&["Minis/goblin.stl", "Minis/Orc/orc.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [
                ("Minis/Orc", "Orc", Folder, 1, 0),
                ("Minis/goblin.stl", "goblin", SingleFile, 1, 0),
            ]
        );
    }

    #[test]
    fn files_in_library_root_are_single_file_models() {
        let f = entries(&["a.stl", "Orc/orc.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [
                ("Orc", "Orc", Folder, 1, 0),
                ("a.stl", "a", SingleFile, 1, 0)
            ]
        );
    }

    #[test]
    fn folder_of_only_part_folders_without_name_match() {
        let f = entries(&["Kit/Base/x.stl", "Kit/Arm/y.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [
                ("Kit/Arm", "Arm", Folder, 1, 0),
                ("Kit/Base", "Base", Folder, 1, 0)
            ]
        );
    }

    #[test]
    fn assets_outside_models_are_ignored() {
        let f = entries(&["Minis/index.pdf", "Minis/Orc/orc.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [("Minis/Orc", "Orc", Folder, 1, 0)]
        );
    }

    #[test]
    fn part_folder_match_is_case_insensitive() {
        let f = entries(&["X/STLS/a.stl", "Y/Pre-Supported/b.stl"]);
        assert_eq!(
            summary(&group_models(&f)),
            [("X", "X", Folder, 1, 0), ("Y", "Y", Folder, 1, 0)]
        );
    }

    #[test]
    fn indices_point_into_input() {
        let f = entries(&["Dragon/a.stl", "Dragon/cover.jpg", "Dragon/z.stl"]);
        let g = group_models(&f);
        assert_eq!(g[0].parts, [0, 2]);
        assert_eq!(g[0].assets, [1]);
    }

    /// Each model's path with the paths of its sliced files, for models
    /// that have any.
    fn sliced_of<'a>(
        groups: &'a [ModelGroup<'_>],
        files: &'a [FileEntry],
    ) -> Vec<(&'a str, Vec<&'a str>)> {
        groups
            .iter()
            .filter(|g| !g.sliced.is_empty())
            .map(|g| {
                (
                    g.rel_path.as_ref(),
                    g.sliced
                        .iter()
                        .map(|&i| files[i].rel_path.as_str())
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn gcode_3mf_is_never_a_model() {
        let alone = entries(&["x.gcode.3mf"]);
        assert!(group_models(&alone).is_empty());
        let f = entries(&["x.3mf", "x.gcode.3mf"]);
        let g = group_models(&f);
        assert_eq!(summary(&g), [("x.3mf", "x", SingleFile, 1, 0)]);
        assert_eq!(sliced_of(&g, &f), [("x.3mf", vec!["x.gcode.3mf"])]);
    }

    #[test]
    fn same_stem_joins() {
        let f = entries(&["Benchy.3mf", "Benchy.gcode.3mf", "Other.stl"]);
        let g = group_models(&f);
        assert_eq!(
            sliced_of(&g, &f),
            [("Benchy.3mf", vec!["Benchy.gcode.3mf"])]
        );
        // Ignoring case.
        let f = entries(&["BENCHY.GCODE", "benchy.stl", "other.stl"]);
        let g = group_models(&f);
        assert_eq!(sliced_of(&g, &f), [("benchy.stl", vec!["BENCHY.GCODE"])]);
    }

    #[test]
    fn longest_stem_prefix_joins() {
        let f = entries(&[
            "Ben.stl",
            "Benchy.stl",
            "Benchy_PLA_0.2mm_1h2m.gcode",
            "Benchy PLA.gcode",
            "Benchy-PLA.gcode.3mf",
            "Benchy.PLA.gcode",
            "BENCHY_petg.gcode",
            "Ben_x.gcode",
            "BenchyX.gcode",
        ]);
        let g = group_models(&f);
        assert_eq!(
            sliced_of(&g, &f),
            [
                ("Ben.stl", vec!["Ben_x.gcode"]),
                (
                    "Benchy.stl",
                    vec![
                        "BENCHY_petg.gcode",
                        "Benchy PLA.gcode",
                        "Benchy-PLA.gcode.3mf",
                        "Benchy.PLA.gcode",
                        "Benchy_PLA_0.2mm_1h2m.gcode",
                    ]
                ),
            ]
        );
    }

    #[test]
    fn only_model_in_folder_joins() {
        let f = entries(&["Box/hull.stl", "Box/plate_1.gcode", "Box/Sub/x.stl"]);
        let g = group_models(&f);
        assert_eq!(
            sliced_of(&g, &f),
            [("Box/hull.stl", vec!["Box/plate_1.gcode"])]
        );
        let f = entries(&["a.stl", "a.obj", "plate.gcode"]);
        let g = group_models(&f);
        assert_eq!(sliced_of(&g, &f), [("a.stl", vec!["plate.gcode"])]);
    }

    #[test]
    fn ambiguous_sliced_file_is_unattached() {
        let f = entries(&["a.stl", "b.stl", "plate.gcode"]);
        let g = group_models(&f);
        assert_eq!(
            summary(&g),
            [
                ("a.stl", "a", SingleFile, 1, 0),
                ("b.stl", "b", SingleFile, 1, 0)
            ]
        );
        assert!(sliced_of(&g, &f).is_empty());
    }

    #[test]
    fn folder_model_takes_sliced_in_subtree() {
        let f = entries(&[
            "Dragon/STLs/b.gcode.3mf",
            "Dragon/STLs/b.stl",
            "Dragon/a.stl",
            "Dragon/cover.jpg",
            "Dragon/gcode/other.gcode",
        ]);
        let g = group_models(&f);
        assert_eq!(summary(&g), [("Dragon", "Dragon", Folder, 2, 1)]);
        assert_eq!(
            sliced_of(&g, &f),
            [(
                "Dragon",
                vec!["Dragon/STLs/b.gcode.3mf", "Dragon/gcode/other.gcode"]
            )]
        );
        assert_eq!(f[g[0].assets[0]].rel_path, "Dragon/cover.jpg");
    }

    #[test]
    fn sliced_files_beside_project_files_join_their_folders_models() {
        let f = entries(&[
            "Benchy/benchy.3mf",
            "Benchy/benchy_plate_1.gcode",
            "Benchy/flag.stl",
            "Benchy/stls/hull.gcode.3mf",
            "Benchy/stls/hull.stl",
        ]);
        let g = group_models(&f);
        assert_eq!(
            sliced_of(&g, &f),
            [
                ("Benchy/benchy.3mf", vec!["Benchy/benchy_plate_1.gcode"]),
                ("Benchy/stls/hull.stl", vec!["Benchy/stls/hull.gcode.3mf"]),
            ]
        );
    }

    #[test]
    fn sliced_files_do_not_change_grouping() {
        // A folder holding only sliced files is no model and no container.
        let f = entries(&[
            "Dragon/a.stl",
            "Dragon/prints/a.gcode",
            "Minis/gcode/x.gcode",
            "Minis/Orc/orc.stl",
        ]);
        let g = group_models(&f);
        assert_eq!(
            summary(&g),
            [
                ("Dragon", "Dragon", Folder, 1, 0),
                ("Minis/Orc", "Orc", Folder, 1, 0)
            ]
        );
        assert_eq!(
            sliced_of(&g, &f),
            [("Dragon", vec!["Dragon/prints/a.gcode"])]
        );
    }
}
