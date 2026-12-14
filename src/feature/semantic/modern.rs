//! What the Eclipse compiler (jdtls) reports of the declarations and
//! statements Java added from 14 on: records, sealed hierarchies, local
//! types, pattern variables and `switch` over patterns.
//!
//! Each rule reads the node it is asked of and speaks only where the
//! sources settle it; [`Snapshot::modern_rules`] is called from the one
//! walk of [`super::typerules`], and answers without work for a node of
//! any other kind.

use super::compiler::Report;
use super::rules::{error, modifiers_say, signature_range, warning};
use super::{FileView, Snapshot, imports, is_type_declaration, outermost_types, type_of_node};
use crate::parser::Syn;

/// The modifiers a declaration writes, annotations left out.
fn keywords(declaration: &Syn) -> impl Iterator<Item = &str> {
    declaration
        .first("modifiers")
        .into_iter()
        .flat_map(|modifiers| modifiers.children.iter())
        .filter(|child| !child.kind.ends_with("annotation"))
        .map(|child| child.kind.as_str())
}

/// The components of a record, as its header writes them.
pub(super) fn components(record: &Syn) -> Vec<&Syn> {
    record
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| {
                    matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A parameter's type without its arguments and qualifier, with a `[]`
/// for each dimension: what two declarations of one type agree on.
fn erased(parameter: &Syn) -> Option<String> {
    let mut written = parameter.child("type")?;
    let mut dimensions = 0;
    loop {
        match written.kind.as_str() {
            "generic_type" => written = written.children.first()?,
            "scoped_type_identifier" => written = written.children.last()?,
            "array_type" => {
                dimensions += written
                    .child("dimensions")
                    .map_or(1, |dims| dims.text.matches('[').count());
                written = written.child("element")?;
            }
            _ => break,
        }
    }
    if parameter.kind == "spread_parameter" {
        dimensions += 1;
    }
    if let Some(extended) = parameter.child("dimensions") {
        dimensions += extended.text.matches('[').count();
    }
    Some(format!("{}{}", written.text, "[]".repeat(dimensions)))
}

/// Whether the parameters of a constructor are those of the record's
/// header; `None` where a type is not written plainly enough to tell.
fn is_canonical(constructor: &Syn, header: &[&Syn]) -> Option<bool> {
    let parameters: Vec<&Syn> = constructor
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| {
                    matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter")
                })
                .collect()
        })
        .unwrap_or_default();
    if parameters.len() != header.len() {
        return Some(false);
    }
    for (given, wanted) in parameters.iter().zip(header) {
        if erased(given)? != erased(wanted)? {
            return Some(false);
        }
    }
    Some(true)
}

impl Snapshot {
    /// What the compiler says of a record, a local type or a pattern, for
    /// the node a walk has come to.
    pub(super) fn modern_rules(
        &self,
        file: &FileView,
        node: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        match node.kind.as_str() {
            "record_declaration" => {
                record_header(node, reports);
                local_type(node, ancestors, reports);
            }
            "enum_declaration" => local_type(node, ancestors, reports),
            "interface_declaration" => {
                local_type(node, ancestors, reports);
                self.sealed_rules(file, node, ancestors, reports);
            }
            "class_declaration" => self.sealed_rules(file, node, ancestors, reports),
            "object_creation_expression" => self.sealed_anonymous(file, node, reports),
            "switch_expression" => self.switch_pattern_rules(file, node, ancestors, reports),
            "underscore_pattern" => self.underscore_name(node, reports),
            "identifier" if node.text == "_" => self.underscore_name(node, reports),
            "type_identifier" => static_type_variable(node, ancestors, reports),
            "record_pattern" => self.record_pattern_rules(file, node, ancestors, reports),
            "explicit_constructor_invocation" => {
                self.misplaced_constructor_call(node, ancestors, reports)
            }
            "instanceof_expression" => self.pattern_variable_rules(file, node, ancestors, reports),
            "type_parameter" => self.hidden_type(file, node, ancestors, reports),
            "synchronized_statement" => {
                self.synchronized_value_based(file, node, ancestors, reports)
            }
            "method_invocation" => self.raw_invocation(file, node, ancestors, reports),
            "constructor_declaration" => self.record_constructor(file, node, ancestors, reports),
            "compact_constructor_declaration" => compact_constructor(node, ancestors, reports),
            _ => {}
        }
    }
}

/// A component with a modifier or with dimensions after its name.
fn record_header(record: &Syn, reports: &mut Vec<Report>) {
    for component in components(record) {
        let Some(name) = component.child("name") else {
            continue;
        };
        if keywords(component).next().is_some() {
            reports.push(error(
                name.start,
                name.end,
                format!("A record component {} cannot have modifiers", name.text),
            ));
        }
        if component.child("dimensions").is_some() {
            reports.push(error(
                name.start,
                name.end,
                "Extended dimensions are illegal for a record component".to_owned(),
            ));
        }
    }
}

/// A record, enum or interface declared in a method's body: implicitly
/// static, and with fewer modifiers than a member has.
fn local_type(declaration: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
    let Some(parent) = ancestors.last() else {
        return;
    };
    if matches!(
        parent.kind.as_str(),
        "program"
            | "class_body"
            | "interface_body"
            | "enum_body"
            | "enum_body_declarations"
            | "annotation_type_body"
    ) {
        return;
    }
    let Some(name) = declaration.child("name") else {
        return;
    };
    let (allowed, illegal): (&[&str], _) = match declaration.kind.as_str() {
        "record_declaration" => (&["final", "strictfp"], "the local record"),
        "enum_declaration" => (&[], "local enum"),
        _ => (&["abstract", "strictfp"], "the local interface"),
    };
    let mut modifiers = keywords(declaration).peekable();
    if modifiers.peek().is_none() {
        return;
    }
    let message = if modifiers.any(|modifier| modifier == "static") {
        format!(
            "A local class or interface {} is implicitly static; cannot have explicit static declaration",
            name.text
        )
    } else if keywords(declaration).any(|modifier| {
        !allowed.contains(&modifier)
            && matches!(
                modifier,
                "public" | "protected" | "private" | "final" | "abstract" | "strictfp"
            )
    }) {
        match declaration.kind.as_str() {
            "record_declaration" => format!(
                "Illegal modifier for {illegal} {}; only final and strictfp are permitted",
                name.text
            ),
            "enum_declaration" => format!(
                "Illegal modifier for {illegal} {}; no explicit modifier is permitted",
                name.text
            ),
            _ => format!(
                "Illegal modifier for {illegal} {}; abstract and strictfp are the only modifiers allowed explicitly ",
                name.text
            ),
        }
    } else {
        return;
    };
    reports.push(error(name.start, name.end, message));
}

/// The record a constructor is declared in.
fn record_of<'a>(ancestors: &[&'a Syn]) -> Option<&'a Syn> {
    match ancestors {
        [.., owner, body] if body.kind == "class_body" && owner.kind == "record_declaration" => {
            Some(owner)
        }
        _ => None,
    }
}

impl Snapshot {
    /// A constructor of a record: a canonical one names its parameters as
    /// the components and types them as they are, any other starts with
    /// `this(…)`.
    fn record_constructor(
        &self,
        file: &FileView,
        constructor: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let Some(record) = record_of(ancestors) else {
            return;
        };
        let header = components(record);
        match is_canonical(constructor, &header) {
            Some(true) => {
                for (given, wanted) in components(constructor).into_iter().zip(&header) {
                    if let (Some(name), Some(expected)) =
                        (given.child("name"), wanted.child("name"))
                        && name.text != expected.text
                    {
                        reports.push(error(
                            name.start,
                            name.end,
                            format!("Illegal parameter name {} in canonical constructor, expected {}, the corresponding component name", name.text, expected.text),
                        ));
                    }
                    // `List` for `List<String>`: the same erasure, not the same type.
                    if let (Some(written), Some(declared)) =
                        (given.child("type"), wanted.child("type"))
                        && declared.kind == "generic_type"
                        && matches!(
                            written.kind.as_str(),
                            "type_identifier" | "scoped_type_identifier"
                        )
                        && let Some(found) = self.of_type(&type_of_node(written), file)
                    {
                        reports.push(error(
                            written.start,
                            written.end,
                            format!("Type or arity incompatibility in argument {} of canonical constructor in record class", self.qualified_type_name(found.file, found.node)),
                        ));
                    }
                }
            }
            Some(false) => {
                let calls_another = constructor
                    .child("body")
                    .and_then(|body| body.first("explicit_constructor_invocation"))
                    .is_some();
                if !calls_another && let Some((start, end)) = signature_range(constructor) {
                    reports.push(error(start, end, "A non-canonical constructor must invoke another constructor of the same class".to_owned()));
                }
            }
            None => {}
        }
    }
}

/// A compact constructor that assigns a field: they are assigned for it.
fn compact_constructor(constructor: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
    let Some(record) = record_of(ancestors) else {
        return;
    };
    let header = components(record);
    let Some(body) = constructor.child("body") else {
        return;
    };
    for assignment in body
        .walk()
        .into_iter()
        .filter(|node| node.kind == "assignment_expression")
    {
        let Some(target) = assignment
            .child("left")
            .filter(|left| left.kind == "field_access")
        else {
            continue;
        };
        let is_this = target
            .child("object")
            .is_some_and(|object| object.kind == "this");
        let Some(field) = target.child("field") else {
            continue;
        };
        if is_this
            && header.iter().any(|component| {
                component
                    .child("name")
                    .is_some_and(|name| name.text == field.text)
            })
        {
            reports.push(error(
                target.start,
                target.end,
                format!(
                    "Illegal explicit assignment of a final field {} in compact constructor",
                    field.text
                ),
            ));
        }
    }
}

/// Whether a declaration around a node carries `@SuppressWarnings` naming
/// `category` or `all`.
pub(super) fn suppressed(ancestors: &[&Syn], category: &str) -> bool {
    let quoted = format!("\"{category}\"");
    ancestors.iter().any(|declaration| {
        matches!(
            declaration.kind.as_str(),
            "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "method_declaration"
                | "constructor_declaration"
                | "field_declaration"
                | "local_variable_declaration"
        ) && declaration.first("modifiers").is_some_and(|modifiers| {
            modifiers.text.contains("SuppressWarnings")
                && (modifiers.text.contains(&quoted) || modifiers.text.contains("\"all\""))
        })
    })
}

/// The types a declaration names as its direct supertypes, as written.
fn direct_supertypes(declaration: &Syn) -> Vec<&Syn> {
    declaration
        .children
        .iter()
        .filter(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces"
            )
        })
        .flat_map(|list| outermost_types(list))
        .collect()
}

/// Whether a declaration sits in a method's body (or any other place but
/// a file or a type's body).
fn is_local(ancestors: &[&Syn]) -> bool {
    ancestors.last().is_some_and(|parent| {
        !matches!(
            parent.kind.as_str(),
            "program"
                | "class_body"
                | "interface_body"
                | "enum_body"
                | "enum_body_declarations"
                | "annotation_type_body"
        )
    })
}

/// The last name of a type as written: `Main` of `pkg.Main<T>`.
fn simple_name(written: &Syn) -> &str {
    let mut at = written;
    loop {
        match at.kind.as_str() {
            "generic_type" => match at.children.first() {
                Some(first) => at = first,
                None => return &at.text,
            },
            "scoped_type_identifier" => match at.children.last() {
                Some(last) => at = last,
                None => return &at.text,
            },
            _ => return &at.text,
        }
    }
}

impl Snapshot {
    /// A class or interface in a sealed hierarchy: what it permits, what
    /// permits it, and what it must be declared as.
    fn sealed_rules(
        &self,
        file: &FileView,
        declaration: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let Some(name) = declaration.child("name") else {
            return;
        };
        let is_interface = declaration.kind == "interface_declaration";
        let sealed = modifiers_say(declaration, "sealed");
        let non_sealed = modifiers_say(declaration, "non-sealed");
        let permits = declaration.child("permits");
        let supertypes = direct_supertypes(declaration);
        if sealed || non_sealed || permits.is_some() {
            if non_sealed {
                self.non_sealed_rules(file, declaration, name, &supertypes, reports);
            }
            if let Some(permits) = permits {
                self.permits_rules(file, declaration, name, permits, sealed, reports);
            } else if sealed {
                lacks_permits(file, declaration, name, reports);
            }
        }
        if supertypes.is_empty() {
            return;
        }
        for written in supertypes {
            let Some(above) = self.of_type(&type_of_node(written), file) else {
                continue;
            };
            // `class A extends R` where R is a record: final.
            if above.node.kind == "record_declaration" {
                if declaration.child("superclass").is_some_and(|superclass| {
                    superclass.start <= written.start && written.end <= superclass.end
                }) {
                    let shown = if written.kind == "generic_type" {
                        written.children.first().unwrap_or(written)
                    } else {
                        written
                    };
                    reports.push(error(
                        shown.start,
                        shown.end,
                        format!("The record {} cannot be the superclass of {}; a record is final and cannot be extended", above.name.text, name.text),
                    ));
                }
                continue;
            }
            if !modifiers_say(above.node, "sealed") {
                continue;
            }
            if is_local(ancestors) {
                reports.push(error(
                    written.start,
                    written.end,
                    format!(
                        "The local type {} may not have a sealed supertype {}",
                        name.text, above.name.text
                    ),
                ));
                continue;
            }
            let permitting = above.node.child("permits");
            let permitted = match permitting {
                Some(permits) => outermost_types(permits)
                    .into_iter()
                    .any(|listed| simple_name(listed) == name.text),
                None if std::ptr::eq(above.file, file) => true,
                None => continue,
            };
            if !permitted {
                if !is_interface && above.node.kind == "interface_declaration" {
                    reports.push(error(
                        written.start,
                        written.end,
                        format!("The type {} that implements the sealed interface {} should be a permitted subtype of {}", name.text, above.name.text, above.name.text),
                    ));
                }
                continue;
            }
            if is_interface {
                if !sealed && !non_sealed {
                    reports.push(error(
                        name.start,
                        name.end,
                        format!("The interface {} with a sealed direct superinterface {} should be declared either sealed or non-sealed", name.text, above.name.text),
                    ));
                }
            } else if !sealed && !non_sealed && !modifiers_say(declaration, "final") {
                reports.push(error(
                    name.start,
                    name.end,
                    format!("The class {} with a sealed direct supertype {} should be declared either final, sealed, or non-sealed", name.text, above.name.text),
                ));
            }
        }
    }

    /// `non-sealed` where no direct supertype is sealed.
    fn non_sealed_rules(
        &self,
        file: &FileView,
        declaration: &Syn,
        name: &Syn,
        supertypes: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let mut known = true;
        for written in supertypes {
            match self.of_type(&type_of_node(written), file) {
                Some(above) if modifiers_say(above.node, "sealed") => return,
                Some(_) => {}
                None => known = false,
            }
        }
        if !known {
            return;
        }
        let message = if declaration.kind == "interface_declaration" {
            format!(
                "The non-sealed interface {} must have a sealed direct superinterface",
                name.text
            )
        } else {
            format!(
                "The non-sealed class {} must have a sealed direct supertype",
                name.text
            )
        };
        reports.push(error(name.start, name.end, message));
    }

    /// A `permits` clause: on a sealed type, listing each type once and
    /// only types that name this one as a direct supertype.
    fn permits_rules(
        &self,
        file: &FileView,
        declaration: &Syn,
        name: &Syn,
        permits: &Syn,
        sealed: bool,
        reports: &mut Vec<Report>,
    ) {
        if !sealed {
            reports.push(error(
                name.start,
                name.end,
                format!(
                    "A type declaration {} that has a permits clause should have a sealed modifier",
                    name.text
                ),
            ));
            return;
        }
        let listed = outermost_types(permits);
        let qualified = || self.qualified_type_name(file, declaration);
        for (index, written) in listed.iter().enumerate() {
            if listed[..index]
                .iter()
                .any(|earlier| earlier.text == written.text)
            {
                reports.push(error(
                    written.start,
                    written.end,
                    format!("Duplicate permitted type {}", written.text),
                ));
                continue;
            }
            let Some(permitted) = self.of_type(&type_of_node(written), file) else {
                continue;
            };
            if !matches!(
                permitted.node.kind.as_str(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            ) {
                continue;
            }
            if direct_supertypes(permitted.node)
                .iter()
                .any(|above| simple_name(above) == name.text)
            {
                continue;
            }
            let message = if declaration.kind == "interface_declaration" {
                format!(
                    "Permitted type {} does not declare {} as direct super interface ",
                    written.text,
                    qualified()
                )
            } else {
                format!(
                    "Permitted type {} does not declare {} as a direct supertype",
                    written.text,
                    qualified()
                )
            };
            reports.push(error(written.start, written.end, message));
        }
    }

    /// `new Sealed() { … }`.
    fn sealed_anonymous(&self, file: &FileView, creation: &Syn, reports: &mut Vec<Report>) {
        if creation.first("class_body").is_none() {
            return;
        }
        let Some(written) = creation.child("type") else {
            return;
        };
        let Some(above) = self.of_type(&type_of_node(written), file) else {
            return;
        };
        let message = if modifiers_say(above.node, "sealed") {
            "An anonymous class cannot subclass a sealed type"
        } else if above.node.kind == "class_declaration"
            && modifiers_say(above.node, "final")
            // A member class is named with its outer one: only a top-level
            // class is named by its own name alone.
            && above
                .file
                .tree
                .children
                .iter()
                .any(|top| std::ptr::eq(top, above.node))
        {
            "An anonymous class cannot subclass the final class"
        } else {
            return;
        };
        reports.push(error(
            written.start,
            written.end,
            format!("{message} {}", above.name.text),
        ));
    }
}

/// A sealed type with no `permits` clause where no type of the file
/// names it as a direct supertype.
fn lacks_permits(file: &FileView, declaration: &Syn, name: &Syn, reports: &mut Vec<Report>) {
    let named = file.tree.walk().into_iter().any(|node| {
        is_type_declaration(node)
            && !std::ptr::eq(node, declaration)
            && direct_supertypes(node)
                .iter()
                .any(|above| simple_name(above) == name.text)
    });
    if !named {
        reports.push(error(
            name.start,
            name.end,
            format!("Sealed type {} lacks a permits clause and no type from the same compilation unit declares {} as its direct supertype", name.text, name.text),
        ));
    }
}

/// A type variable of a class named in one of its static members.
fn static_type_variable(name: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
    let Some(at) = ancestors.iter().rposition(|node| {
        matches!(
            node.kind.as_str(),
            "field_declaration"
                | "method_declaration"
                | "static_initializer"
                | "constructor_declaration"
                | "class_body"
                | "interface_body"
                | "enum_body"
                | "enum_body_declarations"
                | "annotation_type_body"
                | "program"
        )
    }) else {
        return;
    };
    let member = ancestors[at];
    let is_static = match member.kind.as_str() {
        "static_initializer" => true,
        "field_declaration" | "method_declaration" => modifiers_say(member, "static"),
        _ => false,
    };
    if !is_static || at < 2 {
        return;
    }
    let owner = ancestors[at - 2];
    if !matches!(
        owner.kind.as_str(),
        "class_declaration" | "record_declaration" | "interface_declaration"
    ) {
        return;
    }
    let declares = |declaration: &Syn| {
        declaration
            .child("type_parameters")
            .is_some_and(|parameters| {
                parameters.all("type_parameter").any(|parameter| {
                    parameter
                        .first("type_identifier")
                        .is_some_and(|declared| declared.text == name.text)
                })
            })
    };
    if declares(owner) && !declares(member) {
        reports.push(error(
            name.start,
            name.end,
            format!(
                "Cannot make a static reference to the non-static type {}",
                name.text
            ),
        ));
    }
}

/// The classes the JDK marks `@ValueBased`, by the package they are in.
const VALUE_BASED: &[(&str, &[&str])] = &[
    (
        "java.lang",
        &[
            "Boolean",
            "Byte",
            "Character",
            "Double",
            "Float",
            "Integer",
            "Long",
            "Short",
        ],
    ),
    (
        "java.util",
        &["Optional", "OptionalDouble", "OptionalInt", "OptionalLong"],
    ),
    (
        "java.time",
        &[
            "Duration",
            "Instant",
            "LocalDate",
            "LocalDateTime",
            "LocalTime",
            "MonthDay",
            "OffsetDateTime",
            "OffsetTime",
            "Period",
            "Year",
            "YearMonth",
            "ZonedDateTime",
            "ZoneOffset",
        ],
    ),
];

/// The Java level jdtls compiles a project with when no build says: that of
/// the JDK it runs on, which jdtls 1.63 needs to be 21 or newer. The cases'
/// answers were recorded with a JDK 21, and a server over a workspace without
/// a build (the integration tests' in-memory one) knows nothing more.
const DEFAULT_JAVA_LEVEL: u32 = 21;

impl Snapshot {
    /// The Java level the file is compiled at.
    pub(super) fn source_level(&self) -> u32 {
        self.java_level.unwrap_or(DEFAULT_JAVA_LEVEL)
    }

    /// `this(…)` in a method: Eclipse reads it as a constructor body's
    /// statement, which only Java 25 allows to stand elsewhere than first.
    fn misplaced_constructor_call(
        &self,
        call: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let in_method = ancestors.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "method_declaration"
                    | "constructor_declaration"
                    | "compact_constructor_declaration"
                    | "lambda_expression"
            )
        });
        if in_method.is_some_and(|node| node.kind == "method_declaration")
            && self.source_level() < 25
        {
            reports.push(error(
                call.start,
                call.end,
                "The Java feature 'Flexible Constructor Bodies' is only available with source level 25 and above".to_owned(),
            ));
        }
    }

    /// `_` as a name where the source level has no unnamed variables (they
    /// come with Java 22) and reads `_` as a keyword (since Java 9).
    fn underscore_name(&self, name: &Syn, reports: &mut Vec<Report>) {
        if (9..22).contains(&self.source_level()) {
            reports.push(error(
                name.start,
                name.end,
                "'_' is a keyword from source level 9 onwards, cannot be used as identifier"
                    .to_owned(),
            ));
        }
    }

    /// `<String>` where `String` is a type the file sees.
    fn hidden_type(
        &self,
        file: &FileView,
        parameter: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let Some(name) = parameter.first("type_identifier") else {
            return;
        };
        // A type of the file's own: a top-level one, or a member of a type
        // around the parameter.
        let own = |declaration: &Syn| {
            is_type_declaration(declaration)
                && declaration
                    .child("name")
                    .is_some_and(|declared| declared.text == name.text)
        };
        let declared_here = file.tree.children.iter().any(own)
            || ancestors
                .iter()
                .filter(|node| is_type_declaration(node))
                .any(|owner| {
                    owner
                        .child("body")
                        .is_some_and(|body| body.children.iter().any(own))
                });
        let hidden = declared_here || self.hides_visible_type(file, &name.text);
        if hidden && !suppressed(ancestors, "hiding") {
            reports.push(warning(
                name.start,
                name.end,
                format!(
                    "The type parameter {} is hiding the type {}",
                    name.text, name.text
                ),
            ));
        }
    }

    /// Whether the file sees a type of another file by `name`: one of its
    /// package, of `java.lang` or an import. Asked of every type
    /// parameter, so the names nothing declares are told apart without
    /// the full lookup of a type's name.
    fn hides_visible_type(&self, file: &FileView, name: &str) -> bool {
        let own = self.package(file).unwrap_or_default();
        let named = imports(file);
        let seen_from_here = |candidate: &FileView| {
            let package = self.package(candidate).unwrap_or_default();
            package == own
                || package == "java.lang"
                || named.iter().any(|import| {
                    !import.is_static
                        && if import.wildcard {
                            import.name == package
                        } else {
                            import.name == format!("{package}.{name}")
                        }
                })
        };
        let in_files = self
            .every_file()
            .filter(|other| !std::ptr::eq(*other, file))
            .any(|other| {
                other.tree.children.iter().any(|node| {
                    is_type_declaration(node)
                        && node
                            .child("name")
                            .is_some_and(|declared| declared.text == name)
                }) && seen_from_here(other)
            });
        if in_files {
            return true;
        }
        // A library's type: its index tells whether any is called so.
        self.libraries
            .as_ref()
            .is_some_and(|libraries| !libraries.declaring(name).is_empty())
            && self.type_named(name, file).is_some_and(|found| {
                is_type_declaration(found.node)
                    && !std::ptr::eq(found.file, file)
                    && self.type_is_in_scope(name, file)
            })
    }

    /// `synchronized (value)` of a class the JDK marks as value-based.
    fn synchronized_value_based(
        &self,
        file: &FileView,
        statement: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let Some(expression) =
            statement
                .first("parenthesized_expression")
                .and_then(|parenthesized| {
                    parenthesized
                        .children
                        .iter()
                        .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
                })
        else {
            return;
        };
        if self.java_level.is_some_and(|level| level < 16) {
            return;
        }
        let Some(written) = self.certain(expression, file) else {
            return;
        };
        if written.dimensions > 0
            || !VALUE_BASED
                .iter()
                .any(|(_, names)| names.contains(&written.name.as_str()))
        {
            return;
        }
        let Some(found) = self.of_type(&written, file) else {
            return;
        };
        let qualified = self.qualified_type_name(found.file, found.node);
        if found.file.library
            && !suppressed(ancestors, "synchronization")
            && VALUE_BASED.iter().any(|(package, names)| {
                names
                    .iter()
                    .any(|name| qualified == format!("{package}.{name}"))
            })
        {
            reports.push(warning(
                expression.start,
                expression.end,
                format!("{} is a value-based type which is a discouraged argument for the synchronized statement", found.name.text),
            ));
        }
    }

    /// `list.add(x)` of a raw `List`: the method takes types that erasure
    /// changes.
    fn raw_invocation(
        &self,
        file: &FileView,
        call: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        let (Some(object), Some(name)) = (call.child("object"), call.child("name")) else {
            return;
        };
        if object.kind != "identifier" {
            return;
        }
        let Some(receiver) = self.certain(object, file) else {
            return;
        };
        if !receiver.arguments.is_empty() || receiver.dimensions > 0 {
            return;
        }
        let Some(declaration) = self.of_type(&receiver, file) else {
            return;
        };
        let owner_parameters = super::type_parameter_names(declaration.node);
        if owner_parameters.is_empty() {
            return;
        }
        let Some(method) = self.member(&declaration, &name.text, Some((call, file))) else {
            return;
        };
        if method.node.kind != "method_declaration" || modifiers_say(method.node, "static") {
            return;
        }
        let Some(parameters) = method.node.child("parameters") else {
            return;
        };
        let mut erased = Vec::new();
        let mut changes = false;
        for parameter in parameters
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
        {
            let Some(written) = parameter.child("type") else {
                return;
            };
            let (text, changed) = erasure(written, method.node, declaration.node);
            changes |= changed;
            erased.push(if parameter.kind == "spread_parameter" {
                format!("{text}...")
            } else {
                text
            });
        }
        if !changes || suppressed(ancestors, "unchecked") {
            return;
        }
        reports.push(warning(
            call.start,
            call.end,
            format!(
                "Type safety: The method {}({}) belongs to the raw type {}. References to generic type {}<{}> should be parameterized",
                name.text,
                erased.join(", "),
                declaration.name.text,
                declaration.name.text,
                owner_parameters.join(",")
            ),
        ));
    }
}

/// A parameter's type as erasure writes it, and whether erasure changed it.
fn erasure(written: &Syn, method: &Syn, owner: &Syn) -> (String, bool) {
    match written.kind.as_str() {
        "generic_type" => (simple_name(written).to_owned(), true),
        "array_type" => match written.child("element") {
            Some(element) => {
                let (text, changed) = erasure(element, method, owner);
                (format!("{text}[]"), changed)
            }
            None => (written.text.clone(), false),
        },
        "type_identifier" => {
            let declared = |declaration: &Syn| -> Option<Option<String>> {
                let parameters = declaration.child("type_parameters")?;
                let found = parameters.all("type_parameter").find(|parameter| {
                    parameter
                        .first("type_identifier")
                        .is_some_and(|name| name.text == written.text)
                })?;
                Some(found.first("type_bound").and_then(|bound| {
                    outermost_types(bound)
                        .first()
                        .map(|first| simple_name(first).to_owned())
                }))
            };
            match declared(method).or_else(|| declared(owner)) {
                Some(bound) => (bound.unwrap_or_else(|| "Object".to_owned()), true),
                None => (written.text.clone(), false),
            }
        }
        _ => (simple_name(written).to_owned(), false),
    }
}
