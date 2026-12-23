//! How long the two servers took, side by side: the startup, each request,
//! the resolve of a completion's items and the document messages.
//!
//! Only like is compared with like. A question counts in a row when both
//! servers answered it and both answers have a time. Any other question is
//! left out for both servers and counted as left out, so a request that
//! one server failed or timed out on cannot make it look faster or slower.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use super::probe::{Method, Priority};
use super::record::{Answer, Message, Recording};
use super::report::RepoReport;

/// The times of the two servers on the same questions.
#[derive(Clone, Default)]
pub(super) struct Times {
    /// How many questions (or document messages) there were.
    asked: usize,
    /// How many of them are in the times below.
    counted: usize,
    /// One time per question; for the resolve, one per completion item, so
    /// the two lists can differ in length.
    reference: Vec<f64>,
    javak: Vec<f64>,
}

impl Times {
    fn add(&mut self, reference: Option<&[f64]>, javak: Option<&[f64]>) {
        self.asked += 1;
        if let (Some(reference), Some(javak)) = (reference, javak) {
            self.counted += 1;
            self.reference.extend(reference);
            self.javak.extend(javak);
        }
    }

    fn join(&mut self, other: &Self) {
        self.asked += other.asked;
        self.counted += other.counted;
        self.reference.extend(&other.reference);
        self.javak.extend(&other.javak);
    }

    /// `n | left out | median | avg | p90 | max`, a time as
    /// `<reference> / <javak>`.
    fn cells(&self) -> String {
        let (reference, javak) = (Stats::of(&self.reference), Stats::of(&self.javak));
        let count = |stats: &Option<Stats>| stats.as_ref().map_or(0, |stats| stats.n);
        let n = match (count(&reference), count(&javak)) {
            (theirs, ours) if theirs == ours => theirs.to_string(),
            (theirs, ours) => format!("{theirs} / {ours}"),
        };
        let pair = |value: fn(&Stats) -> f64| {
            let shown = |stats: &Option<Stats>| {
                stats
                    .as_ref()
                    .map_or_else(|| "–".to_owned(), |stats| shown_millis(value(stats)))
            };
            if reference.is_none() && javak.is_none() {
                "not measured".to_owned()
            } else {
                format!("{} / {}", shown(&reference), shown(&javak))
            }
        };
        format!(
            "{n} | {} | {} | {} | {} | {}",
            self.asked - self.counted,
            pair(|stats| stats.median),
            pair(|stats| stats.average),
            pair(|stats| stats.p90),
            pair(|stats| stats.max),
        )
    }
}

/// What is shown of a list of times.
#[derive(Debug, PartialEq)]
struct Stats {
    n: usize,
    /// The middle one, or the mean of the two in the middle.
    median: f64,
    average: f64,
    /// The nearest rank: the shortest time that at least 90 % of the times
    /// do not exceed. It is always one of the times, never interpolated.
    p90: f64,
    max: f64,
}

impl Stats {
    fn of(times: &[f64]) -> Option<Self> {
        let mut sorted = times.to_vec();
        sorted.sort_by(f64::total_cmp);
        let n = sorted.len();
        let max = *sorted.last()?;
        Some(Self {
            n,
            median: (sorted[(n - 1) / 2] + sorted[n / 2]) / 2.0,
            average: sorted.iter().sum::<f64>() / n as f64,
            p90: sorted[(n * 9).div_ceil(10) - 1],
            max,
        })
    }
}

/// Milliseconds, with more digits where the time is short.
fn shown_millis(millis: f64) -> String {
    if millis < 10.0 {
        format!("{millis:.2}")
    } else {
        format!("{millis:.1}")
    }
}

/// Every time of one project.
#[derive(Default)]
pub(super) struct Latencies {
    by_method: BTreeMap<String, Times>,
    resolve: Times,
    documents: BTreeMap<Message, Times>,
}

impl Latencies {
    pub(super) fn of(reference: &Recording, javak: &Recording) -> Self {
        let mut latencies = Self::default();
        let ours: HashMap<&str, &Answer> = javak
            .answers
            .iter()
            .map(|answer| (answer.probe.id.as_str(), answer))
            .collect();
        for theirs in &reference.answers {
            // A failure (an internal error, no answer in time) has no time
            // that says how long the answer takes.
            let answered = |answer: &&Answer| answer.failed.is_none();
            let ours = ours.get(theirs.probe.id.as_str()).copied().filter(answered);
            let theirs_answered = Some(theirs).filter(answered);
            let latency = |answer: Option<&Answer>| answer.and_then(|answer| answer.latency_ms);
            latencies
                .by_method
                .entry(theirs.probe.method.name())
                .or_default()
                .add(
                    latency(theirs_answered).as_ref().map(std::slice::from_ref),
                    latency(ours).as_ref().map(std::slice::from_ref),
                );
            if theirs.probe.method == Method::Completion {
                latencies.resolve.add(
                    theirs_answered.and_then(|answer| answer.resolve_ms.as_deref()),
                    ours.and_then(|answer| answer.resolve_ms.as_deref()),
                );
            }
        }
        let ours: HashMap<(Message, &str), Option<f64>> = javak
            .documents
            .iter()
            .map(|sent| ((sent.message, sent.of.as_str()), sent.millis))
            .collect();
        for theirs in &reference.documents {
            let ours = ours
                .get(&(theirs.message, theirs.of.as_str()))
                .copied()
                .flatten();
            latencies.documents.entry(theirs.message).or_default().add(
                theirs.millis.as_ref().map(std::slice::from_ref),
                ours.as_ref().map(std::slice::from_ref),
            );
        }
        latencies
    }

    fn join(&mut self, other: &Self) {
        for (method, times) in &other.by_method {
            self.by_method
                .entry(method.clone())
                .or_default()
                .join(times);
        }
        self.resolve.join(&other.resolve);
        for (message, times) in &other.documents {
            self.documents.entry(*message).or_default().join(times);
        }
    }
}

/// The tables of every request, one per reference server: the times of two
/// different reference servers are never put in one number. Projects with
/// the same reference server share a table.
pub(super) fn tables(reports: &[RepoReport], priority_of: impl Fn(&str) -> Priority) -> String {
    let mut references: Vec<&str> = Vec::new();
    for report in reports {
        if !references.contains(&report.reference.as_str()) {
            references.push(&report.reference);
        }
    }
    let mut text = String::new();
    for reference in references {
        let mut latencies = Latencies::default();
        let mut agreed: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for report in reports
            .iter()
            .filter(|report| report.reference == reference)
        {
            latencies.join(&report.latencies);
            for (method, (agree, total)) in &report.by_method {
                let entry = agreed.entry(method).or_default();
                entry.0 += agree;
                entry.1 += total;
            }
        }
        let _ = writeln!(
            text,
            "\nLatency in milliseconds, `{reference} / javak-lsp`. A time starts when the \
             request is sent and ends when its answer arrives. After an edit, and for \
             diagnostics, it starts when the text of the file is sent. Both servers are \
             measured on the same `n` questions. A question that one of them failed, or that \
             has no time, is left out for both. `p90` is the nearest rank: at least 90 % of \
             the times are not longer. Read a time together with `agree`: a fast answer can \
             be a different answer.\n"
        );
        let _ = writeln!(
            text,
            "| priority | request | agree | n | left out | median | avg | p90 | max |"
        );
        let _ = writeln!(
            text,
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- |"
        );
        let mut rows: Vec<_> = latencies.by_method.iter().collect();
        rows.sort_by_key(|(method, _)| (priority_of(method), method.as_str()));
        for (method, times) in rows {
            // A request the reference failed every time has nothing to agree
            // with.
            let agree = match agreed.get(method.as_str()) {
                None => "–".to_owned(),
                Some((agree, total)) => {
                    let mark = if agree == total { "✅" } else { "❌" };
                    format!("{mark} {agree}/{total}")
                }
            };
            let priority = priority_of(method).label();
            let _ = writeln!(
                text,
                "| {priority} | {method} | {agree} | {} |",
                times.cells()
            );
            if *method == Method::Completion.name() {
                let _ = writeln!(
                    text,
                    "| {priority} | completionItem/resolve, one item | – | {} |",
                    latencies.resolve.cells()
                );
            }
        }
        if latencies.resolve.asked > 0 {
            let _ = writeln!(
                text,
                "\nAn editor resolves only the item that the user selects, so the resolve of an \
                 item is not in the completion time. Its `n` counts items, its `left out` counts \
                 completions."
            );
        }
        if !latencies.documents.is_empty() {
            let _ = writeln!(
                text,
                "\nThe time from a document message until the server answers a request again \
                 (`{reference} / javak-lsp`, milliseconds). The benchmark waits for this before \
                 the next question, so this work is not in the time of that question. Work that \
                 a server puts off until later is not seen here and stays in the next question.\n"
            );
            let _ = writeln!(
                text,
                "| document message | n | left out | median | avg | p90 | max |"
            );
            let _ = writeln!(text, "| --- | --- | --- | --- | --- | --- | --- |");
            for (message, times) in &latencies.documents {
                let _ = writeln!(text, "| {} | {} |", message.name(), times.cells());
            }
        }
    }
    text
}

/// How long a server took to start.
pub(super) struct Started {
    pub(super) ready: bool,
    /// From the start of the process until it was done and quiet.
    pub(super) settled_ms: Option<f64>,
    /// From the start of the process until its ready message arrived.
    pub(super) ready_ms: Option<f64>,
    /// How long the first `workspace/symbol` then waited for the index.
    pub(super) index_ms: Option<f64>,
}

impl From<&Recording> for Started {
    fn from(recording: &Recording) -> Self {
        let startup = recording.startup.as_ref();
        Self {
            ready: recording.ready,
            settled_ms: startup.and_then(|startup| startup.settled_ms),
            ready_ms: startup.and_then(|startup| startup.ready_ms),
            index_ms: startup.and_then(|startup| startup.index_ms),
        }
    }
}

impl Started {
    pub(super) fn startup(&self) -> String {
        self.if_ready(self.settled_ms)
    }

    pub(super) fn says_ready(&self) -> String {
        self.if_ready(self.ready_ms)
    }

    pub(super) fn index(&self) -> String {
        shown_seconds(self.index_ms)
    }

    fn if_ready(&self, millis: Option<f64>) -> String {
        if self.ready {
            shown_seconds(millis)
        } else {
            "(not ready)".to_owned()
        }
    }
}

fn shown_seconds(millis: Option<f64>) -> String {
    millis.map_or_else(
        || "not measured".to_owned(),
        |millis| format!("{:.2}s", millis / 1000.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_numbers_of_one_time_are_that_time() {
        assert_eq!(
            Stats::of(&[0.25]),
            Some(Stats {
                n: 1,
                median: 0.25,
                average: 0.25,
                p90: 0.25,
                max: 0.25,
            })
        );
        assert_eq!(Stats::of(&[]), None);
    }

    #[test]
    fn an_even_count_has_its_median_between_the_two_in_the_middle() {
        let stats = Stats::of(&[10.0, 1.0, 2.0, 4.0]).expect("four times");
        assert_eq!((stats.median, stats.average), (3.0, 4.25));
        // Rank ceil(0.9 * 4) = 4.
        assert_eq!((stats.p90, stats.max), (10.0, 10.0));
    }

    #[test]
    fn p90_is_the_nearest_rank() {
        let p90 = |n: u32| {
            let times: Vec<f64> = (1..=n).rev().map(f64::from).collect();
            Stats::of(&times).expect("some times").p90
        };
        // ceil(0.9 * n), exact where 0.9 * n is whole.
        assert_eq!(
            [2, 9, 10, 11, 20, 21, 100].map(p90),
            [2.0, 9.0, 9.0, 10.0, 18.0, 19.0, 90.0]
        );
        let odd = Stats::of(&[3.0, 1.0, 2.0]).expect("three times");
        assert_eq!((odd.median, odd.average, odd.p90), (2.0, 2.0, 3.0));
    }

    #[test]
    fn a_short_time_keeps_its_fraction() {
        assert_eq!(
            [0.034, 0.5, 9.99, 12.345].map(shown_millis),
            ["0.03", "0.50", "9.99", "12.3"]
        );
    }

    #[test]
    fn a_question_without_a_time_is_left_out_for_both() {
        let mut times = Times::default();
        times.add(Some(&[8.0]), Some(&[1.0]));
        times.add(Some(&[9000.0]), None);
        times.add(None, Some(&[7000.0]));
        assert_eq!(
            times.cells(),
            "1 | 2 | 8.00 / 1.00 | 8.00 / 1.00 | 8.00 / 1.00 | 8.00 / 1.00"
        );
        let mut nothing = Times::default();
        nothing.add(None, Some(&[1.0]));
        assert!(nothing.cells().starts_with("0 | 1 | not measured |"));
    }
}
