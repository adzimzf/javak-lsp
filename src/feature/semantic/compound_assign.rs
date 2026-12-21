//! `count += "x"` on an `Int` variable: the compiler looks for an
//! `Int.plus` that takes a `String`, finds none, and lists every `plus` of
//! `Int` with the argument it cannot take.
//!
//! Only this case is judged: the target is a variable of the type `Int` that
//! the sources prove, the value is a `String`, and no file of the workspace
//! declares a `plus` or `plusAssign` extension that could take it.

use super::*;
use crate::language::Language;

/// A value of the wrong type for the operator of an assignment.
pub struct NoApplicable {
    /// The operator that is underlined.
    pub at: Position,
    pub end: Position,
    /// The receiver's type, as the compiler words it.
    pub receiver: &'static str,
    /// The type of the value.
    pub actual: Type,
}

/// The types `Int.plus` takes, each with the type it returns.
pub const INT_PLUS: [(&str, &str); 6] = [
    ("Byte", "Int"),
    ("Short", "Int"),
    ("Int", "Int"),
    ("Long", "Long"),
    ("Float", "Float"),
    ("Double", "Double"),
];

impl Snapshot {
    /// Each `+=` of `file` that adds a `String` to an `Int` variable.
    pub fn plus_assign_mismatches(&self, file: &FileView) -> Vec<NoApplicable> {
        if file.language != Language::Kotlin {
            return Vec::new();
        }
        file.tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "assignment_expression")
            .filter_map(|node| self.plus_assign_mismatch(node, file))
            .collect()
    }

    fn plus_assign_mismatch(&self, node: &Syn, file: &FileView) -> Option<NoApplicable> {
        let operator = node.child("operator")?;
        let (left, right) = (node.child("left")?, node.child("right")?);
        if operator.text != "+=" || left.kind != "identifier" {
            return None;
        }
        let declaration = self.name_in_scope(&left.text, file, left.start)?;
        let target = self.type_of_declaration(&declaration)?;
        if target.name != "Int" || target.dimensions > 0 || !target.arguments.is_empty() {
            return None;
        }
        let actual = self.type_of_expression(right, file)?;
        if actual.name != "String" || !actual.arguments.is_empty() || actual.dimensions > 0 {
            return None;
        }
        if self.declares_operator_extension() {
            return None;
        }
        Some(NoApplicable {
            at: operator.start,
            end: operator.end,
            receiver: "Int",
            actual,
        })
    }

    /// Whether a workspace file declares a function `plus` or `plusAssign`
    /// with a receiver, which may take the value.
    fn declares_operator_extension(&self) -> bool {
        self.every_file()
            .filter(|file| !file.library)
            .flat_map(|file| file.tree.walk())
            .any(|node| {
                node.kind == "method_declaration"
                    && node.child("receiver").is_some()
                    && node
                        .child("name")
                        .is_some_and(|name| matches!(name.text.as_str(), "plus" | "plusAssign"))
            })
    }
}
