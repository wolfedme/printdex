//! Printer maintenance: printers, their jobs, and when a job comes due
//! (printer maintenance design §5, §6).
//!
//! How much a printer has printed is never stored. It is the latest reading
//! of the printer's own hour counter (else zero) plus every logged print on
//! that printer after the reading, so a reading fixes drift without
//! rewriting history. Prints without a duration count as the printer's
//! typical print, and totals that include such guesses say so.

pub mod presets;

use crate::error::{CoreError, Result};
use crate::fit::Volume;
use crate::ids::{DoneId, JobId, PrinterId, ReadingId};

/// Longest printer name or job title, in characters.
pub const NAME_MAX_CHARS: usize = 80;
/// Longest how-to or note, in characters.
pub const TEXT_MAX_CHARS: usize = 2000;
/// Longest interval Printdex accepts: 100,000 hours, days or grams.
pub const MAX_INTERVAL: u32 = 100_000;
/// Longest build volume side Printdex accepts, in mm.
pub const BUILD_SIDE_MAX: u16 = 2000;
/// What a print without a duration counts as when the printer has no print
/// with one: two hours.
pub const FALLBACK_PRINT_MIN: u32 = 120;
/// A job is "soon" from this share of its interval.
pub const SOON_FRACTION: f64 = 0.85;
/// A job with a days interval is "soon" with fewer days than this left.
pub const SOON_DAYS: i64 = 3;

const DAY_MS: i64 = 86_400_000;

/// A printer you own.
#[derive(Clone, Debug, PartialEq)]
pub struct Printer {
    pub id: PrinterId,
    /// As typed in Log a print ("MK4"). Unique, ignoring case.
    pub name: String,
    /// Preset key ("prusa-mk4"), when it has one.
    pub model: Option<String>,
    pub notes: String,
    pub added_at: i64,
    /// Revision of the preset its jobs were copied from.
    pub preset_revision: Option<u32>,
    pub archived: bool,
    /// What fits on the bed, in mm; `None` until known.
    pub build_volume: Option<Volume>,
    pub updated_at: i64,
}

impl Printer {
    pub fn new(name: &str) -> Printer {
        Printer {
            id: PrinterId::new(),
            name: name.trim().to_owned(),
            model: None,
            notes: String::new(),
            added_at: 0,
            preset_revision: None,
            archived: false,
            build_volume: None,
            updated_at: 0,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() || self.name.chars().count() > NAME_MAX_CHARS {
            return Err(CoreError::PrinterValueInvalid("name"));
        }
        if self.notes.chars().count() > TEXT_MAX_CHARS {
            return Err(CoreError::TextTooLong);
        }
        if self
            .build_volume
            .is_some_and(|v| v.0.iter().any(|s| *s == 0 || *s > BUILD_SIDE_MAX))
        {
            return Err(CoreError::PrinterValueInvalid("build_volume"));
        }
        Ok(())
    }
}

/// When a job comes due; any interval set counts, whichever comes first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Intervals {
    pub hours: Option<u32>,
    pub days: Option<u32>,
    pub grams: Option<u32>,
}

impl Intervals {
    pub fn is_empty(&self) -> bool {
        self.hours.is_none() && self.days.is_none() && self.grams.is_none()
    }
}

/// A maintenance job on one printer.
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: JobId,
    pub printer: PrinterId,
    pub title: String,
    pub how_to: String,
    /// The maker's guide it comes from.
    pub source_url: Option<String>,
    pub every: Intervals,
    /// No schedule: listed under "When needed", never due.
    pub as_needed: bool,
    pub position: i64,
    /// The preset job it was copied from ("lube-rails").
    pub preset_job: Option<String>,
    /// When it starts counting while never done.
    pub since: i64,
    pub updated_at: i64,
}

impl Job {
    pub fn new(printer: PrinterId, title: &str, since: i64) -> Job {
        Job {
            id: JobId::new(),
            printer,
            title: title.trim().to_owned(),
            how_to: String::new(),
            source_url: None,
            every: Intervals::default(),
            as_needed: false,
            position: 0,
            preset_job: None,
            since,
            updated_at: 0,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.title.trim().is_empty() || self.title.chars().count() > NAME_MAX_CHARS {
            return Err(CoreError::PrinterValueInvalid("job title"));
        }
        if self.how_to.chars().count() > TEXT_MAX_CHARS {
            return Err(CoreError::TextTooLong);
        }
        for v in [self.every.hours, self.every.days, self.every.grams]
            .into_iter()
            .flatten()
        {
            if v == 0 || v > MAX_INTERVAL {
                return Err(CoreError::PrinterValueInvalid("interval"));
            }
        }
        if let Some(u) = &self.source_url {
            let u = u.trim();
            if !(u.starts_with("http://") || u.starts_with("https://")) {
                return Err(CoreError::SourceInvalid);
            }
        }
        Ok(())
    }

    /// Whether it ever comes due.
    pub fn scheduled(&self) -> bool {
        !self.as_needed && !self.every.is_empty()
    }
}

/// One time a job was done.
#[derive(Clone, Debug, PartialEq)]
pub struct Done {
    pub id: DoneId,
    pub job: JobId,
    pub at: i64,
    pub note: String,
    pub updated_at: i64,
}

/// A reading of the printer's own hour counter.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub id: ReadingId,
    pub printer: PrinterId,
    pub at: i64,
    /// Print time the printer showed, in minutes.
    pub minutes: u64,
    pub updated_at: i64,
}

/// A logged print, as far as maintenance cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PrintUse {
    /// `printed_at`, unix ms.
    pub at: i64,
    pub minutes: Option<u32>,
    /// Filament it used, when known.
    pub grams: Option<u32>,
}

/// How much a printer printed in a stretch of time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub minutes: u64,
    pub grams: u64,
    /// Prints in it without a duration, counted as typical prints.
    pub estimated: u32,
    /// Prints in it whose filament isn't known (counted as nothing).
    pub grams_unknown: u32,
    pub prints: u32,
}

impl Usage {
    pub fn hours(&self) -> f64 {
        self.minutes as f64 / 60.0
    }
}

/// The key a printer name is matched by: trimmed, inner whitespace
/// collapsed, lower case.
pub fn name_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// What a print without a duration counts as on this printer: the median
/// of its prints that have one, else [`FALLBACK_PRINT_MIN`].
pub fn typical_minutes(prints: &[PrintUse]) -> u32 {
    let mut known: Vec<u32> = prints.iter().filter_map(|p| p.minutes).collect();
    if known.is_empty() {
        return FALLBACK_PRINT_MIN;
    }
    known.sort_unstable();
    let mid = known.len() / 2;
    let upper = known.get(mid).copied().unwrap_or(FALLBACK_PRINT_MIN);
    match mid.checked_sub(1).and_then(|i| known.get(i)) {
        Some(lower) if known.len().is_multiple_of(2) => (lower + upper) / 2,
        _ => upper,
    }
}

/// Counter minutes at `t`: the latest reading at or before `t` (else 0 at
/// the beginning of time) plus prints after it, and the prints counted.
fn odometer(prints: &[PrintUse], readings: &[Reading], typical: u32, t: i64) -> (u64, i64) {
    let base = readings.iter().filter(|r| r.at <= t).max_by_key(|r| r.at);
    let (start_min, start_at) = base.map_or((0, i64::MIN), |r| (r.minutes, r.at));
    let printed: u64 = prints
        .iter()
        .filter(|p| p.at > start_at && p.at <= t)
        .map(|p| u64::from(p.minutes.unwrap_or(typical)))
        .sum();
    (start_min + printed, start_at)
}

/// How much was printed after `from` up to and including `to`.
///
/// Hours follow the counter: a reading in between replaces what the log
/// says before it. Filament is the sum over the prints in the stretch.
pub fn usage_between(prints: &[PrintUse], readings: &[Reading], from: i64, to: i64) -> Usage {
    let typical = typical_minutes(prints);
    let (end, end_base) = odometer(prints, readings, typical, to);
    let (start, _) = odometer(prints, readings, typical, from);
    let mut u = Usage {
        minutes: end.saturating_sub(start),
        ..Usage::default()
    };
    for p in prints.iter().filter(|p| p.at > from && p.at <= to) {
        u.prints += 1;
        match p.grams {
            Some(g) => u.grams += u64::from(g),
            None => u.grams_unknown += 1,
        }
        // Only prints the hours actually came from can be guesses.
        if p.minutes.is_none() && p.at > end_base {
            u.estimated += 1;
        }
    }
    u
}

/// Where a job stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Due,
    Soon,
    Ok,
    /// No schedule.
    WhenNeeded,
}

/// What is left until the job is due, for its nearest interval. Negative
/// when it is overdue by that much.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Left {
    /// Print minutes.
    Minutes(i64),
    /// Milliseconds of calendar time.
    Time(i64),
    Grams(i64),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct JobStatus {
    pub state: State,
    /// The largest share of any interval used, 0 to well over 1.
    pub progress: f64,
    pub left: Option<Left>,
    /// When the current period started: last done, or the job's `since`.
    pub period_start: i64,
}

/// Where `job` stands at `now`, given what was printed since `period_start`
/// (its last done record, or its `since`).
pub fn job_status(job: &Job, period_start: i64, used: &Usage, now: i64) -> JobStatus {
    if !job.scheduled() {
        return JobStatus {
            state: State::WhenNeeded,
            progress: 0.0,
            left: None,
            period_start,
        };
    }
    let mut best: Option<(f64, Left)> = None;
    let mut consider = |fraction: f64, left: Left| {
        if best.is_none_or(|(f, _)| fraction > f) {
            best = Some((fraction, left));
        }
    };
    if let Some(h) = job.every.hours {
        let need = i64::from(h) * 60;
        let used = i64::try_from(used.minutes).unwrap_or(i64::MAX);
        consider(used as f64 / need as f64, Left::Minutes(need - used));
    }
    let elapsed = now.saturating_sub(period_start).max(0);
    if let Some(d) = job.every.days {
        let need = i64::from(d) * DAY_MS;
        consider(elapsed as f64 / need as f64, Left::Time(need - elapsed));
    }
    if let Some(g) = job.every.grams {
        let need = i64::from(g);
        let used = i64::try_from(used.grams).unwrap_or(i64::MAX);
        consider(used as f64 / need as f64, Left::Grams(need - used));
    }
    let (progress, left) = best.unwrap_or((0.0, Left::Minutes(0)));
    let days_short = job
        .every
        .days
        .is_some_and(|d| i64::from(d) * DAY_MS - elapsed < SOON_DAYS * DAY_MS);
    let state = if progress >= 1.0 {
        State::Due
    } else if progress >= SOON_FRACTION || days_short {
        State::Soon
    } else {
        State::Ok
    };
    JobStatus {
        state,
        progress,
        left: Some(left),
        period_start,
    }
}

/// When the current period of `job` started: its latest done record, or
/// its `since` when never done.
pub fn period_start(job: &Job, done: &[Done]) -> i64 {
    done.iter()
        .filter(|d| d.job == job.id)
        .map(|d| d.at)
        .max()
        .unwrap_or(job.since)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = 3_600_000;

    fn p(at: i64, minutes: Option<u32>) -> PrintUse {
        PrintUse {
            at,
            minutes,
            grams: None,
        }
    }

    fn reading(at: i64, minutes: u64) -> Reading {
        Reading {
            id: ReadingId::new(),
            printer: PrinterId(uuid::Uuid::nil()),
            at,
            minutes,
            updated_at: 0,
        }
    }

    fn job(hours: Option<u32>, days: Option<u32>, grams: Option<u32>) -> Job {
        let mut j = Job::new(PrinterId(uuid::Uuid::nil()), "Lube rails", 0);
        j.every = Intervals { hours, days, grams };
        j
    }

    #[test]
    fn names_match_ignoring_case_and_spacing() {
        assert_eq!(name_key("  Prusa   MK4 "), "prusa mk4");
        assert_eq!(name_key("MK4"), name_key("mk4"));
    }

    #[test]
    fn typical_is_the_median_or_two_hours() {
        assert_eq!(typical_minutes(&[]), FALLBACK_PRINT_MIN);
        assert_eq!(typical_minutes(&[p(1, None)]), FALLBACK_PRINT_MIN);
        assert_eq!(
            typical_minutes(&[p(1, Some(30)), p(2, Some(90)), p(3, Some(600))]),
            90
        );
        assert_eq!(typical_minutes(&[p(1, Some(30)), p(2, Some(90))]), 60);
    }

    #[test]
    fn usage_sums_prints_and_flags_guesses() {
        let prints = [p(H, Some(60)), p(2 * H, None), p(3 * H, Some(180))];
        let u = usage_between(&prints, &[], 0, 10 * H);
        // The guess is the median of 60 and 180.
        assert_eq!(u.minutes, 60 + 120 + 180);
        assert_eq!(u.estimated, 1);
        assert_eq!(u.prints, 3);
        let later = usage_between(&prints, &[], 2 * H, 10 * H);
        assert_eq!(later.minutes, 180);
        assert_eq!(later.estimated, 0);
    }

    #[test]
    fn a_reading_replaces_what_came_before_it() {
        let prints = [p(H, Some(600)), p(5 * H, Some(60))];
        // Counter read at 3 h: 1,000 h on the clock.
        let readings = [reading(3 * H, 60_000)];
        let total = usage_between(&prints, &readings, i64::MIN, 10 * H);
        assert_eq!(total.minutes, 60_000 + 60);
        // Across the reading: from 2 h (600 min on the log) to 10 h.
        let span = usage_between(&prints, &readings, 2 * H, 10 * H);
        assert_eq!(span.minutes, 60_060 - 600);
        // A print logged late, before the reading, changes nothing after it.
        let late = [p(H, Some(600)), p(2 * H, Some(300)), p(5 * H, Some(60))];
        let after = usage_between(&late, &readings, 4 * H, 10 * H);
        assert_eq!(after.minutes, 60);
    }

    #[test]
    fn grams_sum_and_unknowns_are_counted() {
        let prints = [
            PrintUse {
                at: H,
                minutes: Some(60),
                grams: Some(40),
            },
            PrintUse {
                at: 2 * H,
                minutes: Some(60),
                grams: None,
            },
        ];
        let u = usage_between(&prints, &[], 0, 3 * H);
        assert_eq!(u.grams, 40);
        assert_eq!(u.grams_unknown, 1);
    }

    #[test]
    fn hours_trigger() {
        let j = job(Some(200), None, None);
        let u = |m| Usage {
            minutes: m,
            ..Usage::default()
        };
        let ok = job_status(&j, 0, &u(100 * 60), 0);
        assert_eq!(ok.state, State::Ok);
        assert_eq!(ok.left, Some(Left::Minutes(100 * 60)));
        assert_eq!(job_status(&j, 0, &u(171 * 60), 0).state, State::Soon);
        let due = job_status(&j, 0, &u(212 * 60), 0);
        assert_eq!(due.state, State::Due);
        assert_eq!(due.left, Some(Left::Minutes(-12 * 60)));
    }

    #[test]
    fn days_trigger_and_three_day_soon() {
        let j = job(None, Some(90), None);
        let none = Usage::default();
        assert_eq!(job_status(&j, 0, &none, 10 * DAY_MS).state, State::Ok);
        assert_eq!(job_status(&j, 0, &none, 88 * DAY_MS).state, State::Soon);
        assert_eq!(job_status(&j, 0, &none, 90 * DAY_MS).state, State::Due);
        // A short interval is soon for its last three days, under 85 %.
        let weekly = job(None, Some(7), None);
        assert_eq!(job_status(&weekly, 0, &none, 5 * DAY_MS).state, State::Soon);
        assert_eq!(job_status(&weekly, 0, &none, 3 * DAY_MS).state, State::Ok);
    }

    #[test]
    fn whichever_comes_first_wins() {
        let j = job(Some(200), Some(90), Some(4000));
        let u = Usage {
            minutes: 50 * 60,
            grams: 4100,
            ..Usage::default()
        };
        let s = job_status(&j, 0, &u, DAY_MS);
        assert_eq!(s.state, State::Due);
        assert_eq!(s.left, Some(Left::Grams(-100)));
    }

    #[test]
    fn unscheduled_jobs_are_never_due() {
        let mut j = job(Some(1), None, None);
        j.as_needed = true;
        let u = Usage {
            minutes: 10_000,
            ..Usage::default()
        };
        assert_eq!(job_status(&j, 0, &u, 0).state, State::WhenNeeded);
        assert_eq!(
            job_status(&job(None, None, None), 0, &u, 0).state,
            State::WhenNeeded
        );
    }

    #[test]
    fn period_starts_at_the_latest_done() {
        let j = job(Some(1), None, None);
        assert_eq!(period_start(&j, &[]), 0);
        let d = |at| Done {
            id: DoneId::new(),
            job: j.id,
            at,
            note: String::new(),
            updated_at: 0,
        };
        assert_eq!(period_start(&j, &[d(5), d(9), d(7)]), 9);
    }

    #[test]
    fn validation() {
        assert!(Printer::new("  ").validate().is_err());
        assert!(Printer::new("MK4").validate().is_ok());
        let mut j = job(Some(0), None, None);
        assert!(j.validate().is_err());
        j.every.hours = Some(200);
        j.source_url = Some("ftp://x".into());
        assert!(j.validate().is_err());
        j.source_url = Some("https://help.prusa3d.com".into());
        assert!(j.validate().is_ok());
    }
}
