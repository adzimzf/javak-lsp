//! What the Eclipse compiler (jdtls) says of a name it cannot find: a
//! variable nothing declares, an annotation or a supertype of a type that
//! does not exist, and the `super` of a class whose superclass is one of
//! those.
//!
//! As in the other checks, a rule speaks only where it is sure: where a
//! name may come from a class whose sources are not read, a static import
//! or Lombok, or where the parser had to skip text (an `ERROR` node, not a
//! missing `;`), it says nothing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use super::compiler::Report;
use super::compiler::parameter_types;
use super::rules::{each_with_ancestors, error, modifiers_say, warning};
use super::{
    Bindings, FileView, Found, Snapshot, is_anonymous_class, is_type_declaration, members_of,
    outermost_types, parameters_of, type_of_node,
};
use crate::language::Language;
use crate::parser::Syn;

/// Whether the parser skipped text anywhere in the file. A statement
/// missing its `;` is recovered as the statement it was: only an `ERROR`
/// node says the tree is not what was written.
fn has_skipped_text(node: &Syn) -> bool {
    node.kind == "ERROR" || node.children.iter().any(has_skipped_text)
}

/// Whether a name read where `parent` (by the field `field` it gives the
/// name) holds an expression is a variable it names: the operands of an
/// operator, a returned value, an argument, a value assigned or indexed.
/// A qualifier (`a.b`, `a.m()`) may be a type or a package, and is left out.
fn reads_a_variable(parent: &Syn, field: Option<&str>) -> bool {
    match parent.kind.as_str() {
        "binary_expression"
        | "unary_expression"
        | "update_expression"
        | "parenthesized_expression"
        | "ternary_expression"
        | "return_statement"
        | "argument_list"
        | "assignment_expression"
        | "array_access"
        | "throw_statement"
        | "array_initializer" => true,
        "variable_declarator" | "cast_expression" | "enhanced_for_statement" => {
            field == Some("value")
        }
        "instanceof_expression" => field == Some("left"),
        _ => false,
    }
}

impl Snapshot {
    /// The names of a Java file that nothing declares: `x` where no local,
    /// parameter, field of the class or of one above it, or import has it;
    /// an annotation of a type that is not there; the `super` of a class
    /// whose superclass is not. `with_types` also names the types of the
    /// supertypes and members, which the rules of the file's statements say
    /// themselves when the file has no syntax error.
    pub(super) fn resolution_reports(&self, file: &FileView, with_types: bool) -> Vec<Report> {
        if file.language != Language::Java || has_skipped_text(&file.tree) {
            return Vec::new();
        }
        let mut reports = Vec::new();
        // Every name written where it may be a declaration: a variable named
        // like one is left alone, whatever scope it is declared in.
        let mut declared: HashSet<&str> = HashSet::new();
        each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
            if node.kind == "identifier"
                && !ancestors
                    .last()
                    .is_some_and(|parent| reads_a_variable(parent, node.field.as_deref()))
            {
                declared.insert(node.text.as_str());
            }
        });
        // Whether every member of the types above a class is known, once
        // per class: asked of it for every name written in it.
        let known: RefCell<HashMap<usize, bool>> = RefCell::new(HashMap::new());
        each_with_ancestors(
            &file.tree,
            &mut Vec::new(),
            &mut |node, ancestors| match node.kind.as_str() {
                "identifier" => {
                    if ancestors
                        .last()
                        .is_some_and(|parent| reads_a_variable(parent, node.field.as_deref()))
                    {
                        reports.extend(
                            self.unresolved_variable(file, node, ancestors, &declared, &known),
                        );
                    }
                }
                "annotation" | "marker_annotation" => {
                    reports.extend(self.unresolved_annotation(file, node, ancestors));
                }
                "super" => reports.extend(self.super_of_missing_class(file, node, ancestors)),
                "class_declaration" => {
                    reports.extend(self.unimplemented_method(file, node, ancestors));
                    reports.extend(self.redundant_superinterfaces(file, node));
                }
                "type_identifier" if with_types => {
                    reports.extend(self.unresolved_type_report(file, node, ancestors));
                }
                _ => {}
            },
        );
        reports
    }

    /// `x cannot be resolved to a variable`.
    fn unresolved_variable(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
        declared: &HashSet<&str>,
        known: &RefCell<HashMap<usize, bool>>,
    ) -> Option<Report> {
        if declared.contains(name.text.as_str()) || file.text.contains("lombok") {
            return None;
        }
        // Static imports bring fields by name, and a library's may not be read.
        if super::imports(file).iter().any(|import| {
            import.is_static && (import.wildcard || import.last_segment() == name.text)
        }) {
            return None;
        }
        // Every class around the name must be one whose members are all known.
        for around in ancestors.iter().filter(|node| {
            is_type_declaration(node)
                || is_anonymous_class(node)
                || node.kind == "enum_constant" && node.child("body").is_some()
        }) {
            let key = std::ptr::from_ref::<Syn>(around) as usize;
            let cached = known.borrow().get(&key).copied();
            let is_known = match cached {
                Some(is_known) => is_known,
                None => {
                    let is_known = self
                        .member_scope(file, around)
                        .is_some_and(|scope| self.hierarchy_known(&scope, &mut Vec::new()));
                    known.borrow_mut().insert(key, is_known);
                    is_known
                }
            };
            if !is_known {
                return None;
            }
        }
        if ancestors
            .iter()
            .all(|node| !is_type_declaration(node) && !is_anonymous_class(node))
        {
            return None;
        }
        if self.name_in_scope(&name.text, file, name.start).is_some() {
            return None;
        }
        Some(error(
            name.start,
            name.end,
            format!("{} cannot be resolved to a variable", name.text),
        ))
    }

    /// `@Test` where no type of that name is there: from the `@` to the end
    /// of the name, as Eclipse marks an annotation's type.
    fn unresolved_annotation(
        &self,
        file: &FileView,
        annotation: &Syn,
        ancestors: &[&Syn],
    ) -> Option<Report> {
        let name = annotation
            .child("name")
            .filter(|name| name.kind == "identifier")?;
        if ancestors
            .iter()
            .any(|node| super::type_parameter_names(node).contains(&name.text))
        {
            return None;
        }
        if !self.type_is_missing(&name.text, file) {
            return self.not_an_annotation(file, name);
        }
        Some(error(
            annotation.start,
            name.end,
            format!("{} cannot be resolved to a type", name.text),
        ))
    }

    /// `@Plain` where `Plain` is a class, an interface, an enum or a
    /// record the file sees: said on the name.
    fn not_an_annotation(&self, file: &FileView, name: &Syn) -> Option<Report> {
        if !self.type_is_in_scope(&name.text, file) {
            return None;
        }
        let found = self.type_named(&name.text, file)?;
        // A Kotlin `annotation class` is a class declaration in its tree.
        if found.file.language != file.language
            || !matches!(
                found.node.kind.as_str(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            )
        {
            return None;
        }
        Some(error(
            name.start,
            name.end,
            format!("{} is not an annotation type", name.text),
        ))
    }

    /// `super.f()` in a class whose superclass is a type that is not there:
    /// the error is the superclass's, said at the `super`.
    fn super_of_missing_class(
        &self,
        file: &FileView,
        keyword: &Syn,
        ancestors: &[&Syn],
    ) -> Option<Report> {
        let parent = ancestors.last()?;
        if !matches!(
            parent.kind.as_str(),
            "method_invocation" | "field_access" | "method_reference"
        ) || keyword.field.as_deref() != Some("object") && parent.kind != "method_reference"
        {
            return None;
        }
        let class = ancestors
            .iter()
            .rev()
            .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
        if class.kind != "class_declaration" {
            return None;
        }
        let written = class
            .child("superclass")?
            .children
            .iter()
            .find(|child| child.kind != "extends")?;
        let head = if written.kind == "generic_type" {
            written.children.first()?
        } else {
            written
        };
        if head.kind != "type_identifier" || !self.type_is_missing(&head.text, file) {
            return None;
        }
        Some(error(
            keyword.start,
            keyword.end,
            format!("{} cannot be resolved to a type", head.text),
        ))
    }

    /// The type names of a file that are not there, where the rules of its
    /// statements do not say so: those of [`Self::type_name_rules`].
    fn unresolved_type_report(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        self.type_name_rules(file, name, ancestors)
            .into_iter()
            .filter(|report| {
                report
                    .finding
                    .message
                    .ends_with(" cannot be resolved to a type")
            })
            .collect()
    }

    /// Drops the warning that a `serialVersionUID` is unused in a type that
    /// is `Serializable`: Eclipse leaves out the field the serialization
    /// reads, and says it of a type that is not serializable.
    pub fn quiet_serial_version(&self, file: &FileView, reports: &mut Vec<Report>) {
        reports.retain(|report| {
            let message = &report.finding.message;
            if !message.ends_with(".serialVersionUID is not used") {
                return true;
            }
            let path = super::path_to(&file.tree, report.finding.at);
            let Some(class) = path.iter().rev().find(|node| is_type_declaration(node)) else {
                return true;
            };
            let Some(name) = class.child("name") else {
                return true;
            };
            let this = Found {
                file,
                node: class,
                name,
                bindings: Bindings::new(),
            };
            !self
                .with_supertypes(&this)
                .iter()
                .any(|above| above.name.text == "Serializable" && above.file.library)
        });
    }

    /// An interface a class lists that its superclass already implements:
    /// `Redundant superinterface I for the type C, already defined by B`,
    /// on the interface's name, where `B` is the nearest class above that
    /// lists it itself. An interface only reached through another
    /// interface, or a generic one, is left out.
    fn redundant_superinterfaces(&self, file: &FileView, class: &Syn) -> Vec<Report> {
        let (Some(listed), Some(superclass), Some(name)) = (
            class.first("super_interfaces"),
            class.first("superclass"),
            class.child("name"),
        ) else {
            return Vec::new();
        };
        let this = Found {
            file,
            node: class,
            name,
            bindings: Bindings::new(),
        };
        let chain = {
            let mut chain = Vec::new();
            let mut next = self.supertypes(&this).into_iter().find(|above| {
                superclass
                    .text
                    .contains(above.name.text.split('<').next().unwrap_or_default())
                    && above.node.kind == "class_declaration"
            });
            while let Some(above) = next {
                if chain.len() > 64 {
                    break;
                }
                next = self
                    .supertypes(&above)
                    .into_iter()
                    .find(|upper| upper.node.kind == "class_declaration");
                chain.push(above);
            }
            chain
        };
        let mut reports = Vec::new();
        for written in outermost_types(listed) {
            if written.kind != "type_identifier" {
                continue;
            }
            let Some(interface) = self.of_type(&type_of_node(written), file) else {
                continue;
            };
            let place = (&interface.file.uri, interface.name.start);
            let definer = chain.iter().find(|above| {
                self.supertypes(above).iter().any(|direct| {
                    (&direct.file.uri, direct.name.start) == place
                        && direct.node.kind == "interface_declaration"
                })
            });
            if let Some(definer) =
                definer.filter(|above| above.node.child("type_parameters").is_none())
            {
                reports.push(warning(
                    written.start,
                    written.end,
                    format!(
                        "Redundant superinterface {} for the type {}, already defined by {}",
                        written.text, name.text, definer.name.text
                    ),
                ));
            }
        }
        reports
    }

    /// A class that is not abstract and leaves one abstract method of the
    /// types above it unimplemented: the error is on its name. Eclipse
    /// names one method only, which of several it picks being its own
    /// order, so only a class missing exactly one is reported.
    fn unimplemented_method(
        &self,
        file: &FileView,
        class: &Syn,
        ancestors: &[&Syn],
    ) -> Option<Report> {
        if modifiers_say(class, "abstract") || file.text.contains("lombok") {
            return None;
        }
        // The name Eclipse gives a member class is not followed.
        if ancestors.iter().any(|node| node.kind != "program") {
            return None;
        }
        let name = class.child("name")?;
        let this = Found {
            file,
            node: class,
            name,
            bindings: Bindings::new(),
        };
        if !self.hierarchy_known(&this, &mut Vec::new()) {
            return None;
        }
        let family = self.with_supertypes(&this);
        let mut implemented: HashSet<(String, usize)> = HashSet::new();
        let mut abstract_ones: Vec<(Found<'_>, usize)> = Vec::new();
        for (index, above) in family.iter().enumerate() {
            let interface = above.node.kind == "interface_declaration";
            for (member, method) in members_of(above.node) {
                if member.kind != "method_declaration" {
                    continue;
                }
                let arity = parameters_of(member).len();
                let is_abstract = if interface {
                    member.child("body").is_none()
                        && !["static", "default", "private"]
                            .iter()
                            .any(|word| modifiers_say(member, word))
                } else {
                    modifiers_say(member, "abstract")
                };
                // What the class declares abstract itself is another error.
                if is_abstract && index == 0 {
                    continue;
                }
                if is_abstract {
                    abstract_ones.push((
                        Found {
                            file: above.file,
                            node: member,
                            name: method,
                            bindings: Bindings::new(),
                        },
                        arity,
                    ));
                } else {
                    implemented.insert((method.text.clone(), arity));
                }
            }
        }
        // `Object` implements these for any interface that declares them.
        const OF_OBJECT: &[(&str, usize)] = &[("equals", 1), ("hashCode", 0), ("toString", 0)];
        let missing: Vec<&(Found<'_>, usize)> = abstract_ones
            .iter()
            .filter(|(method, arity)| {
                let key = (method.name.text.clone(), *arity);
                !implemented.contains(&key)
                    && !OF_OBJECT.contains(&(method.name.text.as_str(), *arity))
                    // Another abstract method of the same signature is the same method.
                    && !abstract_ones.iter().any(|(other, other_arity)| {
                        !std::ptr::eq(other.node, method.node)
                            && other.name.text == method.name.text
                            && other_arity == arity
                            && other.node.start < method.node.start
                            && other.file.uri == method.file.uri
                    })
            })
            .collect();
        let [(method, _)] = missing[..] else {
            return None;
        };
        let declaring = self.type_name_for_message(method)?;
        let parameters = parameter_types(method.node)?;
        Some(error(
            name.start,
            name.end,
            format!(
                "The type {} must implement the inherited abstract method {declaring}.{}({})",
                name.text,
                method.name.text,
                parameters.join(", ")
            ),
        ))
    }

    /// The top-level types of a package, where a wildcard import of it can
    /// be judged unused: the package is one the workspace or a library has,
    /// and every type the file writes is one that is known, so that none is
    /// left that only the import could bring.
    pub fn wildcard_package_types(
        &self,
        file: &FileView,
        package: &str,
    ) -> Option<HashSet<String>> {
        if file.language != Language::Java
            || file.text.contains("lombok")
            || has_skipped_text(&file.tree)
            || !self.package_exists(package)
        {
            return None;
        }
        let mut types: HashSet<String> = HashSet::new();
        for other in self.every_file().filter(|other| !other.library) {
            if super::package_of(self, other).as_deref() == Some(package) {
                types.extend(
                    other
                        .tree
                        .children
                        .iter()
                        .filter(|node| is_type_declaration(node))
                        .filter_map(|node| node.child("name"))
                        .map(|name| name.text.clone()),
                );
            }
        }
        if let Some(libraries) = self.libraries() {
            types.extend(libraries.types_in_package(package));
        }
        // A file that names one of them uses the import: nothing more to know.
        if file.tree.walk().into_iter().any(|node| {
            matches!(node.kind.as_str(), "type_identifier" | "identifier")
                && types.contains(&node.text)
        }) {
            return Some(types);
        }
        let variables: HashSet<&str> = file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "type_parameter")
            .filter_map(|node| node.first("type_identifier"))
            .map(|name| name.text.as_str())
            .collect();
        let mut unknown = false;
        each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
            if unknown {
                return;
            }
            let is_type = node.kind == "type_identifier";
            let qualifier = node.kind == "identifier"
                && node.text.chars().next().is_some_and(char::is_uppercase)
                && ancestors.last().is_some_and(|parent| {
                    matches!(
                        parent.kind.as_str(),
                        "method_invocation" | "field_access" | "method_reference"
                    ) && node.field.as_deref() == Some("object")
                });
            if (is_type || qualifier)
                && !variables.contains(node.text.as_str())
                && self.name_in_scope(&node.text, file, node.start).is_none()
            {
                unknown = true;
            }
        });
        (!unknown).then_some(types)
    }
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;

    /// What the resolution rules say of the last of `files`.
    fn said(files: &[(&str, &str)]) -> Vec<String> {
        let indexer = Indexer::new();
        let mut last = None;
        for (path, text) in files {
            let uri = Url::parse(&format!("file:///work/{path}")).unwrap();
            indexer.open(uri.clone(), (*text).to_owned(), Language::Java);
            last = Some(uri);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&last.unwrap()).unwrap();
        snapshot
            .resolution_reports(file, true)
            .into_iter()
            .map(|report| report.finding.message)
            .collect()
    }

    #[test]
    fn a_name_nothing_declares_is_not_a_variable() {
        let said = said(&[("A.java", "class A {\n int f() {\n return x;\n }\n}\n")]);
        assert_eq!(said, ["x cannot be resolved to a variable"]);
    }

    #[test]
    fn a_name_a_scope_declares_is_one() {
        let source = "import java.util.List;\nclass A {\n int field;\n int g;\n \
            int f(int p, List<String> list) {\n int local = 1;\n for (String s : list) { local += s.length(); }\n \
            Runnable r = () -> { int q = p + field; };\n java.util.function.Function<Integer, Integer> h = n -> n + local;\n \
            if (list instanceof List<String> typed && typed.isEmpty()) { return 0; }\n return local + g + p;\n }\n}\n";
        assert_eq!(said(&[("A.java", source)]), Vec::<String>::new());
    }

    #[test]
    fn a_field_of_a_class_above_is_one() {
        let said = said(&[
            ("B.java", "class B {\n protected int count;\n}\n"),
            (
                "A.java",
                "class A extends B {\n int f() {\n return count + other;\n }\n}\n",
            ),
        ]);
        assert_eq!(said, ["other cannot be resolved to a variable"]);
    }

    #[test]
    fn a_class_with_a_superclass_nobody_knows_may_have_any_field() {
        let said = said(&[(
            "A.java",
            "import org.library.Base;\nclass A extends Base {\n int f() {\n return count;\n }\n}\n",
        )]);
        assert_eq!(said, Vec::<String>::new());
    }

    #[test]
    fn a_name_a_static_import_may_bring_is_left_alone() {
        let source = "import static org.library.Constants.*;\nclass A {\n int f() {\n return COUNT;\n }\n}\n";
        assert_eq!(said(&[("A.java", source)]), Vec::<String>::new());
    }

    #[test]
    fn a_class_leaving_one_abstract_method_unimplemented_is_told() {
        let said = said(&[
            (
                "I.java",
                "interface I {\n void foo(String s, int n);\n default void bar() {}\n}\n",
            ),
            ("A.java", "class A implements I {\n}\n"),
        ]);
        assert_eq!(
            said,
            ["The type A must implement the inherited abstract method I.foo(String, int)"]
        );
    }

    #[test]
    fn a_class_implementing_or_abstract_is_not_told() {
        let interface = (
            "I.java",
            "interface I {\n void foo();\n boolean equals(Object other);\n}\n",
        );
        assert_eq!(
            said(&[
                interface,
                (
                    "A.java",
                    "class A implements I {\n public void foo() {}\n}\n"
                )
            ]),
            Vec::<String>::new()
        );
        assert_eq!(
            said(&[
                interface,
                ("A.java", "abstract class A implements I {\n}\n")
            ]),
            Vec::<String>::new()
        );
        assert_eq!(
            said(&[
                interface,
                ("B.java", "class B {\n public void foo() {}\n}\n"),
                ("A.java", "class A extends B implements I {\n}\n"),
            ]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_class_missing_two_methods_is_left_to_jdtls() {
        let said = said(&[
            ("I.java", "interface I {\n void foo();\n void bar();\n}\n"),
            ("A.java", "class A implements I {\n}\n"),
        ]);
        assert_eq!(said, Vec::<String>::new());
    }
}
