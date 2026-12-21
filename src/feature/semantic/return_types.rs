//! A value that cannot be of the type written for it: an expression body
//! (`fun ids(): List<Isbn> = books.filter { … }`) or a parameter's default
//! (`pages: Int = "none"`).
//!
//! Only what the sources prove is reported. The value is a call, a string or,
//! as a default, another literal.
//! The two types that differ are unrelated Kotlin classes: no value is both,
//! so no smart cast can make the body valid. Anything else is not judged.

use super::*;

/// A value of `actual` where `expected` is written.
pub struct ValueMismatch {
    /// What is underlined: a returned value, or the `=` before a default.
    pub at: Position,
    pub end: Position,
    /// The type as it is written, `?` and all.
    pub expected: String,
    pub actual: Type,
}

/// The names that are related to other types without a supertype written.
const IMPLICITLY_RELATED: [&str; 4] = ["Any", "Nothing", "Unit", "Enum"];

/// An integer literal in a lambda takes any of these from what is expected
/// of the call, so two of them do not prove a mismatch.
const INTEGERS: [&str; 4] = ["Byte", "Short", "Int", "Long"];

/// The types a number literal may take from what is expected of it, or is
/// reported against in other words.
const NUMBERS: [&str; 10] = [
    "Byte", "Short", "Int", "Long", "Float", "Double", "UByte", "UShort", "UInt", "ULong",
];

impl Snapshot {
    /// Each expression body of `file` that is not of its function's type.
    pub fn return_mismatches(&self, file: &FileView) -> Vec<ValueMismatch> {
        file.tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "method_declaration")
            .filter_map(|function| self.return_mismatch(function, file))
            .collect()
    }

    fn return_mismatch(&self, function: &Syn, file: &FileView) -> Option<ValueMismatch> {
        let written = function.child("type").filter(|written| {
            matches!(
                written.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        })?;
        let body = function.child("body")?;
        let [returned] = body.children.as_slice() else {
            return None;
        };
        let value = first_expression(returned)?;
        // The return an expression body is lowered to has no `return`
        // written: it starts where its value does.
        if returned.kind != "return_statement" || returned.start != value.start {
            return None;
        }
        if !matches!(value.kind.as_str(), "method_invocation" | "string_literal") {
            return None;
        }
        self.value_mismatch(written, value, file)
    }

    /// Each `name = 5` of `file` (the `=` is underlined) that gives a number to a `var` of a class
    /// no number is. The type may be a Java one: an `Int` is no
    /// `LocalDate` whichever language declares it.
    pub fn assignment_mismatches(&self, file: &FileView) -> Vec<ValueMismatch> {
        file.tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "assignment_expression")
            .filter_map(|assignment| self.assignment_mismatch(assignment, file))
            .collect()
    }

    fn assignment_mismatch(&self, assignment: &Syn, file: &FileView) -> Option<ValueMismatch> {
        let (left, right) = (assignment.child("left")?, assignment.child("right")?);
        let operator = assignment.child("operator")?;
        if operator.text != "="
            || left.kind != "identifier"
            || right.kind != "decimal_integer_literal"
        {
            return None;
        }
        let declaration = self.name_in_scope(&left.text, file, left.start)?;
        // A `val` is another error; a lambda or catch parameter has no type
        // written here.
        if !matches!(
            declaration.node.kind.as_str(),
            "field_declaration" | "local_variable_declaration"
        ) || !declaration.node.children.iter().any(|part| part.kind == "var")
        {
            return None;
        }
        let written = declaration.node.child("type").filter(|written| {
            matches!(
                written.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        })?;
        let expected = type_of_node(written);
        // A class, not an interface (`Comparable`) or a type variable, and
        // none that a number is or is below.
        let class = self.of_type(&expected, declaration.file)?;
        if expected.dimensions > 0
            || !matches!(
                class.node.kind.as_str(),
                "class_declaration" | "enum_declaration"
            )
            || class.name.text != expected.name
            || NUMBERS.contains(&expected.name.as_str())
            || ["Number", "Any", "Object"].contains(&expected.name.as_str())
        {
            return None;
        }
        let mut actual = self.type_of_expression(right, file)?;
        if !NUMBERS.contains(&actual.name.as_str()) {
            return None;
        }
        unqualified(&mut actual);
        let nullable = if after(declaration.file, written).starts_with('?') {
            "?"
        } else {
            ""
        };
        Some(ValueMismatch {
            at: operator.start,
            end: operator.end,
            expected: format!("{}{nullable}", written.text),
            actual,
        })
    }

    /// Each parameter of `file` whose default is not of its type.
    pub fn default_mismatches(&self, file: &FileView) -> Vec<ValueMismatch> {
        file.tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "formal_parameters")
            .flat_map(defaults)
            .filter_map(|(written, equals, value)| {
                self.default_mismatch(written, equals, value, file)
            })
            .collect()
    }

    fn default_mismatch(
        &self,
        written: &Syn,
        equals: &Syn,
        value: &Syn,
        file: &FileView,
    ) -> Option<ValueMismatch> {
        let judged = match value.kind.as_str() {
            "method_invocation" => true,
            // `name: String = ""`, the usual default, is not looked up.
            "string_literal" => written.text != "String",
            "character_literal" => written.text != "Char",
            "true" | "false" => written.text != "Boolean",
            "decimal_integer_literal" | "decimal_floating_point_literal" => {
                !NUMBERS.contains(&written.text.as_str())
            }
            _ => false,
        };
        if !judged {
            return None;
        }
        let found = self.value_mismatch(written, value, file)?;
        Some(ValueMismatch {
            at: equals.start,
            end: equals.end,
            ..found
        })
    }

    /// Why `value` cannot be of the type `written`, if that is proven.
    fn value_mismatch(&self, written: &Syn, value: &Syn, file: &FileView) -> Option<ValueMismatch> {
        if !matches!(
            written.kind.as_str(),
            "type_identifier" | "generic_type" | "scoped_type_identifier"
        ) {
            return None;
        }
        let expected = type_of_node(written);
        // Cheap: a type with no Kotlin class in it ends here.
        if !self.may_differ(&expected, file) {
            return None;
        }
        let callee = match value.kind.as_str() {
            "method_invocation" => Some(self.invoked(value, file)?),
            _ => None,
        };
        // A Java result is a platform type, which is worded another way.
        if let Some(callee) = &callee
            && (callee.file.language != file.language
                || is_safe_call(value)
                || has_free_result(callee)
                || !self.has_one_non_null_result(callee))
        {
            return None;
        }
        let mut actual = self.type_of_expression(value, file)?;
        let mut variables = Vec::new();
        for enclosing in path_to(&file.tree, value.start) {
            variables.extend(type_parameter_names(enclosing));
        }
        if !self.cannot_be(&actual, &expected, &variables, file) {
            return None;
        }
        // Types are written without their packages.
        unqualified(&mut actual);
        let nullable = if after(file, written).starts_with('?') {
            "?"
        } else {
            ""
        };
        Some(ValueMismatch {
            at: value.start,
            end: value.end,
            expected: format!("{}{nullable}", written.text),
            actual,
        })
    }

    fn may_differ(&self, expected: &Type, file: &FileView) -> bool {
        self.judged(expected, file)
            .is_some_and(|found| found.node.kind != "interface_declaration")
            || expected
                .arguments
                .iter()
                .any(|argument| self.may_differ(argument, file))
    }

    /// The Kotlin declaration `written` names.
    fn judged<'a>(&'a self, written: &Type, file: &'a FileView) -> Option<Found<'a>> {
        if written.dimensions > 0 || IMPLICITLY_RELATED.contains(&written.name.as_str()) {
            return None;
        }
        self.of_type(written, file)
            .filter(|found| found.file.language == file.language)
            .filter(|found| found.name.text == written.name)
    }

    /// Whether no value of `actual` can be an `expected`.
    fn cannot_be(
        &self,
        actual: &Type,
        expected: &Type,
        variables: &[String],
        file: &FileView,
    ) -> bool {
        if variables.contains(&actual.name) || variables.contains(&expected.name) {
            return false;
        }
        if actual.name != expected.name {
            return self.unrelated_classes(actual, expected, file);
        }
        // The same type: its arguments differ whatever its variance is when
        // neither of two of them is the other's.
        self.judged(expected, file).is_some()
            && actual.arguments.len() == expected.arguments.len()
            && actual
                .arguments
                .iter()
                .zip(&expected.arguments)
                .any(|(actual, expected)| self.cannot_be(actual, expected, variables, file))
    }

    /// Whether both are classes and neither is above the other.
    fn unrelated_classes(&self, actual: &Type, expected: &Type, file: &FileView) -> bool {
        let (Some(one), Some(other)) = (self.judged(actual, file), self.judged(expected, file))
        else {
            return false;
        };
        if INTEGERS.contains(&actual.name.as_str()) && INTEGERS.contains(&expected.name.as_str()) {
            return false;
        }
        let is_class = |found: &Found<'_>| {
            matches!(
                found.node.kind.as_str(),
                "class_declaration" | "enum_declaration"
            )
        };
        is_class(&one)
            && is_class(&other)
            && self.is_not_above(&one, &other)
            && self.is_not_above(&other, &one)
            && self.is_the_only_one(&actual.name)
            && self.is_the_only_one(&expected.name)
    }

    /// Whether `above` is not `below` or one of its supertypes, every
    /// supertype written on the way being known.
    fn is_not_above(&self, above: &Found<'_>, below: &Found<'_>) -> bool {
        self.with_supertypes(below).iter().all(|member| {
            let written: usize = member
                .node
                .children
                .iter()
                .filter(|child| child.kind == "super_interfaces")
                .map(|list| outermost_types(list).len())
                .sum();
            !std::ptr::eq(member.node, above.node) && self.supertypes(member).len() == written
        })
    }

    /// Whether the workspace declares at most one type of this simple name,
    /// so that the name cannot be read as the wrong one. Walks every file:
    /// ask only when a mismatch is otherwise proven.
    fn is_the_only_one(&self, name: &str) -> bool {
        self.every_file()
            .filter(|file| !file.library)
            .flat_map(|file| file.tree.walk())
            .filter(|node| is_type_declaration(node))
            .filter(|node| node.child("name").is_some_and(|named| named.text == name))
            .nth(1)
            .is_none()
    }

    /// Whether every function `callee` may be, of its name and receiver
    /// beside it, writes the same result, and no `?` in it: a `Type` holds
    /// no nullability, and an overload may be the wrong one.
    fn has_one_non_null_result(&self, callee: &Found<'_>) -> bool {
        if callee.node.kind != "method_declaration" {
            return true;
        }
        let result = |function: &Syn| {
            let written = function.child("type")?;
            let nullable =
                written.text.contains('?') || after(callee.file, written).starts_with('?');
            (!nullable).then(|| written.text.clone())
        };
        let Some(own) = result(callee.node) else {
            return false;
        };
        let receiver = |function: &Syn| function.child("receiver").map(|at| at.text.clone());
        let path = path_to(&callee.file.tree, callee.node.start);
        let Some(owner) = path
            .iter()
            .position(|node| std::ptr::eq(*node, callee.node))
            .and_then(|at| at.checked_sub(1))
            .map(|at| path[at])
        else {
            return false;
        };
        owner
            .children
            .iter()
            .filter(|other| {
                other.kind == "method_declaration"
                    && other
                        .child("name")
                        .is_some_and(|name| name.text == callee.name.text)
                    && receiver(other) == receiver(callee.node)
            })
            .all(|other| result(other).as_ref() == Some(&own))
    }
}

/// The written type, the `=` and the value of each parameter with a default.
fn defaults(list: &Syn) -> Vec<(&Syn, &Syn, &Syn)> {
    let mut found = Vec::new();
    for (index, parameter) in list.children.iter().enumerate() {
        // A `vararg` is another kind: its default is not of the type written.
        if parameter.kind != "formal_parameter" {
            continue;
        }
        // A constructor parameter holds its default; a function's default
        // comes right after its parameter in the list.
        let (rest, from) = match parameter.children.iter().position(|part| part.kind == "=") {
            Some(equals) => (&parameter.children, equals),
            None => (&list.children, index + 1),
        };
        if let (Some(written), Some([equals, value])) =
            (parameter.child("type"), rest.get(from..from + 2))
            && equals.kind == "="
        {
            found.push((written, equals, value));
        }
    }
    found
}

/// Whether the result names a type parameter of the function that its
/// receiver does not fix. The compiler may infer it from the expected type,
/// which the arguments and the lambda read here do not do.
fn has_free_result(callee: &Found<'_>) -> bool {
    let mut free = type_parameter_names(callee.node);
    free.retain(|name| !callee.bindings.contains_key(name));
    callee.node.kind == "method_declaration"
        && callee
            .node
            .child("type")
            .is_some_and(|written| mentions(&type_of_node(written), &free))
}

/// Whether the call, or what it is called on, has a `?.` before its name.
fn is_safe_call(call: &Syn) -> bool {
    call.children.iter().any(|child| child.kind == "?.")
        || call
            .child("object")
            .is_some_and(|object| object.text.contains("?."))
}

/// The rest of the line after a node: the `?` of a nullable type is not
/// part of the type's node.
fn after<'a>(file: &'a FileView, node: &Syn) -> &'a str {
    file.text
        .lines()
        .nth(node.end.line as usize)
        .and_then(|line| line.get(node.end.column as usize..))
        .unwrap_or_default()
}

fn unqualified(written: &mut Type) {
    written.qualifier = None;
    written.arguments.iter_mut().for_each(unqualified);
}
