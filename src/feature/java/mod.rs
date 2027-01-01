//! How Java writes and offers things.

pub(crate) mod view_place;

use super::format::{self, Edit, Options};
use super::semantic::{Found, Snapshot};
use super::{LanguageFeatures, Literal, MethodShape, Parameter};
use crate::parser::{Position, Syn};

pub struct Java;

impl LanguageFeatures for Java {
    /// The package, then each type as a tree of its members, as jdtls lists them.
    fn document_symbols(&self, text: &str) -> Vec<crate::feature::outline::Symbol> {
        use crate::parser::Syntax;
        crate::feature::outline::java(&crate::parser::java::Java.tree(text))
    }

    fn format(
        &self,
        text: &str,
        options: Options,
        range: Option<(Position, Position)>,
    ) -> Option<Vec<Edit>> {
        Some(format::java(text, options, range))
    }

    /// `<T> T unwrap(T value) throws Failure`, as jdtls words it.
    fn method_signature(&self, method: &MethodShape) -> String {
        let introduced = if method.type_parameters.is_empty() {
            String::new()
        } else {
            format!("<{}> ", method.type_parameters.join(", "))
        };
        let returns = method
            .returns
            .as_ref()
            .map(|returns| format!("{returns} "))
            .unwrap_or_default();
        let parameters: Vec<String> = method
            .parameters
            .iter()
            .map(|parameter| format!("{}{}", parameter.annotations, self.parameter(parameter)))
            .collect();
        let thrown = method
            .thrown
            .as_ref()
            .map(|thrown| format!(" {thrown}"))
            .unwrap_or_default();
        format!(
            "{introduced}{returns}{}({}){thrown}",
            method.name,
            parameters.join(", ")
        )
    }

    /// `String s`, `String... parts`.
    fn parameter(&self, parameter: &Parameter) -> String {
        let spread = if parameter.spread { "..." } else { "" };
        format!("{}{spread} {}", parameter.written, parameter.name)
    }

    /// As jdtls ranks them: fields and constants before methods, each by
    /// name, wherever in the hierarchy the member is declared.
    fn member_rank(&self, _depth: usize, _index: usize, name: &str, kind: &str) -> String {
        let group = match kind {
            "field_declaration" | "constant_declaration" | "enum_constant" => 0,
            _ => 1,
        };
        format!("{group}{name}")
    }

    fn member_keywords(&self) -> &'static [&'static str] {
        &["private", "protected", "public", "static", "final", "class"]
    }

    fn file_keywords(&self) -> &'static [&'static str] {
        &["package", "import", "public", "class", "interface", "enum"]
    }

    fn answers_type_definition(&self) -> bool {
        true
    }

    /// A class is referenced where its constructors are called: `new
    /// Point(…)` names the class, as jdtls counts it.
    fn also_referenced<'a>(&self, snapshot: &'a Snapshot, found: &Found<'a>) -> Vec<Found<'a>> {
        if matches!(
            found.node.kind.as_str(),
            "variable_declarator" | "field_declaration"
        ) {
            return snapshot.accessors_of(found);
        }
        if !matches!(
            found.node.kind.as_str(),
            "class_declaration" | "record_declaration" | "enum_declaration"
        ) {
            return Vec::new();
        }
        crate::feature::semantic::members_of(found.node)
            .into_iter()
            .filter(|(member, _)| {
                matches!(
                    member.kind.as_str(),
                    "constructor_declaration" | "compact_constructor_declaration"
                )
            })
            .map(|(member, name)| Found {
                file: found.file,
                node: member,
                name,
                bindings: found.bindings.clone(),
            })
            .collect()
    }

    fn implicit_packages(&self) -> &'static [&'static str] {
        &["java.lang"]
    }

    fn has_top_level_functions(&self) -> bool {
        false
    }

    fn declares_platform_types(&self) -> bool {
        true
    }

    /// An interface's members are public.
    fn public_by_default(&self, owner: &Syn) -> bool {
        matches!(
            owner.kind.as_str(),
            "interface_declaration" | "annotation_type_declaration"
        )
    }

    fn offers_jdt_completion_extras(&self) -> bool {
        true
    }

    /// A static method of an interface is not inherited in Java.
    fn inherits_static_interface_methods(&self) -> bool {
        false
    }

    fn literal_type(&self, kind: &str, text: &str) -> &'static str {
        match Literal::of(kind, text) {
            Literal::Int => "int",
            Literal::Long => "long",
            Literal::Float => "float",
            Literal::Double => "double",
            Literal::Char => "char",
            Literal::Boolean => "boolean",
        }
    }

    /// A workspace type in a `java` package is one only the JDK may declare: jdtls's search finds none, and hover shows nothing.
    fn reserves_java_packages_for_jdk(&self) -> bool {
        true
    }

    /// Whether a class sees the member types of its supertypes by simple name, and they hide an import of the name.
    fn inherits_member_types(&self) -> bool {
        true
    }

    /// Whether every type has the members of `Object` (and an enum those of `Enum`) without declaring a supertype in the file.
    fn finds_object_members_implicitly(&self) -> bool {
        true
    }

    /// Whether the type a declaration writes is read where it is written (`Node` in a file importing `org.demo.Node`), whatever file uses the declaration.
    fn anchors_written_types_at_declaration(&self) -> bool {
        true
    }

    /// Whether an array's size is read as the field `length`.
    fn has_array_length_field(&self) -> bool {
        true
    }

    /// Whether the Javadoc of a sealed type is lost below the language level that introduced `sealed`, as JDT cannot parse the type.
    fn parses_sealed_types_by_level(&self) -> bool {
        true
    }

    /// Whether documentation comments are Javadoc: hover, completion and references read them.
    fn has_javadoc(&self) -> bool {
        true
    }

    /// Whether a method without a comment is documented by the method it overrides, which hover names under the description.
    fn inherits_method_documentation(&self) -> bool {
        true
    }

    /// Whether a type parameter is documented by the Javadoc of what declares it.
    fn documents_type_parameters_by_owner(&self) -> bool {
        true
    }

    /// Whether hover names a declaration with its package and every type it is nested in.
    fn qualifies_hover_names(&self) -> bool {
        true
    }

    /// Whether hover shows a generic method at a call with its type parameters as the call binds them.
    fn binds_type_parameters_in_hover(&self) -> bool {
        true
    }

    /// Whether hover lists what a constructor throws.
    fn lists_constructor_exceptions(&self) -> bool {
        true
    }

    /// Whether hover shows a type parameter with its bounds (`T extends Node`).
    fn shows_type_parameter_bounds(&self) -> bool {
        true
    }

    /// Whether completion gives a method no documentation where a parameter's type is written with an enclosing type as qualifier, as jdtls does.
    fn hides_docs_of_member_qualified_parameters(&self) -> bool {
        true
    }

    /// Whether the library sources are searched for the uses of a declaration and for the types below a type.
    fn searches_library_sources(&self) -> bool {
        true
    }

    /// Whether renaming a method renames every method an override ties it to, however far.
    fn renames_overriders_together(&self) -> bool {
        true
    }

    /// jdtls lists the calls of the methods an override ties a method to.
    fn override_family<'a>(&self, snapshot: &'a Snapshot, found: &Found<'a>) -> Vec<Found<'a>> {
        snapshot.dispatching_to(found)
    }

    /// Whether a name after a dot may mean a local or a parameter of that name, not only a type.
    fn name_after_dot_may_be_local(&self) -> bool {
        true
    }
}
