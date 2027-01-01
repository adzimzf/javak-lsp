//! How Kotlin writes and offers things. Where the Kotlin cases record an
//! answer of the reference server they were taken from, this follows it.

pub mod completion;
pub mod outline;
mod completion_docs;
mod abstract_members;
mod aliases;
mod deprecated;
mod if_then_elvis;
mod diagnostics;
mod hover;
mod hover_defaults;
pub mod imports;
mod if_empty;
mod inference;
mod java_calls;
mod java_constructor_hover;
mod java_hover;
mod java_members;
mod java_method;
mod java_purity;
mod javadoc_html;
mod java_view;
mod jdk_annotations;
mod kdoc;
mod layout;
mod extension_bounds;
mod named_parameters;
mod nested_names;
mod overloads;
mod ranking;
mod receiver_values;
mod redeclared;
mod redundant_upper_bound;
mod signature;
pub mod scope;
mod text;
mod twin;
mod unused_receiver;
mod visibility;
mod when_exhaustive;

use super::format::{Edit, Options};
use super::semantic::{FileView, Found, Snapshot};
use super::{LanguageFeatures, Literal, MethodShape, Parameter};
use crate::parser::{Position, Syn};
use super::semantic::Type;

pub struct Kotlin;

impl LanguageFeatures for Kotlin {
    /// The declarations as the Kotlin LSP lists them, each with what it holds.
    fn document_symbols(&self, text: &str) -> Vec<crate::feature::outline::Symbol> {
        crate::parser::kotlin::placed_tree(text)
            .map_or_else(Vec::new, |tree| outline::kotlin(&tree))
    }

    /// A range is not formatted yet.
    fn format(
        &self,
        text: &str,
        options: Options,
        range: Option<(Position, Position)>,
    ) -> Option<Vec<Edit>> {
        range
            .is_none()
            .then(|| layout::format(text, options.max_line_length, options.indent_size))
    }

    /// `fun area(): Double`; a function returning nothing writes no type.
    fn method_signature(&self, method: &MethodShape) -> String {
        let introduced = if method.type_parameters.is_empty() {
            String::new()
        } else {
            format!("<{}> ", method.type_parameters.join(", "))
        };
        let returns = method
            .returns
            .as_ref()
            .map(|returns| format!(": {returns}"))
            .unwrap_or_default();
        let parameters: Vec<String> = method
            .parameters
            .iter()
            .map(|parameter| self.parameter(parameter))
            .collect();
        format!(
            "fun {introduced}{}({}){returns}",
            method.name,
            parameters.join(", ")
        )
    }

    /// `text: String`, `vararg parts: String`.
    fn parameter(&self, parameter: &Parameter) -> String {
        let spread = if parameter.spread { "vararg " } else { "" };
        format!("{spread}{}: {}", parameter.name, parameter.written)
    }

    /// `String text`, `int... parts`.
    fn parameter_seen_from_java(&self, parameter: &Parameter) -> String {
        java_view::parameter(parameter)
    }

    /// `@JvmOverloads`: one signature for each count of parameters.
    fn java_overloads(&self, declaration: &Syn) -> Vec<Vec<usize>> {
        java_view::jvm_overloads(declaration)
    }

    fn return_seen_from_java(&self, written: Option<String>) -> String {
        java_view::returns(written.as_deref())
    }

    /// The declaration as the class file has it, as a Java file reads it.
    fn hover_seen_from_java(
        &self,
        snapshot: &Snapshot,
        found: &Found<'_>,
        written: &str,
        constructs: bool,
    ) -> Option<String> {
        java_view::signature(snapshot, found, written, constructs)
    }

    /// The header and the KDoc, as the Kotlin LSP writes them.
    fn hover_parts(
        &self,
        snapshot: &Snapshot,
        found: &Found<'_>,
    ) -> Option<(String, Option<String>)> {
        hover::hover_parts(snapshot, found)
    }

    /// Members by name, nearest type first.
    fn member_rank(&self, depth: usize, _index: usize, name: &str, _kind: &str) -> String {
        format!("{depth}{name}")
    }

    fn member_keywords(&self) -> &'static [&'static str] {
        &[
            "private",
            "protected",
            "public",
            "internal",
            "override",
            "fun",
            "val",
            "var",
            "class",
            "object",
        ]
    }

    fn file_keywords(&self) -> &'static [&'static str] {
        &[
            "package",
            "import",
            "class",
            "interface",
            "object",
            "enum",
            "fun",
            "val",
        ]
    }

    /// The Kotlin LSP answers the declaration of a symbol's type.
    fn answers_type_definition(&self) -> bool {
        true
    }

    /// The Kotlin LSP lists only what a name means: a local that shares
    /// its name with a property of its class leaves the property out.
    fn also_referenced<'a>(&self, _snapshot: &'a Snapshot, _found: &Found<'a>) -> Vec<Found<'a>> {
        Vec::new()
    }

    /// A call of a method that overrides it or is overridden by it may run
    /// it: the Kotlin LSP lists those calls among the references too. Only
    /// the overrides below it count, not the methods above it.
    fn override_family<'a>(&self, snapshot: &'a Snapshot, found: &Found<'a>) -> Vec<Found<'a>> {
        snapshot.overriders_in_subtypes(found)
    }

    /// The Kotlin LSP lists `super<X>.m()` calls among the references.
    fn super_calls_of_overrides_are_references(&self) -> bool {
        true
    }

    /// The KDoc links that name `found`: the Kotlin LSP lists them among
    /// the references.
    fn documentation_link_uses<'a>(
        &self,
        snapshot: &'a Snapshot,
        found: &Found<'_>,
    ) -> Vec<(&'a tower_lsp::lsp_types::Url, Position)> {
        kdoc::link_uses(snapshot, found)
    }

    /// Kotlin's default imports on the JVM; `kotlin.String` before
    /// `java.lang.String`.
    fn implicit_packages(&self) -> &'static [&'static str] {
        &[
            "kotlin",
            "kotlin.annotation",
            "kotlin.collections",
            "kotlin.comparisons",
            "kotlin.io",
            "kotlin.ranges",
            "kotlin.sequences",
            "kotlin.text",
            "kotlin.jvm",
            "java.lang",
        ]
    }

    fn has_top_level_functions(&self) -> bool {
        true
    }

    /// Kotlin's default visibility is `public`.
    fn public_by_default(&self, _owner: &Syn) -> bool {
        true
    }

    fn literal_type(&self, kind: &str, text: &str) -> &'static str {
        match Literal::of(kind, text) {
            Literal::Int => "Int",
            Literal::Long => "Long",
            Literal::Float => "Float",
            Literal::Double => "Double",
            Literal::Char => "Char",
            Literal::Boolean => "Boolean",
        }
    }

    /// Whether a single-type import hides a top-level type of the file or its package of the same name.
    fn import_hides_declared_type(&self) -> bool {
        true
    }

    /// Whether a class's companion object holds members that are read as the class's own.
    fn has_companion_objects(&self) -> bool {
        true
    }

    /// Whether a parameter can have a default value, so an overload takes a call that passes fewer arguments.
    fn wants_whole_chain_type(&self) -> bool {
        true
    }

    fn wants_type_of_other_operand(&self) -> bool {
        true
    }

    fn has_default_arguments(&self) -> bool {
        true
    }

    /// Whether a call whose arguments' types the sources do not give prefers the overload with as many parameters as arguments over one that spreads its last parameter.
    fn prefers_overload_without_vararg_expansion(&self) -> bool {
        true
    }

    /// Whether a check or cast narrows the type of a name in the code it guards.
    fn has_smart_casts(&self) -> bool {
        true
    }

    fn has_enum_values_array(&self) -> bool {
        true
    }

    /// Whether a lambda with one parameter and none declared names it `it`.
    fn has_implicit_lambda_parameter(&self) -> bool {
        true
    }

    fn judges_this_receiver(&self) -> bool {
        true
    }

    /// Whether `Type::class` is a reference to the class (`KClass<Type>`).
    fn has_class_reference_operator(&self) -> bool {
        true
    }

    /// Whether the type inferred from an initializer is named where it is written, whatever file reads the declaration.
    fn anchors_inferred_types_at_declaration(&self) -> bool {
        true
    }

    /// Whether the type a declaration writes is read where it is written (`Node` in a file importing `org.demo.Node`), whatever file uses the declaration.
    fn anchors_written_types_at_declaration(&self) -> bool {
        true
    }

    /// Whether a call without a receiver is made on an implicit one: a lambda's receiver, the type an extension extends, the class.
    fn has_implicit_receivers(&self) -> bool {
        true
    }

    /// Where the code of a string template is not text.
    fn in_comment_or_string(&self, text: &str, at: crate::parser::Position) -> Option<bool> {
        Some(text::in_comment_or_string(text, at))
    }

    fn semantic_problems(&self, snapshot: &Snapshot, file: &FileView) -> Vec<super::Problem> {
        diagnostics::problems(snapshot, file)
    }

    fn receiver_type(&self, receiver: &Type) -> Type {
        platform_array(receiver)
    }

    fn variadic_type(&self, element: Type) -> Type {
        let primitive = match element.name.as_str() {
            "Int" | "Long" | "Short" | "Byte" | "Char" | "Float" | "Double" | "Boolean"
                if element.dimensions == 0 && !element.nullable =>
            {
                Some(format!("{}Array", element.name))
            }
            _ => None,
        };
        if let Some(name) = primitive {
            return Type {
                name,
                ..Type::default()
            };
        }
        Type {
            name: "Array".to_owned(),
            arguments: vec![Type {
                wildcard: Some("? extends "),
                ..element
            }],
            ..Type::default()
        }
    }

    fn java_signature(
        &self,
        snapshot: &Snapshot,
        found: &Found,
        bound: &crate::feature::semantic::Bindings,
    ) -> Option<super::ForeignSignature> {
        java_hover::signature(snapshot, found)
            .or_else(|| signature::signature(snapshot, found, bound))
    }

    fn signature_name(&self, snapshot: &Snapshot, found: &Found) -> Option<String> {
        signature::label_name(snapshot, found)
    }

    fn constructs_without_new(&self) -> bool {
        true
    }

    fn java_hover(&self, snapshot: &Snapshot, found: &Found) -> Option<String> {
        java_hover::markup(snapshot, found)
    }

    /// Whether a property can extend a type from outside it (`val Circle.diameter`).
    fn has_extension_properties(&self) -> bool {
        true
    }

    /// Whether an import renames what it brings (`import a.Circle as Round`).
    fn has_import_aliases(&self) -> bool {
        true
    }

    /// Whether calling a parameter or a local of a function type names that variable.
    fn invokes_function_typed_values(&self) -> bool {
        true
    }
}

/// A Java array (`StackTraceElement[]`) as Kotlin sees it: `Array<StackTraceElement!>`
/// (`IntArray` for a primitive one).
pub(super) fn platform_array(receiver: &Type) -> Type {
    if receiver.dimensions == 0 {
        return receiver.clone();
    }
    let mut element = receiver.clone();
    element.dimensions -= 1;
    let primitive = match element.name.as_str() {
        "int" => Some("IntArray"),
        "long" => Some("LongArray"),
        "short" => Some("ShortArray"),
        "byte" => Some("ByteArray"),
        "char" => Some("CharArray"),
        "float" => Some("FloatArray"),
        "double" => Some("DoubleArray"),
        "boolean" => Some("BooleanArray"),
        _ => None,
    };
    if element.dimensions == 0
        && let Some(name) = primitive
    {
        return Type {
            name: name.to_owned(),
            ..Type::default()
        };
    }
    let element = if element.dimensions > 0 {
        platform_array(&element)
    } else {
        Type {
            name: format!("{}!", element.name),
            ..element
        }
    };
    Type {
        name: "Array".to_owned(),
        arguments: vec![element],
        ..Type::default()
    }
}

