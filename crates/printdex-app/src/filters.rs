//! Filter chips: what the user picked under "+ Filter", turned into the
//! engine's [`SearchFilter`].

use printdex_core::maintenance::Printer;
use printdex_core::{Material, PrintableFormat, PrinterId, SearchFilter, Volume};

/// One active filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chip {
    /// Models with at least one part in this format. Several format chips
    /// match any of them.
    Format(PrintableFormat),
    /// Single-file models (`false`) or multi-part models (`true`).
    MultiPart(bool),
    /// Models whose material (recipe, else latest attempt; without either,
    /// what a part's 3MF settings or path name) is this one. Several
    /// material chips match any of them.
    Material(MatChip),
    /// Models with a part that fits on this printer's bed: Fits or Partly,
    /// not unmeasured. Several of these match any of them.
    FitsOn(PrinterId),
}

/// The materials the filter menu offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MatChip {
    Pla,
    Petg,
    Abs,
    Asa,
    Tpu,
}

impl MatChip {
    pub fn material(self) -> Material {
        match self {
            MatChip::Pla => Material::Pla,
            MatChip::Petg => Material::Petg,
            MatChip::Abs => Material::Abs,
            MatChip::Asa => Material::Asa,
            MatChip::Tpu => Material::Tpu,
        }
    }
}

/// Every chip the filter menu offers, in menu order.
/// Material is filtered by the pills beside the heading, not here.
pub const MENU: [Chip; 5] = [
    Chip::Format(PrintableFormat::Stl),
    Chip::Format(PrintableFormat::ThreeMf),
    Chip::Format(PrintableFormat::Obj),
    Chip::MultiPart(false),
    Chip::MultiPart(true),
];

/// The build volume of `id` when it counts for fit: not archived, with a
/// volume.
fn fit_volume(printers: &[Printer], id: PrinterId) -> Option<Volume> {
    printers
        .iter()
        .find(|p| p.id == id && !p.archived)
        .and_then(|p| p.build_volume)
}

/// The "Fits on" entries of the filter menu: one per printer that counts.
pub fn fits_menu(printers: &[Printer]) -> Vec<Chip> {
    printers
        .iter()
        .filter(|p| !p.archived && p.build_volume.is_some())
        .map(|p| Chip::FitsOn(p.id))
        .collect()
}

/// Whether `chip` still stands: a "Fits on" chip needs its printer to
/// count (not archived, with a volume).
pub fn is_valid(chip: Chip, printers: &[Printer]) -> bool {
    match chip {
        Chip::FitsOn(id) => fit_volume(printers, id).is_some(),
        _ => true,
    }
}

/// The printers a search's fit is judged against: the ones of its "Fits
/// on" chips; `None` without any (every printer counts).
pub fn fits_scope(filter: &SearchFilter) -> Option<Vec<PrinterId>> {
    (!filter.fits_on.is_empty()).then(|| filter.fits_on.iter().map(|(id, _)| *id).collect())
}

/// Adds `chip`, or removes it when it is already active. The two parts
/// chips exclude each other.
pub fn toggle(chips: &mut Vec<Chip>, chip: Chip) {
    if let Some(i) = chips.iter().position(|c| *c == chip) {
        chips.remove(i);
        return;
    }
    if let Chip::MultiPart(_) = chip {
        chips.retain(|c| !matches!(c, Chip::MultiPart(_)));
    }
    chips.push(chip);
}

/// The engine filter for `chips`. A "Fits on" chip takes its printer's
/// volume from `printers`; one whose printer is gone, archived or lost its
/// volume is left out.
pub fn to_filter(chips: &[Chip], printers: &[Printer]) -> SearchFilter {
    let mut filter = SearchFilter::default();
    for chip in chips {
        match *chip {
            Chip::Format(f) => {
                if !filter.formats.contains(&f) {
                    filter.formats.push(f);
                }
            }
            Chip::MultiPart(m) => filter.multi_part = Some(m),
            Chip::FitsOn(id) => {
                if let Some(vol) = fit_volume(printers, id)
                    && !filter.fits_on.iter().any(|(p, _)| *p == id)
                {
                    filter.fits_on.push((id, vol));
                }
            }
            Chip::Material(m) => {
                let m = m.material();
                if !filter.materials.contains(&m) {
                    filter.materials.push(m);
                }
            }
        }
    }
    filter
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chips_to_filter() {
        let chips = [
            Chip::Format(PrintableFormat::Stl),
            Chip::Format(PrintableFormat::Obj),
            Chip::MultiPart(true),
        ];
        let f = to_filter(&chips, &[]);
        assert_eq!(f.formats, vec![PrintableFormat::Stl, PrintableFormat::Obj]);
        assert_eq!(f.multi_part, Some(true));
        assert!(to_filter(&[], &[]).is_empty());
    }

    #[test]
    fn material_chips_filter_any_of_them() {
        let mut chips = Vec::new();
        toggle(&mut chips, Chip::Material(MatChip::Petg));
        toggle(&mut chips, Chip::Material(MatChip::Pla));
        assert_eq!(
            to_filter(&chips, &[]).materials,
            vec![Material::Petg, Material::Pla]
        );
    }

    #[test]
    fn removing_last_chip_clears_filter() {
        let mut chips = Vec::new();
        toggle(&mut chips, Chip::Format(PrintableFormat::ThreeMf));
        assert!(!to_filter(&chips, &[]).is_empty());
        toggle(&mut chips, Chip::Format(PrintableFormat::ThreeMf));
        assert!(chips.is_empty());
        assert!(to_filter(&chips, &[]).is_empty());
    }

    #[test]
    fn parts_chips_exclude_each_other() {
        let mut chips = vec![Chip::Format(PrintableFormat::Stl)];
        toggle(&mut chips, Chip::MultiPart(false));
        toggle(&mut chips, Chip::MultiPart(true));
        assert_eq!(
            chips,
            vec![Chip::Format(PrintableFormat::Stl), Chip::MultiPart(true)]
        );
    }

    fn printer(volume: Option<[u16; 3]>, archived: bool) -> Printer {
        let mut p = Printer::new("MK4");
        p.build_volume = volume.map(Volume);
        p.archived = archived;
        p
    }

    #[test]
    fn fits_chip_resolves_volume() {
        let p = printer(Some([250, 210, 220]), false);
        let f = to_filter(&[Chip::FitsOn(p.id)], std::slice::from_ref(&p));
        assert_eq!(f.fits_on, vec![(p.id, Volume([250, 210, 220]))]);
        assert!(!f.is_empty());
        assert_eq!(fits_scope(&f), Some(vec![p.id]));
        assert_eq!(fits_scope(&SearchFilter::default()), None);
    }

    #[test]
    fn fits_chip_dropped_for_archived_printer() {
        let archived = printer(Some([250, 210, 220]), true);
        let bare = printer(None, false);
        let chips = [Chip::FitsOn(archived.id), Chip::FitsOn(bare.id)];
        let printers = [archived.clone(), bare.clone()];
        assert!(to_filter(&chips, &printers).fits_on.is_empty());
        assert!(to_filter(&chips, &[]).fits_on.is_empty());
        assert!(!is_valid(chips[0], &printers));
        assert!(!is_valid(chips[1], &printers));
        assert!(fits_menu(&printers).is_empty());
    }

    #[test]
    fn fits_menu_lists_printers_that_count() {
        let a = printer(Some([250, 210, 220]), false);
        let b = printer(Some([180, 180, 180]), false);
        assert_eq!(
            fits_menu(&[a.clone(), b.clone()]),
            vec![Chip::FitsOn(a.id), Chip::FitsOn(b.id)]
        );
    }
}
