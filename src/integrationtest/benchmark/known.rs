//! The reviewed list of known reference differences
//! (`known_differences.toml`).
//!
//! A reference server is a hint, not the truth. Sometimes the Maintainer
//! has checked a question and found that the reference answer is wrong by
//! the language rule. The benchmark then shows the question as `known`, with
//! its reason, and does not count it as a disagreement.
//!
//! This is not a strip. A strip removes data that only the reference uses.
//! An entry here keeps both answers whole and pins them:
//!
//! - one entry is one question: project, request, file, `line:column`;
//! - it holds the SHA-256 of the reference answer and of javak's answer,
//!   as the harness writes them (`Answer::answer`, the project's directory
//!   masked);
//! - the entry applies only while both hashes match. If one answer changes,
//!   the difference is shown again as a normal difference, and the report
//!   says that the entry is stale (with the new hashes, to review);
//! - an entry without a reason or evidence, for an unknown project or an
//!   unknown request, stops the run.
//!
//! To add an entry, the Maintainer approves it. Copy the hashes from the
//! report of a run: a question that differs shows both hashes.

use sha2::{Digest, Sha256};

use super::catalog::REPOS;
use super::report::ALL_METHODS;

const FILE: &str = include_str!("known_differences.toml");

/// One reviewed question.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Known {
    pub(super) project: String,
    /// The request's short name (`Method::name`): `hover`, `definition`...
    pub(super) request: String,
    /// Below the project root, `/`-separated.
    pub(super) file: String,
    /// One-based, as in the question's id: `11:41`.
    pub(super) position: String,
    /// The language rule, or the evidence, that shows the reference is wrong.
    pub(super) reason: String,
    /// Where the evidence is: a file or a text.
    pub(super) evidence: String,
    pub(super) reference_sha256: String,
    pub(super) javak_sha256: String,
}

/// How a question relates to the list.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Judged<'a> {
    /// Listed, and both answers are the pinned ones.
    Known(&'a Known),
    /// Listed, but an answer changed: a normal difference, plus this note.
    Stale(&'a Known, String),
}

impl Known {
    /// The id of the question, as `probe.id` writes it.
    pub(super) fn id(&self) -> String {
        format!("{}:{} {}", self.file, self.position, self.request)
    }
}

/// The SHA-256 of an answer, in hex.
pub(super) fn hash(answer: &str) -> String {
    Sha256::digest(answer.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The list of `known_differences.toml`. A bad entry stops the run.
pub(super) fn list() -> Vec<Known> {
    parse(FILE).unwrap_or_else(|error| panic!("known_differences.toml: {error}"))
}

/// Reads the `[[known]]` entries of `text` and checks each one.
pub(super) fn parse(text: &str) -> Result<Vec<Known>, String> {
    let mut entries: Vec<Vec<(String, String)>> = Vec::new();
    for (number, line) in text
        .lines()
        .enumerate()
        .map(|(n, line)| (n + 1, line.trim()))
    {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line == "[[known]]" {
            entries.push(Vec::new());
            continue;
        }
        let Some(entry) = entries.last_mut() else {
            return Err(format!("line {number}: expected `[[known]]` first"));
        };
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {number}: expected `key = \"value\"`"));
        };
        let value = value.trim();
        let Some(value) = value
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
        else {
            return Err(format!("line {number}: the value must be in double quotes"));
        };
        entry.push((
            key.trim().to_owned(),
            value.replace("\\\"", "\"").replace("\\\\", "\\"),
        ));
    }
    let mut known = Vec::new();
    for (index, fields) in entries.iter().enumerate() {
        known.push(entry(index + 1, fields)?);
    }
    for (index, one) in known.iter().enumerate() {
        if known[..index]
            .iter()
            .any(|other| other.id() == one.id() && other.project == one.project)
        {
            return Err(format!("{} {}: listed twice", one.project, one.id()));
        }
    }
    Ok(known)
}

fn entry(number: usize, fields: &[(String, String)]) -> Result<Known, String> {
    const KEYS: [&str; 8] = [
        "project",
        "request",
        "file",
        "position",
        "reason",
        "evidence",
        "reference_sha256",
        "javak_sha256",
    ];
    for (key, _) in fields {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!("entry {number}: unknown key `{key}`"));
        }
    }
    let get = |key: &str| {
        fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.trim().to_owned())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| format!("entry {number}: `{key}` is missing or empty"))
    };
    let known = Known {
        project: get("project")?,
        request: get("request")?,
        file: get("file")?,
        position: get("position")?,
        reason: get("reason")?,
        evidence: get("evidence")?,
        reference_sha256: get("reference_sha256")?,
        javak_sha256: get("javak_sha256")?,
    };
    let name = format!("entry {number} ({} {})", known.project, known.id());
    if !REPOS.iter().any(|repo| repo.name == known.project) {
        return Err(format!("{name}: unknown project `{}`", known.project));
    }
    if !ALL_METHODS
        .iter()
        .any(|method| method.name() == known.request)
    {
        return Err(format!("{name}: unknown request `{}`", known.request));
    }
    let position_ok = known
        .position
        .split_once(':')
        .is_some_and(|(line, column)| {
            [line, column]
                .iter()
                .all(|part| part.parse::<u32>().is_ok_and(|n| n >= 1))
        });
    if !position_ok {
        return Err(format!("{name}: `position` must be `line:column`, from 1"));
    }
    for sha in [&known.reference_sha256, &known.javak_sha256] {
        if sha.len() != 64 || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(format!("{name}: a hash must be 64 hex digits"));
        }
    }
    Ok(known)
}

/// Whether the question `id` of `project` has an entry.
pub(super) fn listed(list: &[Known], project: &str, id: &str) -> bool {
    list.iter()
        .any(|known| known.project == project && known.id() == id)
}

/// Looks `id` of `project` up in `list`. `None`: not listed. The answers
/// are the two that differ.
pub(super) fn judge<'a>(
    list: &'a [Known],
    project: &str,
    id: &str,
    reference: &str,
    javak: &str,
) -> Option<Judged<'a>> {
    let known = list
        .iter()
        .find(|known| known.project == project && known.id() == id)?;
    let (reference, javak) = (hash(reference), hash(javak));
    let mut changed = Vec::new();
    if reference != known.reference_sha256 {
        changed.push(format!("the reference answer is now {reference}"));
    }
    if javak != known.javak_sha256 {
        changed.push(format!("javak's answer is now {javak}"));
    }
    Some(if changed.is_empty() {
        Judged::Known(known)
    } else {
        Judged::Stale(known, changed.join("; "))
    })
}

#[cfg(test)]
mod tests {
    use super::super::record::{Answer, Recording};
    use super::super::report::compare_with;
    use super::*;

    const ID: &str = "src/A.kt:3:5 hover";

    fn entry(reference: &str, javak: &str) -> Known {
        Known {
            project: "demo".to_owned(),
            request: "hover".to_owned(),
            file: "src/A.kt".to_owned(),
            position: "3:5".to_owned(),
            reason: "the reference is wrong".to_owned(),
            evidence: "the rule".to_owned(),
            reference_sha256: hash(reference),
            javak_sha256: hash(javak),
        }
    }

    /// A recording of project `demo` with one hover answer per `(id, answer)`.
    fn recording(server: &str, answers: &[(&str, &str)]) -> Recording {
        Recording {
            server: server.to_owned(),
            repo: "demo".to_owned(),
            commit: "0".to_owned(),
            jdk: String::new(),
            ready: true,
            import_seconds: 0.0,
            startup: None,
            answers: answers
                .iter()
                .map(|(id, answer)| Answer {
                    probe: serde_json::from_value(serde_json::json!({
                        "id": id, "file": "src/A.kt", "method": "Hover",
                        "line": 2, "character": 4, "word": "a", "edit": null,
                    }))
                    .expect("a probe"),
                    answer: (*answer).to_owned(),
                    cursor_line: None,
                    latency_ms: None,
                    resolve_ms: None,
                    failed: None,
                })
                .collect(),
            documents: Vec::new(),
            open_then_definition: None,
        }
    }

    fn compared(
        list: &[Known],
        reference: &[(&str, &str)],
        javak: &[(&str, &str)],
    ) -> super::super::report::RepoReport {
        compare_with(
            &recording("kotlin-lsp", reference),
            &recording("javak-lsp", javak),
            list,
        )
    }

    #[test]
    fn a_listed_question_with_both_hashes_matching_is_known() {
        let list = [entry("ref", "ours")];
        let report = compared(
            &list,
            &[(ID, "ref"), ("other", "same")],
            &[(ID, "ours"), ("other", "same")],
        );
        assert_eq!(report.known, list);
        assert!(report.differences.is_empty());
        assert!(report.stale.is_empty());
        // Out of every count: only the other question is compared.
        assert_eq!((report.agreed(), report.total), (1, 1));
        assert_eq!(report.by_method["hover"], (1, 1));
    }

    #[test]
    fn a_changed_javak_answer_makes_the_question_differ_again() {
        let list = [entry("ref", "ours")];
        let report = compared(&list, &[(ID, "ref")], &[(ID, "ours changed")]);
        assert!(report.known.is_empty());
        assert_eq!(report.differences.len(), 1);
        assert_eq!((report.agreed(), report.total), (0, 1));
        assert_eq!(report.stale.len(), 1);
        assert!(report.stale[0].1.contains("javak's answer is now"));
        assert!(!report.stale[0].1.contains("reference answer"));
    }

    #[test]
    fn a_changed_reference_answer_makes_the_question_differ_again() {
        let list = [entry("ref", "ours")];
        let report = compared(&list, &[(ID, "ref changed")], &[(ID, "ours")]);
        assert!(report.known.is_empty());
        assert_eq!(report.differences.len(), 1);
        assert_eq!((report.agreed(), report.total), (0, 1));
        assert!(report.stale[0].1.contains("reference answer is now"));
        assert!(!report.stale[0].1.contains("javak's answer"));
    }

    #[test]
    fn an_unlisted_difference_stays_a_difference() {
        let list = [entry("ref", "ours")];
        let report = compared(
            &list,
            &[("src/A.kt:9:9 hover", "ref")],
            &[("src/A.kt:9:9 hover", "ours")],
        );
        assert!(report.known.is_empty());
        assert!(report.stale.is_empty());
        assert_eq!(report.differences.len(), 1);
    }

    #[test]
    fn a_listed_question_that_agrees_now_is_stale() {
        let list = [entry("ref", "ours")];
        let report = compared(&list, &[(ID, "same")], &[(ID, "same")]);
        assert_eq!((report.agreed(), report.total), (1, 1));
        assert!(report.known.is_empty());
        assert_eq!(report.stale.len(), 1);
    }

    #[test]
    fn a_known_question_is_outside_the_scores_and_the_issues() {
        let list = [entry("ref", "ours")];
        let report = compared(&list, &[(ID, "ref")], &[(ID, "ours")]);
        let scores = super::super::publish::scores(&[report], "kotlin-lsp", None);
        assert_eq!(scores["known"], 1);
        assert_eq!(scores["total"], 0);
        assert_eq!(scores["agree"], 0);
    }

    fn text(project: &str, request: &str, reason: &str, position: &str) -> String {
        format!(
            "[[known]]\nproject = \"{project}\"\nrequest = \"{request}\"\nfile = \"a/B.kt\"\n\
             position = \"{position}\"\nreason = \"{reason}\"\nevidence = \"e\"\n\
             reference_sha256 = \"{h}\"\njavak_sha256 = \"{h}\"\n",
            h = hash("x")
        )
    }

    #[test]
    fn a_valid_entry_is_read() {
        let list = parse(&text("strikt", "hover", "r", "1:2")).expect("valid");
        assert_eq!(list[0].id(), "a/B.kt:1:2 hover");
    }

    #[test]
    fn an_entry_without_a_reason_is_rejected() {
        let error = parse(&text("strikt", "hover", "", "1:2")).unwrap_err();
        assert!(error.contains("`reason` is missing or empty"), "{error}");
    }

    #[test]
    fn an_entry_for_an_unknown_project_or_request_is_rejected() {
        let error = parse(&text("nothing", "hover", "r", "1:2")).unwrap_err();
        assert!(error.contains("unknown project"), "{error}");
        let error = parse(&text("strikt", "teleport", "r", "1:2")).unwrap_err();
        assert!(error.contains("unknown request"), "{error}");
        let error = parse(&text("strikt", "hover", "r", "0:2")).unwrap_err();
        assert!(error.contains("`line:column`"), "{error}");
    }

    #[test]
    fn the_committed_list_is_valid_and_has_the_eight_build_task_hovers() {
        let list = list();
        let mine: Vec<_> = list
            .iter()
            .filter(|known| known.file.ends_with("testkit/BuildTask.kt"))
            .map(|known| known.position.as_str())
            .collect();
        assert_eq!(
            mine,
            [
                "11:41", "12:4", "13:12", "14:7", "31:47", "32:11", "58:48", "65:48"
            ]
        );
    }
}
