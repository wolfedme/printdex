//! The filament drawer: filaments (products), spools and what happened to
//! them (filament spools design §5, §7).
//!
//! How much is left on a spool is never stored. It is the latest weigh-in
//! (or the spool's net grams when it was never weighed) minus everything
//! used after it, so a weigh-in fixes drift without rewriting history.

use crate::error::{CoreError, Result};
use crate::ids::{AttemptId, FilamentId, SpoolEventId, SpoolId};
use crate::model_data::Material;

/// Longest brand, name or location, in characters.
pub const FILAMENT_TEXT_MAX_CHARS: usize = 80;
/// Heaviest spool Printdex accepts, in grams.
pub const MAX_SPOOL_G: u32 = 100_000;
/// Default net filament on a new spool.
pub const DEFAULT_NET_G: u32 = 1000;
/// Default diameter.
pub const DEFAULT_DIAMETER_MM: f32 = 1.75;

/// When a filament counts as "to reorder". Off unless the user sets one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StockRule {
    /// Total grams left on its spools is under this.
    Grams(u32),
    /// Fewer than this many unopened spools.
    Spares(u32),
}

impl StockRule {
    pub fn kind(&self) -> &'static str {
        match self {
            StockRule::Grams(_) => "grams",
            StockRule::Spares(_) => "spares",
        }
    }

    pub fn value(&self) -> u32 {
        match self {
            StockRule::Grams(n) | StockRule::Spares(n) => *n,
        }
    }

    pub fn from_parts(kind: Option<&str>, value: Option<i64>) -> Option<StockRule> {
        let v = u32::try_from(value?).ok()?;
        match kind? {
            "grams" => Some(StockRule::Grams(v)),
            "spares" => Some(StockRule::Spares(v)),
            _ => None,
        }
    }
}

/// A filament you can buy again, such as "Prusament PETG Galaxy Black".
#[derive(Clone, Debug, PartialEq)]
pub struct Filament {
    pub id: FilamentId,
    pub brand: String,
    /// Colour or product name ("Galaxy Black").
    pub name: String,
    pub material: Material,
    /// sRGB colour for the swatch.
    pub color: Option<[u8; 3]>,
    pub diameter_mm: f32,
    /// Filament on a new spool, copied to each new spool.
    pub net_g: u32,
    /// Weight of the empty spool, copied to each new spool.
    pub tare_g: Option<u32>,
    pub notes: String,
    pub rule: Option<StockRule>,
    pub archived: bool,
    pub updated_at: i64,
}

impl Filament {
    /// A new filament with the defaults filled in.
    pub fn new(material: Material) -> Filament {
        Filament {
            id: FilamentId::new(),
            brand: String::new(),
            name: String::new(),
            material,
            color: None,
            diameter_mm: DEFAULT_DIAMETER_MM,
            net_g: DEFAULT_NET_G,
            tare_g: None,
            notes: String::new(),
            rule: None,
            archived: false,
            updated_at: 0,
        }
    }

    /// "Prusament PETG Galaxy Black": brand, material, name; blanks skipped.
    pub fn display_name(&self) -> String {
        [self.brand.trim(), self.material.label(), self.name.trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    pub fn validate(&self) -> Result<()> {
        for (what, s) in [("brand", &self.brand), ("name", &self.name)] {
            if s.chars().count() > FILAMENT_TEXT_MAX_CHARS {
                return Err(CoreError::FilamentValueInvalid(what));
            }
        }
        if self.net_g == 0 || self.net_g > MAX_SPOOL_G {
            return Err(CoreError::FilamentValueInvalid("net weight"));
        }
        if self.tare_g.is_some_and(|t| t > MAX_SPOOL_G) {
            return Err(CoreError::FilamentValueInvalid("spool weight"));
        }
        if !(0.5..=5.0).contains(&self.diameter_mm) {
            return Err(CoreError::FilamentValueInvalid("diameter"));
        }
        Ok(())
    }
}

/// One physical spool.
#[derive(Clone, Debug, PartialEq)]
pub struct Spool {
    pub id: SpoolId,
    pub filament: FilamentId,
    /// "#12", to write on the spool.
    pub number: u32,
    /// Filament on it when new.
    pub net_g: u32,
    /// Weight of the empty spool, for weighing on a scale.
    pub tare_g: Option<u32>,
    /// Where it is ("drawer", "dry box"), free text.
    pub location: String,
    pub added_at: i64,
    /// Started: set by its first use or by hand. Unopened spools count as
    /// spares for a [`StockRule::Spares`] rule.
    pub opened: bool,
    pub last_dried: Option<i64>,
    /// Set when it ran out; such spools leave totals and rules.
    pub used_up_at: Option<i64>,
    pub updated_at: i64,
}

impl Spool {
    pub fn validate(&self) -> Result<()> {
        if self.location.chars().count() > FILAMENT_TEXT_MAX_CHARS {
            return Err(CoreError::FilamentValueInvalid("location"));
        }
        if self.net_g == 0 || self.net_g > MAX_SPOOL_G {
            return Err(CoreError::FilamentValueInvalid("net weight"));
        }
        if self.tare_g.is_some_and(|t| t > MAX_SPOOL_G) {
            return Err(CoreError::FilamentValueInvalid("spool weight"));
        }
        Ok(())
    }
}

/// "#12".
pub fn format_spool_number(n: u32) -> String {
    format!("#{n}")
}

/// What happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    /// Weighed: this many grams of filament were left.
    WeighIn {
        remaining_g: u32,
    },
    /// A logged print used this much.
    Used {
        grams: u32,
        attempt: AttemptId,
    },
    /// Used without a print (positive) or given back (negative).
    Adjust {
        grams: i32,
    },
    Dried,
}

impl EventKind {
    pub fn key(&self) -> &'static str {
        match self {
            EventKind::WeighIn { .. } => "weigh_in",
            EventKind::Used { .. } => "used",
            EventKind::Adjust { .. } => "adjust",
            EventKind::Dried => "dried",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SpoolEvent {
    pub id: SpoolEventId,
    pub spool: SpoolId,
    /// When it physically happened (a print's `printed_at`), unix ms.
    pub at: i64,
    pub kind: EventKind,
    pub note: String,
    pub updated_at: i64,
}

/// Grams a print used from one spool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpoolUse {
    pub spool: SpoolId,
    pub grams: u32,
}

/// The id of the `used` event for this attempt and spool, the same on every
/// install so sync can match it.
pub fn use_event_id(attempt: AttemptId, spool: SpoolId) -> SpoolEventId {
    let mut bytes = [0u8; 32];
    bytes[..16].copy_from_slice(attempt.0.as_bytes());
    bytes[16..].copy_from_slice(spool.0.as_bytes());
    let h = xxhash_rust::xxh3::xxh3_128(&bytes).to_le_bytes();
    SpoolEventId(uuid::Builder::from_custom_bytes(h).into_uuid())
}

/// Grams left on a spool with `net_g` when new, given its events in any
/// order. "After" means a later `at`; at the same instant a weigh-in counts
/// as after a use, since the scale already saw it.
pub fn remaining(net_g: u32, events: &[SpoolEvent]) -> u32 {
    // Rank: uses before weigh-ins at the same instant.
    fn rank(k: &EventKind) -> u8 {
        match k {
            EventKind::WeighIn { .. } => 1,
            _ => 0,
        }
    }
    let base = events
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::WeighIn { remaining_g } => Some((e.at, remaining_g)),
            _ => None,
        })
        .max_by_key(|(at, _)| *at);
    let (from, start) = match base {
        Some((at, g)) => (Some(at), i64::from(g)),
        None => (None, i64::from(net_g)),
    };
    let used: i64 = events
        .iter()
        .filter(|e| match from {
            None => true,
            Some(at) => (e.at, rank(&e.kind)) > (at, 1),
        })
        .map(|e| match e.kind {
            EventKind::Used { grams, .. } => i64::from(grams),
            EventKind::Adjust { grams } => i64::from(grams),
            _ => 0,
        })
        .sum();
    u32::try_from((start - used).clamp(0, i64::from(u32::MAX))).unwrap_or(0)
}

/// Whether a filament with `rule` and these spools (with grams left) is
/// "to reorder". Used-up spools don't count.
pub fn is_low(rule: Option<StockRule>, spools: &[(Spool, u32)]) -> bool {
    let on_hand = spools.iter().filter(|(s, _)| s.used_up_at.is_none());
    match rule {
        None => false,
        Some(StockRule::Grams(n)) => {
            on_hand.map(|(_, g)| u64::from(*g)).sum::<u64>() < u64::from(n)
        }
        Some(StockRule::Spares(n)) => {
            let spares = on_hand.filter(|(s, _)| !s.opened).count();
            u32::try_from(spares).unwrap_or(u32::MAX) < n
        }
    }
}

/// Parses `#rrggbb` (or `rrggbb`, `#rgb`, Bambu's `#rrggbbaa`).
pub fn parse_color(s: &str) -> Option<[u8; 3]> {
    let h = s.trim().trim_start_matches('#');
    let byte = |i: usize| u8::from_str_radix(h.get(i..i + 2)?, 16).ok();
    match h.len() {
        6 | 8 => Some([byte(0)?, byte(2)?, byte(4)?]),
        3 => {
            let n = |i: usize| {
                let v = u8::from_str_radix(h.get(i..=i)?, 16).ok()?;
                Some(v * 17)
            };
            Some([n(0)?, n(1)?, n(2)?])
        }
        _ => None,
    }
}

pub fn format_color(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// Rough distance between two colours (0 same, ~442 black to white).
pub fn color_distance(a: [u8; 3], b: [u8; 3]) -> f32 {
    let [ar, ag, ab] = a.map(f32::from);
    let [br, bg, bb] = b.map(f32::from);
    // Weighted for how the eye sees it ("redmean" approximation).
    let r = (ar + br) / 2.0;
    ((2.0 + r / 256.0) * (ar - br).powi(2)
        + 4.0 * (ag - bg).powi(2)
        + (2.0 + (255.0 - r) / 256.0) * (ab - bb).powi(2))
    .sqrt()
        / 3.0
}

/// A spool with how much is left.
#[derive(Clone, Debug, PartialEq)]
pub struct SpoolView {
    pub spool: Spool,
    pub remaining_g: u32,
}

/// A filament with its spools (used-up ones last) and totals.
#[derive(Clone, Debug, PartialEq)]
pub struct FilamentView {
    pub filament: Filament,
    pub spools: Vec<SpoolView>,
    /// Grams left over spools not used up.
    pub total_g: u64,
    /// Its stock rule says to reorder.
    pub low: bool,
}

impl FilamentView {
    pub fn build(filament: Filament, spools: Vec<SpoolView>) -> FilamentView {
        let pairs: Vec<(Spool, u32)> = spools
            .iter()
            .map(|s| (s.spool.clone(), s.remaining_g))
            .collect();
        let low = !filament.archived && is_low(filament.rule, &pairs);
        let total_g = spools
            .iter()
            .filter(|s| s.spool.used_up_at.is_none())
            .map(|s| u64::from(s.remaining_g))
            .sum();
        let mut spools = spools;
        spools.sort_by_key(|s| (s.spool.used_up_at.is_some(), s.spool.number));
        FilamentView {
            filament,
            spools,
            total_g,
            low,
        }
    }

    /// Spools still on hand.
    pub fn on_hand(&self) -> impl Iterator<Item = &SpoolView> {
        self.spools.iter().filter(|s| s.spool.used_up_at.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(at: i64, kind: EventKind) -> SpoolEvent {
        SpoolEvent {
            id: SpoolEventId::new(),
            spool: SpoolId(uuid::Uuid::from_u128(1)),
            at,
            kind,
            note: String::new(),
            updated_at: at,
        }
    }

    fn used(at: i64, grams: u32) -> SpoolEvent {
        ev(
            at,
            EventKind::Used {
                grams,
                attempt: AttemptId::new(),
            },
        )
    }

    fn weigh(at: i64, g: u32) -> SpoolEvent {
        ev(at, EventKind::WeighIn { remaining_g: g })
    }

    fn spool(opened: bool, used_up: bool) -> Spool {
        Spool {
            id: SpoolId::new(),
            filament: FilamentId::new(),
            number: 1,
            net_g: 1000,
            tare_g: None,
            location: String::new(),
            added_at: 0,
            opened,
            last_dried: None,
            used_up_at: used_up.then_some(1),
            updated_at: 0,
        }
    }

    #[test]
    fn remaining_new_spool_is_net() {
        assert_eq!(remaining(1000, &[]), 1000);
        assert_eq!(remaining(1000, &[ev(5, EventKind::Dried)]), 1000);
    }

    #[test]
    fn remaining_subtracts_uses() {
        let e = [
            used(1, 120),
            used(2, 80),
            ev(3, EventKind::Adjust { grams: 50 }),
        ];
        assert_eq!(remaining(1000, &e), 750);
        let back = [used(1, 120), ev(3, EventKind::Adjust { grams: -20 })];
        assert_eq!(remaining(1000, &back), 900);
    }

    #[test]
    fn weigh_in_resets() {
        let e = [used(1, 300), weigh(2, 640), used(3, 40)];
        assert_eq!(remaining(1000, &e), 600);
    }

    #[test]
    fn use_before_weigh_in_ignored() {
        // Logged after the weigh-in, but printed before it: the scale saw it.
        let e = [weigh(10, 640), used(5, 200)];
        assert_eq!(remaining(1000, &e), 640);
    }

    #[test]
    fn latest_weigh_in_wins() {
        let e = [weigh(20, 500), weigh(10, 640)];
        assert_eq!(remaining(1000, &e), 500);
    }

    #[test]
    fn tie_weigh_in_wins() {
        let e = [used(10, 200), weigh(10, 640)];
        assert_eq!(remaining(1000, &e), 640);
    }

    #[test]
    fn floors_at_zero() {
        assert_eq!(remaining(100, &[used(1, 250)]), 0);
    }

    #[test]
    fn grams_rule_low_under_threshold() {
        let s = [(spool(true, false), 120), (spool(true, false), 100)];
        assert!(is_low(Some(StockRule::Grams(300)), &s));
        assert!(!is_low(Some(StockRule::Grams(200)), &s));
        assert!(!is_low(None, &s));
    }

    #[test]
    fn spares_rule_counts_unopened_only() {
        let s = [(spool(true, false), 600), (spool(false, false), 1000)];
        assert!(!is_low(Some(StockRule::Spares(1)), &s));
        assert!(is_low(Some(StockRule::Spares(2)), &s));
    }

    #[test]
    fn used_up_spools_ignored() {
        let s = [(spool(false, true), 1000)];
        assert!(is_low(Some(StockRule::Spares(1)), &s));
        assert!(is_low(Some(StockRule::Grams(10)), &s));
    }

    #[test]
    fn use_event_id_is_stable() {
        let a = AttemptId(uuid::Uuid::from_u128(7));
        let s = SpoolId(uuid::Uuid::from_u128(9));
        assert_eq!(use_event_id(a, s), use_event_id(a, s));
        assert_ne!(
            use_event_id(a, s),
            use_event_id(a, SpoolId(uuid::Uuid::from_u128(10)))
        );
    }

    #[test]
    fn colors_parse() {
        assert_eq!(parse_color("#2BB3B9"), Some([0x2b, 0xb3, 0xb9]));
        assert_eq!(parse_color("2bb3b9ff"), Some([0x2b, 0xb3, 0xb9]));
        assert_eq!(parse_color("#fff"), Some([255, 255, 255]));
        assert_eq!(parse_color("nope"), None);
        assert_eq!(format_color([0x2b, 0xb3, 0xb9]), "#2bb3b9");
        assert!(color_distance([0, 0, 0], [5, 5, 5]) < 10.0);
        assert!(color_distance([0, 0, 0], [255, 255, 255]) > 200.0);
    }

    #[test]
    fn display_name_skips_blanks() {
        let mut f = Filament::new(Material::Petg);
        f.brand = "Prusament".into();
        f.name = "Galaxy Black".into();
        assert_eq!(f.display_name(), "Prusament PETG Galaxy Black");
        f.brand.clear();
        assert_eq!(f.display_name(), "PETG Galaxy Black");
    }
}
