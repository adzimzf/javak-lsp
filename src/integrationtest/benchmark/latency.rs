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

    /// `n | left out | p99`, the p99 as `<reference> / <javak>`.
    fn cells(&self) -> String {
        let n = match (self.reference.len(), self.javak.len()) {
            (theirs, ours) if theirs == ours => theirs.to_string(),
            (theirs, ours) => format!("{theirs} / {ours}"),
        };
        let shown = |p99: Option<f64>| p99.map_or_else(|| "–".to_owned(), shown_millis);
        let times = match (p99(&self.reference), p99(&self.javak)) {
            (None, None) => "not measured".to_owned(),
            (theirs, ours) => format!("{} / {}", shown(theirs), shown(ours)),
        };
        format!("{n} | {} | {times}", self.asked - self.counted)
    }
}

/// The nearest rank: the shortest time that at least 99 % of `times` do not
/// exceed. It is always one of the times, and the slowest one when there
/// are fewer than 100.
fn p99(times: &[f64]) -> Option<f64> {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    let rank = (sorted.len() * 99).div_ceil(100);
    sorted.get(rank.checked_sub(1)?).copied()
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
             has no time, is left out for both. `p99` is the shortest time that at least \
             99 % of the times do not exceed (nearest rank). With fewer than 100 times, the \
             p99 is the slowest one. Read a time together with `agree`: a fast answer can be a \
             different answer.\n"
        );
        let _ = writeln!(text, "| priority | request | agree | n | left out | p99 |");
        let _ = writeln!(text, "| --- | --- | --- | --- | --- | --- |");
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
            let _ = writeln!(text, "| document message | n | left out | p99 |");
            let _ = writeln!(text, "| --- | --- | --- | --- |");
            for (message, times) in &latencies.documents {
                let _ = writeln!(text, "| {} | {} |", message.name(), times.cells());
            }
        }
    }
    text
}

/// How long a server took to start.
pub(super) struct Started {
    /// Whether it was ready and quiet before the deadline.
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
            // A server that said it was ready and still talked at the
            // deadline has a startup without times.
            ready: recording.ready && startup.is_none_or(|startup| startup.ready_ms.is_some()),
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
    fn p99_is_the_nearest_rank() {
        let p99_of = |n: u32| {
            let times: Vec<f64> = (1..=n).rev().map(f64::from).collect();
            p99(&times).expect("some times")
        };
        // Rank ceil(0.99 * n): the slowest one up to 99 times.
        assert_eq!(
            [1, 2, 99, 100, 101, 200, 201].map(p99_of),
            [1.0, 2.0, 99.0, 99.0, 100.0, 198.0, 199.0]
        );
        assert_eq!(p99(&[10.0, 0.25, 9.0]), Some(10.0));
        assert_eq!(p99(&[]), None);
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
        assert_eq!(times.cells(), "1 | 2 | 8.00 / 1.00");
        let mut nothing = Times::default();
        nothing.add(None, Some(&[1.0]));
        assert_eq!(nothing.cells(), "0 | 1 | not measured");
    }
}
