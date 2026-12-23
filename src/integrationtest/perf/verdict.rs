//! What was measured of both binaries, the limits, and what is printed.
//!
//! The limits come from runs of one binary against itself: see
//! [`Metric::limit`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Scenario {
    Start,
    Open,
    OpenDiagnostics,
    Definition,
    AfterDot,
    AfterLetters,
    Edit,
    EditDiagnostics,
    KotlinEdit,
    /// The session with all of them.
    Whole,
}

impl Scenario {
    fn label(self) -> &'static str {
        match self {
            Self::Start => "start, read the project",
            Self::Open => "open 2,000 lines, definition",
            Self::OpenDiagnostics => "open 2,000 lines, diagnostics",
            Self::Definition => "definition",
            Self::AfterDot => "completion after `a.`",
            Self::AfterLetters => "completion after `a.x`",
            Self::Edit => "edit, completion at once",
            Self::EditDiagnostics => "edit, diagnostics",
            Self::KotlinEdit => "Kotlin edit, completion",
            Self::Whole => "whole session",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Metric {
    /// CPU: instructions of all threads, until the server is idle.
    Instructions,
    /// Memory: bytes asked of the allocator, until the server is idle.
    Allocated,
    /// Memory: the most heap in use at one time.
    PeakHeap,
    /// Memory: what the system keeps in memory for the process.
    Resident,
    /// Speed: milliseconds from the message until the answer.
    Time,
}

/// How much worse the change may be: more than `percent` of main's value
/// and more than `floor` in the metric's unit is a failure. The floor keeps
/// a small value from failing by its own rounding.
struct Limit {
    percent: f64,
    floor: f64,
}

impl Metric {
    fn label(self) -> &'static str {
        match self {
            Self::Instructions => "CPU",
            Self::Allocated => "allocated",
            Self::PeakHeap => "peak heap",
            Self::Resident => "resident memory",
            Self::Time => "time",
        }
    }

    /// The limits are above what a binary differs from itself. These are the
    /// largest differences between two runs on 4 cores, of main and of a
    /// build that makes the diagnostics in the background, beside other
    /// requests. The CPU is from 24 pairs of runs, the memory from 20 pairs
    /// of main and 24 of the other, and the time from 14 pairs:
    ///
    /// | Metric | main | background | Limit |
    /// | --- | --- | --- | --- |
    /// | CPU | 0.7 % | 2.0 % | 3 % |
    /// | allocated | 0.0 % | 4.4 % | 2 % |
    /// | peak heap | 0.0 % | 14 % | 8 % |
    /// | resident memory | 0.7 % | 8.3 % | 5 % |
    /// | resident memory after the start | 3.6 % (0.8 MB) | 4.8 % (1.0 MB) | 5 % and 2 MB |
    /// | time | 3.1 % | 8.6 % | 10 % and 1 ms |
    ///
    /// In one of the 14 pairs a time differed by 16 % while another program
    /// was busy, so times over the limit are measured again ([`calmer`]).
    /// The peak heap of the background build is over its limit by chance in
    /// one of nine pairs. The mean of 5 sessions is over them in about one
    /// of a hundred, so memory over the limit is measured in more sessions
    /// ([`memory_needs_another_look`]).
    fn limit(self) -> Limit {
        let (percent, floor) = match self {
            Self::Instructions => (3.0, 1e6),
            Self::Allocated => (2.0, 1e5),
            Self::PeakHeap => (8.0, 1e6),
            Self::Resident => (5.0, 2e6),
            Self::Time => (10.0, 1.0),
        };
        Limit { percent, floor }
    }

    /// One value for the values of a scenario. A time can be disturbed, so
    /// it is the median. A count cannot, so it is the mean: a change that
    /// makes only some of the requests dearer must show.
    fn combined(self, values: &[f64]) -> Option<f64> {
        if values.is_empty() {
            return None;
        }
        if self != Self::Time {
            return Some(values.iter().sum::<f64>() / values.len() as f64);
        }
        let mut sorted = values.to_vec();
        sorted.sort_by(f64::total_cmp);
        let middle = sorted.len() / 2;
        Some((sorted[(sorted.len() - 1) / 2] + sorted[middle]) / 2.0)
    }

    fn shown(self, value: f64) -> String {
        match self {
            Self::Instructions => format!("{:.1} M instr", value / 1e6),
            Self::Allocated | Self::PeakHeap | Self::Resident => {
                format!("{:.1} MB", value / 1e6)
            }
            Self::Time => format!("{value:.1} ms"),
        }
    }
}

type Row = (Scenario, Metric);

/// Every row there must be. One that is not measured is a failure.
fn rows() -> Vec<Row> {
    use Scenario::*;
    let counted = [
        Start,
        Open,
        Definition,
        AfterDot,
        AfterLetters,
        Edit,
        KotlinEdit,
    ];
    let timed = [
        Open,
        OpenDiagnostics,
        Definition,
        AfterDot,
        AfterLetters,
        Edit,
        EditDiagnostics,
        KotlinEdit,
    ];
    let mut rows: Vec<Row> = Vec::new();
    rows.extend(counted.map(|scenario| (scenario, Metric::Instructions)));
    rows.extend(counted.map(|scenario| (scenario, Metric::Allocated)));
    rows.extend([
        (Whole, Metric::PeakHeap),
        (Start, Metric::Resident),
        (Whole, Metric::Resident),
    ]);
    rows.extend(timed.map(|scenario| (scenario, Metric::Time)));
    rows
}

/// The values of one binary.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Measured(BTreeMap<Row, Vec<f64>>);

impl Measured {
    pub(super) fn add(&mut self, scenario: Scenario, metric: Metric, value: f64) {
        self.0.entry((scenario, metric)).or_default().push(value);
    }

    pub(super) fn join(&mut self, other: Self) {
        for (row, values) in other.0 {
            self.0.entry(row).or_default().extend(values);
        }
    }

    /// Every single value, for who wants to know why a row failed.
    pub(super) fn listed(&self, side: &str) -> String {
        let mut text = String::new();
        for ((scenario, metric), values) in &self.0 {
            let _ = writeln!(text, "{side} {scenario:?} {metric:?} {values:?}");
        }
        text
    }

    fn of(&self, row: Row) -> Option<f64> {
        row.1.combined(self.0.get(&row)?)
    }
}

/// How much more `change` takes than `main` in `row`, in percent.
///
/// A time is compared step by step: each step was played on both servers
/// one after the other, and the difference is the median of the steps'
/// differences. The steps of a row do not all take the same time, and the
/// difference of the two medians alone jumped by 13 % between two runs of
/// one binary, where this one moved by 3 %.
fn percent_more(main: &Measured, change: &Measured, row: Row) -> Option<f64> {
    let (before, after) = (main.of(row)?, change.of(row)?);
    if row.1 != Metric::Time {
        return Some((after / before - 1.0) * 100.0);
    }
    let (before, after) = (main.0.get(&row)?, change.0.get(&row)?);
    if before.len() != after.len() {
        return None;
    }
    let steps: Vec<f64> = before
        .iter()
        .zip(after)
        .map(|(before, after)| (after / before - 1.0) * 100.0)
        .collect();
    Metric::Time.combined(&steps)
}

/// Whether `percent` more than `before` is allowed. A value that is not a
/// number is not.
fn is_within_limit(metric: Metric, before: f64, percent: f64) -> bool {
    let limit = metric.limit();
    percent <= limit.percent || before * percent / 100.0 <= limit.floor
}

/// The rows of `metrics` that are over the limit.
fn over_the_limit(measured: &[Measured; 2], metrics: &[Metric]) -> Vec<String> {
    let [main, change] = measured;
    let over = |row: Row| {
        let (before, percent) = (main.of(row)?, percent_more(main, change, row)?);
        (!is_within_limit(row.1, before, percent))
            .then(|| format!("{}, {} {percent:+.1}%", row.0.label(), row.1.label()))
    };
    rows()
        .into_iter()
        .filter(|row| metrics.contains(&row.1))
        .filter_map(over)
        .collect()
}

/// Why the times of `measured` must be measured again: which rows are over
/// the limit. `None` when none is.
pub(super) fn times_need_another_look(measured: &[Measured; 2]) -> Option<String> {
    let slower = over_the_limit(measured, &[Metric::Time]);
    (!slower.is_empty()).then(|| {
        format!(
            "the times were measured twice, because the first time these were over the limit: \
             {}. Each row shows its smaller difference.",
            slower.join("; ")
        )
    })
}

/// The same for the memory. A server that answers while it makes the
/// diagnostics does the two in another order each time, and its peak heap
/// differed by up to 20 % between two sessions. One session says too little
/// then, and the mean of several is compared.
pub(super) fn memory_needs_another_look(measured: &[Measured; 2]) -> Option<String> {
    let memory = [Metric::Allocated, Metric::PeakHeap, Metric::Resident];
    let larger = over_the_limit(measured, &memory);
    (!larger.is_empty()).then(|| {
        format!(
            "the memory was measured in more sessions, because in the first one these were over \
             the limit: {}. Each row shows the mean of the sessions.",
            larger.join("; ")
        )
    })
}

/// For each time row, the measurement with the smaller difference. Another
/// program on the machine disturbs one of them, but a slower server is
/// slower in both.
pub(super) fn calmer(first: [Measured; 2], second: [Measured; 2]) -> [Measured; 2] {
    let mut kept = first;
    let [main, change] = second;
    for row in rows().into_iter().filter(|row| row.1 == Metric::Time) {
        let before = percent_more(&kept[0], &kept[1], row);
        let again = percent_more(&main, &change, row);
        if let Some(again) = again
            && before.is_none_or(|before| again < before)
        {
            for (kept, second) in kept.iter_mut().zip([&main, &change]) {
                if let Some(values) = second.0.get(&row) {
                    kept.0.insert(row, values.clone());
                }
            }
        }
    }
    kept
}

/// What is printed, and whether the change passes.
pub(super) struct Verdict {
    pub(super) report: String,
    pub(super) failures: Vec<String>,
}

/// Compares `change` with `main`. `errors` are the measurements that could
/// not be made: each is a failure.
pub(super) fn verdict(main: &Measured, change: &Measured, errors: &[String]) -> Verdict {
    let mut report = String::new();
    let mut failures = errors.to_vec();
    let mut missing = Vec::new();
    let line = |cells: [&str; 6]| {
        let [scenario, metric, main, change, difference, result] = cells;
        format!("{scenario:<30} {metric:<16} {main:>15} {change:>15} {difference:>10}  {result}\n")
    };
    report += &line(["scenario", "metric", "main", "change", "difference", ""]);
    for row in rows() {
        let (scenario, metric) = row;
        let (scenario_name, metric_name) = (scenario.label(), metric.label());
        let values = (main.of(row), change.of(row));
        let shown = |value: Option<f64>| {
            value.map_or_else(|| "not measured".to_owned(), |value| metric.shown(value))
        };
        let percent = percent_more(main, change, row);
        let ((Some(before), Some(after)), Some(percent)) = (values, percent) else {
            missing.push(format!("{scenario_name}, {metric_name}: not measured"));
            report += &line([
                scenario_name,
                metric_name,
                &shown(values.0),
                &shown(values.1),
                "",
                "FAIL",
            ]);
            continue;
        };
        let ok = is_within_limit(metric, before, percent);
        if !ok {
            failures.push(format!(
                "{scenario_name}, {metric_name}: {} on main, {} with the change, {percent:+.1}% \
                 (the limit is +{}%)",
                shown(Some(before)),
                shown(Some(after)),
                metric.limit().percent
            ));
        }
        report += &line([
            scenario_name,
            metric_name,
            &shown(Some(before)),
            &shown(Some(after)),
            &format!("{percent:+.1}%"),
            if ok { "ok" } else { "FAIL" },
        ]);
    }
    // The error that left them out is the reason, and the table shows them.
    if errors.is_empty() {
        failures.append(&mut missing);
    } else if !missing.is_empty() {
        failures.push(format!("{} rows are not measured", missing.len()));
    }
    report += &targets(main, change);
    if failures.is_empty() {
        report += "\nPASS: no row is over its limit.\n";
    } else {
        let _ = writeln!(report, "\nFAIL: {} reason(s).", failures.len());
        for failure in &failures {
            let _ = writeln!(report, "- {failure}");
        }
    }
    Verdict { report, failures }
}

/// The time a completion is meant to take, in milliseconds. `main` misses
/// it for some rows, so it is shown and never fails the check.
const COMPLETION_TARGET: f64 = 50.0;

fn targets(main: &Measured, change: &Measured) -> String {
    let mut text = format!(
        "\nTarget for a completion: {COMPLETION_TARGET} ms (information only, it fails nothing)\n"
    );
    for scenario in [
        Scenario::AfterDot,
        Scenario::AfterLetters,
        Scenario::Edit,
        Scenario::KotlinEdit,
    ] {
        let row = (scenario, Metric::Time);
        let shown = |measured: &Measured| {
            measured.of(row).map_or_else(
                || "not measured".to_owned(),
                |millis| {
                    let met = if millis <= COMPLETION_TARGET {
                        "met"
                    } else {
                        "missed"
                    };
                    format!("{millis:.1} ms {met}")
                },
            )
        };
        let _ = writeln!(
            text,
            "  {:<28} main {:<18} change {}",
            scenario.label(),
            shown(main),
            shown(change)
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row, each with the value 1000 times its unit's floor.
    fn all() -> Measured {
        let mut measured = Measured::default();
        for (scenario, metric) in rows() {
            measured.add(scenario, metric, metric.limit().floor * 1000.0);
        }
        measured
    }

    /// The same, with one row `percent` higher.
    fn all_but(row: Row, percent: f64) -> Measured {
        let mut measured = all();
        for value in measured.0.get_mut(&row).expect("the row is there") {
            *value *= 1.0 + percent / 100.0;
        }
        measured
    }

    #[test]
    fn equal_values_pass() {
        let verdict = verdict(&all(), &all(), &[]);
        assert!(verdict.failures.is_empty());
        assert!(verdict.report.contains("PASS"));
        assert!(!verdict.report.contains("FAIL"));
    }

    #[test]
    fn each_row_fails_over_its_limit_only() {
        for row in rows() {
            let limit = row.1.limit().percent;
            let under = verdict(&all(), &all_but(row, limit - 0.5), &[]);
            assert!(under.failures.is_empty(), "{row:?}: {:?}", under.failures);
            let over = verdict(&all(), &all_but(row, limit + 0.5), &[]);
            assert_eq!(over.failures.len(), 1, "{row:?}: {:?}", over.failures);
            let name = format!("{}, {}: ", row.0.label(), row.1.label());
            assert!(over.failures[0].starts_with(&name), "{:?}", over.failures);
            assert!(over.report.contains("FAIL: 1 reason(s)."));
        }
    }

    #[test]
    fn less_is_never_a_failure() {
        for row in rows() {
            assert!(
                verdict(&all(), &all_but(row, -90.0), &[])
                    .failures
                    .is_empty()
            );
        }
    }

    #[test]
    fn a_small_difference_of_a_small_value_passes() {
        let row = (Scenario::Definition, Metric::Time);
        let with = |millis: f64| {
            let mut measured = all();
            measured.0.insert(row, vec![millis]);
            measured
        };
        assert!(verdict(&with(2.0), &with(2.9), &[]).failures.is_empty());
        assert_eq!(verdict(&with(2.0), &with(3.1), &[]).failures.len(), 1);
    }

    #[test]
    fn a_row_that_one_side_misses_fails() {
        for row in rows() {
            let mut missing = all();
            missing.0.remove(&row);
            for (main, change) in [(&all(), &missing), (&missing, &all())] {
                let verdict = verdict(main, change, &[]);
                assert_eq!(verdict.failures.len(), 1, "{row:?}");
                assert!(verdict.failures[0].ends_with("not measured"));
                assert!(verdict.report.contains("not measured"));
            }
        }
    }

    /// The steps of a row differ, so the medians can fall on different kinds
    /// of steps.
    #[test]
    fn a_time_is_compared_step_by_step() {
        let row = (Scenario::Definition, Metric::Time);
        let with = |millis: &[f64]| {
            let mut measured = all();
            measured.0.insert(row, millis.to_vec());
            measured
        };
        let main = with(&[60.0, 110.0, 60.0, 110.0, 60.0]);
        let change = with(&[60.0, 110.0, 110.0, 110.0, 60.0]);
        assert_eq!(percent_more(&main, &change, row), Some(0.0));
        assert!(verdict(&main, &change, &[]).failures.is_empty());
        let shorter = with(&[60.0]);
        assert_eq!(verdict(&main, &shorter, &[]).failures.len(), 1);
    }

    #[test]
    fn a_time_over_the_limit_is_measured_again() {
        let slow = |scenario| all_but((scenario, Metric::Time), 40.0);
        assert_eq!(times_need_another_look(&[all(), all()]), None);
        let first = [all(), slow(Scenario::Edit)];
        let note = times_need_another_look(&first).expect("the edit is slower");
        assert!(
            note.contains("edit, completion at once, time +40.0%"),
            "{note}"
        );

        // Disturbed once, in another row each time.
        let [main, change] = calmer(first.clone(), [all(), slow(Scenario::Open)]);
        assert!(verdict(&main, &change, &[]).failures.is_empty());
        // Slower both times.
        let [main, change] = calmer(first.clone(), first);
        assert_eq!(verdict(&main, &change, &[]).failures.len(), 1);
    }

    #[test]
    fn only_a_time_is_measured_again() {
        let change = all_but((Scenario::Edit, Metric::Instructions), 40.0);
        assert_eq!(times_need_another_look(&[all(), change.clone()]), None);
        let [_, kept] = calmer([all(), change.clone()], [all(), all()]);
        assert_eq!(kept, change);
    }

    #[test]
    fn memory_over_the_limit_is_measured_in_more_sessions() {
        assert_eq!(memory_needs_another_look(&[all(), all()]), None);
        for row in rows() {
            let change = all_but(row, 9.0);
            let note = memory_needs_another_look(&[all(), change.clone()]);
            let is_memory = !matches!(row.1, Metric::Instructions | Metric::Time);
            assert_eq!(note.is_some(), is_memory, "{row:?}");
            if is_memory {
                // In one of five sessions only, 9 % is 1.8 % of the mean.
                let [mut main, mut chance, mut always] = [all(), change.clone(), change.clone()];
                for _ in 0..4 {
                    main.join(all());
                    chance.join(all());
                    always.join(change.clone());
                }
                let fails = |change| !verdict(&main, change, &[]).failures.is_empty();
                assert!(!fails(&chance), "{row:?}");
                assert!(fails(&always), "{row:?}");
            }
        }
    }

    #[test]
    fn a_value_that_is_no_number_fails() {
        let row = (Scenario::Edit, Metric::Time);
        let mut broken = all();
        broken.0.insert(row, vec![f64::NAN]);
        assert_eq!(verdict(&all(), &broken, &[]).failures.len(), 1);
    }

    #[test]
    fn an_error_fails_even_when_all_rows_are_fine() {
        let error = "`valgrind` is not on the PATH".to_owned();
        let verdict = verdict(&all(), &all(), std::slice::from_ref(&error));
        assert_eq!(verdict.failures, [error]);
        assert!(verdict.report.contains("- `valgrind` is not on the PATH"));
    }

    #[test]
    fn rows_that_an_error_left_out_are_one_reason() {
        let error = "main, heap: the server went away".to_owned();
        let verdict = verdict(&all(), &Measured::default(), std::slice::from_ref(&error));
        let missing = format!("{} rows are not measured", rows().len());
        assert_eq!(verdict.failures, [error, missing]);
    }

    #[test]
    fn a_missed_target_fails_nothing() {
        let verdict = verdict(&all(), &all(), &[]);
        assert!(verdict.report.contains("1000.0 ms missed"));
        assert!(verdict.failures.is_empty());
    }

    #[test]
    fn a_time_is_the_median_and_a_count_the_mean() {
        let values = [1.0, 2.0, 9.0];
        assert_eq!(Metric::Time.combined(&values), Some(2.0));
        assert_eq!(Metric::Time.combined(&[1.0, 2.0, 4.0, 9.0]), Some(3.0));
        assert_eq!(Metric::Instructions.combined(&values), Some(4.0));
        assert_eq!(Metric::Time.combined(&[]), None);
    }

    #[test]
    fn the_values_of_two_runs_are_joined() {
        let row = (Scenario::Definition, Metric::Time);
        let mut one = Measured::default();
        one.add(row.0, row.1, 1.0);
        let mut two = Measured::default();
        two.add(row.0, row.1, 3.0);
        one.join(two);
        assert_eq!(one.of(row), Some(2.0));
    }

    #[test]
    fn a_line_shows_both_values_and_the_difference() {
        let row = (Scenario::Edit, Metric::Instructions);
        let report = verdict(&all(), &all_but(row, 50.0), &[]).report;
        let line = report
            .lines()
            .find(|line| line.starts_with("edit, completion at once") && line.contains("CPU"))
            .expect("the row is printed");
        let cells: Vec<&str> = line.split_whitespace().skip(5).collect();
        assert_eq!(
            cells,
            [
                "1000.0", "M", "instr", "1500.0", "M", "instr", "+50.0%", "FAIL"
            ]
        );
    }
}
