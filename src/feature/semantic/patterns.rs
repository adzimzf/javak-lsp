//! What the Eclipse compiler (jdtls) reports of `switch` statements and
//! expressions with patterns, `null` and guards in their labels, and of the
//! patterns themselves.
//!
//! A rule speaks only where it is sure: an exhaustiveness error needs a
//! selector of a type the sources declare as neither sealed, an enum nor a
//! record; dominance needs both types resolved.

use super::compiler::Report;
use super::modern::components;
use super::rules::{completes_normally, error};
use super::{FileView, Snapshot, type_of_node};
use crate::parser::Syn;

/// One label of a `switch`, and the group or rule that holds it.
struct Label<'a> {
    label: &'a Syn,
    /// What the label lists: constants and patterns.
    items: Vec<&'a Syn>,
    guard: Option<&'a Syn>,
    /// The statements an old-style group runs; `None` for a rule.
    statements: Option<Vec<&'a Syn>>,
    is_default: bool,
}

fn labels(switch: &Syn) -> Vec<Label<'_>> {
    let Some(body) = switch.child("body") else {
        return Vec::new();
    };
    body.children
        .iter()
        .filter(|child| {
            matches!(
                child.kind.as_str(),
                "switch_rule" | "switch_block_statement_group"
            )
        })
        .filter_map(|group| {
            let label = group.first("switch_label")?;
            let items = label
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "case" | "," | "guard" | "default"))
                .collect();
            let statements = (group.kind == "switch_block_statement_group").then(|| {
                group
                    .children
                    .iter()
                    .filter(|child| {
                        !matches!(child.kind.as_str(), "switch_label" | ":")
                            && !child.kind.ends_with("comment")
                    })
                    .collect()
            });
            Some(Label {
                label,
                items,
                guard: label.first("guard"),
                statements,
                is_default: label.children.iter().any(|child| child.kind == "default"),
            })
        })
        .collect()
}

/// The type a pattern tests for: of a type pattern or the name of a
/// record pattern.
fn pattern_type(pattern: &Syn) -> Option<&Syn> {
    let inner = match pattern.kind.as_str() {
        "pattern" => pattern.children.first()?,
        _ => pattern,
    };
    match inner.kind.as_str() {
        "type_pattern" => inner
            .children
            .iter()
            .find(|child| child.kind != "modifiers"),
        "record_pattern" => inner.children.first(),
        _ => None,
    }
}

fn is_pattern(item: &Syn) -> bool {
    item.kind == "pattern"
}

/// Whether a guard is the literal `false` (or `true`, as `want`).
fn guard_is(guard: &Syn, want: &str) -> bool {
    guard.children.last().is_some_and(|condition| {
        let mut at = condition;
        while at.kind == "parenthesized_expression" {
            match at
                .children
                .iter()
                .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
            {
                Some(inner) => at = inner,
                None => return false,
            }
        }
        at.kind == want
    })
}

/// Whether a `switch` is a statement: what holds it is a block of
/// statements.
fn is_statement(ancestors: &[&Syn]) -> bool {
    ancestors.last().is_some_and(|parent| {
        matches!(
            parent.kind.as_str(),
            "block"
                | "expression_statement"
                | "switch_block_statement_group"
                | "constructor_body"
                | "if_statement"
                | "labeled_statement"
                | "while_statement"
                | "for_statement"
                | "enhanced_for_statement"
                | "do_statement"
        )
    })
}

const NOT_SWITCHABLE: &[&str] = &["boolean", "long", "float", "double"];

impl Snapshot {
    /// The rules of one `switch`.
    pub(super) fn switch_pattern_rules(
        &self,
        file: &FileView,
        switch: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let Some(selector) = switch.child("condition").and_then(|condition| {
            condition
                .children
                .iter()
                .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        }) else {
            return;
        };
        let labels = labels(switch);
        let selector_type = self.certain(selector, file);
        if let Some(selector_type) = &selector_type
            && selector_type.dimensions == 0
            && NOT_SWITCHABLE.contains(&selector_type.name.as_str())
        {
            reports.push(error(
                selector.start,
                selector.end,
                format!("Cannot switch on a value of type {}. Only convertible int values, strings or enum variables are permitted", selector_type.name),
            ));
            return;
        }
        let mut has_patterns = false;
        let mut has_null = false;
        for (index, label) in labels.iter().enumerate() {
            if let Some(guard) = label.guard
                && guard_is(guard, "false")
                && let Some(condition) = guard.children.last()
            {
                reports.push(error(
                    condition.start,
                    condition.end,
                    "A case label guard cannot have a constant expression with value as 'false'"
                        .to_owned(),
                ));
            }
            if label.items.iter().any(|item| is_pattern(item)) {
                has_patterns = true;
            }
            if label.items.iter().filter(|item| is_pattern(item)).count() > 1 {
                for item in label.items.iter().filter(|item| is_pattern(item)) {
                    if let Some(name) = item
                        .children
                        .first()
                        .and_then(|inner| inner.children.last())
                        .filter(|name| {
                            name.kind == "identifier"
                                && item
                                    .children
                                    .first()
                                    .is_some_and(|inner| inner.kind == "type_pattern")
                        })
                    {
                        reports.push(error(
                            name.start,
                            name.end,
                            "Named pattern variables are not allowed here".to_owned(),
                        ));
                    }
                }
            }
            for (at, item) in label.items.iter().enumerate() {
                match item.kind.as_str() {
                    "null_literal" => {
                        has_null = true;
                        if at > 0 {
                            reports.push(error(
                                item.start,
                                item.end,
                                "A null case label has to be either the only expression in a case label or the first expression followed only by a default".to_owned(),
                            ));
                        }
                    }
                    "identifier" if item.text == "default" => {
                        let after_null = at == 1 && label.items[0].kind == "null_literal";
                        if !after_null {
                            reports.push(error(
                                item.start,
                                item.end,
                                "A 'default' can occur after 'case' only as a second case label expression and that too only if 'null' precedes  in 'case null, default' ".to_owned(),
                            ));
                        }
                    }
                    "pattern" => {
                        if let Some(primitive) = pattern_type(item)
                            && matches!(
                                primitive.kind.as_str(),
                                "integral_type" | "floating_point_type" | "boolean_type"
                            )
                            && item
                                .children
                                .first()
                                .is_some_and(|inner| inner.kind == "type_pattern")
                        {
                            reports.push(error(
                                item.start,
                                item.end,
                                format!(
                                    "Unexpected type {}, expected class or array type",
                                    primitive.text
                                ),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            self.dominated(file, &labels, index, reports);
        }
        self.fall_through(&labels, reports);
        if !has_patterns && !has_null {
            return;
        }
        let Some(selector_type) = selector_type else {
            return;
        };
        let defaulted = labels.iter().any(|label| {
            label.is_default
                || label
                    .items
                    .iter()
                    .any(|item| item.kind == "identifier" && item.text == "default")
        });
        let Some(selected) = self.of_type(&selector_type, file) else {
            return;
        };
        let unconditional = labels.iter().find(|label| {
            label.guard.is_none_or(|guard| guard_is(guard, "true"))
                && label.items.iter().any(|item| {
                    is_pattern(item)
                        && item
                            .children
                            .first()
                            .is_some_and(|inner| inner.kind == "type_pattern")
                        && pattern_type(item)
                            .and_then(|written| self.of_type(&type_of_node(written), file))
                            .is_some_and(|wanted| self.is_subtype(&selected, &wanted) == Some(true))
                })
        });
        if unconditional.is_some() {
            if let Some(default) = labels.iter().find(|label| label.is_default) {
                reports.push(error(
                    default.label.start,
                    default.label.end,
                    "Switch case cannot have both unconditional pattern and default label"
                        .to_owned(),
                ));
            }
            return;
        }
        if defaulted || selector_type.dimensions > 0 {
            return;
        }
        // Only a type no `case` of patterns can cover whole.
        let plain = matches!(
            selected.node.kind.as_str(),
            "class_declaration" | "interface_declaration"
        ) && !super::rules::modifiers_say(selected.node, "sealed")
            && (!selected.file.library
                || self
                    .qualified_type_name(selected.file, selected.node)
                    .matches('.')
                    .count()
                    == 2
                    && self
                        .qualified_type_name(selected.file, selected.node)
                        .starts_with("java.lang."));
        if !plain {
            return;
        }
        let message = if is_statement(ancestors) {
            "An enhanced switch statement should be exhaustive; a default label expected"
        } else {
            "A switch expression should have a default case"
        };
        reports.push(error(selector.start, selector.end, message.to_owned()));
    }

    /// A pattern an unguarded type pattern before it has already matched.
    fn dominated(
        &self,
        file: &FileView,
        labels: &[Label<'_>],
        index: usize,
        reports: &mut Vec<Report>,
    ) {
        for pattern in labels[index].items.iter().filter(|item| is_pattern(item)) {
            let Some(written) = pattern_type(pattern) else {
                continue;
            };
            let Some(narrow) = self.of_type(&type_of_node(written), file) else {
                continue;
            };
            let covered = labels[..index].iter().any(|earlier| {
                earlier.guard.is_none_or(|guard| guard_is(guard, "true"))
                    && earlier.items.iter().any(|item| {
                        is_pattern(item)
                            && item
                                .children
                                .first()
                                .is_some_and(|inner| inner.kind == "type_pattern")
                            && pattern_type(item)
                                .and_then(|above| self.of_type(&type_of_node(above), file))
                                .is_some_and(|wide| self.is_subtype(&narrow, &wide) == Some(true))
                    })
            });
            if covered {
                reports.push(error(
                    pattern.start,
                    pattern.end,
                    "This case label is dominated by one of the preceding case labels".to_owned(),
                ));
            }
        }
    }

    /// Old-style groups: a pattern label cannot be fallen into or out of.
    fn fall_through(&self, labels: &[Label<'_>], reports: &mut Vec<Report>) {
        for (index, label) in labels.iter().enumerate() {
            let Some(statements) = &label.statements else {
                continue;
            };
            let Some(next) = labels.get(index + 1) else {
                continue;
            };
            let falls = match statements.last() {
                None => Some(true),
                Some(last) => completes_normally(last),
            };
            if falls != Some(true) {
                continue;
            }
            if label.items.iter().any(|item| is_pattern(item)) {
                reports.push(error(
                    label.label.start,
                    label.label.end,
                    "Illegal fall-through from a case label pattern".to_owned(),
                ));
            }
            if next.items.iter().any(|item| is_pattern(item)) {
                reports.push(error(
                    next.label.start,
                    next.label.end,
                    "Illegal fall-through to a pattern".to_owned(),
                ));
            }
        }
    }
}

/// What the pattern variables a condition introduces when true are named:
/// those of `instanceof` tests joined by `&&`.
fn bindings_when_true(expression: &Syn) -> Vec<&Syn> {
    match expression.kind.as_str() {
        "instanceof_expression" => expression.child("name").into_iter().collect(),
        "parenthesized_expression" => expression
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
            .map(bindings_when_true)
            .unwrap_or_default(),
        "binary_expression"
            if expression
                .child("operator")
                .is_some_and(|operator| operator.text == "&&") =>
        {
            let mut names = expression
                .child("left")
                .map(bindings_when_true)
                .unwrap_or_default();
            names.extend(
                expression
                    .child("right")
                    .map(bindings_when_true)
                    .unwrap_or_default(),
            );
            names
        }
        _ => Vec::new(),
    }
}

/// The type a pattern component writes, as the number of primitive
/// kinds tell: whether it is a primitive type.
fn is_primitive_type(written: &Syn) -> bool {
    matches!(
        written.kind.as_str(),
        "integral_type" | "floating_point_type" | "boolean_type"
    )
}

/// What the compiler names a type in these messages: the types it is
/// nested in, then its own name, without the package.
fn displayed(snapshot: &Snapshot, found: &super::Found<'_>) -> String {
    let qualified = snapshot.qualified_type_name(found.file, found.node);
    match snapshot.package(found.file) {
        Some(package) if !package.is_empty() => qualified
            .strip_prefix(&format!("{package}."))
            .map_or(qualified.clone(), str::to_owned),
        _ => qualified,
    }
}

impl Snapshot {
    /// The pattern variable an `instanceof` declares: final, and named once
    /// in its condition.
    pub(super) fn pattern_variable_rules(
        &self,
        file: &FileView,
        test: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        if let Some(pattern) = test.child("pattern") {
            // A record pattern is tested against what the value can be.
            self.record_instanceof(file, test, pattern, reports);
        }
        let Some(name) = test.child("name") else {
            return;
        };
        if test.children.iter().any(|child| child.kind == "static") {
            reports.push(error(
                name.start,
                name.end,
                format!(
                    "Illegal modifier for the pattern variable {}; only final is permitted",
                    name.text
                ),
            ));
        }
        // `a instanceof A s && b instanceof B s`: the later `s` is one too many.
        let mut current = test;
        for around in ancestors.iter().rev() {
            match around.kind.as_str() {
                "parenthesized_expression" => {}
                "binary_expression"
                    if around
                        .child("operator")
                        .is_some_and(|operator| operator.text == "&&") =>
                {
                    if around
                        .child("right")
                        .is_some_and(|right| std::ptr::eq(right, current))
                        && around.child("left").is_some_and(|left| {
                            bindings_when_true(left)
                                .iter()
                                .any(|earlier| earlier.text == name.text)
                        })
                    {
                        reports.push(error(
                            name.start,
                            name.end,
                            "A pattern variable with the same name is already defined in the statement".to_owned(),
                        ));
                        break;
                    }
                }
                _ => break,
            }
            current = around;
        }
        if !test.children.iter().any(|child| child.kind == "final") {
            return;
        }
        let Some(statement) = ancestors.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "if_statement"
                    | "while_statement"
                    | "for_statement"
                    | "do_statement"
                    | "expression_statement"
                    | "local_variable_declaration"
                    | "return_statement"
            )
        }) else {
            return;
        };
        for node in statement.walk() {
            let target = match node.kind.as_str() {
                "assignment_expression" => node.child("left"),
                "update_expression" => node
                    .children
                    .iter()
                    .find(|child| child.kind == "identifier"),
                _ => None,
            };
            if let Some(target) = target
                && target.kind == "identifier"
                && target.text == name.text
                && target.start > name.end
            {
                reports.push(error(
                    target.start,
                    target.end,
                    format!(
                        "The pattern variable {} is final and cannot be assigned again",
                        name.text
                    ),
                ));
            }
        }
    }

    /// `value instanceof Generic(…)` or `Final(…)` where the value's class
    /// is none the record can be.
    fn record_instanceof(
        &self,
        file: &FileView,
        test: &Syn,
        pattern: &Syn,
        reports: &mut Vec<Report>,
    ) {
        let (Some(left), Some(written)) = (test.child("left"), pattern.children.first()) else {
            return;
        };
        let Some(record) = self.of_type(&type_of_node(written), file) else {
            return;
        };
        if record.node.kind != "record_declaration" {
            return;
        }
        let Some(from) = self.certain(left, file) else {
            return;
        };
        if from.dimensions > 0
            || from.name == "null"
            || from.name == "Record"
            || from.name == "Object"
        {
            return;
        }
        let Some(value) = self.of_type(&from, file) else {
            return;
        };
        if !matches!(
            value.node.kind.as_str(),
            "class_declaration" | "interface_declaration"
        ) {
            return;
        }
        if self.is_subtype(&record, &value) != Some(false) {
            return;
        }
        reports.push(error(
            test.start,
            test.end,
            format!(
                "Incompatible conditional operand types {} and {}",
                displayed(self, &value),
                displayed(self, &record)
            ),
        ));
        if record.node.child("type_parameters").is_some() && written.kind != "generic_type" {
            reports.push(error(
                pattern.start,
                pattern.end,
                format!("Cannot infer record pattern types for {}", pattern.text),
            ));
        }
    }

    /// A record pattern: of a record, with as many components as it has,
    /// each of a type its component can have.
    pub(super) fn record_pattern_rules(
        &self,
        file: &FileView,
        pattern: &Syn,
        _ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let Some(written) = pattern.children.first() else {
            return;
        };
        if written.kind == "array_type" {
            reports.push(error(
                pattern.start,
                pattern.end,
                "A record pattern may not specify dimensions".to_owned(),
            ));
            return;
        }
        let Some(declaration) = self.of_type(&type_of_node(written), file) else {
            return;
        };
        if !matches!(
            declaration.node.kind.as_str(),
            "record_declaration"
                | "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
        ) {
            return;
        }
        if declaration.node.kind != "record_declaration" {
            reports.push(error(
                written.start,
                written.end,
                "Only record types are permitted in a record pattern".to_owned(),
            ));
            return;
        }
        let Some(body) = pattern.first("record_pattern_body") else {
            return;
        };
        let given: Vec<&Syn> = body
            .children
            .iter()
            .filter(|child| {
                matches!(
                    child.kind.as_str(),
                    "record_pattern_component" | "record_pattern"
                )
            })
            .collect();
        let header = components(declaration.node);
        if given.len() != header.len() {
            reports.push(error(
                pattern.start,
                pattern.end,
                "Record pattern should match the signature of the record declaration".to_owned(),
            ));
            return;
        }
        let variables = super::type_parameter_names(declaration.node);
        for (component, wanted) in given.into_iter().zip(header) {
            let (Some(pattern_type), Some(declared)) = (
                component
                    .children
                    .first()
                    .filter(|_| component.kind == "record_pattern_component"),
                wanted.child("type"),
            ) else {
                continue;
            };
            if pattern_type.text == "var"
                || variables.contains(&declared.text)
                || variables.contains(&pattern_type.text)
            {
                continue;
            }
            let primitives =
                is_primitive_type(pattern_type) as u8 + is_primitive_type(declared) as u8;
            if primitives == 0 || primitives == 2 && pattern_type.text == declared.text {
                continue;
            }
            reports.push(error(
                component.start,
                component.end,
                format!(
                    "Record component with type {} is not compatible with type {}",
                    declared.text, pattern_type.text
                ),
            ));
        }
    }
}
