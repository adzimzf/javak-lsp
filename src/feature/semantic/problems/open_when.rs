//! A call left open before the `->` of a `when` branch.

use super::*;

impl Snapshot {
    /// `name(` left open before the `->` of a `when` branch: the parser reads
    /// the `->` as the call's missing argument, so a function that takes no
    /// argument is also passed too many, at the `->`.
    pub(super) fn open_calls_in_when(
        &self,
        file: &FileView,
        words: &Words<'_>,
    ) -> Vec<ReportedCall> {
        let mut reported = Vec::new();
        for entry in file.tree.walk() {
            if entry.kind != "when_entry" {
                continue;
            }
            let [condition, open, arrow, ..] = entry.children.as_slice() else {
                continue;
            };
            if open.kind != "ERROR" || open.text != "(" || arrow.kind != "->" {
                continue;
            }
            let name = match condition.kind.as_str() {
                "identifier" => condition,
                "field_access" => match condition.child("field") {
                    Some(field) => field,
                    None => continue,
                },
                _ => continue,
            };
            if words.in_libraries(&name.text) {
                continue;
            }
            let mut declared = Vec::new();
            for (index, _) in words.at.get(name.text.as_str()).into_iter().flatten() {
                declared_nodes(&words.files[*index].tree, &name.text, true, &mut declared);
            }
            let [function] = declared.as_slice() else {
                continue;
            };
            if function.kind != "method_declaration"
                || !wanted_parameters(function).is_some_and(|takes| takes.is_empty())
            {
                continue;
            }
            let result = function
                .child("type")
                .map_or("Unit", |written| written.text.as_str());
            reported.push(ReportedCall {
                at: arrow.start,
                end: arrow.start,
                name: name.text.clone(),
                problem: CallProblem::TooManyArguments {
                    signature: format!("fun {}(): {result}", name.text),
                },
            });
        }
        reported
    }
}
