//! The two recordings of a project side by side: only the questions the
//! servers answered differently are shown, each as a diff from jdtls's
//! answer (`-`) to javak-lsp's (`+`).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::IsTerminal;
use std::path::Path;
use std::process::Command;

use super::known::{self, Judged, Known};
use super::latency::{self, Latencies, Started};
use super::probe::{Method, Priority};
use super::record::{Answer, Recording};
use crate::integrationtest::fixture::Fixture;
use crate::integrationtest::request::without_empty_detail;

/// Marks the pull request comment this report owns, so a later run
/// replaces it instead of adding another.
/// The mark of a pull request comment: one per reference server, so the
/// Java run (jdtls) and the Kotlin run (the Kotlin LSP) each keep a comment
/// of their own instead of replacing each other's.
pub(super) fn comment_mark(reports: &[RepoReport], asked: &str) -> String {
    format!(
        "<!-- javak-lsp-{}-compat -->",
        reference_names(reports, "-", asked)
    )
}

/// The reference servers of `reports`, each once, joined by `separator`;
/// `asked`, the one the run was about, when no project was compared.
fn reference_names(reports: &[RepoReport], separator: &str, asked: &str) -> String {
    let mut names: Vec<&str> = Vec::new();
    for report in reports {
        if !names.contains(&report.reference.as_str()) {
            names.push(&report.reference);
        }
    }
    if names.is_empty() {
        names.push(asked);
    }
    names.join(separator)
}
/// GitHub refuses a comment longer than 65536 characters.
const COMMENT_LIMIT: usize = 60_000;
/// How many diff lines one question shows.
const TERMINAL_LINES: usize = 40;
const COMMENT_LINES: usize = 20;

pub(super) const ALL_METHODS: [Method; 23] = [
    Method::Definition,
    Method::Declaration,
    Method::TypeDefinition,
    Method::Implementation,
    Method::References,
    Method::DocumentHighlight,
    Method::Hover,
    Method::SignatureHelp,
    Method::PrepareRename,
    Method::Rename,
    Method::CallHierarchy,
    Method::TypeHierarchy,
    Method::CodeAction,
    Method::SelectionRange,
    Method::WorkspaceSymbol,
    Method::Completion,
    Method::Diagnostics,
    Method::DocumentSymbol,
    Method::FoldingRange,
    Method::SemanticTokens,
    Method::Formatting,
    Method::CodeLens,
    Method::InlayHint,
];

pub(super) struct RepoReport {
    pub(super) repo: String,
    /// The server javak-lsp is compared with: `jdtls` for a Java project,
    /// `kotlin-lsp` for a Kotlin one. The fields below still say `jdtls`:
    /// they hold the reference server's side.
    pub(super) reference: String,
    pub(super) commit: String,
    /// The JDK both servers and the build tool ran on.
    pub(super) jdk: String,
    pub(super) total: usize,
    /// Per request: how many answers agree, of how many asked.
    pub(super) by_method: BTreeMap<String, (usize, usize)>,
    pub(super) differences: Vec<Difference>,
    /// The questions counted as agreed only through the issue #94 mask
    /// ([`agreed_through_issue_94`]): never a silent pass.
    pub(super) masked: Vec<String>,
    /// The questions on the reviewed list of known reference differences
    /// ([`known`]) whose two answers are still the pinned ones. They are in
    /// no count: not in `total`, not in the agreed ones, not in the
    /// differences.
    pub(super) known: Vec<Known>,
    /// Listed questions whose entry no longer matches (an answer changed,
    /// or the answers now agree): the question id and what to review.
    pub(super) stale: Vec<(String, String)>,
    /// The questions jdtls failed on (an internal error, or no answer in
    /// time), with what it said: left out of `total` and of the counts.
    pub(super) jdtls_failed: Vec<(String, String)>,
    pub(super) jdtls: Started,
    pub(super) javak: Started,
    pub(super) latencies: Latencies,
    pub(super) open_then_definition: Reopened,
}

/// The answers to the definitions asked at once after a `didOpen`. They are
/// questions asked a second time, so they are in no other count.
#[derive(Default)]
pub(super) struct Reopened {
    pub(super) agree: usize,
    pub(super) total: usize,
    pub(super) differences: Vec<Difference>,
}

pub(super) struct Difference {
    pub(super) id: String,
    pub(super) method: Method,
    pub(super) priority: Priority,
    /// `-`, `+` and `@@` lines.
    pub(super) diff: Vec<String>,
}

impl RepoReport {
    pub(super) fn agreed(&self) -> usize {
        self.total - self.differences.len()
    }
}

pub(super) fn compare(jdtls: &Recording, javak: &Recording) -> RepoReport {
    compare_with(jdtls, javak, &known::list())
}

/// [`compare`] against a given list of known reference differences.
pub(super) fn compare_with(jdtls: &Recording, javak: &Recording, list: &[Known]) -> RepoReport {
    let theirs: BTreeMap<&str, &Answer> = javak
        .answers
        .iter()
        .map(|answer| (answer.probe.id.as_str(), answer))
        .collect();
    let mut by_method: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut differences = Vec::new();
    let mut masked = Vec::new();
    let mut known = Vec::new();
    let mut stale = Vec::new();
    let mut jdtls_failed = Vec::new();
    for expected in &jdtls.answers {
        // A question jdtls failed on has no answer to agree with.
        if let Some(said) = &expected.failed {
            jdtls_failed.push((expected.probe.id.clone(), said.clone()));
            continue;
        }
        let method = expected.probe.method.name();
        let counts = by_method.entry(method).or_default();
        counts.1 += 1;
        let Some(actual) = theirs.get(expected.probe.id.as_str()) else {
            differences.push(Difference {
                id: expected.probe.id.clone(),
                method: expected.probe.method,
                priority: expected.probe.method.priority(),
                diff: vec!["+ (not asked)".to_owned()],
            });
            continue;
        };
        match differs(expected, actual) {
            None => {
                counts.0 += 1;
                if known::listed(list, &jdtls.repo, &expected.probe.id) {
                    stale.push((
                        expected.probe.id.clone(),
                        "the answers agree now: remove the entry".to_owned(),
                    ));
                }
            }
            Some(_) if agreed_through_issue_94(expected, actual) => {
                counts.0 += 1;
                masked.push(expected.probe.id.clone());
            }
            Some(diff) => {
                let judged = known::judge(
                    list,
                    &jdtls.repo,
                    &expected.probe.id,
                    &expected.answer,
                    &actual.answer,
                );
                if let Some(Judged::Known(entry)) = judged {
                    // Out of the count: neither agreed nor different.
                    counts.1 -= 1;
                    known.push(entry.clone());
                    continue;
                }
                if let Some(Judged::Stale(_, why)) = judged {
                    stale.push((expected.probe.id.clone(), why));
                }
                differences.push(Difference {
                    id: expected.probe.id.clone(),
                    method: expected.probe.method,
                    priority: expected.probe.method.priority(),
                    diff,
                });
            }
        }
    }
    RepoReport {
        repo: jdtls.repo.clone(),
        reference: jdtls.server.clone(),
        commit: jdtls.commit.clone(),
        jdk: jdtls.jdk.clone(),
        total: jdtls.answers.len() - jdtls_failed.len() - known.len(),
        by_method,
        differences,
        masked,
        known,
        stale,
        jdtls_failed,
        jdtls: jdtls.into(),
        javak: javak.into(),
        latencies: Latencies::of(jdtls, javak),
        open_then_definition: compare_reopened(jdtls, javak),
    }
}

fn compare_reopened(jdtls: &Recording, javak: &Recording) -> Reopened {
    let mut reopened = Reopened::default();
    for expected in jdtls.open_then_definition.iter().flatten() {
        if expected.failed.is_some() {
            continue;
        }
        reopened.total += 1;
        let actual = javak
            .open_then_definition
            .iter()
            .flatten()
            .find(|answer| answer.probe.id == expected.probe.id);
        let diff = match actual {
            Some(actual) => differs(expected, actual),
            None => Some(vec!["+ (not asked)".to_owned()]),
        };
        match diff {
            None => reopened.agree += 1,
            Some(diff) => reopened.differences.push(Difference {
                id: format!("{} (at once after didOpen)", expected.probe.id),
                method: expected.probe.method,
                priority: expected.probe.method.priority(),
                diff,
            }),
        }
    }
    reopened
}

/// MASK for https://github.com/adzimzf/javak-lsp/issues/94 (remove it when
/// #94 is fixed): after a `)` is removed from Kotlin code, the Kotlin LSP
/// publishes the syntax errors of its PSI parser's error recovery and the
/// semantic errors derived from the recovered tree; javak-lsp does not
/// reproduce that cascade (it would need a Kotlin-PSI-compatible
/// error-recovering parser and checker). The question counts as agreed when
/// at least ONE diagnostic of the Kotlin LSP is also one of javak-lsp's
/// (same code, range, message, severity and source). Only diagnostics after
/// an edit that removes a `)`; every other question stays exact, and no
/// shared diagnostic still differs. `compare` lists these questions apart.
fn agreed_through_issue_94(expected: &Answer, actual: &Answer) -> bool {
    let removes_a_paren = expected.probe.method == Method::Diagnostics
        && expected
            .probe
            .edit
            .as_ref()
            .is_some_and(|edit| edit.note == "a `)` removed");
    if !removes_a_paren {
        return false;
    }
    let items = |answer: &Answer| match serde_json::from_str::<serde_json::Value>(&answer.answer) {
        Ok(serde_json::Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let ours = items(actual);
    items(expected).iter().any(|item| ours.contains(item))
}

/// How `actual` differs from `expected` by the rules of the integration
/// cases ([`Kind::difference_in`]), as `-`, `+` and `@@` lines; `None` when
/// they agree.
fn differs(expected: &Answer, actual: &Answer) -> Option<Vec<String>> {
    let method = expected.probe.method;
    let kind = method.kind();
    let cursor = Fixture::one_line_of(
        &expected.probe.file,
        expected.probe.line,
        expected.cursor_line.as_deref().unwrap_or_default(),
        expected.probe.character,
    );
    // The failure of a server is its answer: an object, never the same.
    let said = kind.difference_in(
        &format!("{}\n", expected.answer),
        &format!("{}\n", actual.answer),
        &cursor,
        true,
    )?;
    if method == Method::Completion && actual.failed.is_none() {
        // The editor's view of the two, already a diff: the lines that
        // differ.
        let changed: Vec<String> = said
            .lines()
            .filter(|line| line.starts_with("+ ") || line.starts_with("- "))
            .map(str::to_owned)
            .collect();
        if !changed.is_empty() {
            return Some(changed);
        }
    }
    let shown = |answer: &Answer| {
        let text = match method {
            Method::DocumentSymbol => without_empty_detail(&answer.answer),
            _ => answer.answer.clone(),
        };
        shown_lines(
            &text,
            matches!(method, Method::Diagnostics | Method::Implementation),
        )
    };
    let diff = diff(&shown(expected), &shown(actual));
    // The rules found a difference the plain lines do not show.
    Some(if diff.is_empty() {
        vec!["- (the same lines, compared differently)".to_owned()]
    } else {
        diff
    })
}

/// An answer's JSON as lines a diff can align: each element of a list on
/// a line, each field of an object on one (its elements, when it is a
/// list), the numbers of a long list five to a line (a token). Diagnostics
/// are a set, so they are put in order first.
fn shown_lines(answer: &str, sorted: bool) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(answer) else {
        return vec![answer.to_owned()];
    };
    let mut lines = Vec::new();
    match value {
        serde_json::Value::Object(fields) => {
            for (name, field) in fields {
                match field {
                    serde_json::Value::Array(elements) if !elements.is_empty() => {
                        lines.push(format!("{name}:"));
                        lines.extend(
                            element_lines(&elements, false)
                                .into_iter()
                                .map(|line| format!("  {line}")),
                        );
                    }
                    other => lines.push(format!("{name}: {other}")),
                }
            }
        }
        serde_json::Value::Array(elements) if !elements.is_empty() => {
            lines = element_lines(&elements, sorted);
        }
        other => lines.push(other.to_string()),
    }
    lines
}

fn element_lines(elements: &[serde_json::Value], sorted: bool) -> Vec<String> {
    if elements.iter().all(serde_json::Value::is_number) {
        return elements
            .chunks(5)
            .map(|chunk| {
                chunk
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
    }
    let mut lines: Vec<String> = elements.iter().map(ToString::to_string).collect();
    if sorted {
        lines.sort();
    }
    lines
}

/// The lines only in `old` (`-`) and only in `new` (`+`), in order, with a
/// `@@ line N` marker where a run of changes starts.
pub(super) fn diff(old: &[String], new: &[String]) -> Vec<String> {
    let (n, m) = (old.len(), new.len());
    if n.saturating_mul(m) > 4_000_000 {
        // Too large to align: what each has that the other has not.
        let lines = old
            .iter()
            .filter(|line| !new.contains(line))
            .map(|line| format!("- {line}"))
            .chain(
                new.iter()
                    .filter(|line| !old.contains(line))
                    .map(|line| format!("+ {line}")),
            )
            .collect();
        return lines;
    }
    // The longest common subsequence, from the end.
    let mut common = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            common[at(i, j)] = if old[i] == new[j] {
                common[at(i + 1, j + 1)] + 1
            } else {
                common[at(i + 1, j)].max(common[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut lines = Vec::new();
    let mut in_change = false;
    let mark = |lines: &mut Vec<String>, in_change: &mut bool, line: usize| {
        if !*in_change && n + m > 2 {
            lines.push(format!("@@ line {}", line + 1));
        }
        *in_change = true;
    };
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            in_change = false;
            i += 1;
            j += 1;
        } else if i < n && (j == m || common[at(i + 1, j)] >= common[at(i, j + 1)]) {
            mark(&mut lines, &mut in_change, i);
            lines.push(format!("- {}", old[i]));
            i += 1;
        } else {
            mark(&mut lines, &mut in_change, i);
            lines.push(format!("+ {}", new[j]));
            j += 1;
        }
    }
    lines
}

/// The report as the terminal shows it.
pub(super) fn print(reports: &[RepoReport], asked: &str) {
    let color = std::io::stderr().is_terminal();
    let paint = |code: &str, text: &str| {
        if color {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_owned()
        }
    };
    for report in reports {
        eprintln!(
            "\n{}",
            paint(
                "1",
                &format!(
                    "━━ {} @ {} — {}/{} agree with {}{}",
                    report.repo,
                    short(&report.commit),
                    report.agreed(),
                    report.total,
                    report.reference,
                    known_note(report)
                )
            )
        );
        if !report.jdk.is_empty() {
            eprintln!("  JDK: {}", report.jdk);
        }
        for (id, said) in &report.jdtls_failed {
            eprintln!(
                "\n{} {} — {} failed, not compared: {said}",
                paint("90", "∅"),
                id,
                report.reference
            );
        }
        for id in &report.masked {
            eprintln!(
                "\n{} {id} — agreed through the issue #94 mask (a diagnostic of {} still matches; \
                 https://github.com/adzimzf/javak-lsp/issues/94)",
                paint("33", "~"),
                report.reference
            );
        }
        for entry in &report.known {
            eprintln!(
                "\n{} {} — known: {}",
                paint("36", "≈"),
                entry.id(),
                entry.reason
            );
        }
        for (id, why) in &report.stale {
            eprintln!(
                "\n{} {id} — stale entry in known_differences.toml: {why}",
                paint("33", "!")
            );
        }
        for difference in report
            .differences
            .iter()
            .chain(&report.open_then_definition.differences)
        {
            eprintln!(
                "\n{} {}",
                paint("33", "✗"),
                paint(
                    "1",
                    &format!("[{}] {}", difference.priority.label(), difference.id)
                )
            );
            for line in difference.diff.iter().take(TERMINAL_LINES) {
                let line = match line.chars().next() {
                    Some('-') => paint("31", line),
                    Some('+') => paint("32", line),
                    _ => paint("36", line),
                };
                eprintln!("    {line}");
            }
            if difference.diff.len() > TERMINAL_LINES {
                eprintln!(
                    "    … {} more lines",
                    difference.diff.len() - TERMINAL_LINES
                );
            }
        }
    }
    eprintln!(
        "\n{}",
        paint(
            "1",
            &format!(
                "Summary (- {}, + javak-lsp)",
                reference_names(reports, " / ", asked)
            )
        )
    );
    eprintln!("{}", summary_table(reports, asked));
}

/// ` (+ 8 known)` when the project has questions on the reviewed list.
fn known_note(report: &RepoReport) -> String {
    if report.known.is_empty() {
        String::new()
    } else {
        format!(" (+ {} known)", report.known.len())
    }
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(10)]
}

/// The servers that were asked about the project of `report` before they
/// were ready.
fn not_ready(report: &RepoReport) -> Vec<&str> {
    [
        (&report.jdtls, report.reference.as_str()),
        (&report.javak, "javak-lsp"),
    ]
    .into_iter()
    .filter(|(started, _)| !started.ready)
    .map(|(_, server)| server)
    .collect()
}

fn summary_table(reports: &[RepoReport], asked: &str) -> String {
    let mut table = String::new();
    let reference = reference_names(reports, " / ", asked);
    let _ = writeln!(
        table,
        "| project | agree | {reference} startup | javak startup | {reference} says ready | javak says ready | {reference} index wait | javak index wait |"
    );
    let _ = writeln!(table, "| --- | --- | --- | --- | --- | --- | --- | --- |");
    for report in reports {
        let _ = writeln!(
            table,
            "| {}{} | {}/{}{} | {} | {} | {} | {} | {} | {} |",
            report.repo,
            if not_ready(report).is_empty() {
                ""
            } else {
                " ⚠️ not ready"
            },
            report.agreed(),
            report.total,
            known_note(report),
            report.jdtls.startup(),
            report.javak.startup(),
            report.jdtls.says_ready(),
            report.javak.says_ready(),
            report.jdtls.index(),
            report.javak.index(),
        );
    }
    for report in reports {
        for server in not_ready(report) {
            let _ = writeln!(
                table,
                "\n⚠️ **{}: {server} was not ready when it was asked.** \
                 It had not finished its startup, so its answers, its agree count and its times \
                 there are not normal results. They are in the numbers of this report.",
                report.repo
            );
        }
    }
    let _ = writeln!(
        table,
        "\nStartup is the time from the start of the process until the server is done: until \
         its last message before it stays quiet. `says ready` is the time until its ready \
         message, and a server can say that it is ready while it still builds the project. The \
         benchmark then waits for some seconds of quiet, which are in neither time. The index \
         wait is how long the first `workspace/symbol` takes after this quiet. All of these are \
         measured once. Each server gets a clean copy of the project, but the caches outside of \
         it are not cleared (the build tool's, and those a server keeps in the home directory), \
         so a startup can be warm."
    );
    let mut methods: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for report in reports {
        for (method, (agree, total)) in &report.by_method {
            let entry = methods.entry(method).or_default();
            entry.0 += agree;
            entry.1 += total;
        }
    }
    let priority_of = |name: &str| {
        ALL_METHODS
            .iter()
            .find(|method| method.name() == name)
            .map_or(Priority::P2, |method| method.priority())
    };
    let mut by_priority: BTreeMap<Priority, (usize, usize)> = BTreeMap::new();
    for (method, (agree, total)) in &methods {
        let entry = by_priority.entry(priority_of(method)).or_default();
        entry.0 += agree;
        entry.1 += total;
    }
    let _ = writeln!(table, "\n| priority | agree |");
    let _ = writeln!(table, "| --- | --- |");
    for (priority, (agree, total)) in by_priority {
        let mark = if agree == total { "✅" } else { "❌" };
        let _ = writeln!(table, "| {} | {mark} {agree}/{total} |", priority.label());
    }
    table.push_str(&latency::tables(reports, priority_of));
    table
}

/// The report as a pull request comment: the summary, then each project's
/// differences folded away.
/// The report as Markdown. `seed`, when the questions were random, is
/// shown under the heading with the command that asks them again.
pub(super) fn markdown(reports: &[RepoReport], seed: Option<u64>, asked: &str) -> String {
    let agreed: usize = reports.iter().map(RepoReport::agreed).sum();
    let total: usize = reports.iter().map(|report| report.total).sum();
    let questions = match seed {
        Some(seed) => format!(
            "Random questions, seed **`{seed}`**. Replay: `just benchmark \"\" {seed}` \
             (`JDTLS_COMPAT_SEED={seed}`), or run this workflow with seed `{seed}`.\n\n"
        ),
        None => "Evenly spaced questions.\n\n".to_owned(),
    };
    let failed: usize = reports.iter().map(|report| report.jdtls_failed.len()).sum();
    let reference = reference_names(reports, " / ", asked);
    let left_out = if failed == 0 {
        String::new()
    } else {
        format!(" {failed} more questions were not compared: {reference} failed on them (below).")
    };
    let mut body = format!(
        "{}\n## javak-lsp vs {reference}\n\n{questions}**{agreed}/{total}** answers agree with {reference}.{left_out}\n\n{}",
        comment_mark(reports, asked),
        summary_table(reports, asked)
    );
    let jdks: Vec<_> = reports
        .iter()
        .filter(|report| !report.jdk.is_empty())
        .collect();
    if !jdks.is_empty() {
        body.push_str("\nJDK each project and both servers ran on:\n");
        for report in jdks {
            let _ = writeln!(body, "- {}: `{}`", report.repo, report.jdk);
        }
    }
    if failed > 0 {
        body.push_str(&format!(
            "\n<details><summary>Not compared: {reference} failed</summary>\n\n"
        ));
        for report in reports {
            for (id, said) in &report.jdtls_failed {
                let _ = writeln!(body, "- `{id}`: {said}");
            }
        }
        body.push_str("\n</details>\n");
    }
    let known: usize = reports.iter().map(|report| report.known.len()).sum();
    if known > 0 {
        body.push_str(&format!(
            "\n<details><summary>{known} known reference differences (not counted: not in agree, \
             not in differ)</summary>\n\nThe Maintainer reviewed these questions: the answer of the \
             reference server is wrong by the language rule, and both answers are pinned by hash \
             (`known_differences.toml`).\n\n"
        ));
        for report in reports {
            for entry in &report.known {
                let _ = writeln!(
                    body,
                    "- **{}** `{}`: {} Evidence: {}",
                    report.repo,
                    entry.id(),
                    entry.reason,
                    entry.evidence
                );
            }
        }
        body.push_str("\n</details>\n");
    }
    let stale: usize = reports.iter().map(|report| report.stale.len()).sum();
    if stale > 0 {
        body.push_str(&format!(
            "\n<details><summary>{stale} stale entries in known_differences.toml</summary>\n\n\
             An answer changed, so the entry no longer applies. Review it.\n\n"
        ));
        for report in reports {
            for (id, why) in &report.stale {
                let _ = writeln!(body, "- **{}** `{id}`: {why}", report.repo);
            }
        }
        body.push_str("\n</details>\n");
    }
    let masked: usize = reports.iter().map(|report| report.masked.len()).sum();
    if masked > 0 {
        body.push_str(&format!(
            "\n<details><summary>{masked} agreed only through the issue #94 mask</summary>\n\n\
             After a `)` is removed, agreement needs just one diagnostic in common \
             (https://github.com/adzimzf/javak-lsp/issues/94: javak-lsp does not reproduce \
             the Kotlin parser's error recovery or the semantic errors derived from it).\n\n"
        ));
        for report in reports {
            for id in &report.masked {
                let _ = writeln!(body, "- `{id}`");
            }
        }
        body.push_str("\n</details>\n");
    }
    let mut truncated = false;
    for report in reports {
        let reopened = &report.open_then_definition.differences;
        if report.differences.is_empty() && reopened.is_empty() {
            continue;
        }
        let mut section = format!(
            "\n<details><summary><b>{}</b> @ <code>{}</code>: {} differ{}</summary>\n\n",
            report.repo,
            short(&report.commit),
            report.differences.len(),
            if reopened.is_empty() {
                String::new()
            } else {
                format!(", and {} asked at once after didOpen", reopened.len())
            }
        );
        // The few that were asked after an open come first: a cut keeps them.
        for difference in reopened.iter().chain(&report.differences) {
            let mut block = format!(
                "**{}** `{}`\n```diff\n",
                difference.priority.label(),
                difference.id
            );
            for line in difference.diff.iter().take(COMMENT_LINES) {
                block.push_str(line);
                block.push('\n');
            }
            if difference.diff.len() > COMMENT_LINES {
                let _ = writeln!(
                    block,
                    "… {} more lines",
                    difference.diff.len() - COMMENT_LINES
                );
            }
            block.push_str("```\n");
            if body.len() + section.len() + block.len() > COMMENT_LIMIT {
                truncated = true;
                break;
            }
            section.push_str(&block);
        }
        section.push_str("\n</details>\n");
        body.push_str(&section);
        if truncated {
            break;
        }
    }
    if truncated {
        body.push_str("\n_The rest is cut; the full report is in the workflow's artifacts._\n");
    }
    body
}

/// Adds the report to the pull request of this branch, or replaces the one
/// an earlier run added. Needs `gh` and `GITHUB_REPOSITORY`; the pull
/// request is `JDTLS_COMPAT_PR`, else the open one whose head is this
/// branch.
pub(super) fn comment_on_pull_request(body_file: &Path, mark: &str) {
    let Ok(repository) = std::env::var("GITHUB_REPOSITORY") else {
        eprintln!("not commenting: GITHUB_REPOSITORY is not set");
        return;
    };
    let pull_request = std::env::var("JDTLS_COMPAT_PR")
        .ok()
        .filter(|number| !number.is_empty())
        .or_else(|| {
            let branch = std::env::var("GITHUB_HEAD_REF")
                .ok()
                .filter(|branch| !branch.is_empty())
                .or_else(|| std::env::var("GITHUB_REF_NAME").ok())?;
            gh(&[
                "pr",
                "list",
                "--repo",
                &repository,
                "--head",
                &branch,
                "--state",
                "open",
                "--json",
                "number",
                "--jq",
                ".[0].number",
            ])
        });
    let Some(pull_request) = pull_request else {
        eprintln!("not commenting: no open pull request for this branch");
        return;
    };
    let existing = gh(&[
        "api",
        "--paginate",
        &format!("repos/{repository}/issues/{pull_request}/comments"),
        "--jq",
        &format!(".[] | select(.body | contains(\"{mark}\")) | .id"),
    ])
    .and_then(|ids| ids.lines().next().map(str::to_owned));
    let body = format!("body=@{}", body_file.display());
    let outcome = match &existing {
        Some(id) => gh(&[
            "api",
            "-X",
            "PATCH",
            &format!("repos/{repository}/issues/comments/{id}"),
            "-F",
            &body,
            "--jq",
            ".html_url",
        ]),
        None => gh(&[
            "api",
            "-X",
            "POST",
            &format!("repos/{repository}/issues/{pull_request}/comments"),
            "-F",
            &body,
            "--jq",
            ".html_url",
        ]),
    };
    match outcome {
        Some(url) => eprintln!(
            "{} the comment on #{pull_request}: {url}",
            if existing.is_some() {
                "updated"
            } else {
                "added"
            }
        ),
        None => eprintln!("commenting on #{pull_request} failed"),
    }
}

/// What `gh args…` prints, trimmed; `None` when it fails or prints nothing.
pub(super) fn gh(arguments: &[&str]) -> Option<String> {
    let output = Command::new("gh").args(arguments).output().ok()?;
    if !output.status.success() {
        eprintln!(
            "gh {}: {}",
            arguments[0],
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::super::record::{DocumentMessage, Message, Startup};
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    fn recording(server: &str, answers: Vec<(&str, &str, Option<&str>)>) -> Recording {
        let answers = answers
            .into_iter()
            .map(|(id, line, failed)| Answer {
                probe: serde_json::from_value(serde_json::json!({
                    "id": id, "file": "A.java", "method": "References",
                    "line": 0, "character": 0, "word": "a", "edit": null,
                }))
                .expect("a probe"),
                answer: line.to_owned(),
                cursor_line: None,
                latency_ms: None,
                resolve_ms: None,
                failed: failed.map(str::to_owned),
            })
            .collect();
        Recording {
            server: server.to_owned(),
            repo: "demo".to_owned(),
            commit: "0".to_owned(),
            jdk: String::new(),
            ready: true,
            import_seconds: 0.0,
            startup: None,
            answers,
            documents: Vec::new(),
            open_then_definition: None,
        }
    }

    #[test]
    fn each_reference_server_keeps_a_comment_of_its_own() {
        let java = compare(
            &recording("jdtls", vec![("one", "x", None)]),
            &recording("javak-lsp", vec![("one", "x", None)]),
        );
        let kotlin = compare(
            &recording("kotlin-lsp", vec![("one", "x", None)]),
            &recording("javak-lsp", vec![("one", "y", None)]),
        );
        // The Java comment keeps the mark it always had, so a pull request
        // that has one updates it.
        assert_eq!(
            comment_mark(&[java], "jdtls"),
            "<!-- javak-lsp-jdtls-compat -->"
        );
        let markdown = markdown(&[kotlin], None, "jdtls");
        assert!(
            markdown
                .starts_with("<!-- javak-lsp-kotlin-lsp-compat -->\n## javak-lsp vs kotlin-lsp")
        );
        assert!(markdown.contains("**0/1** answers agree with kotlin-lsp."));
        assert!(!markdown.contains("jdtls"));
    }

    /// A recording with times: each question is its request, its answer and
    /// its latency.
    fn timed(server: &str, repo: &str, asked: &[(Method, &str, Option<f64>)]) -> Recording {
        let mut recording = recording(server, vec![("", "null", None); asked.len()]);
        recording.repo = repo.to_owned();
        recording.startup = Some(Startup {
            settled_ms: Some(8100.0),
            ready_ms: Some(6250.0),
            index_ms: Some(40.0),
        });
        for (index, (method, line, latency)) in asked.iter().enumerate() {
            let answer = &mut recording.answers[index];
            answer.probe.id = format!("{index}");
            answer.probe.method = *method;
            answer.answer = (*line).to_owned();
            answer.latency_ms = *latency;
        }
        recording
    }

    #[test]
    fn each_request_shows_the_times_of_both_servers_on_the_same_questions() {
        let hover = Method::Hover;
        let mut jdtls = timed(
            "jdtls",
            "demo",
            &[
                (hover, "1", Some(10.0)),
                (hover, "1", Some(30.0)),
                (hover, "1", Some(9000.0)),
                (hover, "1", Some(20.0)),
                (Method::Completion, "[]", Some(50.0)),
                (Method::Rename, "1", Some(9000.0)),
            ],
        );
        let mut javak = timed(
            "javak-lsp",
            "demo",
            &[
                (hover, "1", Some(0.25)),
                (hover, "2", Some(0.75)),
                // No time: jdtls's 9000 ms are left out too.
                (hover, "1", None),
                // A failure: its fast answer is no answer.
                (hover, "1", Some(0.01)),
                (Method::Completion, "[]", Some(5.0)),
                (Method::Rename, "1", Some(1.0)),
            ],
        );
        javak.answers[3].failed = Some("boom".to_owned());
        jdtls.answers[5].failed = Some("boom".to_owned());
        jdtls.answers[4].resolve_ms = Some(vec![1.0, 3.0]);
        javak.answers[4].resolve_ms = Some(vec![0.5]);
        for (recording, millis) in [(&mut jdtls, Some(4.0)), (&mut javak, Some(300.0))] {
            recording.documents = vec![DocumentMessage {
                message: Message::Opened,
                of: "A.java".to_owned(),
                millis,
            }];
        }
        let table = summary_table(&[compare(&jdtls, &javak)], "jdtls");
        for row in [
            "| project | agree | jdtls startup | javak startup | jdtls says ready | javak says ready | jdtls index wait | javak index wait |",
            "| demo | 4/5 | 8.10s | 8.10s | 6.25s | 6.25s | 0.04s | 0.04s |",
            "| priority | request | agree | n | left out | median | p99 |",
            "| P0 | hover | ❌ 3/4 | 2 | 2 | 20.0 / 0.50 | 30.0 / 0.75 |",
            "| P0 | completion | ✅ 1/1 | 1 | 0 | 50.0 / 5.00 | 50.0 / 5.00 |",
            "| P0 | completionItem/resolve, one item | – | 2 / 1 | 0 | 2.00 / 0.50 | 3.00 / 0.50 |",
            "| P1 | rename | – | 0 | 1 | not measured | not measured |",
            "| document message | n | left out | median | p99 |",
            "| didOpen | 1 | 0 | 4.00 / 300.0 | 4.00 / 300.0 |",
        ] {
            assert!(
                table.contains(&format!("{row}\n")),
                "{row}\nis not in\n{table}"
            );
        }
        assert!(table.contains("With fewer than 100 times, the p99 is the slowest one."));
        assert!(
            table.contains("`median` is the middle time, or the mean of the two in the middle.")
        );
        assert!(!table.contains("open a file"));
        for gone in ["avg", "p90", "max"] {
            assert!(!table.contains(gone), "{gone} is in\n{table}");
        }
    }

    #[test]
    fn a_definition_at_once_after_an_open_has_a_row_and_no_other_count() {
        let place = r#"[{"uri":"a"}]"#;
        let recorded = |server: &str, opened: &[(&str, Option<f64>, Option<&str>)]| {
            let mut recording = timed(server, "demo", &[(Method::Definition, place, Some(2.0))]);
            let answers = opened.iter().enumerate();
            recording.open_then_definition = Some(
                answers
                    .map(|(index, (answer, latency, failed))| {
                        let mut asked = recording.answers[0].clone();
                        asked.probe.id = format!("q{index}");
                        asked.answer = (*answer).to_owned();
                        asked.latency_ms = *latency;
                        asked.failed = failed.map(str::to_owned);
                        asked
                    })
                    .collect(),
            );
            recording
        };
        let failure = r#"{"failed":"boom"}"#;
        let jdtls = recorded(
            "jdtls",
            &[
                (place, Some(60.0), None),
                (place, Some(80.0), None),
                (place, Some(9000.0), None),
                (failure, Some(9000.0), Some("boom")),
                (place, None, None),
                (place, Some(9000.0), None),
            ],
        );
        let javak = recorded(
            "javak-lsp",
            &[
                (place, Some(500.0), None),
                // Another place: in the times, and shown as a difference.
                (r#"[{"uri":"b"}]"#, Some(700.0), None),
                // Nothing found, a failure of the other server, no time,
                // and not asked: left out for both.
                ("[]", Some(0.1), None),
                (place, Some(0.1), None),
                (place, Some(0.1), None),
            ],
        );
        let body = markdown(&[compare(&jdtls, &javak)], None, "jdtls");
        let rows = "| P0 | definition | ✅ 1/1 | 1 | 0 | 2.00 / 2.00 | 2.00 / 2.00 |\n\
             | P0 | open a file, then definition | ❌ 2/5 | 2 | 4 | 70.0 / 600.0 | 80.0 / 700.0 |\n";
        assert!(body.contains(rows), "{body}");
        assert!(body.contains("this is a later open and not the first one"));
        assert!(body.contains("**1/1** answers agree with jdtls."));
        assert!(body.contains("| demo | 1/1 |"));
        assert!(body.contains("0 differ, and 3 asked at once after didOpen</summary>"));
        assert!(body.contains("`q1 (at once after didOpen)`\n```diff\n- "));
        assert!(body.contains("`q5 (at once after didOpen)`\n```diff\n+ (not asked)"));
    }

    #[test]
    fn projects_share_a_table_only_with_the_same_reference_server() {
        let report = |server: &str, repo: &str, theirs: f64, ours: f64| {
            compare(
                &timed(server, repo, &[(Method::Hover, "1", Some(theirs))]),
                &timed("javak-lsp", repo, &[(Method::Hover, "1", Some(ours))]),
            )
        };
        let java = || {
            vec![
                report("jdtls", "a", 10.0, 1.0),
                report("jdtls", "b", 20.0, 3.0),
            ]
        };
        let pooled = "| P0 | hover | ✅ 2/2 | 2 | 0 | 15.0 / 2.00 | 20.0 / 3.00 |";
        let table = summary_table(&java(), "jdtls");
        assert!(table.contains(pooled), "{table}");

        let kotlin = summary_table(&[report("kotlin-lsp", "k", 500.0, 7.0)], "jdtls");
        assert!(kotlin.contains("`kotlin-lsp / javak-lsp`"));
        assert!(kotlin.contains("| 500.0 / 7.00 |"));
        assert!(!kotlin.contains("jdtls"));

        let mut both = java();
        both.push(report("kotlin-lsp", "k", 500.0, 7.0));
        let table = summary_table(&both, "jdtls");
        assert!(table.contains(pooled), "{table}");
        assert!(table.contains("| P0 | hover | ✅ 1/1 | 1 | 0 | 500.0 / 7.00 | 500.0 / 7.00 |"));
    }

    #[test]
    fn a_time_that_was_not_measured_is_never_zero() {
        let old = recording("jdtls", vec![("one", "x", None)]);
        let mut javak = recording("javak-lsp", vec![("one", "x", None)]);
        javak.answers[0].latency_ms = Some(1.0);
        javak.ready = false;
        let table = summary_table(&[compare(&old, &javak)], "jdtls");
        assert!(
            table.contains(
                "| demo ⚠️ not ready | 1/1 | not measured | (not ready) | not measured | (not ready) | not measured | not measured |"
            )
        );
        assert!(table.contains("**demo: javak-lsp was not ready when it was asked"));
        assert!(!table.contains("demo: jdtls was not ready"));
        assert!(table.contains("| references | ✅ 1/1 | 0 | 1 | not measured | not measured |"));
        assert!(!table.contains("0.00"));
    }

    #[test]
    fn a_run_that_compared_nothing_names_the_server_it_was_about() {
        let body = markdown(&[], None, "kotlin-lsp");
        assert!(body.starts_with("<!-- javak-lsp-kotlin-lsp-compat -->"));
        assert!(!body.contains("jdtls"));
    }

    /// It said it was ready and was still at work at the deadline.
    #[test]
    fn a_server_that_was_not_done_at_the_deadline_is_not_ready() {
        let asked = [(Method::Hover, "1", Some(1.0))];
        let jdtls = timed("jdtls", "demo", &asked);
        let mut javak = timed("javak-lsp", "demo", &asked);
        let ready = summary_table(&[compare(&jdtls, &javak)], "jdtls");
        assert!(!ready.contains("not ready"), "{ready}");

        javak.startup = Some(Startup {
            settled_ms: None,
            ready_ms: None,
            index_ms: Some(40.0),
        });
        let body = markdown(&[compare(&jdtls, &javak)], None, "jdtls");
        assert!(body.contains(
            "| demo ⚠️ not ready | 1/1 | 8.10s | (not ready) | 6.25s | (not ready) | 0.04s | 0.04s |"
        ));
        assert!(body.contains("**demo: javak-lsp was not ready when it was asked"));
        // The answers are compared as ever.
        assert!(body.contains("| P0 | hover | ✅ 1/1 | 1 | 0 | 1.00 / 1.00 | 1.00 / 1.00 |"));
    }

    #[test]
    fn a_long_report_stays_a_comment() {
        let reports: Vec<RepoReport> = (0..8)
            .map(|repo| {
                let asked = |line: &'static str| {
                    ALL_METHODS
                        .iter()
                        .cycle()
                        .take(400)
                        .map(|method| (*method, line, Some(12345.678)))
                        .collect::<Vec<_>>()
                };
                let (theirs, ours) = (r#"["a long answer"]"#, r#"["another long answer"]"#);
                compare(
                    &timed("jdtls", &format!("project-{repo}"), &asked(theirs)),
                    &timed("javak-lsp", &format!("project-{repo}"), &asked(ours)),
                )
            })
            .collect();
        let body = markdown(&reports, None, "jdtls");
        assert!(body.contains("The rest is cut"));
        assert!(body.contains("| project-7 | "));
        assert!(body.len() < 65_536, "{}", body.len());
    }

    #[test]
    fn a_question_jdtls_failed_on_is_not_compared() {
        let jdtls = recording(
            "jdtls",
            vec![
                ("one", "x", None),
                (
                    "two",
                    r#"{"failed":"NullPointerException"}"#,
                    Some("NullPointerException"),
                ),
            ],
        );
        let javak = recording("javak-lsp", vec![("one", "x", None), ("two", "y", None)]);
        let report = compare(&jdtls, &javak);
        assert_eq!((report.agreed(), report.total), (1, 1));
        assert!(report.differences.is_empty());
        assert_eq!(
            report.jdtls_failed,
            [("two".to_owned(), "NullPointerException".to_owned())]
        );
    }

    #[test]
    fn a_question_javak_failed_on_differs() {
        let jdtls = recording("jdtls", vec![("one", "x", None)]);
        let javak = recording(
            "javak-lsp",
            vec![("one", r#"{"failed":"boom"}"#, Some("boom"))],
        );
        let report = compare(&jdtls, &javak);
        assert_eq!((report.agreed(), report.total), (0, 1));
    }

    #[test]
    fn a_diff_shows_only_what_changed() {
        let diff = diff(&lines("a b c d"), &lines("a x c d e"));
        assert_eq!(diff, ["@@ line 2", "- b", "+ x", "@@ line 5", "+ e"]);
    }

    #[test]
    fn the_acknowledged_jdtls_javadoc_garble_is_no_disagreement_but_a_word_is() {
        let list = |documentation: &str| {
            serde_json::json!({"isIncomplete": false, "items": [{
                "label": "isBlank", "kind": 2, "detail": "String.isBlank() : boolean",
                "documentation": {"kind": "markdown", "value": documentation},
            }]})
            .to_string()
        };
        let garbled = list(
            "Returns .`true}if the string is `[empty}or contains\nonly](<library>/java.base/java/lang/String.java)[white space}codepoints,\notherwise](<library>/java.base/java/lang/Character.java)`false`\n\n* **Returns:**\n  * \n* **Since:**\n  * 11",
        );
        let correct = list(
            "Returns `true` if the string is [empty](<library>/java.base/java/lang/String.java) or contains only [white space](<library>/java.base/java/lang/Character.java) codepoints, otherwise `false`.\n\n* **Returns:**\n  * `true`\n* **Since:**\n  * 11",
        );
        let changed = correct.replace("otherwise", "else");
        let completion = |line: &str| {
            let mut recording = recording("x", vec![("c", line, None)]);
            recording.answers[0].probe.method = super::super::probe::Method::Completion;
            recording.answers[0].cursor_line = Some("text.isB".to_owned());
            recording
        };
        assert!(
            compare(&completion(&garbled), &completion(&correct))
                .differences
                .is_empty()
        );
        assert_eq!(
            compare(&completion(&garbled), &completion(&changed))
                .differences
                .len(),
            1
        );
    }

    #[test]
    fn answers_are_compared_as_the_cases_compare_them() {
        // Diagnostics are a set, and none is `null` or `[]`.
        let mut jdtls = recording("jdtls", vec![("d", "[1,2]", None), ("e", "null", None)]);
        let mut javak = recording("javak-lsp", vec![("d", "[2,1]", None), ("e", "[]", None)]);
        for recording in [&mut jdtls, &mut javak] {
            for answer in &mut recording.answers {
                answer.probe.method = super::super::probe::Method::Diagnostics;
            }
        }
        assert_eq!(compare(&jdtls, &javak).differences.len(), 0);
        // A reference is exact, down to the column.
        let jdtls = recording("jdtls", vec![("r", r#"[{"range":1}]"#, None)]);
        let javak = recording("javak-lsp", vec![("r", r#"[{"range":2}]"#, None)]);
        let report = compare(&jdtls, &javak);
        assert_eq!(
            report.differences[0].diff,
            [r#"- {"range":1}"#, r#"+ {"range":2}"#]
        );
    }

    /// Issue #94: after a `)` is removed one shared diagnostic is agreement.
    #[test]
    fn issue_94_mask_agrees_on_one_shared_diagnostic_after_a_paren_is_removed() {
        let (a, b, c) = (
            r#"{"code":"A","message":"m","range":1}"#,
            r#"{"code":"B","message":"m","range":2}"#,
            r#"{"code":"C","message":"m","range":3}"#,
        );
        let diagnostics = |server: &str, note: Option<&str>, answer: String| {
            let mut recording = recording(server, vec![("d", &answer, None)]);
            let probe = &mut recording.answers[0].probe;
            probe.method = Method::Diagnostics;
            probe.edit = note.map(|note| super::super::probe::Edit {
                start: 0,
                end: 0,
                text: String::new(),
                note: note.to_owned(),
            });
            recording
        };
        let paren = Some("a `)` removed");
        let run = |note: Option<&str>, expected: String, actual: String| {
            compare(
                &diagnostics("kotlin-lsp", note, expected),
                &diagnostics("javak-lsp", note, actual),
            )
        };
        // One in common: agreed, and said so.
        let report = run(paren, format!("[{a},{b},{c}]"), format!("[{c}]"));
        assert!(report.differences.is_empty());
        assert_eq!((report.agreed(), report.masked.len()), (1, 1));
        assert!(markdown(&[report], None, "jdtls").contains("issue #94 mask"));
        // None in common still fails.
        let report = run(paren, format!("[{a},{b}]"), format!("[{c}]"));
        assert_eq!((report.differences.len(), report.masked.len()), (1, 0));
        let report = run(paren, format!("[{a}]"), "[]".to_owned());
        assert_eq!(report.differences.len(), 1);
        // Another edit, and no edit, stay exact.
        for note in [Some("a `;` removed"), None] {
            let report = run(note, format!("[{a},{b}]"), format!("[{b}]"));
            assert_eq!((report.differences.len(), report.masked.len()), (1, 0));
        }
    }

    #[test]
    fn an_answer_is_shown_a_line_to_an_element() {
        assert_eq!(
            shown_lines(r#"[{"a":1},{"b":2}]"#, false),
            [r#"{"a":1}"#, r#"{"b":2}"#]
        );
        assert_eq!(
            shown_lines(r#"{"items":[1],"up":[]}"#, false),
            ["items:", "  1", "up: []"]
        );
        assert_eq!(shown_lines("[2,1]", true), ["2 1"]);
        assert_eq!(shown_lines("[[2],[1]]", true), ["[1]", "[2]"]);
    }

    #[test]
    fn a_one_line_answer_has_no_marker() {
        assert_eq!(diff(&lines("a"), &lines("b")), ["- a", "+ b"]);
    }
}
