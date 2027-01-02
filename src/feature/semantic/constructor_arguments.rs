//! What an argument of `new T(…)` is wanted as, as JDT reads the constructors of `T`.

use super::*;

/// Whether a child of an argument list is an argument: not a parenthesis, a
/// comma or a comment (`f(a, // why\n b)` has two arguments).
pub(super) fn is_argument(child: &Syn) -> bool {
    !matches!(child.kind.as_str(), "(" | ")" | ",") && !child.kind.ends_with("comment")
}

impl Snapshot {
    /// What an argument of `new T(…)` is wanted as. `n` is the number of
    /// arguments written, the one being completed included. JDT takes every
    /// visible constructor with at least `n` parameters, unless one of the
    /// first `n - 1` arguments has a known type that does not fit its
    /// parameter. The type of parameter `n`, the last argument written, is
    /// expected, not the parameter at the cursor. `own` is the first of
    /// those types, `others` the rest. No type is given when no constructor
    /// qualifies. Other calls are left to the callers.
    pub(super) fn constructor_wanted(
        &self,
        call: &Syn,
        list: &Syn,
        expression: &Syn,
        file: &FileView,
    ) -> Option<ArgumentWanted> {
        if call.kind != "object_creation_expression" {
            return None;
        }
        let arguments: Vec<&Syn> = list
            .children
            .iter()
            .filter(|child| is_argument(child))
            .collect();
        let at = arguments.iter().position(|argument| {
            argument.start == expression.start && argument.end == expression.end
        })?;
        let last = arguments.len().checked_sub(1)?;
        let created = self.of_type(&type_of_node(call.child("type")?), file)?;
        let mut expected: Vec<Type> = Vec::new();
        for constructor in self.constructors_of(&created, file, false) {
            // JDT computeExpectedTypesForAllocationExpression: the
            // constructor needs a parameter for every argument written.
            if parameters_of(constructor.node).len() <= last {
                continue;
            }
            // The argument being completed has no type yet: it is left out.
            let fits = (0..last).filter(|index| *index != at).all(|index| {
                let given = self.certain(arguments[index], file);
                let wanted = self.parameter_type_at(&constructor, index);
                match (given, wanted) {
                    (Some(given), Some(wanted)) => {
                        self.fits_between(&given, &wanted, file, constructor.file) != Some(false)
                    }
                    _ => true,
                }
            });
            if !fits {
                continue;
            }
            let Some(found) = self.parameter_type_at(&constructor, last) else {
                continue;
            };
            if !expected.iter().any(|known| known.written() == found.written()) {
                expected.push(found);
            }
        }
        let mut expected = expected.into_iter();
        Some(ArgumentWanted {
            own: expected.next(),
            others: expected.collect(),
            name: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::feature::semantic::{FileView, Snapshot, path_to};
    use crate::language::Language;

    fn file(name: &str, text: &str) -> FileView {
        FileView {
            uri: tower_lsp::lsp_types::Url::parse(&format!("file:///demo/{name}")).expect("a url"),
            language: Language::Java,
            text: std::sync::Arc::new(text.to_owned()),
            tree: std::sync::Arc::new(crate::parser::syntax(Language::Java).tree(text)),
            library: false,
        }
    }

    /// The types the argument `pick()` of `statement` is wanted as: the
    /// first one, then the others. The arguments are `box` (a Box) and
    /// `other` (an Other), both declared in this test's files.
    fn wanted(statement: &str) -> (Option<String>, Vec<String>) {
        let main = format!(
            "package demo;\nclass Main {{\n    void a(Box box, Other other) {{\n        {statement};\n    }}\n}}\n"
        );
        let files = [
            file("Box.java", "package demo;\nclass Box {\n    String text() { return \"\"; }\n}\n"),
            file("Other.java", "package demo;\nclass Other {\n}\n"),
            file(
                "Job.java",
                "package demo;\nclass Job {\n    Job(Box a, int b) {}\n    Job(Other a, String b) {}\n    Job(Box a, int b, boolean c) {}\n}\n",
            ),
            file("Main.java", &main),
        ];
        let file = &files[3];
        let snapshot = Snapshot::new(files.to_vec());
        let offset = main.find("pick()").expect("the argument");
        let line = main[..offset].matches('\n').count() as u32;
        let column = (offset - main[..offset].rfind('\n').map_or(0, |at| at + 1)) as u32;
        let path = path_to(&file.tree, crate::parser::Position { line, column });
        let argument = path
            .iter()
            .rev()
            .find(|node| node.kind == "method_invocation")
            .expect("the argument");
        let wanted = snapshot
            .argument_wanted(argument, file)
            .expect("an argument of a creation");
        (
            wanted.own.map(|own| own.written()),
            wanted.others.iter().map(|other| other.written()).collect(),
        )
    }

    #[test]
    fn the_last_argument_written_gives_the_expected_type_not_the_cursor() {
        // Job(Other, String) does not take a Box first, so it is left out.
        assert_eq!(wanted("new Job(box, pick())"), (Some("int".into()), vec![]));
        // The last argument is not checked, and the cursor argument is not
        // either: Job(Other, String) stays, and its parameter 2 is expected.
        assert_eq!(wanted("new Job(pick(), 1)"), (Some("int".into()), vec!["String".into()]));
    }

    #[test]
    fn a_constructor_needs_as_many_parameters_as_arguments_written() {
        // Only Job(Box, int, boolean) has 3 parameters, so boolean is expected.
        assert_eq!(wanted("new Job(box, 1, pick())"), (Some("boolean".into()), vec![]));
        // With one argument, every constructor counts: Box, then Other.
        assert_eq!(wanted("new Job(pick())"), (Some("Box".into()), vec!["Other".into()]));
    }

    #[test]
    fn comments_between_the_arguments_are_not_arguments() {
        // Two comments must not count as arguments: Job(Box, int, boolean)
        // still takes the third argument.
        assert_eq!(
            wanted("new Job(box, // first\n 1, /* second */ pick())"),
            (Some("boolean".into()), vec![])
        );
    }

    #[test]
    fn no_expected_type_when_no_constructor_fits_the_earlier_arguments() {
        assert_eq!(wanted("new Job(other, pick())"), (Some("String".into()), vec![]));
        assert_eq!(wanted("new Job(other, 1, pick())"), (None, vec![]));
    }
}
