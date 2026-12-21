//! Rule-based findings from part facts (spec goal 3): what the Model check
//! panel lists without any AI. Pure.

use serde::{Deserialize, Serialize};

use crate::advice::{PartFacts, Turn};
use crate::fit::{Volume, part_fits};

/// Share of area overhanging past which a part needs supports as it lies.
pub const OVERHANG_SUPPORTS: f32 = 0.15;
/// Bed contact ÷ footprint area below which a part wants a brim.
pub const CONTACT_MIN_SHARE: f32 = 0.05;
/// Height ÷ smaller footprint side past which a part is tall and narrow.
pub const SLENDER: f32 = 4.0;
/// A turn is suggested only when it cuts the overhang share by this much.
pub const ORIENT_GAIN: f32 = 0.05;

/// What a finding is about.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FindingKind {
    /// Overhang share as the file lies.
    NeedsSupports {
        share: f32,
    },
    SmallContact,
    TallNarrow {
        ratio: f32,
    },
    /// A turn that overhangs less, with its overhang share.
    BetterOrientation {
        turn: Turn,
        share: f32,
    },
    /// Printers it doesn't fit, and the scale that fits the largest of
    /// them (`None`: split it).
    TooBig {
        printers: Vec<String>,
        scale_pct: Option<u16>,
    },
    NotMeasured,
}

/// One finding about one part (by file name).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub part: String,
    pub kind: FindingKind,
}

/// Largest whole-percent uniform scale (below 100) at which `fit` (sorted,
/// largest first) fits `vol`; `None` when it fits already.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 1..=99 before the cast"
)]
pub fn scale_to_fit(fit: [f32; 3], vol: &Volume) -> Option<u16> {
    if part_fits(fit, vol) {
        return None;
    }
    let v = vol.sorted();
    let s = fit
        .iter()
        .zip(v)
        .filter(|(f, _)| **f > 0.0)
        .map(|(f, v)| f64::from(v) / f64::from(*f))
        .fold(1.0_f64, f64::min);
    Some((s * 100.0 + 1e-6).floor().clamp(1.0, 99.0) as u16)
}

/// Findings for `parts` (file name, facts) against `printers` (name,
/// build volume when known).
pub fn findings(
    parts: &[(String, Option<PartFacts>)],
    printers: &[(String, Option<Volume>)],
) -> Vec<Finding> {
    let mut out = Vec::new();
    for (name, facts) in parts {
        let mut push = |kind| {
            out.push(Finding {
                part: name.clone(),
                kind,
            });
        };
        let Some(f) = facts else {
            push(FindingKind::NotMeasured);
            continue;
        };
        if f.as_is.overhang_share > OVERHANG_SUPPORTS {
            push(FindingKind::NeedsSupports {
                share: f.as_is.overhang_share,
            });
        }
        if f.best.turn != f.as_is.turn
            && f.as_is.overhang_share - f.best.overhang_share >= ORIENT_GAIN
        {
            push(FindingKind::BetterOrientation {
                turn: f.best.turn,
                share: f.best.overhang_share,
            });
        }
        let footprint = f.size_mm[0] * f.size_mm[1];
        if footprint > 0.0 && f.as_is.contact_mm2 / footprint < CONTACT_MIN_SHARE {
            push(FindingKind::SmallContact);
        }
        if f.slenderness > SLENDER {
            push(FindingKind::TallNarrow {
                ratio: f.slenderness,
            });
        }
        let fit = printdex_mesh::sorted_size(f.size_mm);
        let too_small: Vec<(&String, &Volume)> = printers
            .iter()
            .filter_map(|(n, v)| v.as_ref().map(|v| (n, v)))
            .filter(|(_, v)| !part_fits(fit, v))
            .collect();
        if !too_small.is_empty() {
            let largest = too_small
                .iter()
                .max_by_key(|(_, v)| v.0.iter().map(|s| u64::from(*s)).product::<u64>())
                .map(|(_, v)| **v);
            push(FindingKind::TooBig {
                printers: too_small.iter().map(|(n, _)| (*n).clone()).collect(),
                scale_pct: largest.and_then(|v| scale_to_fit(fit, &v)),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advice::facts::tests::{add_box, box_mesh};
    use crate::advice::{Axis, facts_of};

    fn kinds(f: &[Finding]) -> Vec<&FindingKind> {
        f.iter().map(|f| &f.kind).collect()
    }

    fn one(name: &str, facts: PartFacts) -> Vec<(String, Option<PartFacts>)> {
        vec![(name.to_owned(), Some(facts))]
    }

    fn t_shape() -> PartFacts {
        let mut m = box_mesh([25.0, 0.0, 0.0], [35.0, 10.0, 30.0]);
        add_box(&mut m, [0.0, 0.0, 30.0], [60.0, 10.0, 35.0]);
        facts_of(&m).unwrap()
    }

    #[test]
    fn overhang_over_threshold_needs_supports() {
        let f = findings(&one("t.stl", t_shape()), &[]);
        assert!(
            kinds(&f)
                .iter()
                .any(|k| matches!(k, FindingKind::NeedsSupports { .. })),
            "{f:?}"
        );
    }

    #[test]
    fn small_contact_flags_brim() {
        // A 40×40 slab balanced on a 1×1 post.
        let mut m = box_mesh([19.5, 19.5, 0.0], [20.5, 20.5, 10.0]);
        add_box(&mut m, [0.0, 0.0, 10.0], [40.0, 40.0, 12.0]);
        let mut facts = facts_of(&m).unwrap();
        facts.best = facts.as_is; // only contact matters here
        let f = findings(&one("s.stl", facts), &[]);
        assert!(kinds(&f).contains(&&FindingKind::SmallContact), "{f:?}");
    }

    #[test]
    fn pin_is_tall_narrow() {
        let f = findings(
            &one(
                "pin.stl",
                facts_of(&box_mesh([0.0; 3], [5.0, 5.0, 60.0])).unwrap(),
            ),
            &[],
        );
        assert!(
            kinds(&f)
                .iter()
                .any(|k| matches!(k, FindingKind::TallNarrow { .. })),
            "{f:?}"
        );
    }

    #[test]
    fn turn_suggested_when_it_helps() {
        let f = findings(&one("t.stl", t_shape()), &[]);
        assert!(
            kinds(&f)
                .iter()
                .any(|k| matches!(k, FindingKind::BetterOrientation { .. })),
            "{f:?}"
        );
    }

    #[test]
    fn turn_only_when_it_helps() {
        let mut facts = facts_of(&box_mesh([0.0; 3], [20.0; 3])).unwrap();
        facts.as_is.overhang_share = 0.10;
        facts.best.overhang_share = 0.06;
        facts.best.turn = Turn {
            axis: Axis::X,
            degrees: 90,
        };
        let f = findings(&one("c.stl", facts), &[]);
        assert!(
            !kinds(&f)
                .iter()
                .any(|k| matches!(k, FindingKind::BetterOrientation { .. })),
            "{f:?}"
        );
    }

    #[test]
    fn scale_to_fit_250_part_on_180_bed_is_72() {
        assert_eq!(
            scale_to_fit([250.0, 100.0, 50.0], &Volume([180, 180, 180])),
            Some(72)
        );
    }

    #[test]
    fn fits_already_is_none() {
        assert_eq!(
            scale_to_fit([100.0, 50.0, 20.0], &Volume([180, 180, 180])),
            None
        );
    }

    #[test]
    fn too_big_names_printers_and_scale() {
        let facts = facts_of(&box_mesh([0.0; 3], [250.0, 100.0, 50.0])).unwrap();
        let printers = vec![
            ("Mini".to_owned(), Some(Volume([180, 180, 180]))),
            ("Big".to_owned(), Some(Volume([300, 300, 300]))),
            ("Unknown".to_owned(), None),
        ];
        let f = findings(&one("b.stl", facts), &printers);
        assert!(
            kinds(&f).contains(&&FindingKind::TooBig {
                printers: vec!["Mini".to_owned()],
                scale_pct: Some(72)
            }),
            "{f:?}"
        );
    }

    #[test]
    fn unmeasured_part_reported() {
        let f = findings(&[("x.stl".to_owned(), None)], &[]);
        assert_eq!(
            f,
            vec![Finding {
                part: "x.stl".to_owned(),
                kind: FindingKind::NotMeasured
            }]
        );
    }
}
