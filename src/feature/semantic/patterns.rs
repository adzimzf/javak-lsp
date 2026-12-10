//! What the Eclipse compiler (jdtls) reports of `switch` statements and
//! expressions with patterns, `null` and guards in their labels, and of the
//! patterns themselves.
//!
//! A rule speaks only where it is sure: an exhaustiveness error needs a
//! selector of a type the sources declare as neither sealed, an enum nor a
//! record; dominance needs both types resolved.

use super::compiler::Report;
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
        .filter(|child| matches!(child.kind.as_str(), "switch_rule" | "switch_block_statement_group"))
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
                    .filter(|child| !matches!(child.kind.as_str(), "switch_label" | ":") && !child.kind.ends_with("comment"))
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
        "type_pattern" => inner.children.iter().find(|child| child.kind != "modifiers"),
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
            match at.children.iter().find(|child| !matches!(child.kind.as_str(), "(" | ")")) {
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
            "block" | "expression_statement" | "switch_block_statement_group" | "constructor_body" | "if_statement" | "labeled_statement" | "while_statement" | "for_statement" | "enhanced_for_statement" | "do_statement"
        )
    })
}

const NOT_SWITCHABLE: &[&str] = &["boolean", "long", "float", "double"];

impl Snapshot {
    /// The rules of one `switch`.
    pub(super) fn switch_pattern_rules(&self, file: &FileView, switch: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
        let Some(selector) = switch
            .child("condition")
            .and_then(|condition| condition.children.iter().find(|child| !matches!(child.kind.as_str(), "(" | ")")))
        else {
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
                    "A case label guard cannot have a constant expression with value as 'false'".to_owned(),
                ));
            }
            if label.items.iter().any(|item| is_pattern(item)) {
                has_patterns = true;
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
                            && matches!(primitive.kind.as_str(), "integral_type" | "floating_point_type" | "boolean_type")
                            && item.children.first().is_some_and(|inner| inner.kind == "type_pattern")
                        {
                            reports.push(error(
                                primitive.start,
                                primitive.end,
                                format!("Unexpected type {}, expected class or array type", primitive.text),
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
        let defaulted = labels.iter().any(|label| label.is_default || label.items.iter().any(|item| item.kind == "identifier" && item.text == "default"));
        let Some(selected) = self.of_type(&selector_type, file) else {
            return;
        };
        let unconditional = labels.iter().find(|label| {
            label.guard.is_none_or(|guard| guard_is(guard, "true"))
                && label.items.iter().any(|item| {
                    is_pattern(item)
                        && item.children.first().is_some_and(|inner| inner.kind == "type_pattern")
                        && pattern_type(item).and_then(|written| self.of_type(&type_of_node(written), file)).is_some_and(|wanted| self.is_subtype(&selected, &wanted) == Some(true))
                })
        });
        if unconditional.is_some() {
            if let Some(default) = labels.iter().find(|label| label.is_default) {
                reports.push(error(
                    default.label.start,
                    default.label.end,
                    "Switch case cannot have both unconditional pattern and default label".to_owned(),
                ));
            }
            return;
        }
        if defaulted || selector_type.dimensions > 0 {
            return;
        }
        // Only a type no `case` of patterns can cover whole.
        let plain = matches!(selected.node.kind.as_str(), "class_declaration" | "interface_declaration")
            && !super::rules::modifiers_say(selected.node, "sealed")
            && (!selected.file.library || self.qualified_type_name(selected.file, selected.node).matches('.').count() == 2 && self.qualified_type_name(selected.file, selected.node).starts_with("java.lang."));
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
    fn dominated(&self, file: &FileView, labels: &[Label<'_>], index: usize, reports: &mut Vec<Report>) {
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
                            && item.children.first().is_some_and(|inner| inner.kind == "type_pattern")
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
