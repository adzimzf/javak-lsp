//! What the Eclipse compiler (jdtls) reports of a Java file's statements
//! and declarations beyond what [`super::compiler`] reads of its text and
//! [`super::typecheck`] of its calls, said as it says it: jumps with
//! nowhere to go, code no path reaches, a method that may end without its
//! result, declarations written twice or with modifiers that contradict
//! each other, variables read before they are assigned or assigned when
//! they cannot be, and what is never used.
//!
//! As in the other checks, a rule speaks only where it is sure: where the
//! flow goes through a statement it does not follow (a `try`, a `switch`),
//! or a name it cannot resolve, it says nothing.

use super::compiler::{Level, Report};
use super::{FileView, Snapshot, is_type_declaration, path_to};
use crate::language::Language;
use crate::parser::{Finding, Position, Syn};

/// The bodies a type's members sit in.
const TYPE_BODIES: &[&str] = &[
    "class_body",
    "interface_body",
    "enum_body",
    "enum_body_declarations",
    "annotation_type_body",
    "record_body",
];

/// Statements: what a block holds.
const LOOPS: &[&str] = &[
    "while_statement",
    "do_statement",
    "for_statement",
    "enhanced_for_statement",
];

pub(super) fn error(at: Position, end: Position, message: String) -> Report {
    Report {
        finding: Finding {
            at,
            end: Some(end),
            message,
        },
        level: Level::Error,
        unnecessary: false,
    }
}

pub(super) fn warning(at: Position, end: Position, message: String) -> Report {
    Report {
        finding: Finding {
            at,
            end: Some(end),
            message,
        },
        level: Level::Warning,
        unnecessary: false,
    }
}

fn on(node: &Syn, message: String) -> Report {
    error(node.start, node.end, message)
}

/// A method's name and its parameters, where Eclipse reports what is wrong
/// with its declaration: `run()`.
pub(super) fn signature_range(method: &Syn) -> Option<(Position, Position)> {
    let name = method.child("name")?;
    let end = method
        .child("parameters")
        .map_or(name.end, |parameters| parameters.end);
    Some((name.start, end))
}

/// Drops the warnings of what is never used in a member that has an error:
/// Eclipse leaves that analysis out there.
pub fn quiet_unused_beside_errors(file: &FileView, reports: &mut Vec<Report>, errors: &[Position]) {
    let unused = |message: &str| {
        message.starts_with("The value of the local variable ")
            || message.ends_with(" is never used locally")
    };
    reports.retain(|report| {
        if report.level != Level::Warning || !unused(&report.finding.message) {
            return true;
        }
        let path = path_to(&file.tree, report.finding.at);
        let member = path.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "method_declaration" | "constructor_declaration" | "lambda_expression"
            ) || is_type_declaration(node)
        });
        let Some(member) = member else {
            return true;
        };
        if errors
            .iter()
            .any(|at| member.start <= *at && *at < member.end)
        {
            return false;
        }
        // An error in a static initializer, or a static field's, stops
        // Eclipse's analysis of the whole type.
        let Some(owner) = path.iter().rev().find(|node| is_type_declaration(node)) else {
            return true;
        };
        let static_parts: Vec<&Syn> = owner
            .child("body")
            .map(|body| {
                body.children
                    .iter()
                    .filter(|member| {
                        member.kind == "static_initializer"
                            || member.kind == "field_declaration" && modifiers_say(member, "static")
                    })
                    .collect()
            })
            .unwrap_or_default();
        !errors.iter().any(|at| {
            static_parts
                .iter()
                .any(|part| part.start <= *at && *at < part.end)
        })
    });
}

pub(super) fn modifiers_say(declaration: &Syn, word: &str) -> bool {
    declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .children
            .iter()
            .any(|child| child.kind == word || child.text == word)
    })
}

/// Calls `visit` with every node below `node` and the nodes around it,
/// outermost first.
pub(super) fn each_with_ancestors<'a>(
    node: &'a Syn,
    ancestors: &mut Vec<&'a Syn>,
    visit: &mut impl FnMut(&'a Syn, &[&'a Syn]),
) {
    visit(node, ancestors);
    ancestors.push(node);
    for child in node.children.iter().filter(|child| !child.is_generated()) {
        each_with_ancestors(child, ancestors, visit);
    }
    ancestors.pop();
}

/// Whether the parser had to recover anywhere in the file: its statements
/// then are not what was meant, and the rules keep quiet.
fn has_syntax_errors(node: &Syn) -> bool {
    node.kind == "ERROR"
        || (node.text.is_empty()
            && node.end == node.start
            && !node.kind.is_empty()
            && node.children.is_empty()
            && node.kind != "program")
        || node.children.iter().any(has_syntax_errors)
}

impl Snapshot {
    /// What the compiler says of a Java file's statements and declarations
    /// (the module's rules), for a file without syntax errors.
    pub fn rule_reports(&self, file: &FileView) -> Vec<Report> {
        if file.language != Language::Java {
            return Vec::new();
        }
        if has_syntax_errors(&file.tree) {
            let mut reports = self.deprecation_reports(file);
            reports.extend(self.resolution_reports(file, true));
            return reports;
        }
        let mut reports = Vec::new();
        reports.extend(jumps_outside(file));
        reports.extend(declarations(file));
        reports.extend(duplicate_locals(file));
        reports.extend(returns(file));
        reports.extend(final_fields_assigned_twice(file));
        reports.extend(member_rules(file));
        reports.extend(unreachable(file));
        reports.extend(duplicate_cases(file));
        reports.extend(no_effect(file));
        reports.extend(var_declarations(file));
        reports.extend(primitive_type_arguments(file));
        reports.extend(super_in_static(file));
        reports.extend(self.assignments(file));
        reports.extend(unassigned_reads(file));
        reports.extend(unused(file));
        reports.extend(self.type_rules(file));
        reports.extend(self.resolution_reports(file, false));
        reports.sort_by_key(|report| report.finding.at);
        reports.dedup_by(|left, right| left.finding == right.finding);
        reports
    }
}

/// `break` with no loop or `switch` to leave, `continue` with no loop.
fn jumps_outside(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        let wanted: &[&str] = match node.kind.as_str() {
            "break_statement" => &[
                "while_statement",
                "do_statement",
                "for_statement",
                "enhanced_for_statement",
                "switch_expression",
                "switch_statement",
            ],
            "continue_statement" => LOOPS,
            _ => return,
        };
        // A labelled jump goes to its label, which the parser checks.
        if node.children.iter().any(|child| child.kind == "identifier") {
            return;
        }
        for around in ancestors.iter().rev() {
            if wanted.contains(&around.kind.as_str()) {
                return;
            }
            if is_boundary(around) {
                break;
            }
        }
        let message = if node.kind == "break_statement" {
            "break cannot be used outside of a loop or a switch"
        } else {
            "continue cannot be used outside of a loop"
        };
        reports.push(on(node, message.to_owned()));
    });
    reports
}

/// Where the statements of a method end: a member, a lambda, a class.
fn is_boundary(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "lambda_expression"
            | "static_initializer"
    ) || TYPE_BODIES.contains(&node.kind.as_str())
}

/// The declarations of a type's body: methods with a body they cannot
/// have or without one they need, abstract methods of a class that is not,
/// fields declared twice, instance fields of a record, types declared twice.
fn declarations(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    // Two top-level types, or two members of one body, of one name.
    fn check_types(body: &Syn, owner: Option<&Syn>, reports: &mut Vec<Report>) {
        let mut seen: Vec<&str> = Vec::new();
        for member in &body.children {
            if !is_type_declaration(member) {
                continue;
            }
            let Some(name) = member.child("name") else {
                continue;
            };
            if seen.contains(&name.text.as_str())
                || owner
                    .and_then(|owner| owner.child("name"))
                    .is_some_and(|outer| outer.text == name.text)
            {
                reports.push(on(
                    name,
                    format!("The type {} is already defined", name.text),
                ));
            } else {
                seen.push(&name.text);
            }
        }
    }
    check_types(&file.tree, None, &mut reports);
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        if !is_type_declaration(node) {
            return;
        }
        let Some(body) = node.child("body") else {
            return;
        };
        let owner_name = qualified_owner(node, ancestors);
        let is_class = node.kind == "class_declaration";
        let is_abstract_class = modifiers_say(node, "abstract");
        let mut abstract_methods = Vec::new();
        let mut fields: Vec<(&Syn, &Syn)> = Vec::new();
        for member in body.children.iter().chain(
            body.first("enum_body_declarations")
                .into_iter()
                .flat_map(|more| more.children.iter()),
        ) {
            match member.kind.as_str() {
                "method_declaration"
                    if is_class
                        || node.kind == "enum_declaration"
                        || node.kind == "record_declaration" =>
                {
                    let Some(name) = member.child("name") else {
                        continue;
                    };
                    let has_body = member.child("body").is_some();
                    let is_abstract = modifiers_say(member, "abstract");
                    let (start, end) = signature_range(member).unwrap_or((name.start, name.end));
                    if is_abstract && has_body {
                        reports.push(error(
                            start,
                            end,
                            "Abstract methods do not specify a body".to_owned(),
                        ));
                    } else if !is_abstract && !has_body && !modifiers_say(member, "native") {
                        reports.push(error(
                            start,
                            end,
                            "This method requires a body instead of a semicolon".to_owned(),
                        ));
                    }
                    if is_abstract && is_class && !is_abstract_class {
                        abstract_methods.push((name, start, end));
                    }
                }
                "field_declaration" => {
                    if node.kind == "record_declaration" && !modifiers_say(member, "static") {
                        for declarator in member.all("variable_declarator") {
                            if let Some(name) = declarator.child("name") {
                                reports.push(on(
                                    name,
                                    "Instance fields may not be declared in a record class"
                                        .to_owned(),
                                ));
                            }
                        }
                    }
                    for declarator in member.all("variable_declarator") {
                        if let Some(name) = declarator.child("name") {
                            fields.push((member, name));
                        }
                    }
                }
                _ => {}
            }
        }
        if !abstract_methods.is_empty()
            && let Some(class_name) = node.child("name")
        {
            reports.push(on(
                class_name,
                format!(
                    "The type {} must be an abstract class to define abstract methods",
                    class_name.text
                ),
            ));
            for (name, start, end) in abstract_methods {
                reports.push(error(
                    start,
                    end,
                    format!("The abstract method {} in type {} can only be defined by an abstract class", name.text, class_name.text),
                ));
            }
        }
        if let Some(owner) = &owner_name {
            for (index, (_, name)) in fields.iter().enumerate() {
                let twice = fields
                    .iter()
                    .enumerate()
                    .any(|(other, (_, named))| other != index && named.text == name.text);
                if twice {
                    reports.push(on(name, format!("Duplicate field {owner}.{}", name.text)));
                }
            }
        }
        check_types(body, Some(node), &mut reports);
    });
    reports
}

/// `Outer.Inner` for a type nested in others; `None` in a method's body.
fn qualified_owner(node: &Syn, ancestors: &[&Syn]) -> Option<String> {
    let mut names = Vec::new();
    for around in ancestors {
        if is_type_declaration(around) {
            names.push(around.child("name")?.text.clone());
        } else if around.kind != "program" && !TYPE_BODIES.contains(&around.kind.as_str()) {
            return None;
        }
    }
    names.push(node.child("name")?.text.clone());
    Some(names.join("."))
}

/// A local declared where a local or parameter of its name is in scope.
fn duplicate_locals(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for callable in file.tree.walk() {
        if !matches!(
            callable.kind.as_str(),
            "method_declaration" | "constructor_declaration" | "lambda_expression"
        ) {
            continue;
        }
        let mut scope: Vec<String> = Vec::new();
        if let Some(parameters) = callable.child("parameters") {
            for parameter in parameters.children.iter().filter(|child| {
                matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter")
            }) {
                if let Some(name) = parameter.child("name").or_else(|| {
                    parameter
                        .first("variable_declarator")
                        .and_then(|declarator| declarator.child("name"))
                }) {
                    scope.push(name.text.clone());
                }
            }
        }
        if let Some(body) = callable.child("body") {
            locals_in_block(body, &mut scope, &mut reports);
        }
    }
    reports
}

/// The locals a block declares, in order, each against the names in scope.
fn locals_in_block(block: &Syn, scope: &mut Vec<String>, reports: &mut Vec<Report>) {
    if !matches!(block.kind.as_str(), "block" | "constructor_body") {
        return;
    }
    let outer = scope.len();
    for statement in &block.children {
        match statement.kind.as_str() {
            "local_variable_declaration" => {
                for declarator in statement.all("variable_declarator") {
                    let Some(name) = declarator.child("name") else {
                        continue;
                    };
                    if scope.contains(&name.text) {
                        reports.push(on(name, format!("Duplicate local variable {}", name.text)));
                    } else {
                        scope.push(name.text.clone());
                    }
                }
            }
            "block" => locals_in_block(statement, scope, reports),
            _ => {
                // The blocks of other statements open scopes of their own.
                for inner in statement
                    .children
                    .iter()
                    .filter(|child| child.kind == "block")
                {
                    locals_in_block(inner, scope, reports);
                }
            }
        }
    }
    scope.truncate(outer);
}

/// Whether a statement can end without leaving the method, as JLS 14.22
/// says, where it is sure: `None` for a statement it does not follow.
pub(super) fn completes_normally(statement: &Syn) -> Option<bool> {
    match statement.kind.as_str() {
        "return_statement" | "throw_statement" | "break_statement" | "continue_statement" => {
            Some(false)
        }
        "block" | "constructor_body" => {
            let mut completes = Some(true);
            for inner in statement.children.iter().filter(|child| {
                !matches!(child.kind.as_str(), "{" | "}") && !child.kind.ends_with("comment")
            }) {
                match completes_normally(inner) {
                    Some(true) => {}
                    other => {
                        completes = other;
                        break;
                    }
                }
            }
            completes
        }
        "if_statement" => {
            let consequence = statement.child("consequence")?;
            let Some(alternative) = statement.child("alternative") else {
                return Some(true);
            };
            Some(completes_normally(consequence)? || completes_normally(alternative)?)
        }
        "while_statement" => {
            let forever = statement.child("condition").is_some_and(|condition| {
                condition
                    .text
                    .trim_matches(|c: char| c == '(' || c == ')' || c.is_whitespace())
                    == "true"
            });
            if !forever {
                return Some(true);
            }
            let body = statement.child("body")?;
            Some(breaks_out_of(body))
        }
        "expression_statement"
        | "local_variable_declaration"
        | ";"
        | "empty_statement"
        | "assert_statement" => Some(true),
        "for_statement" | "enhanced_for_statement" | "do_statement" => {
            if statement.kind == "for_statement" && statement.child("condition").is_none() {
                return None;
            }
            if statement.kind == "do_statement" {
                return None;
            }
            Some(true)
        }
        _ => None,
    }
}

/// Whether a loop's body has a `break` that leaves the loop: not one of a
/// loop or `switch` inside it. A labelled one may leave it too.
fn breaks_out_of(body: &Syn) -> bool {
    body.children.iter().any(|child| match child.kind.as_str() {
        "break_statement" => true,
        "while_statement"
        | "do_statement"
        | "for_statement"
        | "enhanced_for_statement"
        | "switch_expression"
        | "switch_statement" => child.walk().into_iter().any(|node| {
            node.kind == "break_statement"
                && node.children.iter().any(|label| label.kind == "identifier")
        }),
        "lambda_expression" | "class_body" => false,
        _ => breaks_out_of(child),
    })
}

/// `return 1;` in a `void` method, `return;` in one with a result, and a
/// method with a result whose body can end without one.
fn returns(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for method in file.tree.walk() {
        if method.kind == "constructor_declaration" {
            // A constructor has no result: any value returned is an error.
            let Some(body) = method.child("body") else {
                continue;
            };
            let mut found = Vec::new();
            returns_of(body, &mut found);
            for statement in found {
                if statement
                    .children
                    .iter()
                    .any(|child| !matches!(child.kind.as_str(), "return" | ";"))
                {
                    reports.push(on(
                        statement,
                        "Void methods cannot return a value".to_owned(),
                    ));
                }
            }
            continue;
        }
        if method.kind != "method_declaration" {
            continue;
        }
        let Some(body) = method.child("body") else {
            continue;
        };
        let Some(returned) = method.child("type") else {
            continue;
        };
        let void = returned.kind == "void_type";
        let shown = collapse(&returned.text);
        let mut found = Vec::new();
        returns_of(body, &mut found);
        for statement in &found {
            let has_value = statement
                .children
                .iter()
                .any(|child| !matches!(child.kind.as_str(), "return" | ";"));
            if void && has_value {
                reports.push(on(
                    statement,
                    "Void methods cannot return a value".to_owned(),
                ));
            } else if !void && !has_value {
                reports.push(on(
                    statement,
                    format!("This method must return a result of type {shown}"),
                ));
            }
        }
        if !void && completes_normally(body) == Some(true) {
            let Some(name) = method.child("name") else {
                continue;
            };
            let end = method
                .child("parameters")
                .map_or(name.end, |parameters| parameters.end);
            reports.push(error(
                name.start,
                end,
                format!("This method must return a result of type {shown}"),
            ));
        }
    }
    reports
}

/// The `return` statements of a body, not those of a lambda or a class in it.
fn returns_of<'a>(node: &'a Syn, found: &mut Vec<&'a Syn>) {
    for child in &node.children {
        match child.kind.as_str() {
            "return_statement" => found.push(child),
            "lambda_expression"
            | "class_body"
            | "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {}
            _ => returns_of(child, found),
        }
    }
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The first statement of a block after one that cannot end normally.
fn unreachable(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for block in file.tree.walk() {
        if !matches!(block.kind.as_str(), "block" | "constructor_body") {
            continue;
        }
        let statements: Vec<&Syn> = block
            .children
            .iter()
            .filter(|child| {
                !matches!(child.kind.as_str(), "{" | "}") && !child.kind.ends_with("comment")
            })
            .collect();
        for pair in statements.windows(2) {
            if completes_normally(pair[0]) == Some(false) {
                reports.push(on(pair[1], "Unreachable code".to_owned()));
                break;
            }
        }
    }
    reports
}

/// A `case` label of a `switch` with a value an earlier label has.
fn duplicate_cases(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for switch in file.tree.walk() {
        if !matches!(
            switch.kind.as_str(),
            "switch_expression" | "switch_statement"
        ) {
            continue;
        }
        let Some(body) = switch.child("body") else {
            continue;
        };
        let mut seen: Vec<String> = Vec::new();
        for group in &body.children {
            for label in group
                .children
                .iter()
                .filter(|child| child.kind == "switch_label")
            {
                for value in label
                    .children
                    .iter()
                    .filter(|child| !matches!(child.kind.as_str(), "case" | "default" | "," | ":"))
                {
                    let literal = value.kind.ends_with("_literal") || value.kind == "identifier";
                    if !literal {
                        continue;
                    }
                    let written = collapse(&value.text);
                    if seen.contains(&written) {
                        reports.push(on(value, "Duplicate case".to_owned()));
                    } else {
                        seen.push(written);
                    }
                }
            }
        }
    }
    reports
}

/// `size = size`: a variable assigned to itself; `n == n`: an expression
/// compared to itself.
fn no_effect(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for node in file.tree.walk() {
        match node.kind.as_str() {
            "assignment_expression" => {
                let (Some(left), Some(right)) = (node.child("left"), node.child("right")) else {
                    continue;
                };
                let operator = node
                    .child("operator")
                    .map_or("=", |operator| operator.text.as_str());
                if operator == "="
                    && left.kind == "identifier"
                    && right.kind == "identifier"
                    && left.text == right.text
                {
                    reports.push(warning(
                        node.start,
                        node.end,
                        format!("The assignment to variable {} has no effect", left.text),
                    ));
                }
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (node.child("left"), node.child("right")) else {
                    continue;
                };
                let operator = node
                    .child("operator")
                    .map_or("", |operator| operator.text.as_str());
                let compares = matches!(operator, "==" | "!=" | "<" | "<=" | ">" | ">=");
                let same = left.kind == "identifier"
                    && right.kind == "identifier"
                    && left.text == right.text;
                if compares && same {
                    reports.push(warning(
                        node.start,
                        node.end,
                        "Comparing identical expressions".to_owned(),
                    ));
                }
            }
            _ => {}
        }
    }
    reports
}

/// `var n;` and `var n = null;`.
fn var_declarations(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for declaration in file.tree.walk() {
        if declaration.kind != "local_variable_declaration" {
            continue;
        }
        let is_var = declaration
            .child("type")
            .is_some_and(|written| written.text == "var");
        if !is_var {
            continue;
        }
        for declarator in declaration.all("variable_declarator") {
            let Some(name) = declarator.child("name") else {
                continue;
            };
            match declarator.child("value") {
                None => reports.push(on(
                    name,
                    "Cannot use 'var' on variable without initializer".to_owned(),
                )),
                Some(value) if value.kind == "null_literal" => {
                    reports.push(on(
                        name,
                        "Cannot infer type for local variable initialized to 'null'".to_owned(),
                    ));
                }
                Some(_) => {}
            }
        }
    }
    reports
}

/// `List<int>`: a primitive where a type argument is a reference type.
fn primitive_type_arguments(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for arguments in file.tree.walk() {
        if arguments.kind != "type_arguments" {
            continue;
        }
        for argument in &arguments.children {
            if matches!(
                argument.kind.as_str(),
                "integral_type" | "floating_point_type" | "boolean_type"
            ) {
                reports.push(on(
                    argument,
                    "Syntax error, insert \"Dimensions\" to complete ReferenceType".to_owned(),
                ));
            }
        }
    }
    reports
}

/// `super.toString()` in a static method.
fn super_in_static(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        // `super.m()` and `super.f`: not `super(…)`, nor `? super T`.
        let expression = ancestors.last().is_some_and(|parent| {
            matches!(
                parent.kind.as_str(),
                "field_access" | "method_invocation" | "method_reference"
            ) && parent
                .children
                .first()
                .is_some_and(|first| std::ptr::eq(first, node))
        });
        if node.kind != "super" || !expression {
            return;
        }
        if in_static_method(ancestors) {
            reports.push(on(node, "Cannot use super in a static context".to_owned()));
        }
    });
    reports
}

/// Whether the innermost member around a node is a static method (a class
/// declared in between has instances of its own).
pub(super) fn in_static_method(ancestors: &[&Syn]) -> bool {
    for node in ancestors.iter().rev() {
        match node.kind.as_str() {
            "method_declaration" => return modifiers_say(node, "static"),
            "constructor_declaration"
            | "compact_constructor_declaration"
            | "field_declaration"
            | "static_initializer" => return false,
            kind if TYPE_BODIES.contains(&kind) => return false,
            _ => {}
        }
    }
    false
}

/// The local `name` declares: its declaration, whether it is final, and
/// the callable it belongs to.
struct Local<'a> {
    name: &'a Syn,
    declaration: &'a Syn,
    callable: &'a Syn,
    is_final: bool,
    initialized: bool,
}

/// The locals and parameters of the file's methods, constructors and
/// lambdas.
fn locals(file: &FileView) -> Vec<Local<'_>> {
    let mut found = Vec::new();
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        let Some(callable) = ancestors.iter().rev().find(|around| {
            matches!(
                around.kind.as_str(),
                "method_declaration"
                    | "constructor_declaration"
                    | "lambda_expression"
                    | "compact_constructor_declaration"
            )
        }) else {
            return;
        };
        // Only the innermost callable's own: not a class's in between.
        let between = ancestors
            .iter()
            .rev()
            .take_while(|around| !std::ptr::eq(**around, *callable))
            .any(|around| TYPE_BODIES.contains(&around.kind.as_str()));
        if between {
            return;
        }
        match node.kind.as_str() {
            "local_variable_declaration" => {
                for declarator in node.all("variable_declarator") {
                    if let Some(name) = declarator.child("name") {
                        found.push(Local {
                            name,
                            declaration: node,
                            callable,
                            is_final: modifiers_say(node, "final"),
                            initialized: declarator.child("value").is_some(),
                        });
                    }
                }
            }
            "formal_parameter" | "spread_parameter"
                if ancestors
                    .last()
                    .is_some_and(|parent| parent.kind == "formal_parameters") =>
            {
                let name = node.child("name").or_else(|| {
                    node.first("variable_declarator")
                        .and_then(|declarator| declarator.child("name"))
                });
                if let Some(name) = name {
                    found.push(Local {
                        name,
                        declaration: node,
                        callable,
                        is_final: modifiers_say(node, "final"),
                        initialized: true,
                    });
                }
            }
            _ => {}
        }
    });
    found
}

/// The identifiers of `within` that name `local`: those after its
/// declaration, in its scope, not hidden by a local of the same name of a
/// lambda or a class in between.
fn uses_of<'a>(local: &Local<'_>, within: &'a Syn) -> Vec<&'a Syn> {
    let scope_end = scope_end(local);
    let mut uses = Vec::new();
    each_with_ancestors(within, &mut Vec::new(), &mut |node, ancestors| {
        if node.kind != "identifier"
            || node.text != local.name.text
            || node.start <= local.name.start
            || node.start > scope_end
        {
            return;
        }
        let parent = ancestors.last();
        // `x.name`, `name(…)` and a declaration's name are no use of it.
        let is_member = parent.is_some_and(|parent| {
            (parent.kind == "field_access"
                && parent
                    .child("field")
                    .is_some_and(|field| field.start == node.start))
                || (parent.kind == "method_invocation"
                    && parent
                        .child("name")
                        .is_some_and(|name| name.start == node.start))
                || (matches!(
                    parent.kind.as_str(),
                    "variable_declarator" | "formal_parameter" | "catch_formal_parameter"
                ) && parent
                    .child("name")
                    .is_some_and(|name| name.start == node.start))
                || parent.kind == "method_reference"
        });
        if is_member {
            return;
        }
        // A class in between may declare a field of the name.
        if ancestors.iter().any(|around| {
            TYPE_BODIES.contains(&around.kind.as_str()) && around.start > local.name.start
        }) {
            return;
        }
        uses.push(node);
    });
    uses
}

/// Where a local's scope ends: its block, or its callable for a parameter.
fn scope_end(local: &Local<'_>) -> Position {
    if local.declaration.kind == "local_variable_declaration" {
        // The block it is declared in.
        let path = path_to(local.callable, local.name.start);
        return path
            .iter()
            .rev()
            .find(|node| {
                matches!(
                    node.kind.as_str(),
                    "block" | "constructor_body" | "switch_block_statement_group" | "for_statement"
                )
            })
            .map_or(local.callable.end, |block| block.end);
    }
    local.callable.end
}

/// Whether an identifier is written: the left side of an assignment, or
/// the operand of `++`/`--`. With the assignment's operator.
fn written_by<'a>(name: &Syn, ancestors: &[&'a Syn]) -> Option<(&'a Syn, String)> {
    let parent = ancestors.last()?;
    match parent.kind.as_str() {
        "assignment_expression"
            if parent
                .child("left")
                .is_some_and(|left| left.start == name.start && left.end == name.end) =>
        {
            let operator = parent
                .child("operator")
                .map_or_else(|| "=".to_owned(), |operator| operator.text.clone());
            Some((parent, operator))
        }
        "update_expression" => Some((parent, "++".to_owned())),
        _ => None,
    }
}

impl Snapshot {
    /// Variables assigned where they cannot be: a final local assigned
    /// again, a final field (a record's component among them) outside a
    /// constructor or initializer, a local a lambda reads that is not
    /// effectively final.
    fn assignments(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        let locals = locals(file);
        for local in &locals {
            let mut writes = Vec::new();
            each_with_ancestors(local.callable, &mut Vec::new(), &mut |node, ancestors| {
                if node.kind != "identifier"
                    || node.text != local.name.text
                    || node.start <= local.name.start
                {
                    return;
                }
                if let Some((write, operator)) = written_by(node, ancestors) {
                    writes.push((node, write, operator, ancestors.to_vec()));
                }
            });
            // Only writes that are of this local: none of a closer one.
            let shadowed = |at: Position| {
                locals.iter().any(|other| {
                    !std::ptr::eq(other.name, local.name)
                        && other.name.text == local.name.text
                        && other.name.start > local.name.start
                        && other.name.start < at
                        && at <= scope_end(other)
                })
            };
            let writes: Vec<_> = writes
                .into_iter()
                .filter(|(node, ..)| !shadowed(node.start))
                .collect();
            if local.is_final {
                for (node, _, operator, _) in &writes {
                    // A blank final may be assigned on each path once: what
                    // the paths are is not followed here, only a compound
                    // assignment is sure to be wrong.
                    if !local.initialized && operator == "=" {
                        continue;
                    }
                    reports.push(on(
                        node,
                        format!("The final local variable {} cannot be assigned. It must be blank and not using a compound assignment", node.text),
                    ));
                }
                continue;
            }
            // A local is effectively final if it is assigned once, where it
            // is declared or (blank) once after.
            let effectively_final = writes.is_empty()
                || (!local.initialized && writes.len() == 1 && writes[0].2 == "=");
            if effectively_final {
                continue;
            }
            let mut read_in_lambda: Vec<&Syn> = Vec::new();
            let mut read_in_guard: Vec<&Syn> = Vec::new();
            for use_ in uses_of(local, local.callable) {
                let path = path_to(local.callable, use_.start);
                if path.iter().any(|node| {
                    (node.kind == "lambda_expression" || node.kind == "class_body")
                        && node.start > local.name.start
                        && !std::ptr::eq(*node, local.callable)
                }) {
                    read_in_lambda.push(use_);
                } else if path.iter().any(|node| node.kind == "guard") {
                    read_in_guard.push(use_);
                }
            }
            if read_in_lambda.is_empty() && read_in_guard.is_empty() {
                continue;
            }
            for (node, ..) in &writes {
                reports.push(on(node, format!("Local variable {} is required to be final or effectively final based on its usage", node.text)));
            }
            for use_ in read_in_lambda {
                if writes.iter().any(|(node, ..)| node.start == use_.start) {
                    continue;
                }
                reports.push(on(use_, format!("Local variable {} defined in an enclosing scope must be final or effectively final", use_.text)));
            }
            for use_ in read_in_guard {
                if writes.iter().any(|(node, ..)| node.start == use_.start) {
                    continue;
                }
                reports.push(on(use_, format!("Local variable {} referenced from a guard must be final or effectively final", use_.text)));
            }
        }
        reports.extend(self.final_fields_assigned(file));
        reports
    }

    /// `size = 2` of a final field outside the constructors and
    /// initializers of its class, and of a record's component anywhere.
    fn final_fields_assigned(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
            if node.kind != "identifier" {
                return;
            }
            let Some((_, _)) = written_by(node, ancestors) else {
                return;
            };
            let Some(found) = self.name_in_scope(&node.text, file, node.start) else {
                return;
            };
            if found.file.uri != file.uri {
                return;
            }
            let record_component = found.node.kind == "formal_parameter"
                && file.tree.walk().into_iter().any(|record| {
                    record.kind == "record_declaration"
                        && record.child("parameters").is_some_and(|parameters| {
                            parameters
                                .children
                                .iter()
                                .any(|component| std::ptr::eq(component, found.node))
                        })
                });
            let is_final_field =
                found.node.kind == "field_declaration" && modifiers_say(found.node, "final");
            if !(is_final_field || record_component) {
                return;
            }
            // In a constructor or an initializer of the field's class, a
            // blank final field is assigned.
            let in_construction = ancestors.iter().rev().find(|around| {
                matches!(
                    around.kind.as_str(),
                    "method_declaration"
                        | "constructor_declaration"
                        | "compact_constructor_declaration"
                        | "static_initializer"
                        | "block"
                        | "lambda_expression"
                ) && (around.kind != "block"
                    || ancestors.iter().rev().any(|outer| {
                        TYPE_BODIES.contains(&outer.kind.as_str())
                            && outer
                                .children
                                .iter()
                                .any(|child| std::ptr::eq(child, **around))
                    }))
            });
            let initialized = found
                .node
                .all("variable_declarator")
                .find(|declarator| {
                    declarator
                        .child("name")
                        .is_some_and(|named| named.text == node.text)
                })
                .is_some_and(|declarator| declarator.child("value").is_some());
            if is_final_field
                && !initialized
                && in_construction.is_some_and(|member| {
                    member.kind != "method_declaration" && member.kind != "lambda_expression"
                })
            {
                return;
            }
            let path = path_to(&file.tree, found.node.start);
            let Some(owner) = path
                .iter()
                .rev()
                .find(|around| is_type_declaration(around))
                .and_then(|owner| owner.child("name"))
            else {
                return;
            };
            // A local or parameter of the name hides the field.
            if !matches!(
                found.node.kind.as_str(),
                "field_declaration" | "formal_parameter"
            ) {
                return;
            }
            reports.push(on(
                node,
                format!(
                    "The final field {}.{} cannot be assigned",
                    owner.text, node.text
                ),
            ));
        });
        reports
    }
}

/// The field a statement of a constructor assigns with `=`: `this.val = v;`
/// or `val = v;` when no parameter hides the field.
fn assigned_field<'a>(statement: &'a Syn, parameters: &[&str]) -> Option<(&'a Syn, &'a str)> {
    if statement.kind != "expression_statement" {
        return None;
    }
    let assignment = statement
        .children
        .iter()
        .find(|child| child.kind == "assignment_expression")?;
    if assignment
        .child("operator")
        .is_some_and(|operator| operator.text != "=")
    {
        return None;
    }
    let left = assignment.child("left")?;
    match left.kind.as_str() {
        "field_access"
            if left
                .child("object")
                .is_some_and(|object| object.kind == "this") =>
        {
            let field = left.child("field")?;
            Some((field, field.text.as_str()))
        }
        "identifier" if !parameters.contains(&left.text.as_str()) => {
            Some((left, left.text.as_str()))
        }
        _ => None,
    }
}

/// A blank final field a constructor assigns again on its own straight
/// path: `this.val = v; this.val = v;`.
fn final_fields_assigned_twice(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for class in file.tree.walk() {
        if class.kind != "class_declaration" && class.kind != "enum_declaration" {
            continue;
        }
        let Some(body) = class.child("body") else {
            continue;
        };
        let blank: Vec<&str> = body
            .children
            .iter()
            .filter(|member| member.kind == "field_declaration" && modifiers_say(member, "final"))
            .flat_map(|field| field.all("variable_declarator"))
            .filter(|declarator| declarator.child("value").is_none())
            .filter_map(|declarator| declarator.child("name").map(|named| named.text.as_str()))
            .collect();
        if blank.is_empty() {
            continue;
        }
        for constructor in body
            .children
            .iter()
            .filter(|member| member.kind == "constructor_declaration")
        {
            let Some(block) = constructor.child("body") else {
                continue;
            };
            // `this(…)` hands the construction over: the rule is another.
            if block.children.iter().any(|statement| {
                statement.kind == "explicit_constructor_invocation"
                    && statement
                        .child("constructor")
                        .is_some_and(|called| called.kind == "this")
            }) {
                continue;
            }
            let parameters: Vec<&str> = constructor
                .child("parameters")
                .map(|list| {
                    list.children
                        .iter()
                        .filter(|parameter| {
                            matches!(
                                parameter.kind.as_str(),
                                "formal_parameter" | "spread_parameter"
                            )
                        })
                        .filter_map(|parameter| {
                            parameter.child("name").map(|named| named.text.as_str())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut assigned: Vec<&str> = Vec::new();
            for statement in &block.children {
                let Some((left, field)) = assigned_field(statement, &parameters) else {
                    continue;
                };
                if !blank.contains(&field) {
                    continue;
                }
                if assigned.contains(&field) {
                    reports.push(on(
                        left,
                        format!("The final field {field} may already have been assigned"),
                    ));
                } else {
                    assigned.push(field);
                }
            }
        }
    }
    reports
}

/// The type a node is a member of, by name.
fn owner_name<'a>(ancestors: &[&'a Syn]) -> Option<&'a str> {
    ancestors
        .iter()
        .rev()
        .find(|around| is_type_declaration(around))
        .and_then(|owner| owner.child("name"))
        .map(|name| name.text.as_str())
}

/// What a member's own declaration says wrong of itself: modifiers that
/// contradict, no result type, a constructor that calls itself, a
/// parameter written twice, an interface method that has a body, a generic
/// array, an inner class created where no instance of its outer exists.
fn member_rules(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    each_with_ancestors(
        &file.tree,
        &mut Vec::new(),
        &mut |node, ancestors| match node.kind.as_str() {
            "method_declaration" | "constructor_declaration" => {
                let Some(name) = node.child("name") else {
                    return;
                };
                let (start, end) = signature_range(node).unwrap_or((name.start, name.end));
                if node.kind == "method_declaration" {
                    let visibilities = ["public", "protected", "private"]
                        .iter()
                        .filter(|word| modifiers_say(node, word))
                        .count();
                    if visibilities > 1
                        && let Some(owner) = owner_name(ancestors)
                    {
                        reports.push(error(start, end, format!("The method {} in type {owner} can only set one of public / protected / private", name.text)));
                    }
                    let in_interface = ancestors
                        .last()
                        .is_some_and(|body| body.kind == "interface_body");
                    if in_interface
                        && node.child("body").is_some()
                        && !["default", "static", "private"]
                            .iter()
                            .any(|word| modifiers_say(node, word))
                    {
                        reports.push(error(
                            start,
                            end,
                            "Abstract methods do not specify a body".to_owned(),
                        ));
                    }
                } else {
                    let in_class = ancestors
                        .last()
                        .is_some_and(|body| body.kind == "class_body")
                        && ancestors.len() >= 2
                        && matches!(
                            ancestors[ancestors.len() - 2].kind.as_str(),
                            "class_declaration" | "enum_declaration"
                        );
                    if in_class && owner_name(ancestors).is_some_and(|owner| owner != name.text) {
                        reports.push(error(
                            start,
                            end,
                            "Return type for the method is missing".to_owned(),
                        ));
                    }
                }
                if let Some(parameters) = node.child("parameters") {
                    let mut seen: Vec<&str> = Vec::new();
                    for parameter in parameters
                        .children
                        .iter()
                        .filter(|parameter| parameter.kind == "formal_parameter")
                    {
                        let Some(named) = parameter.child("name") else {
                            continue;
                        };
                        if seen.contains(&named.text.as_str()) {
                            reports.push(on(named, format!("Duplicate parameter {}", named.text)));
                        } else {
                            seen.push(&named.text);
                        }
                    }
                }
                if node.kind == "constructor_declaration" {
                    reports.extend(recursive_constructor(node, ancestors));
                }
            }
            "array_creation_expression" => {
                let Some(element) = node
                    .child("type")
                    .filter(|element| element.kind == "generic_type")
                else {
                    return;
                };
                let open = element.first("type_arguments").is_some_and(|arguments| {
                    arguments
                        .children
                        .iter()
                        .filter(|argument| !matches!(argument.kind.as_str(), "<" | ">" | ","))
                        .all(|argument| argument.kind == "wildcard" && argument.children.len() == 1)
                });
                if !open {
                    reports.push(on(
                        node,
                        format!(
                            "Cannot create a generic array of {}",
                            collapse(&element.text)
                        ),
                    ));
                }
            }
            "object_creation_expression" => reports.extend(inner_without_outer(node, ancestors)),
            _ => {}
        },
    );
    reports
}

/// `this();` in the one constructor of that many parameters.
fn recursive_constructor(constructor: &Syn, ancestors: &[&Syn]) -> Option<Report> {
    let body = constructor.child("body")?;
    let call = body.children.iter().find(|statement| {
        statement.kind == "explicit_constructor_invocation"
            && statement
                .child("constructor")
                .is_some_and(|called| called.kind == "this")
    })?;
    let arguments = call.child("arguments")?;
    let given = arguments
        .children
        .iter()
        .filter(|argument| !matches!(argument.kind.as_str(), "(" | ")" | ","))
        .count();
    let parameters = constructor.child("parameters")?;
    let own: Vec<&Syn> = parameters
        .children
        .iter()
        .filter(|parameter| {
            matches!(
                parameter.kind.as_str(),
                "formal_parameter" | "spread_parameter"
            )
        })
        .collect();
    if own.len() != given
        || own
            .iter()
            .any(|parameter| parameter.kind == "spread_parameter")
    {
        return None;
    }
    let class_body = ancestors.last()?;
    let same_arity = class_body
        .children
        .iter()
        .filter(|member| member.kind == "constructor_declaration")
        .filter(|member| {
            member.child("parameters").is_some_and(|list| {
                list.children
                    .iter()
                    .filter(|parameter| {
                        matches!(
                            parameter.kind.as_str(),
                            "formal_parameter" | "spread_parameter"
                        )
                    })
                    .count()
                    == given
            })
        })
        .count();
    if same_arity != 1 {
        return None;
    }
    let types: Vec<String> = own
        .iter()
        .filter_map(|parameter| {
            parameter
                .child("type")
                .map(|written| collapse(&written.text))
        })
        .collect();
    let name = constructor.child("name")?;
    Some(on(
        call,
        format!(
            "Recursive constructor invocation {}({})",
            name.text,
            types.join(", ")
        ),
    ))
}

/// `new Inner()` in a static member of the class that declares the inner
/// (not static) class `Inner`.
fn inner_without_outer(creation: &Syn, ancestors: &[&Syn]) -> Option<Report> {
    if creation.children.first()?.kind != "new" {
        return None;
    }
    let created = creation
        .child("type")
        .filter(|written| written.kind == "type_identifier")?;
    let mut in_static = false;
    for (index, around) in ancestors.iter().enumerate().rev() {
        match around.kind.as_str() {
            "method_declaration" | "field_declaration" | "static_initializer"
                if around.kind == "static_initializer" || modifiers_say(around, "static") =>
            {
                in_static = true
            }
            "lambda_expression" => {}
            "class_body" => {
                let owner = ancestors
                    .get(index.checked_sub(1)?)
                    .filter(|owner| owner.kind == "class_declaration")?;
                let declared = around.children.iter().any(|member| {
                    member.kind == "class_declaration"
                        && !modifiers_say(member, "static")
                        && member
                            .child("name")
                            .is_some_and(|name| name.text == created.text)
                });
                if !(declared && in_static) {
                    return None;
                }
                let outer = &owner.child("name")?.text;
                return Some(on(
                    creation,
                    format!(
                        "No enclosing instance of type {outer} is accessible. Must qualify the allocation with an enclosing instance of type {outer} (e.g. x.new A() where x is an instance of {outer})."
                    ),
                ));
            }
            _ => {}
        }
    }
    None
}

/// `return n;` of a local no path assigns before.
fn unassigned_reads(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for local in locals(file) {
        if local.initialized || local.declaration.kind != "local_variable_declaration" {
            continue;
        }
        // The statements after the declaration, in its block.
        let path = path_to(local.callable, local.name.start);
        let Some(block) = path
            .iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "block" | "constructor_body"))
        else {
            continue;
        };
        let after: Vec<&Syn> = block
            .children
            .iter()
            .filter(|child| child.start >= local.declaration.end)
            .collect();
        let mut state = Assigned::No;
        for statement in after {
            match assignment_through(statement, &local.name.text, state, &mut reports) {
                Some(next) => state = next,
                None => break,
            }
            if state == Assigned::Yes {
                break;
            }
        }
    }
    reports
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assigned {
    No,
    Yes,
}

/// The identifiers of `node` that name a variable `name`: not a method's
/// or a field's name after a `.`, nor a declaration's.
fn variable_mentions<'a>(node: &'a Syn, name: &str) -> Vec<&'a Syn> {
    let mut found = Vec::new();
    each_with_ancestors(node, &mut Vec::new(), &mut |identifier, ancestors| {
        if identifier.kind != "identifier" || identifier.text != name {
            return;
        }
        let member = ancestors.last().is_some_and(|parent| {
            (parent.kind == "field_access"
                && parent
                    .child("field")
                    .is_some_and(|field| field.start == identifier.start))
                || (parent.kind == "method_invocation"
                    && parent
                        .child("name")
                        .is_some_and(|called| called.start == identifier.start))
                || parent.kind == "method_reference"
        });
        if !member {
            found.push(identifier);
        }
    });
    found
}

/// Follows `statement` for the local `name`, `state` the state before it:
/// reports a read while it is unassigned, and gives the state after it,
/// `None` where it cannot follow (stop: say nothing more).
fn assignment_through(
    statement: &Syn,
    name: &str,
    state: Assigned,
    reports: &mut Vec<Report>,
) -> Option<Assigned> {
    if state == Assigned::Yes {
        return Some(Assigned::Yes);
    }
    if variable_mentions(statement, name).is_empty() {
        return Some(state);
    }
    // A class declared in between has variables of its own.
    if statement
        .walk()
        .into_iter()
        .any(|node| TYPE_BODIES.contains(&node.kind.as_str()) || node.kind == "lambda_expression")
    {
        return None;
    }
    match statement.kind.as_str() {
        "expression_statement" | "return_statement" | "local_variable_declaration" => {
            // Reads before the first assignment, in source order.
            let mut assigned = false;
            for node in statement.walk() {
                if node.kind == "assignment_expression"
                    && node
                        .child("left")
                        .is_some_and(|left| left.kind == "identifier" && left.text == name)
                    && node
                        .child("operator")
                        .is_none_or(|operator| operator.text == "=")
                {
                    // Its right side is read first.
                    if let Some(right) = node.child("right") {
                        for read in variable_mentions(right, name) {
                            reports.push(on(
                                read,
                                format!("The local variable {name} may not have been initialized"),
                            ));
                        }
                    }
                    assigned = true;
                    break;
                }
            }
            if assigned {
                return Some(Assigned::Yes);
            }
            for read in variable_mentions(statement, name) {
                reports.push(on(
                    read,
                    format!("The local variable {name} may not have been initialized"),
                ));
            }
            Some(state)
        }
        "if_statement" => {
            let condition = statement.child("condition")?;
            if !variable_mentions(condition, name).is_empty() {
                return None;
            }
            // A branch that cannot end normally leaves it as assigned as the
            // others do.
            let surely = |branch: &Syn| -> Option<bool> {
                let assigns = assigns_surely(branch, name)?;
                Some(assigns || completes_normally(branch) == Some(false))
            };
            let then_assigns = surely(statement.child("consequence")?)?;
            let else_assigns = match statement.child("alternative") {
                Some(alternative) => surely(alternative)?,
                None => false,
            };
            Some(if then_assigns && else_assigns {
                Assigned::Yes
            } else {
                Assigned::No
            })
        }
        _ => None,
    }
}

/// Whether a statement assigns `name` on every path, reading it nowhere
/// before: `None` where that is not plain.
fn assigns_surely(statement: &Syn, name: &str) -> Option<bool> {
    let mut quiet = Vec::new();
    let statements: Vec<&Syn> = if statement.kind == "block" {
        statement
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "{" | "}"))
            .collect()
    } else {
        vec![statement]
    };
    let mut state = Assigned::No;
    for inner in statements {
        state = assignment_through(inner, name, state, &mut quiet)?;
    }
    if !quiet.is_empty() {
        return None;
    }
    Some(state == Assigned::Yes)
}

/// Locals never read, private methods and types never used.
fn unused(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    if file.text.contains("lombok") || file.text.contains("SuppressWarnings") {
        return reports;
    }
    for local in locals(file) {
        if local.declaration.kind != "local_variable_declaration" {
            continue;
        }
        let read = uses_of(&local, local.callable).into_iter().any(|use_| {
            let path = path_to(local.callable, use_.start);
            let ancestors: Vec<&Syn> = path[..path.len().saturating_sub(1)].to_vec();
            // Assigned with `=`, it is not read; `n++` reads it.
            !written_by(use_, &ancestors).is_some_and(|(_, operator)| operator == "=")
        });
        if !read {
            reports.push(Report {
                unnecessary: true,
                ..warning(
                    local.name.start,
                    local.name.end,
                    format!(
                        "The value of the local variable {} is not used",
                        local.name.text
                    ),
                )
            });
        }
    }
    let words = words_of(file);
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        let is_private = modifiers_say(node, "private");
        if !is_private {
            return;
        }
        let Some(name) = node.child("name") else {
            return;
        };
        let count = words.iter().filter(|word| **word == name.text).count();
        if count > 1 {
            return;
        }
        // What serialization calls, unseen.
        const SERIALIZATION: &[&str] = &[
            "writeObject",
            "readObject",
            "readObjectNoData",
            "writeReplace",
            "readResolve",
        ];
        match node.kind.as_str() {
            "method_declaration" if SERIALIZATION.contains(&name.text.as_str()) => {}
            "method_declaration" => {
                let Some(owner) = qualified_owner_of_member(ancestors) else {
                    return;
                };
                let parameters: Vec<String> = super::parameters(node, &super::Bindings::new())
                    .into_iter()
                    .map(|parameter| parameter.written)
                    .collect();
                let (start, end) = signature_range(node).unwrap_or((name.start, name.end));
                reports.push(Report {
                    unnecessary: true,
                    ..warning(
                        start,
                        end,
                        format!(
                            "The method {}({}) from the type {owner} is never used locally",
                            name.text,
                            parameters.join(", ")
                        ),
                    )
                });
            }
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                let Some(owner) = qualified_owner_of_member(ancestors) else {
                    return;
                };
                reports.push(Report {
                    unnecessary: true,
                    ..warning(
                        name.start,
                        name.end,
                        format!("The type {owner}.{} is never used locally", name.text),
                    )
                });
            }
            _ => {}
        }
    });
    reports
}

/// The type whose body a member sits in, as `Outer.Inner`.
fn qualified_owner_of_member(ancestors: &[&Syn]) -> Option<String> {
    let body = ancestors.last()?;
    if !TYPE_BODIES.contains(&body.kind.as_str()) {
        return None;
    }
    let owner = ancestors.get(ancestors.len().checked_sub(2)?)?;
    qualified_owner(owner, &ancestors[..ancestors.len() - 2])
}

/// The identifiers the file writes, its comments and literals aside.
fn words_of(file: &FileView) -> Vec<&str> {
    file.tree
        .walk()
        .into_iter()
        .filter(|node| matches!(node.kind.as_str(), "identifier" | "type_identifier"))
        .map(|node| node.text.as_str())
        .collect()
}
