//! The fit rule: whether a part fits a printer's build volume. Pure; sizes
//! are millimetres.
//!
//! A part fits when its sorted size is within the printer's sorted volume
//! in every position, which allows any orientation of both.

/// Slack for measuring noise, in mm.
pub(crate) const EPSILON: f32 = 0.01;

/// A printer's build volume in mm (X, Y, Z).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume(pub [u16; 3]);

impl Volume {
    /// The sides, largest first.
    pub fn sorted(&self) -> [f32; 3] {
        let [x, y, z] = self.0;
        printdex_mesh::sorted_size([f32::from(x), f32::from(y), f32::from(z)])
    }
}

/// How well a model fits one printer, or all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FitState {
    Unknown,
    Fits,
    Partly,
    TooBig,
}

/// Whether a part with fit size `fit` (sorted, largest first) fits `vol`.
pub fn part_fits(fit: [f32; 3], vol: &Volume) -> bool {
    let v = vol.sorted();
    fit.iter().zip(v).all(|(f, v)| *f <= v + EPSILON)
}

/// How a model with these parts (`None` = not measured yet) fits `vol`.
pub fn model_state(parts: &[Option<[f32; 3]>], vol: &Volume) -> FitState {
    let (mut fits, mut too_big, mut unknown) = (0, 0, 0);
    for part in parts {
        match part {
            Some(fit) if part_fits(*fit, vol) => fits += 1,
            Some(_) => too_big += 1,
            None => unknown += 1,
        }
    }
    if fits > 0 && too_big > 0 {
        FitState::Partly
    } else if unknown > 0 || fits + too_big == 0 {
        FitState::Unknown
    } else if too_big == 0 {
        FitState::Fits
    } else {
        FitState::TooBig
    }
}

/// The overall state across printers: Fits if any fits, else Partly if any
/// does, else TooBig if all are, else Unknown.
pub fn summary(per_printer: &[FitState]) -> FitState {
    if per_printer.contains(&FitState::Fits) {
        FitState::Fits
    } else if per_printer.contains(&FitState::Partly) {
        FitState::Partly
    } else if !per_printer.is_empty() && per_printer.iter().all(|s| *s == FitState::TooBig) {
        FitState::TooBig
    } else {
        FitState::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BED: Volume = Volume([256, 256, 210]);

    #[test]
    fn part_fits_on_any_side() {
        assert!(part_fits([250.0, 200.0, 10.0], &BED));
        assert!(!part_fits([250.0, 215.0, 215.0], &BED));
    }

    #[test]
    fn part_fits_exact_edge() {
        assert!(part_fits([256.004, 10.0, 10.0], &BED));
        assert!(!part_fits([256.02, 10.0, 10.0], &BED));
    }

    #[test]
    fn model_state_partly() {
        let parts = [Some([10.0; 3]), Some([300.0, 10.0, 10.0])];
        assert_eq!(model_state(&parts, &BED), FitState::Partly);
    }

    #[test]
    fn model_state_unknown_when_unmeasured() {
        assert_eq!(
            model_state(&[Some([10.0; 3]), None], &BED),
            FitState::Unknown
        );
        assert_eq!(model_state(&[], &BED), FitState::Unknown);
    }

    #[test]
    fn model_state_partly_beats_unknown() {
        let parts = [Some([10.0; 3]), Some([300.0, 10.0, 10.0]), None];
        assert_eq!(model_state(&parts, &BED), FitState::Partly);
    }

    #[test]
    fn model_state_fits_and_too_big() {
        assert_eq!(
            model_state(&[Some([10.0; 3]), Some([20.0; 3])], &BED),
            FitState::Fits
        );
        let big = Some([300.0, 10.0, 10.0]);
        assert_eq!(model_state(&[big, big], &BED), FitState::TooBig);
    }

    #[test]
    fn summary_rules() {
        use FitState::*;
        assert_eq!(summary(&[]), Unknown);
        assert_eq!(summary(&[TooBig, Fits, Unknown]), Fits);
        assert_eq!(summary(&[TooBig, Partly, Unknown]), Partly);
        assert_eq!(summary(&[TooBig, TooBig]), TooBig);
        assert_eq!(summary(&[TooBig, Unknown]), Unknown);
    }
}
