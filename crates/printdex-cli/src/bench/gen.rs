//! Deterministic synthetic model library, shaped like real collections:
//! category folders, model folders with part subfolders, cover images,
//! loose files, mixed formats and casing, non-ASCII names.
//!
//! The engine splits any folder model that holds a 3MF into single-file
//! models (see `printdex_core::grouping`), so 3MFs are only written where
//! that is the intended shape: a project folder `<name>/<name>.3mf` (with an
//! optional `<name>.stl` of the same stem, which merges into the same
//! model) or a loose `.3mf` in a category folder. Folders of STL/OBJ parts
//! never get a 3MF. The reported model count is the engine's own grouping
//! of the generated files.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;

use printdex_core::fs::RealFs;
use printdex_core::grouping::group_models;
use printdex_core::walk::walk_library;
use tokio_util::sync::CancellationToken;

/// What to generate.
#[derive(Clone, Debug)]
pub struct GenSpec {
    pub parts: u64,
    pub seed: u64,
}

/// What was generated.
#[derive(Clone, Debug, Default)]
pub struct GenReport {
    /// Models the engine finds in the generated library
    /// ([`printdex_core::grouping::group_models`]).
    pub models: u64,
    /// Model folders and project folders written (not loose files).
    pub model_dirs: u64,
    pub parts: u64,
    pub assets: u64,
    /// Sliced files written next to models (one per [`SLICED_EVERY`] model
    /// folders). They attach to their model and are not parts.
    pub sliced: u64,
    pub bytes: u64,
    /// Name vocabulary used, sorted.
    pub words: Vec<String>,
}

/// Category folders models are spread over. None is a prefix of another.
const CATEGORIES: &[&str] = &[
    "Minis/Fantasy",
    "Minis/Sci-Fi",
    "Minis/Monsters",
    "Terrain/Dungeon",
    "Terrain/City/Ruins",
    "Terrain/Nature",
    "Tools",
    "Household/Kitchen",
    "Household/Garden",
    "Cosplay/Props",
    "Cosplay/Armor",
    "Toys",
    "Printer Upgrades",
    "Organizers",
    "Vehicles/Tanks",
    "Vehicles/Spaceships",
    "Jewelry",
    "Busts",
];

/// Model-name vocabulary, including non-ASCII words.
pub const VOCABULARY: &str = "\
    red blue green black white golden silver ancient tiny giant broken hollow \
    dark bright frozen burning silent royal savage wild iron stone wooden crystal \
    rusty mighty little elder young shadow storm fire ice thunder poison holy \
    cursed noble swift heavy light grim lucky arcane feral spiked twin hidden \
    dragon goblin orc knight wizard witch elf dwarf troll giant ogre skeleton \
    zombie vampire wolf bear eagle raven serpent hydra kraken golem demon angel \
    paladin ranger rogue cleric barbarian bard monk druid warlock sorcerer \
    king queen prince princess guard soldier archer captain pirate ninja samurai \
    robot mech drone tank walker trooper marine pilot alien android cyborg \
    tower castle bridge gate wall ruin temple shrine altar statue fountain well \
    tree rock cliff cave crate barrel chest table chair door window ladder \
    hook clip bracket holder stand mount box tray lid hinge knob handle cover \
    gear spool fan duct nozzle clamp vase planter pot cup bowl coaster sign \
    sword axe shield helmet mask bow staff wand dagger spear hammer crown ring \
    ship rover buggy cannon turret engine wing rocket station hangar base \
    bust head torso arm leg cape cloak banner flag lantern torch candle book \
    Drachen Château Ü-Boot 龍 Schloß Ritter Hexe Zwerg café niño señor fée \
    Æther Øre Ölfass Bär Wolfsmond dragón ドラゴン 城 剣 мечь рыцарь";

const PART_FOLDERS: &[&str] = &["STLs", "supported", "unsupported"];

/// A random entry of `items`, or the empty string for an empty slice (the
/// constant tables are never empty).
pub(super) fn pick<'a>(rng: &mut fastrand::Rng, items: &[&'a str]) -> &'a str {
    rng.choice(items).copied().unwrap_or("")
}

/// Writes a synthetic library under `root`.
pub fn generate(root: &Path, spec: &GenSpec) -> std::io::Result<GenReport> {
    let vocab: Vec<&str> = VOCABULARY.split_whitespace().collect();
    let mut rng = fastrand::Rng::with_seed(spec.seed);
    let mut report = GenReport::default();
    let mut words_used = BTreeSet::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut left = spec.parts;
    let mut loose = 0u64;

    fs::create_dir_all(root)?;
    while left > 0 {
        let category = pick(&mut rng, CATEGORIES);
        let n_words = rng.usize(1..=3);
        let words: Vec<&str> = (0..n_words).map(|_| pick(&mut rng, &vocab)).collect();
        words_used.extend(words.iter().map(|w| w.to_string()));

        // A quarter of the models are loose files directly in a category
        // folder (about 5 % of parts, as folders hold several each).
        if rng.f32() < 0.25 {
            loose += 1;
            let name = format!("{} {loose}", words.join("_"));
            let ext = extension(&mut rng, true);
            let rel = format!("{category}/{name}.{ext}");
            report.bytes += write_part(root, &rel, &ext, &mut rng)?;
            report.parts += 1;
            left -= 1;
            continue;
        }

        let mut name = words.join(" ");
        let mut n = 1;
        // Case-insensitive, so Windows and macOS file systems never merge two models.
        while !taken.insert(format!("{category}/{name}").to_lowercase()) {
            n += 1;
            name = format!("{} {n}", words.join(" "));
        }
        let model_dir = format!("{category}/{name}");
        report.model_dirs += 1;
        if report.model_dirs.is_multiple_of(SLICED_EVERY) {
            report.bytes += write_sliced(root, &model_dir, &name, report.sliced)?;
            report.sliced += 1;
        }

        // A project folder: one 3MF and maybe an STL of the same stem.
        if rng.f32() < PROJECT_SHARE {
            let ext3 = cased("3mf", &mut rng);
            let rel = format!("{model_dir}/{name}.{ext3}");
            report.bytes += write_part(root, &rel, &ext3, &mut rng)?;
            let mut parts = 1;
            if left > 1 && rng.bool() {
                let ext = cased("stl", &mut rng);
                let rel = format!("{model_dir}/{name}.{ext}");
                report.bytes += write_part(root, &rel, &ext, &mut rng)?;
                parts = 2;
            }
            report.parts += parts;
            left -= parts;
            continue;
        }

        let parts = rng.u64(1..=12).min(left);
        let part_folder = (rng.f32() < 0.4).then(|| pick(&mut rng, PART_FOLDERS));
        for k in 0..parts {
            let ext = extension(&mut rng, false);
            let rel = match part_folder {
                Some(f) => format!("{model_dir}/{f}/part_{k}.{ext}"),
                None => format!("{model_dir}/part_{k}.{ext}"),
            };
            report.bytes += write_part(root, &rel, &ext, &mut rng)?;
        }
        if rng.bool() {
            let cover: Vec<u8> = (0..rng.usize(24..64)).map(|_| rng.u8(..)).collect();
            report.bytes += write(root, &format!("{model_dir}/cover.jpg"), &cover)?;
            let readme = format!("# {name}\n\nGenerated by printdex bench.\n");
            report.bytes += write(root, &format!("{model_dir}/README.md"), readme.as_bytes())?;
            report.assets += 2;
        }
        report.parts += parts;
        left -= parts;
    }

    let walked = walk_library(&RealFs, root, &CancellationToken::new())
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    report.models = group_models(&walked.files).len() as u64;
    report.words = words_used.into_iter().collect();
    Ok(report)
}

/// One model folder in this many gets a sliced file beside its parts.
const SLICED_EVERY: u64 = 10;

/// Real slicer output from the reader's fixtures: Bambu Studio G-code, a
/// `.gcode.3mf` and OrcaSlicer G-code, written in turn.
const SLICED_FIXTURES: [(&str, &[u8]); 3] = [
    (
        "gcode",
        include_bytes!("../../../printdex-mesh/tests/fixtures/sliced/bambu.gcode"),
    ),
    (
        "gcode.3mf",
        include_bytes!("../../../printdex-mesh/tests/fixtures/sliced/two_plates.gcode.3mf"),
    ),
    (
        "gcode",
        include_bytes!("../../../printdex-mesh/tests/fixtures/sliced/orca.gcode"),
    ),
];

/// Writes the `n`-th sliced file into `model_dir`, named after the model.
fn write_sliced(root: &Path, model_dir: &str, name: &str, n: u64) -> std::io::Result<u64> {
    let (ext, bytes) = SLICED_FIXTURES
        .iter()
        .cycle()
        .nth(usize::try_from(n).unwrap_or(0))
        .copied()
        .unwrap_or(("gcode", b""));
    write(root, &format!("{model_dir}/{name}_PLA_0.2mm.{ext}"), bytes)
}

/// Share of model folders that are project folders (a 3MF), tuned so 3MFs
/// are about 10 % of all parts.
const PROJECT_SHARE: f32 = 0.42;

/// For loose files: 85 % STL, 10 % 3MF, 5 % OBJ. For parts in a model
/// folder (no 3MF allowed): 94 % STL, 6 % OBJ. One in ten upper-case.
fn extension(rng: &mut fastrand::Rng, allow_3mf: bool) -> String {
    let r = rng.f32();
    let ext = if allow_3mf && r < 0.10 {
        "3mf"
    } else if r < 0.94 {
        "stl"
    } else {
        "obj"
    };
    cased(ext, rng)
}

/// `ext`, upper-cased one time in ten.
fn cased(ext: &str, rng: &mut fastrand::Rng) -> String {
    if rng.f32() < 0.1 {
        ext.to_ascii_uppercase()
    } else {
        ext.to_string()
    }
}

fn write_part(root: &Path, rel: &str, ext: &str, rng: &mut fastrand::Rng) -> std::io::Result<u64> {
    match ext.to_ascii_lowercase().as_str() {
        "stl" => write(root, rel, &binary_stl(rng)),
        // An empty zip archive (end-of-central-directory record only).
        "3mf" => write(root, rel, b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0"),
        _ => write(root, rel, b"v 0 0 0\nv 1 0 0\nv 0 1 0\nf 1 2 3\n"),
    }
}

/// A valid binary STL with 1–200 random triangles.
fn binary_stl(rng: &mut fastrand::Rng) -> Vec<u8> {
    let triangles = rng.u32(1..=200);
    let mut out = Vec::with_capacity(84 + 50 * triangles as usize);
    let mut header = [b' '; 80];
    header[..14].copy_from_slice(b"printdex bench");
    out.extend_from_slice(&header);
    out.extend_from_slice(&triangles.to_le_bytes());
    for _ in 0..triangles {
        // normal + 3 vertices
        for _ in 0..12 {
            out.extend_from_slice(&(rng.f32() * 100.0).to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

fn write(root: &Path, rel: &str, bytes: &[u8]) -> std::io::Result<u64> {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::File::create(&path)?.write_all(bytes)?;
    Ok(bytes.len() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_model_count_matches_grouping() {
        let dir = tempfile::tempdir().unwrap();
        let spec = GenSpec {
            parts: 2000,
            seed: 7,
        };
        let report = generate(dir.path(), &spec).unwrap();
        assert_eq!(report.parts, 2000);

        let walked = walk_library(&RealFs, dir.path(), &CancellationToken::new()).unwrap();
        let grouped = group_models(&walked.files).len() as u64;
        assert_eq!(report.models, grouped);
        // 3MFs no longer split model folders into single files.
        assert!(
            grouped as f64 >= 0.9 * report.model_dirs as f64,
            "{grouped} models from {} folders",
            report.model_dirs
        );

        let threemf = walked
            .files
            .iter()
            .filter(|f| f.rel_path.to_ascii_lowercase().ends_with(".3mf"))
            .count() as f64;
        let share = threemf / report.parts as f64;
        assert!((0.06..0.14).contains(&share), "3MF share {share}");

        // Sliced files sit beside models: counted, attached, never parts.
        assert_eq!(report.sliced, report.model_dirs / SLICED_EVERY);
        let sliced = walked
            .files
            .iter()
            .filter(|f| f.rel_path.to_ascii_lowercase().contains("_pla_0.2mm."))
            .count() as u64;
        assert_eq!(sliced, report.sliced);
    }
}
