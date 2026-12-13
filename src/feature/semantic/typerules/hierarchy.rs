//! Class hierarchies that cannot be, overrides and the rules of statements around them.

use super::*;

impl Snapshot {
    /// A class's supertypes: a final class extended, an interface as its
    /// superclass, a class as its interface, a sealed class that does not
    /// permit it, a cycle; and the constructors its superclass lacks.
    pub(super) fn class_rules(&self, file: &FileView, class: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(name) = class.child("name") else {
            return reports;
        };
        if let Some(superclass) = class.child("superclass")
            && let Some(written) = superclass
                .children
                .iter()
                .find(|child| child.kind != "extends")
        {
            let shown_node = if written.kind == "generic_type" {
                written.children.first().unwrap_or(written)
            } else {
                written
            };
            if let Some(above) = self.of_type(&type_of_node(written), file) {
                match above.node.kind.as_str() {
                    "interface_declaration" => reports.push(error(
                        shown_node.start,
                        shown_node.end,
                        format!("The type {} cannot be the superclass of {}; a superclass must be a class", above.name.text, name.text),
                    )),
                    "class_declaration" if modifiers_say(above.node, "final") => {
                        reports.push(error(shown_node.start, shown_node.end, format!("The type {} cannot subclass the final class {}", name.text, above.name.text)));
                    }
                    "class_declaration" if modifiers_say(above.node, "sealed") => {
                        let permitted = above.node.children.iter().find(|child| child.kind == "permits").is_none_or(|permits| permits.walk().into_iter().any(|node| node.kind == "type_identifier" && node.text == name.text));
                        if !permitted {
                            reports.push(error(
                                shown_node.start,
                                shown_node.end,
                                format!("The class {} cannot extend the class {} as it is not a permitted subtype of {}", name.text, above.name.text, above.name.text),
                            ));
                        }
                    }
                    _ => {}
                }
                reports.extend(self.cycle(file, class, &above, shown_node));
                if above.node.kind == "class_declaration" {
                    reports.extend(self.implicit_super(file, class, &above));
                }
            }
        }
        if let Some(interfaces) = class
            .child("interfaces")
            .or_else(|| class.first("super_interfaces"))
        {
            for written in interfaces
                .walk()
                .into_iter()
                .filter(|node| node.kind == "type_list")
                .flat_map(|list| list.children.iter())
                .filter(|child| child.kind != ",")
            {
                let shown_node = if written.kind == "generic_type" {
                    written.children.first().unwrap_or(written)
                } else {
                    written
                };
                if let Some(above) = self.of_type(&type_of_node(written), file)
                    && above.node.kind == "class_declaration"
                {
                    reports.push(error(
                        shown_node.start,
                        shown_node.end,
                        format!("The type {} cannot be a superinterface of {}; a superinterface must be an interface", above.name.text, name.text),
                    ));
                }
            }
        }
        reports.extend(self.blank_finals(file, class));
        reports
    }

    /// `class A extends B` where B is below A: the hierarchy of the first
    /// declared is inconsistent, and the one that closes the cycle says so.
    fn cycle(&self, file: &FileView, class: &Syn, above: &Found<'_>, written: &Syn) -> Vec<Report> {
        let Some(this) = self.declared_type_of(file, class) else {
            return Vec::new();
        };
        let mut at = above.clone();
        let mut chain = vec![above.clone()];
        for _ in 0..16 {
            if same(&at, &this) {
                break;
            }
            let Some(superclass) = at.node.child("superclass").and_then(|superclass| {
                superclass
                    .children
                    .iter()
                    .find(|child| child.kind != "extends")
            }) else {
                return Vec::new();
            };
            let Some(next) = self.of_type(&type_of_node(superclass), at.file) else {
                return Vec::new();
            };
            chain.push(next.clone());
            at = next;
        }
        if !same(&at, &this) {
            return Vec::new();
        }
        // Every class of the cycle, in the file's order: the first is
        // inconsistent, the last closes it.
        let mut members: Vec<Found<'_>> = chain
            .iter()
            .filter(|found| found.file.uri == file.uri)
            .cloned()
            .collect();
        members.sort_by_key(|found| found.node.start);
        let (Some(first), Some(last)) = (members.first(), members.last()) else {
            return Vec::new();
        };
        let mut reports = Vec::new();
        if same(first, &this) {
            reports.push(error(
                this.name.start,
                this.name.end,
                format!(
                    "The hierarchy of the type {} is inconsistent",
                    this.name.text
                ),
            ));
        }
        if same(last, &this) {
            reports.push(error(
                written.start,
                written.end,
                format!(
                    "Cycle detected: a cycle exists in the type hierarchy between {} and {}",
                    this.name.text, above.name.text
                ),
            ));
        }
        reports
    }

    /// A class whose constructors call `super()` without arguments, of a
    /// superclass none of whose constructors takes none.
    fn implicit_super(&self, file: &FileView, class: &Syn, above: &Found<'_>) -> Vec<Report> {
        if above.file.library {
            return Vec::new();
        }
        let constructors_above: Vec<&Syn> = members_of(above.node)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .map(|(member, _)| member)
            .collect();
        if constructors_above.is_empty() {
            return Vec::new();
        }
        let takes_none = constructors_above.iter().any(|constructor| {
            let declared = parameters_of(constructor);
            declared.is_empty() || declared.len() == 1 && declared[0].kind == "spread_parameter"
        });
        if takes_none {
            return Vec::new();
        }
        let Some(name) = class.child("name") else {
            return Vec::new();
        };
        if class.text.contains("@") && file.text.contains("lombok") {
            return Vec::new();
        }
        let shown_super = format!("{}()", above.name.text);
        let own: Vec<(&Syn, &Syn)> = members_of(class)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .collect();
        if own.is_empty() {
            return vec![error(
                name.start,
                name.end,
                format!(
                    "Implicit super constructor {shown_super} is undefined for default constructor. Must define an explicit constructor"
                ),
            )];
        }
        let mut reports = Vec::new();
        for (constructor, named) in own {
            let calls = constructor.child("body").is_some_and(|body| {
                body.children
                    .iter()
                    .any(|statement| statement.kind == "explicit_constructor_invocation")
            });
            if !calls {
                let end = constructor
                    .child("parameters")
                    .map_or(named.end, |parameters| parameters.end);
                reports.push(error(named.start, end, format!("Implicit super constructor {shown_super} is undefined. Must explicitly invoke another constructor")));
            }
        }
        reports
    }

    /// A final field with no initializer in a class nothing could assign it in.
    fn blank_finals(&self, file: &FileView, class: &Syn) -> Vec<Report> {
        let Some(body) = class.child("body") else {
            return Vec::new();
        };
        let has_constructor_or_block = body.children.iter().any(|member| {
            matches!(
                member.kind.as_str(),
                "constructor_declaration" | "block" | "static_initializer"
            )
        });
        if has_constructor_or_block
            || file.text.contains("lombok")
            || class
                .first("modifiers")
                .is_some_and(|modifiers| modifiers.text.contains('@'))
        {
            return Vec::new();
        }
        let mut reports = Vec::new();
        for member in body
            .children
            .iter()
            .filter(|member| member.kind == "field_declaration" && modifiers_say(member, "final"))
        {
            for declarator in member.all("variable_declarator") {
                if declarator.child("value").is_none()
                    && let Some(name) = declarator.child("name")
                {
                    reports.push(error(
                        name.start,
                        name.end,
                        format!(
                            "The blank final field {} may not have been initialized",
                            name.text
                        ),
                    ));
                }
            }
        }
        reports
    }

    /// A method overriding one it cannot: a final one, with less
    /// visibility, throwing more, returning another type.
    pub(super) fn override_rules(&self, file: &FileView, method: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(name) = method.child("name") else {
            return reports;
        };
        if modifiers_say(method, "private") {
            return reports;
        }
        let is_static = modifiers_say(method, "static");
        let Some(found) = self.declared_type_of(file, method) else {
            return reports;
        };
        let Some(owner) = self.owning_type(&found) else {
            return reports;
        };
        if owner.node.kind != "class_declaration" {
            return reports;
        }
        let Some(superclass) = self
            .supertypes(&owner)
            .into_iter()
            .find(|above| above.node.kind == "class_declaration")
        else {
            return reports;
        };
        if superclass.file.library {
            return reports;
        }
        let wanted = self.erased_parameter_types(&found);
        let overridden = members_of(superclass.node)
            .into_iter()
            .find_map(|(member, named)| {
                let candidate = Found {
                    file: superclass.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                };
                (member.kind == "method_declaration"
                    && named.text == name.text
                    && self.erased_parameter_types(&candidate) == wanted
                    && !modifiers_say(member, "private")
                    && !modifiers_say(member, "static"))
                .then_some(candidate)
            });
        let Some(overridden) = overridden else {
            return reports;
        };
        let end = method
            .child("parameters")
            .map_or(name.end, |parameters| parameters.end);
        if is_static {
            reports.push(error(
                name.start,
                end,
                format!(
                    "This static method cannot hide the instance method from {}",
                    superclass.name.text
                ),
            ));
            return reports;
        }
        let base = format!(
            "{}.{}({})",
            superclass.name.text,
            name.text,
            Self::declared_parameters(&overridden)
        );
        if modifiers_say(overridden.node, "final") {
            reports.push(error(
                name.start,
                end,
                format!(
                    "Cannot override the final method from {}",
                    superclass.name.text
                ),
            ));
            return reports;
        }
        if visibility(method, false) < visibility(overridden.node, false) {
            reports.push(error(
                name.start,
                end,
                format!(
                    "Cannot reduce the visibility of the inherited method from {}",
                    superclass.name.text
                ),
            ));
        }
        if let (Some(mine), Some(theirs)) = (method.child("type"), overridden.node.child("type")) {
            let (mine_type, theirs_type) = (type_of_node(mine), type_of_node(theirs));
            let incompatible = if is_primitive(&mine_type)
                || is_primitive(&theirs_type)
                || mine.kind == "void_type"
                || theirs.kind == "void_type"
            {
                Some(mine.text != theirs.text)
            } else {
                self.fits(&mine_type, &theirs_type, file).map(|fits| !fits)
            };
            if incompatible == Some(true) {
                reports.push(error(
                    mine.start,
                    mine.end,
                    format!("The return type is incompatible with {base}"),
                ));
            }
        }
        if let Some(throws) = method.first("throws") {
            let allowed: Vec<Type> = overridden
                .node
                .first("throws")
                .map_or_else(Vec::new, throws_types);
            for thrown in throws_types(throws) {
                if self.is_checked(&thrown, file) != Some(true) {
                    continue;
                }
                let covered = allowed
                    .iter()
                    .any(|allowed| self.fits(&thrown, allowed, file) != Some(false));
                if !covered {
                    reports.push(error(
                        name.start,
                        throws.end,
                        format!(
                            "Exception {} is not compatible with throws clause in {base}",
                            shown(&thrown)
                        ),
                    ));
                }
            }
        }
        reports
    }

    /// `@Override` on a method no supertype declares, where every supertype
    /// is known.
    pub(super) fn missing_override(
        &self,
        file: &FileView,
        method: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        // A method of a class declared by name, not of an anonymous one.
        let in_class = ancestors
            .last()
            .is_some_and(|body| body.kind == "class_body")
            && ancestors.len() >= 2
            && ancestors[ancestors.len() - 2].kind == "class_declaration";
        if !in_class {
            return Vec::new();
        }
        let Some(modifiers) = method.first("modifiers") else {
            return Vec::new();
        };
        if !modifiers.children.iter().any(|child| {
            child.kind == "marker_annotation"
                && matches!(
                    child.text.trim_start_matches('@').trim(),
                    "Override" | "java.lang.Override"
                )
        }) {
            return Vec::new();
        }
        let Some(name) = method.child("name") else {
            return Vec::new();
        };
        if modifiers_say(method, "static") || modifiers_say(method, "private") {
            return Vec::new();
        }
        let Some(found) = self.declared_type_of(file, method) else {
            return Vec::new();
        };
        let Some(owner) = self.owning_type(&found) else {
            return Vec::new();
        };
        if owner.node.kind != "class_declaration" {
            return Vec::new();
        }
        let lineage = self.lineage(owner.clone());
        if !lineage.complete || !self.supertypes_all_known(&lineage) {
            return Vec::new();
        }
        let arity = |declaration: &Syn| {
            declaration.child("parameters").map_or(0, |list| {
                list.children
                    .iter()
                    .filter(|parameter| {
                        matches!(
                            parameter.kind.as_str(),
                            "formal_parameter" | "spread_parameter"
                        )
                    })
                    .count()
            })
        };
        let wanted = arity(method);
        let declared = lineage
            .classes
            .iter()
            .chain(lineage.all.iter())
            .filter(|above| !same(above, &owner))
            .any(|above| {
                members_of(above.node).into_iter().any(|(member, named)| {
                    member.kind == "method_declaration"
                        && named.text == name.text
                        && arity(member) == wanted
                })
            });
        if declared {
            return Vec::new();
        }
        let end = method
            .child("parameters")
            .map_or(name.end, |parameters| parameters.end);
        vec![error(
            name.start,
            end,
            format!(
                "The method {}({}) of type {} must override or implement a supertype method",
                name.text,
                Self::declared_parameters(&found),
                owner.name.text
            ),
        )]
    }

    /// `s++` of a `String`.
    pub(super) fn update_rules(&self, file: &FileView, update: &Syn) -> Vec<Report> {
        let Some(operand) = update
            .children
            .first()
            .filter(|first| !matches!(first.kind.as_str(), "++" | "--"))
            .or_else(|| update.children.get(1))
        else {
            return Vec::new();
        };
        let Some(given) = self.certain(operand, file) else {
            return Vec::new();
        };
        if given.name == "String" && given.dimensions == 0 {
            return vec![error(
                update.start,
                update.end,
                "Type mismatch: cannot convert from String to int".to_owned(),
            )];
        }
        Vec::new()
    }

    /// A resource whose `close()` throws a checked exception nothing handles.
    pub(super) fn resource_rules(
        &self,
        file: &FileView,
        statement: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let mut reports = Vec::new();
        let (Some(specification), Some(body)) = (
            statement.first("resource_specification"),
            statement.child("body"),
        ) else {
            return reports;
        };
        let mut around: Vec<&Syn> = ancestors.to_vec();
        around.push(statement);
        for resource in specification
            .children
            .iter()
            .filter(|child| child.kind == "resource")
        {
            let (Some(name), Some(written)) = (resource.child("name"), resource.child("type"))
            else {
                continue;
            };
            let class = if written.text == "var" {
                resource
                    .child("value")
                    .and_then(|value| self.certain(value, file))
            } else {
                Some(type_of_node(written))
            };
            let Some(found) = class.and_then(|class| self.of_type(&class, file)) else {
                continue;
            };
            let lineage = self.lineage(found);
            let close = lineage
                .classes
                .iter()
                .chain(lineage.all.iter())
                .find_map(|holder| {
                    members_of(holder.node)
                        .into_iter()
                        .map(|(member, _)| member)
                        .find(|member| {
                            member.kind == "method_declaration"
                                && member
                                    .child("name")
                                    .is_some_and(|named| named.text == "close")
                                && member.child("parameters").is_some_and(|list| {
                                    !list.children.iter().any(|parameter| {
                                        matches!(
                                            parameter.kind.as_str(),
                                            "formal_parameter" | "spread_parameter"
                                        )
                                    })
                                })
                        })
                });
            let Some(close) = close else { continue };
            for exception in close.first("throws").map_or_else(Vec::new, throws_types) {
                if self.is_checked(&exception, file) == Some(true)
                    && self.handled(file, body, &around, &exception) == Some(false)
                {
                    reports.push(error(name.start, name.end, format!("Unhandled exception type {} thrown by automatic close() invocation on {}", shown(&exception), name.text)));
                }
            }
        }
        reports
    }

    /// A `case` constant of a type the selector cannot take: an `int`
    /// where a `String` is switched on, and the other way round.
    pub(super) fn switch_label_rules(&self, file: &FileView, switch: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(condition) = switch.child("condition") else {
            return reports;
        };
        let Some(inner) = condition
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        else {
            return reports;
        };
        let Some(body) = switch.child("body") else {
            return reports;
        };
        let nodes = body.walk();
        if nodes
            .iter()
            .any(|node| matches!(node.kind.as_str(), "switch_expression" | "switch_statement"))
        {
            return reports;
        }
        let Some(selector) = self.certain(inner, file) else {
            return reports;
        };
        if selector.dimensions != 0 {
            return reports;
        }
        let string = selector.name == "String";
        let integral = matches!(
            numeric_of(&selector),
            Some("int" | "short" | "byte" | "char")
        );
        if !string && !integral {
            return reports;
        }
        for label in nodes.into_iter().filter(|node| node.kind == "switch_label") {
            for constant in label.children.iter().filter(|child| {
                !matches!(child.kind.as_str(), "case" | "default" | ":" | "," | "->")
            }) {
                let Some(given) = self.certain(constant, file) else {
                    continue;
                };
                if given.name == "null" || given.dimensions != 0 {
                    continue;
                }
                let given_string = given.name == "String";
                if (string && !given_string) || (integral && given_string) {
                    reports.push(error(
                        constant.start,
                        constant.end,
                        format!(
                            "Case constant of type {} is incompatible with switch selector type {}",
                            shown(&given),
                            shown(&selector)
                        ),
                    ));
                }
            }
        }
        reports
    }

    /// Whether a throwable type is checked: `None` where it is not known.
    pub(super) fn is_checked(&self, thrown: &Type, file: &FileView) -> Option<bool> {
        let declaration = self.of_type(thrown, file)?;
        let lineage = self.lineage(declaration);
        let names: Vec<&str> = lineage
            .classes
            .iter()
            .map(|class| class.name.text.as_str())
            .collect();
        if names.contains(&"RuntimeException") || names.contains(&"Error") {
            return Some(false);
        }
        if !lineage.complete {
            return None;
        }
        Some(names.contains(&"Throwable"))
    }
}
