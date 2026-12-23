//! Exceptions nothing handles or no code throws.

use super::*;
use crate::feature::semantic::{last_segment, qualifier_of};

impl Snapshot {
    /// The checked exceptions a node throws: a `throw`'s, a call's or a
    /// creation's declared ones. `None` where it cannot tell.
    fn thrown_by(&self, file: &FileView, node: &Syn) -> Option<Vec<Type>> {
        match node.kind.as_str() {
            "throw_statement" => {
                let value = node
                    .children
                    .iter()
                    .find(|child| !matches!(child.kind.as_str(), "throw" | ";"))?;
                // A caught exception thrown again throws what the try did.
                if value.kind == "identifier"
                    && self
                        .name_in_scope(&value.text, file, value.start)
                        .is_none_or(|found| found.node.kind == "catch_formal_parameter")
                {
                    return None;
                }
                Some(vec![self.certain(value, file)?])
            }
            "method_invocation" => {
                let method = self.invoked(node, file)?;
                if method.node.kind != "method_declaration" {
                    return None;
                }
                if self.overloads_throw_differently(&method, node) {
                    return None;
                }
                if crate::interop::sees_kotlin_throws(file.language, method.file.language) {
                    return Some(self.kotlin_throws(&method));
                }
                Some(
                    method
                        .node
                        .first("throws")
                        .map_or_else(Vec::new, throws_types),
                )
            }
            "object_creation_expression" => {
                let constructor = self.created(node, file)?;
                if constructor.node.kind != "constructor_declaration" {
                    // The class itself stands for a default constructor only
                    // where it declares none: else the one called is not found.
                    let declares = members_of(constructor.node)
                        .into_iter()
                        .any(|(member, _)| member.kind == "constructor_declaration");
                    return if declares { None } else { Some(Vec::new()) };
                }
                if self.overloads_throw_differently(&constructor, node) {
                    return None;
                }
                Some(
                    constructor
                        .node
                        .first("throws")
                        .map_or_else(Vec::new, throws_types),
                )
            }
            _ => Some(Vec::new()),
        }
    }

    /// The exceptions a Kotlin function's `@Throws` adds to the method it
    /// compiles to. A name written without a package is read in the Kotlin
    /// file that declares the function.
    fn kotlin_throws(&self, method: &Found<'_>) -> Vec<Type> {
        let Some(modifiers) = method.node.first("modifiers") else {
            return Vec::new();
        };
        let mut thrown = Vec::new();
        for annotation in modifiers.all("annotation") {
            for written in crate::interop::throws_class_names(&annotation.text) {
                let mut class = Type::named(last_segment(&written));
                class.qualifier = qualifier_of(&written);
                if class.qualifier.is_none()
                    && let Some(found) = self.type_named(&written, method.file)
                    && is_type_declaration(found.node)
                {
                    let full = self.qualified_type_name(found.file, found.node);
                    class.qualifier = qualifier_of(&full);
                }
                thrown.push(class);
            }
        }
        thrown
    }

    /// Whether another declaration of the same name and parameter count in
    /// the same type throws other than `found` does: the overload a call
    /// picks is then not known for certain, and so neither is what it throws.
    pub(super) fn overloads_throw_differently(&self, found: &Found<'_>, call: &Syn) -> bool {
        let Some(owner) = path_to(&found.file.tree, found.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node))
        else {
            return false;
        };
        let throws = |node: &Syn| {
            node.first("throws")
                .map(|clause| collapse(&clause.text))
                .unwrap_or_default()
        };
        let count = parameters_of(found.node).len();
        // One that takes other arguments than the call gives is not the one
        // it calls (the first is taken where the overloads cannot be told apart).
        let given = call.child("arguments").map_or(0, |arguments| {
            arguments
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                .count()
        });
        let varargs = parameters_of(found.node)
            .iter()
            .any(|parameter| parameter.kind == "spread_parameter");
        if !varargs && count != given {
            return true;
        }
        members_of(owner).into_iter().any(|(member, name)| {
            member.kind == found.node.kind
                && name.text == found.name.text
                && member.start != found.node.start
                && parameters_of(member).len() == count
                && throws(member) != throws(found.node)
        })
    }

    /// Whether a thrown type is handled where `node` is: by a `catch`
    /// around it or the method's `throws`. `None` where it cannot tell (a
    /// lambda, an initializer).
    pub(super) fn handled(
        &self,
        file: &FileView,
        node: &Syn,
        ancestors: &[&Syn],
        thrown: &Type,
    ) -> Option<bool> {
        for (index, around) in ancestors.iter().enumerate().rev() {
            match around.kind.as_str() {
                "try_statement" | "try_with_resources_statement" => {
                    let in_body = around
                        .child("body")
                        .is_some_and(|body| body.start <= node.start && node.end <= body.end);
                    if !in_body {
                        continue;
                    }
                    for clause in around
                        .children
                        .iter()
                        .filter(|child| child.kind == "catch_clause")
                    {
                        for caught in catch_types(clause) {
                            if self.fits(thrown, &caught, file) != Some(false) {
                                return Some(true);
                            }
                        }
                    }
                }
                "method_declaration" | "constructor_declaration" => {
                    let throws = around.first("throws").map_or_else(Vec::new, throws_types);
                    for declared in throws {
                        match self.fits(thrown, &declared, file) {
                            Some(true) => return Some(true),
                            None => return None,
                            Some(false) => {}
                        }
                    }
                    let _ = index;
                    return Some(false);
                }
                "lambda_expression" | "static_initializer" | "field_declaration" | "class_body"
                | "block"
                    if around.kind != "block" =>
                {
                    return None;
                }
                _ => {}
            }
        }
        None
    }

    fn unhandled_reports(&self, file: &FileView, node: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        let Some(thrown) = self.thrown_by(file, node) else {
            return Vec::new();
        };
        let mut reports = Vec::new();
        for exception in thrown {
            if self.is_checked(&exception, file) != Some(true) {
                continue;
            }
            if self.handled(file, node, ancestors, &exception) == Some(false) {
                reports.push(error(
                    node.start,
                    node.end,
                    format!("Unhandled exception type {}", shown(&exception)),
                ));
            }
        }
        reports
    }

    pub(super) fn unhandled(&self, file: &FileView, node: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        self.unhandled_reports(file, node, ancestors)
    }

    /// The catch blocks of a `try` that cannot run: one of a checked
    /// exception the body never throws, one after a catch of its
    /// superclass. And what the body's calls throw that nothing handles.
    pub(super) fn catch_rules(&self, file: &FileView, statement: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(body) = statement.child("body") else {
            return reports;
        };
        let clauses: Vec<&Syn> = statement
            .children
            .iter()
            .filter(|child| child.kind == "catch_clause")
            .collect();
        let mut earlier: Vec<Type> = Vec::new();
        // What the body throws, where every part of it is known.
        let mut thrown: Option<Vec<Type>> = Some(Vec::new());
        for node in body.walk() {
            if matches!(node.kind.as_str(), "lambda_expression" | "class_body") {
                thrown = None;
                break;
            }
            if matches!(
                node.kind.as_str(),
                "throw_statement" | "method_invocation" | "object_creation_expression"
            ) {
                match (self.thrown_by(file, node), &mut thrown) {
                    (Some(more), Some(all)) => all.extend(more),
                    _ => thrown = None,
                }
            }
        }
        for clause in clauses {
            for (caught, written) in catch_types(clause)
                .into_iter()
                .zip(catch_type_nodes(clause))
            {
                if let Some(above) = earlier
                    .iter()
                    .find(|above| self.fits(&caught, above, file) == Some(true))
                {
                    reports.push(error(
                        written.start,
                        written.end,
                        format!("Unreachable catch block for {}. It is already handled by the catch block for {}", shown(&caught), shown(above)),
                    ));
                    continue;
                }
                let name = caught.name.rsplit('.').next().unwrap_or(&caught.name);
                if matches!(name, "Exception" | "Throwable")
                    || self.is_checked(&caught, file) != Some(true)
                {
                    earlier.push(caught);
                    continue;
                }
                if let Some(thrown) = &thrown {
                    let throws_it = thrown.iter().any(|exception| {
                        self.fits(exception, &caught, file) != Some(false)
                            || self.fits(&caught, exception, file) != Some(false)
                    });
                    if !throws_it {
                        reports.push(error(
                            written.start,
                            written.end,
                            format!("Unreachable catch block for {}. This exception is never thrown from the try statement body", shown(&caught)),
                        ));
                    }
                }
                earlier.push(caught);
            }
        }
        reports
    }

    /// An enum `switch` expression without `default` that leaves constants out.
    pub(super) fn switch_expression_rules(
        &self,
        file: &FileView,
        switch: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        if matches!(
            parent.kind.as_str(),
            "block" | "expression_statement" | "switch_block_statement_group" | "constructor_body"
        ) {
            return Vec::new();
        }
        let Some(condition) = switch.child("condition") else {
            return Vec::new();
        };
        let Some(inner) = condition
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        else {
            return Vec::new();
        };
        let Some(body) = switch.child("body") else {
            return Vec::new();
        };
        let labels: Vec<&Syn> = body
            .walk()
            .into_iter()
            .filter(|node| node.kind == "switch_label")
            .collect();
        if labels
            .iter()
            .any(|label| label.children.iter().any(|child| child.kind == "default"))
        {
            return Vec::new();
        }
        let Some(switched) = self.certain(inner, file) else {
            return Vec::new();
        };
        let Some(declaration) = self.of_type(&switched, file) else {
            return Vec::new();
        };
        if declaration.node.kind != "enum_declaration" {
            return Vec::new();
        }
        let constants: Vec<String> = declaration
            .node
            .child("body")
            .map(|body| {
                body.children
                    .iter()
                    .filter(|child| child.kind == "enum_constant")
                    .filter_map(|constant| constant.child("name"))
                    .map(|name| name.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        let covered: Vec<&str> = labels
            .iter()
            .flat_map(|label| label.children.iter())
            .filter(|child| child.kind == "identifier")
            .map(|child| child.text.as_str())
            .collect();
        if constants
            .iter()
            .all(|constant| covered.contains(&constant.as_str()))
        {
            return Vec::new();
        }
        vec![error(
            inner.start,
            inner.end,
            "A Switch expression should cover all possible values".to_owned(),
        )]
    }
}
