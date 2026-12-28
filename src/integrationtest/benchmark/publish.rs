//! What a scheduled benchmark run hands on: the agreement score of every
//! request (`scores.json`, which feeds the README's feature table) and one
//! GitHub issue for each `P0` or `P1` request whose answers differ.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Value, json};

use super::catalog::REPOS;
use super::probe::{Method, Priority};
use super::report::{ALL_METHODS, Difference, RepoReport, gh};

/// How many differences one issue shows, and how many diff lines each.
const SHOWN_DIFFERENCES: usize = 5;
const SHOWN_LINES: usize = 20;
/// The label of every issue this file owns.
const LABEL: &str = "benchmark";

/// The language a reference server stands for.
fn language(reference: &str) -> &'static str {
    if reference == "kotlin-lsp" {
        "kotlin"
    } else {
        "java"
    }
}

/// The reference server of the run: the one of its reports, else `asked`.
fn reference<'a>(reports: &'a [RepoReport], asked: &'a str) -> &'a str {
    reports
        .first()
        .map_or(asked, |report| report.reference.as_str())
}

/// How many answers agree, of how many asked, for `method` over all
/// compared projects.
fn counts(reports: &[RepoReport], method: Method) -> (usize, usize) {
    reports
        .iter()
        .filter_map(|report| report.by_method.get(&method.name()))
        .fold((0, 0), |sum, (agreed, asked)| {
            (sum.0 + agreed, sum.1 + asked)
        })
}

/// How many questions of `method` the reviewed list of known reference
/// differences keeps out of the count.
fn known_in(reports: &[RepoReport], method: Method) -> usize {
    reports
        .iter()
        .flat_map(|report| &report.known)
        .filter(|entry| entry.request == method.name())
        .count()
}

/// Per request: how many answers agree, of how many asked, over all
/// compared projects. Requests nobody asked are left out.
pub(super) fn scores(reports: &[RepoReport], asked: &str, seed: Option<u64>) -> Value {
    let reference = reference(reports, asked);
    let mut methods = serde_json::Map::new();
    let (mut agree, mut total) = (0, 0);
    for method in ALL_METHODS {
        let (agreed, asked) = counts(reports, method);
        if asked == 0 {
            continue;
        }
        agree += agreed;
        total += asked;
        let known = known_in(reports, method);
        let mut score = json!({
            "lsp": method.lsp(),
            "priority": method.priority().label(),
            "agree": agreed,
            "total": asked,
        });
        if known > 0 {
            score["known"] = known.into();
        }
        methods.insert(method.name(), score);
    }
    json!({
        "language": language(reference),
        "reference": reference,
        "seed": seed,
        "agree": agree,
        "total": total,
        "known": reports.iter().map(|report| report.known.len()).sum::<usize>(),
        "projects": projects(reports),
        "methods": methods,
    })
}

/// The projects the run compared, each with the address of its repository.
fn projects(reports: &[RepoReport]) -> Vec<Value> {
    reports
        .iter()
        .filter_map(|report| REPOS.iter().find(|repo| repo.name == report.repo))
        .map(|repo| json!({ "name": repo.name, "url": repo.url }))
        .collect()
}

/// Writes `scores.json` beside the report.
pub(super) fn write_scores(reports: &[RepoReport], asked: &str, seed: Option<u64>, out: &Path) {
    let file = out.join("scores.json");
    let text = serde_json::to_string_pretty(&scores(reports, asked, seed))
        .expect("the scores are plain JSON");
    std::fs::write(&file, text + "\n").expect("the scores are writable");
    eprintln!("scores: {}", file.display());
}

/// The title of the issue about `method`: the same every run, so a later
/// run finds the issue an earlier one opened.
fn title(method: Method, reference: &str) -> String {
    format!(
        "Benchmark: {} differs from {reference} ({}, {})",
        method.lsp(),
        method.priority().label(),
        language(reference)
    )
}

type Found<'a> = Vec<(&'a str, &'a Difference)>;

/// The differences of `P0` and `P1` requests, grouped by request, each with
/// the project it was found in.
fn grouped(reports: &[RepoReport]) -> BTreeMap<&'static str, (Method, Found<'_>)> {
    let mut groups: BTreeMap<&'static str, (Method, Found<'_>)> = BTreeMap::new();
    for report in reports {
        for difference in &report.differences {
            if difference.priority == Priority::P2 {
                continue;
            }
            groups
                .entry(difference.method.lsp())
                .or_insert_with(|| (difference.method, Vec::new()))
                .1
                .push((report.repo.as_str(), difference));
        }
    }
    groups
}

fn body(
    method: Method,
    found: &Found<'_>,
    reports: &[RepoReport],
    reference: &str,
    seed: Option<u64>,
) -> String {
    let (agree, total) = counts(reports, method);
    let mut text = format!(
        "javak-lsp answers `{}` differently from {reference} in the last benchmark run: \
         **{agree}/{total}** answers agree. Priority: **{}**.\n\n",
        method.lsp(),
        method.priority().label()
    );
    if let Some(seed) = seed {
        let _ = writeln!(
            text,
            "Replay: `just benchmark \"\" {seed}` (`JDTLS_COMPAT_SEED={seed}`)."
        );
    }
    if let (Ok(server), Ok(repository), Ok(run)) = (
        std::env::var("GITHUB_SERVER_URL"),
        std::env::var("GITHUB_REPOSITORY"),
        std::env::var("GITHUB_RUN_ID"),
    ) {
        let _ = writeln!(text, "Run: {server}/{repository}/actions/runs/{run}");
    }
    let _ = writeln!(text, "\n`-` is {reference}'s answer, `+` is javak-lsp's.");
    for (repo, difference) in found.iter().take(SHOWN_DIFFERENCES) {
        let _ = write!(text, "\n**{repo}**: `{}`\n\n```diff\n", difference.id);
        for line in difference.diff.iter().take(SHOWN_LINES) {
            let _ = writeln!(text, "{line}");
        }
        if difference.diff.len() > SHOWN_LINES {
            let _ = writeln!(text, "… {} more lines", difference.diff.len() - SHOWN_LINES);
        }
        text.push_str("```\n");
    }
    if found.len() > SHOWN_DIFFERENCES {
        let _ = writeln!(
            text,
            "\n{} more differences are in the run's `benchmark` artifact.",
            found.len() - SHOWN_DIFFERENCES
        );
    }
    text.push_str(
        "\nThe scheduled benchmark updates this issue. Close it when the answers agree.\n",
    );
    text
}

/// Opens one issue for each `P0` or `P1` request that disagrees, or
/// replaces the text of the one that is still open. Needs `gh` and
/// `GITHUB_REPOSITORY`. A closed issue is not reopened: a later run that
/// finds the request still different opens a new one.
pub(super) fn file_issues(reports: &[RepoReport], asked: &str, seed: Option<u64>) {
    let Ok(repository) = std::env::var("GITHUB_REPOSITORY") else {
        eprintln!("not filing issues: GITHUB_REPOSITORY is not set");
        return;
    };
    let reference = reference(reports, asked);
    let listed = gh(&[
        "api",
        "--paginate",
        &format!("repos/{repository}/issues?state=open&labels={LABEL}&per_page=100"),
        "--jq",
        ".[] | select(.pull_request == null) | \"\\(.number)\\t\\(.title)\"",
    ])
    .unwrap_or_default();
    let open: BTreeMap<&str, &str> = listed
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .map(|(number, title)| (title, number))
        .collect();
    let file = std::env::temp_dir().join("javak-benchmark-issue.md");
    for (method, found) in grouped(reports).values() {
        let title = title(*method, reference);
        std::fs::write(&file, body(*method, found, reports, reference, seed))
            .expect("the issue text is writable");
        let text = format!("body=@{}", file.display());
        let outcome = match open.get(title.as_str()) {
            Some(number) => gh(&[
                "api",
                "-X",
                "PATCH",
                &format!("repos/{repository}/issues/{number}"),
                "-F",
                &text,
                "--jq",
                ".html_url",
            ]),
            None => gh(&[
                "api",
                "-X",
                "POST",
                &format!("repos/{repository}/issues"),
                "-f",
                &format!("title={title}"),
                "-F",
                &text,
                "-f",
                &format!("labels[]={LABEL}"),
                "-f",
                &format!("labels[]={}", method.priority().label()),
                "-f",
                &format!("labels[]={}", language(reference)),
                "--jq",
                ".html_url",
            ]),
        };
        match outcome {
            Some(url) => eprintln!("issue: {title}: {url}"),
            None => eprintln!("issue: {title}: failed"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_names_the_request_the_server_and_the_priority() {
        assert_eq!(
            title(Method::Hover, "jdtls"),
            "Benchmark: textDocument/hover differs from jdtls (P0, java)"
        );
        assert_eq!(
            title(Method::References, "kotlin-lsp"),
            "Benchmark: textDocument/references differs from kotlin-lsp (P1, kotlin)"
        );
    }

    #[test]
    fn scores_count_only_the_requests_that_were_asked() {
        let scores = scores(&[], "jdtls", Some(7));
        assert_eq!(scores["language"], "java");
        assert_eq!(scores["seed"], 7);
        assert_eq!(scores["total"], 0);
        assert!(scores["projects"].as_array().unwrap().is_empty());
        assert!(scores["methods"].as_object().unwrap().is_empty());
    }
}
