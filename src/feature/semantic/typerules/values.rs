//! Values that do not fit where they go, casts, operators and members used where they cannot be.

use super::*;

impl Snapshot {
    /// The reports of a value that does not fit where it goes.
    fn mismatch(&self, file: &FileView, value: &Syn, wanted: &Type) -> Option<Report> {
        if matches!(
            value.kind.as_str(),
            "lambda_expression" | "method_reference"
        ) {
            let class = self
                .of_type(wanted, file)
                .is_some_and(|found| found.node.kind == "class_declaration")
                || wanted.name == "Object";
            return (class && wanted.dimensions == 0).then(|| {
                error(
                    value.start,
                    value.end,
                    "The target type of this expression must be a functional interface".to_owned(),
                )
            });
        }
        if matches!(value.kind.as_str(), "array_initializer") {
            return None;
        }
        let given = self.certain(value, file)?;
        if given.name == "void" && given.dimensions == 0 {
            return Some(error(
                value.start,
                value.end,
                format!(
                    "Type mismatch: cannot convert from void to {}",
                    shown(wanted)
                ),
            ));
        }
        // A constant of an integral type narrows to a byte, a short or a
        // char it fits (JLS 5.2): only what cannot be a constant is said.
        let small = matches!(
            wanted.name.as_str(),
            "byte" | "short" | "char" | "Byte" | "Short" | "Character"
        ) && wanted.dimensions == 0;
        if small
            && matches!(given.name.as_str(), "int" | "char" | "short" | "byte")
            && given.dimensions == 0
        {
            return None;
        }
        if self.fits(&given, wanted, file)? {
            return None;
        }
        Some(error(
            value.start,
            value.end,
            format!(
                "Type mismatch: cannot convert from {} to {}",
                shown(&given),
                shown(wanted)
            ),
        ))
    }

    pub(super) fn initializer_rules(&self, file: &FileView, declaration: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(written) = declaration.child("type") else {
            return reports;
        };
        if written.text == "var" {
            return reports;
        }
        let wanted = type_of_node(written);
        for declarator in declaration.all("variable_declarator") {
            let Some(value) = declarator.child("value") else {
                continue;
            };
            let mut wanted = wanted.clone();
            wanted.dimensions += declarator
                .child("dimensions")
                .map_or(0, |dimensions| dimensions.text.matches('[').count());
            reports.extend(self.mismatch(file, value, &wanted));
            reports.extend(self.unchecked(file, value, &wanted));
        }
        reports
    }

    pub(super) fn assignment_rules(&self, file: &FileView, assignment: &Syn) -> Vec<Report> {
        let (Some(left), Some(right)) = (assignment.child("left"), assignment.child("right"))
        else {
            return Vec::new();
        };
        if assignment
            .child("operator")
            .is_some_and(|operator| operator.text != "=")
        {
            return Vec::new();
        }
        let Some(wanted) = self.certain(left, file) else {
            return Vec::new();
        };
        let mut reports: Vec<Report> = self.mismatch(file, right, &wanted).into_iter().collect();
        if wanted.arguments.is_empty() || right.kind != "identifier" {
            return reports;
        }
        let path = path_to(&file.tree, assignment.start);
        if !super::super::modern::suppressed(&path, "unchecked") {
            reports.extend(self.unchecked(file, right, &wanted));
        }
        reports
    }

    pub(super) fn return_rules(
        &self,
        file: &FileView,
        statement: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(value) = statement
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "return" | ";"))
        else {
            return Vec::new();
        };
        let Some(method) = ancestors.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "method_declaration" | "lambda_expression" | "class_body"
            )
        }) else {
            return Vec::new();
        };
        if method.kind != "method_declaration" {
            return Vec::new();
        }
        let Some(returned) = method
            .child("type")
            .filter(|returned| returned.kind != "void_type")
        else {
            return Vec::new();
        };
        if returned.text.len() == 1 || method.child("type_parameters").is_some() {
            return Vec::new();
        }
        let wanted = type_of_node(returned);
        let mut reports: Vec<Report> = self.mismatch(file, value, &wanted).into_iter().collect();
        reports.extend(self.unchecked(file, value, &wanted));
        reports
    }

    /// A raw value where a parameterized type is wanted.
    fn unchecked(&self, file: &FileView, value: &Syn, wanted: &Type) -> Option<Report> {
        if wanted.arguments.is_empty() || value.kind != "identifier" {
            return None;
        }
        let given = self.certain(value, file)?;
        if !given.arguments.is_empty() || given.dimensions != wanted.dimensions {
            return None;
        }
        let declaration = self.of_type(&given, file)?;
        declaration.node.child("type_parameters")?;
        let wanted_declaration = self.of_type(wanted, file)?;
        if !self.is_subtype(&declaration, &wanted_declaration)? {
            return None;
        }
        Some(warning(
            value.start,
            value.end,
            format!(
                "Type safety: The expression of type {} needs unchecked conversion to conform to {}",
                shown(&given),
                shown(wanted)
            ),
        ))
    }

    pub(super) fn condition_rules(&self, file: &FileView, statement: &Syn) -> Vec<Report> {
        let Some(condition) = statement.child("condition") else {
            return Vec::new();
        };
        let inner = if condition.kind == "parenthesized_expression" {
            condition
                .children
                .iter()
                .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        } else {
            Some(condition)
        };
        let Some(inner) = inner else {
            return Vec::new();
        };
        self.mismatch(file, inner, &named("boolean"))
            .into_iter()
            .collect()
    }

    pub(super) fn index_rules(&self, file: &FileView, access: &Syn) -> Vec<Report> {
        let Some(index) = access.child("index") else {
            return Vec::new();
        };
        self.mismatch(file, index, &named("int"))
            .into_iter()
            .collect()
    }

    /// Two class types neither of which is the other's subtype.
    fn unrelated(&self, file: &FileView, from: &Type, to: &Type) -> bool {
        if is_primitive(from)
            || is_primitive(to)
            || from.dimensions > 0
            || to.dimensions > 0
            || is_variable(from)
            || is_variable(to)
            || from.name == "null"
        {
            return false;
        }
        let (Some(left), Some(right)) = (self.of_type(from, file), self.of_type(to, file)) else {
            return false;
        };
        if left.node.kind != "class_declaration" || right.node.kind != "class_declaration" {
            return false;
        }
        self.is_subtype(&left, &right) == Some(false)
            && self.is_subtype(&right, &left) == Some(false)
    }

    pub(super) fn cast_rules(&self, file: &FileView, cast: &Syn) -> Vec<Report> {
        let (Some(written), Some(value)) = (cast.child("type"), cast.child("value")) else {
            return Vec::new();
        };
        let to = type_of_node(written);
        let Some(from) = self.certain(value, file) else {
            return Vec::new();
        };
        if !self.unrelated(file, &from, &to) {
            return Vec::new();
        }
        vec![error(
            cast.start,
            cast.end,
            format!("Cannot cast from {} to {}", shown(&from), shown(&to)),
        )]
    }

    pub(super) fn instanceof_rules(&self, file: &FileView, test: &Syn) -> Vec<Report> {
        let (Some(left), Some(written)) = (test.child("left"), test.child("right")) else {
            return Vec::new();
        };
        let to = type_of_node(written);
        let Some(from) = self.certain(left, file) else {
            return Vec::new();
        };
        if !self.unrelated(file, &from, &to) {
            return Vec::new();
        }
        vec![error(
            test.start,
            test.end,
            format!(
                "Incompatible conditional operand types {} and {}",
                shown(&from),
                shown(&to)
            ),
        )]
    }

    /// `a == b` between two classes neither of which is the other's
    /// subtype: no value can be both.
    fn equality_rules(&self, file: &FileView, expression: &Syn) -> Vec<Report> {
        let (Some(left), Some(right)) = (expression.child("left"), expression.child("right"))
        else {
            return Vec::new();
        };
        let (Some(left), Some(right)) = (self.certain(left, file), self.certain(right, file))
        else {
            return Vec::new();
        };
        if !self.unrelated(file, &left, &right) {
            return Vec::new();
        }
        vec![error(
            expression.start,
            expression.end,
            format!(
                "Incompatible operand types {} and {}",
                shown(&left),
                shown(&right)
            ),
        )]
    }

    pub(super) fn operator_rules(&self, file: &FileView, expression: &Syn) -> Vec<Report> {
        let Some(operator) = expression
            .child("operator")
            .map(|operator| operator.text.clone())
        else {
            return Vec::new();
        };
        if matches!(operator.as_str(), "==" | "!=") {
            return self.equality_rules(file, expression);
        }
        if !matches!(operator.as_str(), "&&" | "||") {
            return Vec::new();
        }
        let (Some(left), Some(right)) = (expression.child("left"), expression.child("right"))
        else {
            return Vec::new();
        };
        let (Some(left), Some(right)) = (self.certain(left, file), self.certain(right, file))
        else {
            return Vec::new();
        };
        let boolean = |written: &Type| numeric_of(written) == Some("boolean");
        if boolean(&left) && boolean(&right) {
            return Vec::new();
        }
        vec![error(
            expression.start,
            expression.end,
            format!(
                "The operator {operator} is undefined for the argument type(s) {}, {}",
                shown(&left),
                shown(&right)
            ),
        )]
    }

    /// `box.length` of a class with no such field, `box.size` of a private
    /// one of another class.
    pub(super) fn field_rules(&self, file: &FileView, access: &Syn) -> Vec<Report> {
        let (Some(object), Some(field)) = (access.child("object"), access.child("field")) else {
            return Vec::new();
        };
        if field.kind != "identifier" || object.kind == "super" {
            return Vec::new();
        }
        // A type's name before it is a static access, or a package.
        if object.kind == "identifier"
            && self
                .name_in_scope(&object.text, file, object.start)
                .is_none_or(|found| is_type_declaration(found.node))
        {
            return Vec::new();
        }
        // `Document.OutputSettings.Syntax`: a type named through its outer.
        if object.kind == "field_access" && self.type_named(&collapse(&object.text), file).is_some()
        {
            return Vec::new();
        }
        let Some(receiver) = self.certain(object, file) else {
            return Vec::new();
        };
        if is_primitive(&receiver) || receiver.dimensions > 0 {
            return Vec::new();
        }
        let Some(owner) = self.of_type(&receiver, file) else {
            return Vec::new();
        };
        if owner.file.library
            || owner.file.language != crate::language::Language::Java
            || owner.node.kind != "class_declaration"
        {
            return Vec::new();
        }
        let lineage = self.lineage(owner.clone());
        if !lineage.complete || !self.supertypes_all_known(&lineage) {
            return Vec::new();
        }
        let mut declared = None;
        for above in &lineage.all {
            for member in &above
                .node
                .child("body")
                .map_or_else(Vec::new, |body| body.children.iter().collect::<Vec<_>>())
            {
                if member.kind == "field_declaration"
                    && member.all("variable_declarator").any(|declarator| {
                        declarator
                            .child("name")
                            .is_some_and(|named| named.text == field.text)
                    })
                {
                    declared = Some((above.clone(), *member));
                }
            }
            if declared.is_some() {
                break;
            }
        }
        match declared {
            None => {
                // A member type of the name is no field, but no error.
                let member_type = lineage.all.iter().any(|above| {
                    members_of(above.node).iter().any(|(member, named)| {
                        is_type_declaration(member) && named.text == field.text
                    })
                });
                if file.text.contains("lombok") || member_type {
                    return Vec::new();
                }
                vec![error(
                    field.start,
                    field.end,
                    format!("{} cannot be resolved or is not a field", field.text),
                )]
            }
            Some((owner, member)) => {
                let elsewhere = owner.file.uri != file.uri
                    || top_level(owner.file, owner.node.start).map(|node| node.start)
                        != top_level(file, access.start).map(|node| node.start);
                if modifiers_say(member, "private") && elsewhere {
                    vec![error(
                        field.start,
                        field.end,
                        format!(
                            "The field {}.{} is not visible",
                            owner.name.text, field.text
                        ),
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// `count` of an instance field read in a static method.
    pub(super) fn static_field_rules(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        let plain_use = !matches!(
            parent.kind.as_str(),
            "field_access"
                | "method_invocation"
                | "method_reference"
                | "variable_declarator"
                | "formal_parameter"
                | "catch_formal_parameter"
                | "scoped_identifier"
                | "labeled_statement"
                | "break_statement"
                | "continue_statement"
                | "element_value_pair"
                | "enum_constant"
                | "inferred_parameters"
                | "lambda_expression"
                | "class_declaration"
                | "method_declaration"
                | "import_declaration"
                | "package_declaration"
                | "annotation"
                | "marker_annotation"
                | "switch_label"
                | "resource"
        );
        let early = plain_use && in_constructor_call(ancestors);
        if !plain_use || !(early || in_static_method(ancestors)) {
            return Vec::new();
        }
        let Some(found) = self.name_in_scope(&name.text, file, name.start) else {
            return Vec::new();
        };
        if found.node.kind != "field_declaration"
            || modifiers_say(found.node, "static")
            || found.file.uri != file.uri
        {
            return Vec::new();
        }
        // The field of a class around the method: not one in between.
        let Some(owner) = self.owning_type(&found) else {
            return Vec::new();
        };
        let holder = ancestors.iter().rev().find(|node| {
            if early {
                node.kind == "constructor_declaration"
            } else {
                node.kind == "method_declaration"
            }
        });
        let owner_holds_method = holder.is_some_and(|method| {
            self.enclosing(file, method.start)
                .is_some_and(|enclosing| same(&enclosing, &owner))
        });
        if !owner_holds_method {
            return Vec::new();
        }
        let message = if early {
            format!(
                "Cannot refer to an instance field {} while explicitly invoking a constructor",
                name.text
            )
        } else {
            format!(
                "Cannot make a static reference to the non-static field {}",
                name.text
            )
        };
        vec![error(name.start, name.end, message)]
    }
}
