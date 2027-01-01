//! What the server answers: the semantic layer and each request built on
//! it. The requests read Java-shaped trees whatever the language (the
//! parser lowers Kotlin to that shape); what a language does its own way —
//! how a signature is written, which keywords are offered, what a
//! reference includes — is behind [`LanguageFeatures`], implemented in
//! `java` and `kotlin`.

pub mod call_hierarchy;
pub mod code_action;
pub mod completion;
pub mod format;
pub mod highlight;
pub mod inlay;
pub mod java;
pub mod javadoc;
pub mod kotlin;
pub mod outline;
pub mod query;
pub mod selection;
pub mod semantic;
pub mod signature;
pub mod type_hierarchy;

use crate::language::Language;
use crate::parser::{Position, Syn};
use semantic::{FileView, Found, Snapshot};
use tower_lsp::lsp_types::Url;

/// One parameter of a declaration, as the source writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    /// The type, with the receiver's type arguments filled in.
    pub written: String,
    pub name: String,
    /// Whether it takes the rest of the arguments (`String...`, `vararg`).
    pub spread: bool,
    /// The annotations written on it, each followed by a space
    /// (`@Nullable `), which jdtls shows on hover.
    pub annotations: String,
}

/// What a method's signature is made of.
#[derive(Clone, Debug)]
pub struct MethodShape {
    pub name: String,
    pub type_parameters: Vec<String>,
    /// The return type as written; `None` where none is written.
    pub returns: Option<String>,
    pub parameters: Vec<Parameter>,
    /// The `throws` clause as written.
    pub thrown: Option<String>,
}

/// A declaration of another language as the file asking writes it in
/// signature help.
pub struct ForeignSignature {
    /// Each parameter as written (`text: String!`).
    pub parameters: Vec<String>,
    /// The return type; `None` for a constructor.
    pub returns: Option<String>,
    /// The markdown shown under the signature.
    pub documentation: Option<String>,
}

/// What a language does its own way.
pub trait LanguageFeatures: Send + Sync {
    /// The edits that format `text`, or only the lines `range` touches.
    /// `None` where this is not answered.
    fn format(
        &self,
        text: &str,
        options: format::Options,
        range: Option<(Position, Position)>,
    ) -> Option<Vec<format::Edit>>;
    /// A method as hover shows it.
    fn method_signature(&self, method: &MethodShape) -> String;
    /// A parameter as hover and signature help show it.
    fn parameter(&self, parameter: &Parameter) -> String;
    /// A parameter of a declaration of this language, as a Java file
    /// writes it: the class file's types, `Type name`.
    fn parameter_seen_from_java(&self, parameter: &Parameter) -> String {
        self.parameter(parameter)
    }
    /// The signatures a Java file sees for one declaration of this language
    /// where the language makes several of it (`@JvmOverloads`): each is
    /// the indexes of the parameters it keeps, the longest first. Empty
    /// where the declaration is one signature.
    fn java_overloads(&self, _declaration: &Syn) -> Vec<Vec<usize>> {
        Vec::new()
    }
    /// The return type of a method of this language, as a Java file
    /// writes it; `written` is `None` where the method writes none.
    fn return_seen_from_java(&self, written: Option<String>) -> String {
        written.unwrap_or_else(|| "void".to_owned())
    }
    /// How completion sorts a member of a type `depth` supertypes up, the
    /// `index`th its type declares; `kind` is its declaration's node kind.
    fn member_rank(&self, depth: usize, index: usize, name: &str, kind: &str) -> String;
    /// The keywords offered where a member can start.
    fn member_keywords(&self) -> &'static [&'static str];
    /// The keywords offered where a top-level declaration can start.
    fn file_keywords(&self) -> &'static [&'static str];
    /// The document symbols of a file of this language, as the language's
    /// server lists them: a tree of its declarations. Detail is not filled.
    fn document_symbols(&self, text: &str) -> Vec<outline::Symbol>;
    /// Whether `textDocument/typeDefinition` is answered.
    fn answers_type_definition(&self) -> bool;
    /// Declarations whose uses are listed among the references of `found`
    /// besides its own.
    fn also_referenced<'a>(&self, snapshot: &'a Snapshot, found: &Found<'a>) -> Vec<Found<'a>>;
    /// The places where documentation links name `found`, at the name: the
    /// references of `found` list them. Hover and completion do not read them.
    fn documentation_link_uses<'a>(
        &self,
        _snapshot: &'a Snapshot,
        _found: &Found<'_>,
    ) -> Vec<(&'a Url, Position)> {
        Vec::new()
    }
    /// The packages every file imports without saying so, in the order a
    /// name is looked for in them.
    fn implicit_packages(&self) -> &'static [&'static str];
    /// Whether functions are declared outside a type, and extend a type
    /// from outside it (`fun String.shout()`).
    fn has_top_level_functions(&self) -> bool;
    /// The type a literal of the Java grammar's `kind` is: `int` in Java,
    /// `Int` in Kotlin.
    fn literal_type(&self, kind: &str, text: &str) -> &'static str;
    /// Whether a member that says nothing of its visibility is public in
    /// a type declared as `owner`.
    fn public_by_default(&self, owner: &Syn) -> bool;
    /// Whether completion offers what Eclipse JDT offers beyond the members
    /// of a type: javadoc stubs, `import module`, `Type.class`, member types,
    /// types not yet imported, raw-type filtering.
    fn offers_jdt_completion_extras(&self) -> bool {
        false
    }
    /// Whether a type's static interface methods are offered through the
    /// type's implementors and sub-interfaces. Java does not inherit them.
    fn inherits_static_interface_methods(&self) -> bool {
        true
    }

    /// A workspace type in a `java` package is one only the JDK may declare: jdtls's search finds none, and hover shows nothing.
    fn reserves_java_packages_for_jdk(&self) -> bool {
        false
    }

    /// Whether a class sees the member types of its supertypes by simple name, and they hide an import of the name.
    fn inherits_member_types(&self) -> bool {
        false
    }

    /// Whether every type has the members of `Object` (and an enum those of `Enum`) without declaring a supertype in the file.
    fn finds_object_members_implicitly(&self) -> bool {
        false
    }

    /// Whether the type a declaration writes is read where it is written (`Node` in a file importing `org.demo.Node`), whatever file uses the declaration.
    fn anchors_written_types_at_declaration(&self) -> bool {
        false
    }

    /// What hover shows of a declaration when the language writes it its own
    /// way: its header and its documentation. `None` where the Java-shaped
    /// signature stands.
    fn hover_parts(
        &self,
        _snapshot: &Snapshot,
        _found: &Found<'_>,
    ) -> Option<(String, Option<String>)> {
        None
    }

    /// Whether `at` is in a comment or in the text of a string, where the
    /// language reads it its own way; `None` where the generic reading stands.
    fn in_comment_or_string(&self, _text: &str, _at: crate::parser::Position) -> Option<bool> {
        None
    }

    /// Whether an array's size is read as the field `length`.
    fn has_array_length_field(&self) -> bool {
        false
    }

    /// Whether the Javadoc of a sealed type is lost below the language level that introduced `sealed`, as JDT cannot parse the type.
    fn parses_sealed_types_by_level(&self) -> bool {
        false
    }

    /// Whether documentation comments are Javadoc: hover, completion and references read them.
    fn has_javadoc(&self) -> bool {
        false
    }

    /// Whether a method without a comment is documented by the method it overrides, which hover names under the description.
    fn inherits_method_documentation(&self) -> bool {
        false
    }

    /// Whether a type parameter is documented by the Javadoc of what declares it.
    fn documents_type_parameters_by_owner(&self) -> bool {
        false
    }

    /// Whether hover names a declaration with its package and every type it is nested in.
    fn qualifies_hover_names(&self) -> bool {
        false
    }

    /// Whether hover shows a generic method at a call with its type parameters as the call binds them.
    fn binds_type_parameters_in_hover(&self) -> bool {
        false
    }

    /// Whether hover lists what a constructor throws.
    fn lists_constructor_exceptions(&self) -> bool {
        false
    }

    /// Whether hover shows a type parameter with its bounds (`T extends Node`).
    fn shows_type_parameter_bounds(&self) -> bool {
        false
    }

    /// Whether completion gives a method no documentation where a parameter's type is written with an enclosing type as qualifier, as jdtls does.
    fn hides_docs_of_member_qualified_parameters(&self) -> bool {
        false
    }

    /// Whether the library sources are searched for the uses of a declaration and for the types below a type.
    fn searches_library_sources(&self) -> bool {
        false
    }

    /// Whether renaming a method renames every method an override ties it to, however far.
    fn renames_overriders_together(&self) -> bool {
        false
    }

    /// The methods whose calls may run `found` and so count among its
    /// references: the ones an override ties it to. None by default.
    fn override_family<'a>(&self, _snapshot: &'a Snapshot, _found: &Found<'a>) -> Vec<Found<'a>> {
        Vec::new()
    }

    /// Whether a `super.m()` call of a method in the override family is one
    /// of the references too.
    fn super_calls_of_overrides_are_references(&self) -> bool {
        false
    }

    /// Whether a name after a dot may mean a local or a parameter of that name, not only a type.
    fn name_after_dot_may_be_local(&self) -> bool {
        false
    }

    /// Whether a single-type import hides a top-level type of the file or its package of the same name.
    fn import_hides_declared_type(&self) -> bool {
        false
    }

    /// Whether a class's companion object holds members that are read as the class's own.
    fn has_companion_objects(&self) -> bool {
        false
    }

    /// Whether Kotlin sees the types this language declares as platform types (`String!`).
    fn declares_platform_types(&self) -> bool {
        false
    }

    /// Whether a member chain (`a.b().c`) is wanted as the type its whole
    /// expression is wanted as, so the members after the first dot are ranked by it.
    fn wants_whole_chain_type(&self) -> bool {
        false
    }

    /// Whether an operand of a comparison (`a.b != 1`) is wanted as the type of the other operand.
    fn wants_type_of_other_operand(&self) -> bool {
        false
    }

    /// Whether a parameter can have a default value, so an overload takes a call that passes fewer arguments.
    fn has_default_arguments(&self) -> bool {
        false
    }

    /// Whether a call whose arguments' types the sources do not give prefers the overload with as many parameters as arguments over one that spreads its last parameter.
    fn prefers_overload_without_vararg_expansion(&self) -> bool {
        false
    }

    /// Whether a check or cast narrows the type of a name in the code it guards.
    fn has_smart_casts(&self) -> bool {
        false
    }

    /// Whether `values()` of an enum that does not declare it is an
    /// `Array<Enum>` the compiler adds.
    fn has_enum_values_array(&self) -> bool {
        false
    }

    /// Whether a lambda with one parameter and none declared names it `it`.
    fn has_implicit_lambda_parameter(&self) -> bool {
        false
    }

    /// Whether an unlabeled `this` is a receiver whose missing members the
    /// compiler reports (a class, or the receiver of a lambda).
    fn judges_this_receiver(&self) -> bool {
        false
    }

    /// Whether `Type::class` is a reference to the class (`KClass<Type>`).
    fn has_class_reference_operator(&self) -> bool {
        false
    }

    /// Whether the type inferred from an initializer is named where it is written, whatever file reads the declaration.
    fn anchors_inferred_types_at_declaration(&self) -> bool {
        false
    }

    /// Whether a call without a receiver is made on an implicit one: a lambda's receiver, the type an extension extends, the class.
    fn has_implicit_receivers(&self) -> bool {
        false
    }

    /// Whether a property can extend a type from outside it (`val Circle.diameter`).
    fn has_extension_properties(&self) -> bool {
        false
    }

    /// Whether an import renames what it brings (`import a.Circle as Round`).
    fn has_import_aliases(&self) -> bool {
        false
    }

    /// Whether calling a parameter or a local of a function type names that variable.
    fn invokes_function_typed_values(&self) -> bool {
        false
    }

    /// What the compiler of the language reports of the calls in `file`, as
    /// the server this language matches words and files it.
    fn semantic_problems(&self, _snapshot: &Snapshot, _file: &FileView) -> Vec<Problem> {
        Vec::new()
    }

    /// The type of a receiver as this language sees it where a member or an
    /// extension is looked up: a Java array is Kotlin's `Array<T!>`.
    fn receiver_type(&self, receiver: &semantic::Type) -> semantic::Type {
        receiver.clone()
    }

    /// The type of a variadic parameter written with `element`: a Java
    /// `String...` is `String[]`; a Kotlin `vararg x: E` is `Array<out E>`.
    fn variadic_type(&self, element: semantic::Type) -> semantic::Type {
        semantic::Type {
            dimensions: element.dimensions + 1,
            ..element
        }
    }

    /// A Java declaration as signature help in a file of this language
    /// writes it, where the server this language matches words it otherwise
    /// than jdtls does. `None` where the declaration is written as its own
    /// language writes it. `bound` holds the type parameters the arguments
    /// of the call bind, which the label shows in their place.
    fn java_signature(
        &self,
        _snapshot: &Snapshot,
        _found: &Found,
        _bound: &semantic::Bindings,
    ) -> Option<ForeignSignature> {
        None
    }

    /// The name a signature help label writes for a declaration, where it
    /// differs from the plain name (a Kotlin extension: `String.shout`).
    fn signature_name(&self, _snapshot: &Snapshot, _found: &Found) -> Option<String> {
        None
    }

    /// Whether a call can name a class and mean its constructor (`Box(1)`).
    fn constructs_without_new(&self) -> bool {
        false
    }

    /// What hover shows of a Java library declaration a file of this
    /// language uses, where the server this language matches words it
    /// otherwise than jdtls does.
    fn java_hover(&self, _snapshot: &Snapshot, _found: &Found) -> Option<String> {
        None
    }

    /// What hover shows, in a Java file, of a declaration of this language,
    /// the declaration as the JVM has it. `written` is the name the Java
    /// file uses (`getRadius` for the property `radius`). `constructs` is
    /// true where the name is the type of a `new` expression: the hover is
    /// of the constructor it calls. `None` where the declaration is shown
    /// as this language writes it.
    fn hover_seen_from_java(
        &self,
        _snapshot: &Snapshot,
        _found: &Found<'_>,
        _written: &str,
        _constructs: bool,
    ) -> Option<String> {
        None
    }
}

/// A problem of the code the compiler reports.
pub struct Problem {
    pub at: crate::parser::Position,
    pub end: crate::parser::Position,
    pub code: &'static str,
    pub message: String,
    /// A warning where the compiler's problem is an error.
    pub warning: bool,
    /// Shown as unused code (the `Unnecessary` tag) where the client asks for tags.
    pub unnecessary: bool,
    /// The `data` of the diagnostic, where the server this language
    /// matches sends one (an inspection's quick fixes).
    pub data: Option<serde_json::Value>,
}

/// What a literal is, whatever the language calls it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Literal {
    Int,
    Long,
    Float,
    Double,
    Char,
    Boolean,
}

impl Literal {
    pub fn of(kind: &str, text: &str) -> Self {
        let text = text.trim();
        match kind {
            "character_literal" => Literal::Char,
            "true" | "false" => Literal::Boolean,
            "decimal_floating_point_literal" if text.ends_with(['f', 'F']) => Literal::Float,
            "decimal_floating_point_literal" => Literal::Double,
            _ if text.ends_with(['l', 'L']) => Literal::Long,
            _ => Literal::Int,
        }
    }
}

/// The features of a language.
pub fn features(language: Language) -> &'static dyn LanguageFeatures {
    match language {
        Language::Java => &java::Java,
        Language::Kotlin => &kotlin::Kotlin,
    }
}
