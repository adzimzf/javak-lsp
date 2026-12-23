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
use super::record::{Answer, Message, OPENS_PER_FILE, QUIET_BEFORE_OPEN, Recording};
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

    /// `n | left out | median | p99`, each time as `<reference> / <javak>`.
    fn cells(&self) -> String {
        let n = match (self.reference.len(), self.javak.len()) {
            (theirs, ours) if theirs == ours => theirs.to_string(),
            (theirs, ours) => format!("{theirs} / {ours}"),
        };
        let shown = |time: Option<f64>| time.map_or_else(|| "–".to_owned(), shown_millis);
        let times = |of: fn(&[f64]) -> Option<f64>| match (of(&self.reference), of(&self.javak)) {
            (None, None) => "not measured".to_owned(),
            (theirs, ours) => format!("{} / {}", shown(theirs), shown(ours)),
        };
        format!(
            "{n} | {} | {} | {}",
            self.asked - self.counted,
            times(median),
            times(p99)
        )
    }
}

fn sorted(times: &[f64]) -> Vec<f64> {
    let mut sorted = times.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted
}

/// The middle time, or the mean of the two in the middle.
fn median(times: &[f64]) -> Option<f64> {
    let sorted = sorted(times);
    let upper = *sorted.get(sorted.len() / 2)?;
    if sorted.len() % 2 == 1 {
        return Some(upper);
    }
    Some(f64::midpoint(sorted[sorted.len() / 2 - 1], upper))
}

/// The nearest rank: the shortest time that at least 99 % of `times` do not
/// exceed. It is always one of the times, and the slowest one when there
/// are fewer than 100.
fn p99(times: &[f64]) -> Option<f64> {
    let sorted = sorted(times);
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
    open_then_definition: Times,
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
        // A definition that found nothing did not show the user the code, so
        // its time is left out as well.
        let found = |answer: &&Answer| answer.failed.is_none() && answer.answer != "[]";
        let ours: HashMap<&str, &Answer> = javak
            .open_then_definition
            .iter()
            .flatten()
            .map(|answer| (answer.probe.id.as_str(), answer))
            .collect();
        for theirs in reference.open_then_definition.iter().flatten() {
            let ours = ours.get(theirs.probe.id.as_str()).copied().filter(found);
            let theirs = Some(theirs).filter(found);
            let latency = |answer: Option<&Answer>| answer.and_then(|answer| answer.latency_ms);
            latencies.open_then_definition.add(
                latency(theirs).as_ref().map(std::slice::from_ref),
                latency(ours).as_ref().map(std::slice::from_ref),
            );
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
        self.open_then_definition.join(&other.open_then_definition);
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
        let mut opened_agree = (0, 0);
        for report in reports
            .iter()
            .filter(|report| report.reference == reference)
        {
            latencies.join(&report.latencies);
            opened_agree.0 += report.open_then_definition.agree;
            opened_agree.1 += report.open_then_definition.total;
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
             has no time, is left out for both. `median` is the middle time, or the mean of the \
             two in the middle. `p99` is the shortest time that at least \
             99 % of the times do not exceed (nearest rank). With fewer than 100 times, the \
             p99 is the slowest one. Read a time together with `agree`: a fast answer can be a \
             different answer.\n"
        );
        let _ = writeln!(
            text,
            "| priority | request | agree | n | left out | median | p99 |"
        );
        let _ = writeln!(text, "| --- | --- | --- | --- | --- | --- | --- |");
        let mut rows: Vec<_> = latencies.by_method.iter().collect();
        rows.sort_by_key(|(method, _)| (priority_of(method), method.as_str()));
        for (method, times) in rows {
            // A request the reference failed every time has nothing to agree
            // with.
            let agree = agree_cell(agreed.get(method.as_str()).copied().unwrap_or_default());
            let priority = priority_of(method).label();
            let _ = writeln!(
                text,
                "| {priority} | {method} | {agree} | {} |",
                times.cells()
            );
            if *method == Method::Definition.name() && latencies.open_then_definition.asked > 0 {
                let _ = writeln!(
                    text,
                    "| {priority} | open a file, then definition | {} | {} |",
                    agree_cell(opened_agree),
                    latencies.open_then_definition.cells()
                );
            }
            if *method == Method::Completion.name() {
                let _ = writeln!(
                    text,
                    "| {priority} | completionItem/resolve, one item | – | {} |",
                    latencies.resolve.cells()
                );
            }
        }
        if latencies.open_then_definition.asked > 0 {
            let _ = writeln!(
                text,
                "\n`open a file, then definition` is how long a user waits who opens a file and \
                 asks for a definition at once. The time starts just before `didOpen` is sent and \
                 ends when the answer arrives. So all work after the open that delays the answer is in \
                 it. The `definition` row starts only after the server answers again, so it does \
                 not show the wait in the `didOpen` row below. Up to {OPENS_PER_FILE} definition questions of each file are asked \
                 again in this way, after all other questions. Before each one the file is closed \
                 and the server is quiet for {} s. The file was already open before in the same \
                 run, so this is a later open and not the first one, and the server can be warm. \
                 If one server failed, found nothing or did not become quiet, the question is \
                 left out for both. The `agree` of this row is not in the counts above.",
                QUIET_BEFORE_OPEN.as_secs()
            );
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
            let _ = writeln!(text, "| document message | n | left out | median | p99 |");
            let _ = writeln!(text, "| --- | --- | --- | --- | --- |");
            for (message, times) in &latencies.documents {
                let _ = writeln!(text, "| {} | {} |", message.name(), times.cells());
            }
        }
    }
    text
}

/// How many answers agree, of how many; a dash when there is nothing to
/// agree with.
fn agree_cell((agree, total): (usize, usize)) -> String {
    match (agree, total) {
        (_, 0) => "–".to_owned(),
        _ if agree == total => format!("✅ {agree}/{total}"),
        _ => format!("❌ {agree}/{total}"),
    }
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
    fn median_is_the_middle_time_or_the_mean_of_two() {
        assert_eq!(median(&[9.0, 1.0, 4.0]), Some(4.0));
        assert_eq!(median(&[9.0, 1.0, 4.0, 2.0]), Some(3.0));
        assert_eq!(median(&[7.5]), Some(7.5));
        assert_eq!(median(&[]), None);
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
        assert_eq!(times.cells(), "1 | 2 | 8.00 / 1.00 | 8.00 / 1.00");
        let mut nothing = Times::default();
        nothing.add(None, Some(&[1.0]));
        assert_eq!(nothing.cells(), "0 | 1 | not measured | not measured");
    }
}
