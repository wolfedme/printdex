//! Compares a bench report with `bench/baseline.json`: hard budgets (the
//! product's performance targets) and a regression check against the
//! last recorded baseline.

use serde::{Deserialize, Serialize};

use super::run::BenchReport;

/// `bench/baseline.json`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Baseline {
    /// Upper limits that must always hold.
    pub budgets: Budgets,
    /// A slower result than `baseline` by more than this share fails
    /// (0.2 = 20 %).
    pub tolerance: f64,
    /// The first scan's own tolerance: a cold walk of a fresh tree varies
    /// far more on CI runners (1067–1989 ms for the same commit, #198).
    #[serde(default = "first_scan_tolerance")]
    pub initial_scan_tolerance: f64,
    /// Differences under these never count, so tiny numbers don't flap.
    pub slack_ms: u64,
    pub slack_us: u64,
    /// The recorded run to compare against, if any.
    pub baseline: Option<BenchReport>,
    /// When false, regressions against `baseline` are reported but don't
    /// fail (budgets always fail).
    pub enforce_regressions: bool,
}

fn first_scan_tolerance() -> f64 {
    1.0
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Budgets {
    pub start_to_usable_ms: u64,
    pub search_p95_us: u64,
    pub subtree_rescan_ms: u64,
    pub rescan_fingerprinted: u64,
    pub idle_cpu_pct: f64,
    pub rss_mb: u64,
    /// Budgets added later: a missing one is not checked.
    #[serde(default)]
    pub rss_scan_mb: Option<u64>,
    #[serde(default)]
    pub rss_scan_peak_mb: Option<u64>,
    #[serde(default)]
    pub rss_rescan_peak_mb: Option<u64>,
    #[serde(default)]
    pub search_broad_p95_us: Option<u64>,
    #[serde(default)]
    pub chip_ms: Option<u64>,
    #[serde(default)]
    pub grouped_ms: Option<u64>,
    #[serde(default)]
    pub settle_ms: Option<u64>,
}

/// One line of the comparison.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub metric: &'static str,
    pub message: String,
    /// Whether this finding fails the check.
    pub fails: bool,
}

/// Every budget missed and every regression past the tolerance.
pub fn compare(report: &BenchReport, b: &Baseline) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut budget = |metric: &'static str, value: f64, limit: f64, unit: &str| {
        if value > limit {
            out.push(Finding {
                metric,
                message: format!("{value}{unit} is over the budget of {limit}{unit}"),
                fails: true,
            });
        }
    };
    let bu = &b.budgets;
    budget(
        "start_to_usable_ms",
        report.start_to_usable_ms as f64,
        bu.start_to_usable_ms as f64,
        " ms",
    );
    budget(
        "search_p95_us",
        report.search_p95_us as f64,
        bu.search_p95_us as f64,
        " µs",
    );
    budget(
        "subtree_rescan_ms",
        report.subtree_rescan_ms as f64,
        bu.subtree_rescan_ms as f64,
        " ms",
    );
    budget(
        "rescan_fingerprinted",
        report.rescan_fingerprinted as f64,
        bu.rescan_fingerprinted as f64,
        " files",
    );
    budget("idle_cpu_pct", report.idle_cpu_pct, bu.idle_cpu_pct, " %");
    budget("rss_mb", report.rss_mb as f64, bu.rss_mb as f64, " MB");
    let later: [(&'static str, u64, Option<u64>, &str); 7] = [
        ("rss_scan_mb", report.rss_scan_mb, bu.rss_scan_mb, " MB"),
        (
            "rss_scan_peak_mb",
            report.rss_scan_peak_mb,
            bu.rss_scan_peak_mb,
            " MB",
        ),
        (
            "rss_rescan_peak_mb",
            report.rss_rescan_peak_mb,
            bu.rss_rescan_peak_mb,
            " MB",
        ),
        (
            "search_broad_p95_us",
            report.search_broad_p95_us,
            bu.search_broad_p95_us,
            " µs",
        ),
        ("chip_ms", report.chip_ms, bu.chip_ms, " ms"),
        ("grouped_ms", report.grouped_ms, bu.grouped_ms, " ms"),
        ("settle_ms", report.settle_ms, bu.settle_ms, " ms"),
    ];
    for (metric, value, limit, unit) in later {
        if let Some(limit) = limit {
            budget(metric, value as f64, limit as f64, unit);
        }
    }

    let Some(base) = &b.baseline else {
        return out;
    };
    let tolerance = |metric: &str| {
        if metric == "initial_scan_ms" {
            b.tolerance.max(b.initial_scan_tolerance)
        } else {
            b.tolerance
        }
    };
    let timings: [(&'static str, u64, u64, u64); 8] = [
        (
            "initial_scan_ms",
            report.initial_scan_ms,
            base.initial_scan_ms,
            b.slack_ms,
        ),
        ("rescan_ms", report.rescan_ms, base.rescan_ms, b.slack_ms),
        (
            "subtree_rescan_ms",
            report.subtree_rescan_ms,
            base.subtree_rescan_ms,
            b.slack_ms,
        ),
        (
            "start_to_usable_ms",
            report.start_to_usable_ms,
            base.start_to_usable_ms,
            b.slack_ms,
        ),
        (
            "search_p50_us",
            report.search_p50_us,
            base.search_p50_us,
            b.slack_us,
        ),
        (
            "search_p95_us",
            report.search_p95_us,
            base.search_p95_us,
            b.slack_us,
        ),
        (
            "search_broad_p95_us",
            report.search_broad_p95_us,
            base.search_broad_p95_us,
            b.slack_us,
        ),
        ("chip_ms", report.chip_ms, base.chip_ms, b.slack_ms),
    ];
    for (metric, now, was, slack) in timings {
        let limit = (was as f64 * (1.0 + tolerance(metric))).max((was + slack) as f64);
        if now as f64 > limit {
            out.push(Finding {
                metric,
                message: format!(
                    "{now} is {:.0} % slower than the baseline {was}",
                    (now as f64 / was.max(1) as f64 - 1.0) * 100.0
                ),
                fails: b.enforce_regressions,
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline(base: Option<BenchReport>, enforce: bool) -> Baseline {
        Baseline {
            budgets: Budgets {
                start_to_usable_ms: 1000,
                search_p95_us: 50_000,
                subtree_rescan_ms: 200,
                rescan_fingerprinted: 0,
                idle_cpu_pct: 1.0,
                rss_mb: 250,
                rss_scan_mb: Some(150),
                rss_scan_peak_mb: None,
                rss_rescan_peak_mb: None,
                search_broad_p95_us: None,
                chip_ms: Some(100),
                grouped_ms: None,
                settle_ms: None,
            },
            tolerance: 0.2,
            initial_scan_tolerance: 1.0,
            slack_ms: 10,
            slack_us: 2000,
            baseline: base,
            enforce_regressions: enforce,
        }
    }

    fn report() -> BenchReport {
        BenchReport {
            initial_scan_ms: 1000,
            rescan_ms: 300,
            subtree_rescan_ms: 20,
            start_to_usable_ms: 100,
            search_p50_us: 1000,
            search_p95_us: 4000,
            idle_cpu_pct: 0.1,
            rss_mb: 80,
            rss_scan_mb: 60,
            rss_scan_peak_mb: 900,
            chip_ms: 30,
            ..BenchReport::default()
        }
    }

    #[test]
    fn within_budget_and_baseline_passes() {
        assert!(compare(&report(), &baseline(Some(report()), true)).is_empty());
    }

    #[test]
    fn missed_budget_fails() {
        let mut r = report();
        r.rescan_fingerprinted = 3;
        r.search_p95_us = 60_000;
        let f = compare(&r, &baseline(None, true));
        let metrics: Vec<_> = f.iter().map(|f| f.metric).collect();
        assert_eq!(metrics, ["search_p95_us", "rescan_fingerprinted"]);
        assert!(f.iter().all(|f| f.fails));
    }

    #[test]
    fn later_budgets_are_checked_only_when_set() {
        let mut r = report();
        r.rss_scan_mb = 200;
        r.chip_ms = 150;
        // rss_scan_peak_mb is far over anything, but has no budget.
        let f = compare(&r, &baseline(None, true));
        let metrics: Vec<_> = f.iter().map(|f| f.metric).collect();
        assert_eq!(metrics, ["rss_scan_mb", "chip_ms"]);
    }

    #[test]
    fn regression_past_tolerance_fails_only_when_enforced() {
        let mut r = report();
        r.rescan_ms = 400; // +33 %
        r.initial_scan_ms = 1150; // +15 %, within tolerance
        r.subtree_rescan_ms = 29; // +45 %, but under the 10 ms slack
        let f = compare(&r, &baseline(Some(report()), true));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].metric, "rescan_ms");
        assert!(f[0].fails);
        let f = compare(&r, &baseline(Some(report()), false));
        assert_eq!(f.len(), 1);
        assert!(!f[0].fails);
    }

    #[test]
    fn first_scan_has_its_own_wider_tolerance() {
        let mut r = report();
        r.initial_scan_ms = 1900; // +90 %: CI runner noise on a cold walk
        assert!(compare(&r, &baseline(Some(report()), true)).is_empty());
        r.initial_scan_ms = 2100; // +110 %
        let f = compare(&r, &baseline(Some(report()), true));
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].metric, "initial_scan_ms");
    }

    #[test]
    fn checked_in_baseline_parses() {
        let text = include_str!("../../../../bench/baseline.json");
        let b: Baseline = serde_json::from_str(text).unwrap();
        assert_eq!(b.budgets.rescan_fingerprinted, 0);
        assert!(b.budgets.rss_scan_mb.is_some());
    }
}
