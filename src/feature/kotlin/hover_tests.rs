use super::*;
use crate::feature::semantic::FileView;
use crate::language::Language;
use std::sync::Arc;
use crate::parser::Position;
use tower_lsp::lsp_types::Url;

fn parameters(library: bool) -> Vec<String> {
    let tree = raw_tree("data class Left<out A>(val value: A, private var n: Int = 1)\n").unwrap();
    tree.walk()
        .into_iter()
        .filter(|node| node.kind == "class_parameter")
        .map(|node| class_parameter(node, library))
        .collect()
}

fn cast_of(source: &str) -> Option<String> {
    let tree = raw_tree(source).unwrap();
    let function = tree.walk().into_iter().find(|node| node.kind == "function_declaration")?;
    body_cast_type(function).map(type_text)
}

#[test]
fn a_function_written_as_a_cast_returns_the_type_written_after_the_as() {
    let source = "fun <L, R> B<E<L, R>>.isRight() =\n  assert { } as A.B<E.Right<R>>\n";
    assert_eq!(cast_of(source).as_deref(), Some("A.B<E.Right<R>>"));
    assert_eq!(cast_of("fun f() = g() as? Int\n"), None);
    assert_eq!(cast_of("fun f() = g()\n"), None);
}

#[test]
fn a_constructor_property_of_a_library_is_written_as_a_parameter() {
    assert_eq!(parameters(true), vec!["value: A", "n: Int = ..."]);
}

#[test]
fn a_constructor_property_of_a_project_keeps_its_binding() {
    assert_eq!(
        parameters(false),
        vec!["val value: A", "private var n: Int = ..."]
    );
}

fn type_parameters_of(source: &str) -> String {
    let tree = raw_tree(source).unwrap();
    let function = tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "function_declaration")
        .unwrap();
    type_parameters(function, true)
}

#[test]
fn a_type_parameter_with_the_default_bound_is_written_without_it() {
    // Kotlin spec, Type system, Type parameters: `F` is `F <: kotlin.Any?`.
    assert_eq!(type_parameters_of("fun <T : Any?> expectCatching() {}\n"), "<T>");
    assert_eq!(type_parameters_of("fun <T> expectCatching() {}\n"), "<T>");
}

#[test]
fn a_project_class_named_any_keeps_the_written_bound() {
    // A project `Any` is not kotlin.Any, so `Any?` is not the default there.
    let tree = raw_tree("fun <T : Any?> f() {}\n").unwrap();
    let function = tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "function_declaration")
        .unwrap();
    assert_eq!(type_parameters(function, false), "<T : Any?>");
}

#[test]
fn a_where_clause_with_the_default_bound_is_left_out() {
    let where_of = |source: &str| {
        let tree = raw_tree(source).unwrap();
        let function = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "function_declaration")
            .unwrap();
        where_clause(function, true)
    };
    assert_eq!(where_of("fun <T> f() where T : Any?\n"), "");
    assert_eq!(where_of("fun <T> f() where T : Any?, T : Foo\n"), " where T : Foo");
    assert_eq!(where_of("fun <T> f() where T : Foo\n"), " where T : Foo");
}

#[test]
fn a_type_parameter_with_another_bound_keeps_it() {
    // Kotlin spec, Declarations: `T : U` is a restriction. Only `Any?` is the default.
    assert_eq!(type_parameters_of("fun <T : Any> f() {}\n"), "<T : Any>");
    assert_eq!(
        type_parameters_of("fun <T : Comparable<T>> f() {}\n"),
        "<T : Comparable<T>>"
    );
    assert_eq!(type_parameters_of("fun <T : Foo?> f() {}\n"), "<T : Foo?>");
}

#[test]
fn a_library_member_is_written_without_override() {
    let mut modifiers = Modifiers {
        annotations: Vec::new(),
        words: vec!["override".to_owned(), "inline".to_owned()],
    };
    forget_override_of_library(&mut modifiers, false);
    assert_eq!(modifiers.words.len(), 2);
    forget_override_of_library(&mut modifiers, true);
    assert_eq!(modifiers.words, vec!["inline"]);
}
#[test]
fn a_fully_qualified_type_loses_every_package_word() {
    assert_eq!(
        without_packages("(T) -> java.math.BigDecimal"),
        "(T) -> BigDecimal"
    );
    assert_eq!(without_packages("Map<java.util.regex.Pattern, kotlin.Int>"), "Map<Pattern, Int>");
}

#[test]
fn a_comment_with_a_blank_line_inside_belongs_to_its_declaration() {
    let text = "/**\n * Returns it.\n\n * @param other the other.\n */\npublic fun CharSequence.common(other: CharSequence): String {\n    return \"\"\n}";
    let lines: Vec<&str> = text.lines().collect();
    let tree = raw_tree(text).unwrap();
    let function = tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "function_declaration")
        .unwrap();
    let snippet = Snippet::of(&lines, function).unwrap();
    assert_eq!(snippet.first_line, 0);
    assert!(snippet.declaration(function.child("name").unwrap().start).is_some());
}

fn project_file(path: &str, text: &str) -> FileView {
    FileView {
        uri: Url::parse(&format!("file:///demo/{path}")).expect("a url"),
        language: Language::Kotlin,
        text: Arc::new(text.to_owned()),
        tree: Arc::new(crate::parser::syntax(Language::Kotlin).tree(text)),
        library: false,
    }
}

/// The header that hover shows for the function `f` in the file at `entry`.
fn header_of_f(files: &[(&str, &str)], entry: &str) -> String {
    let (_, text) = files.iter().find(|(path, _)| *path == entry).expect("the entry");
    let (line, column) = text
        .lines()
        .enumerate()
        .find_map(|(line, text)| text.find("f()").map(|column| (line, column)))
        .expect("the function f");
    let snapshot = Snapshot::new(files.iter().map(|(path, text)| project_file(path, text)).collect());
    let uri = Url::parse(&format!("file:///demo/{entry}")).expect("a url");
    let found = snapshot
        .declaration_at(&uri, Position { line: line as u32, column: column as u32 })
        .expect("the declaration of f");
    hover_parts(&snapshot, &found).expect("the hover").0
}

#[test]
fn the_default_bound_is_left_out_when_any_is_kotlin_any() {
    // `Any` is `kotlin.Any` here, so `Any?` is the default bound.
    let header = header_of_f(
        &[("Main.kt", "package kotlin\n\nopen class Any\n\nfun <T : Any?> f() {}\n")],
        "Main.kt",
    );
    assert!(header.contains("<T>") && !header.contains("Any?"), "{header}");
}

#[test]
fn the_bound_is_kept_when_a_project_any_is_in_the_same_package() {
    let header = header_of_f(
        &[("Main.kt", "package demo\n\nclass Any\n\nfun <T : Any?> f() {}\n")],
        "Main.kt",
    );
    assert!(header.contains("<T : Any?>"), "{header}");
}

#[test]
fn the_bound_is_left_out_when_a_project_any_of_another_package_is_not_imported() {
    let header = header_of_f(
        &[
            ("Other.kt", "package other\n\nclass Any\n"),
            ("Main.kt", "package demo\n\nfun <T : Any?> f() {}\n"),
        ],
        "Main.kt",
    );
    assert!(header.contains("<T>") && !header.contains("Any?"), "{header}");
}

#[test]
fn the_bound_is_kept_when_a_project_any_of_another_package_is_imported() {
    let header = header_of_f(
        &[
            ("Other.kt", "package other\n\nclass Any\n"),
            ("Main.kt", "package demo\n\nimport other.Any\n\nfun <T : Any?> f() {}\n"),
        ],
        "Main.kt",
    );
    assert!(header.contains("<T : Any?>"), "{header}");
}

#[test]
fn hover_on_any_of_a_suspend_function_type_shows_kotlin_any() {
    // `suspend () -> Any?` is a suspending function type; the `Any` in it
    // names kotlin.Any, so hover shows that class.
    let source = "inline fun <reified E : Throwable> expectThrows(noinline action: suspend () -> Any?): Builder<E> = TODO()\n";
    let files = vec![
        project_file("Expect.kt", source),
        project_file("Any.kt", "package kotlin\n\npublic open class Any\n"),
    ];
    let snapshot = Snapshot::new(files);
    let uri = Url::parse("file:///demo/Expect.kt").expect("a url");
    let column = source.find("-> Any?").expect("the return type") + 3;
    let at = Position { line: 0, column: column as u32 };
    let hover = snapshot.hover_at(&uri, at).expect("the hover of Any");
    assert_eq!(hover.signature, "open class Any");
    assert_eq!(hover.found.name.text, "Any");
    let word = snapshot.identifier_in(&uri, at).expect("the word Any");
    assert_eq!((word.start, word.end), (at, Position { line: 0, column: column as u32 + 3 }));
}

/// The parameter types of the declaration that hover finds at the first
/// `File(this` of the file `entry`.
fn parameter_types_called_by_file(files: &[(&str, &str, Language)], entry: &str) -> Vec<String> {
    let (_, text, _) = files.iter().find(|(path, _, _)| *path == entry).expect("the entry");
    let (line, column) = text
        .lines()
        .enumerate()
        .find_map(|(line, text)| text.find("File(this").map(|column| (line, column)))
        .expect("the call of File");
    let views = files
        .iter()
        .map(|(path, text, language)| FileView {
            uri: Url::parse(&format!("file:///demo/{path}")).expect("a url"),
            language: *language,
            text: Arc::new(text.to_string()),
            tree: Arc::new(crate::parser::syntax(*language).tree(text)),
            library: *language == Language::Java,
        })
        .collect();
    let snapshot = Snapshot::new(views);
    let uri = Url::parse(&format!("file:///demo/{entry}")).expect("a url");
    let found = snapshot
        .declaration_at(&uri, Position { line: line as u32, column: column as u32 })
        .expect("the constructor that is called");
    let parameters = found.node.first("formal_parameters").expect("parameters");
    parameters
        .all("formal_parameter")
        .filter_map(|parameter| Some(parameter.child("type")?.text.clone()))
        .collect()
}

#[test]
fn a_call_of_a_java_constructor_picks_the_visible_overload_that_takes_the_arguments() {
    // Kotlin spec, Overload resolution: `this` is a `T : File`, so `File(File, String)`
    // is the applicable one. The private `File(String, int)` is not visible here.
    let java = "package java.io;\n\npublic class File {\n    private File(String pathname, int prefixLength) {}\n    public File(File parent, String child) {}\n}\n";
    let kotlin = "package demo\n\nimport java.io.File\n\nfun <T : File> T.child(name: String): File = File(this, name)\n";
    let types = parameter_types_called_by_file(
        &[
            ("java/io/File.java", java, Language::Java),
            ("Main.kt", kotlin, Language::Kotlin),
        ],
        "Main.kt",
    );
    assert_eq!(types, vec!["File".to_owned(), "String".to_owned()]);
}

/// The parameter types that hover finds for `File(this, name)` in a
/// `fun <T : bound> T.child` of a file that is in package `demo`.
fn parameter_types_of_call_for_bound(java: &str, bound: &str) -> Vec<String> {
    let kotlin = format!(
        "package demo\n\nimport java.io.File\n\nfun <T : {bound}> T.child(name: String): File = File(this, name)\n"
    );
    parameter_types_called_by_file(
        &[
            ("java/io/File.java", java, Language::Java),
            ("Main.kt", kotlin.as_str(), Language::Kotlin),
        ],
        "Main.kt",
    )
}

#[test]
fn a_call_of_public_java_constructors_picks_the_one_that_takes_the_bounded_argument() {
    // Kotlin spec, Overload resolution: `T : File` is a subtype of `File`, so only
    // `File(File, String)` is applicable to `File(this, name)`.
    let java = "package java.io;\n\npublic class File {\n    public File(String pathname, int prefixLength) {}\n    public File(File parent, String child) {}\n}\n";
    assert_eq!(parameter_types_of_call_for_bound(java, "File"), vec!["File".to_owned(), "String".to_owned()]);
}

#[test]
fn a_call_of_public_java_constructors_picks_the_one_that_takes_the_argument_for_a_nullable_bound() {
    // Kotlin spec, Subtyping for nullable types: a bound `File?` still fits a Java
    // parameter of type `File!`, so `File(File, String)` is the applicable one.
    let java = "package java.io;\n\npublic class File {\n    public File(String pathname, int prefixLength) {}\n    public File(File parent, String child) {}\n}\n";
    assert_eq!(parameter_types_of_call_for_bound(java, "File?"), vec!["File".to_owned(), "String".to_owned()]);
}

#[test]
fn a_private_constructor_that_fits_is_skipped_for_a_visible_one() {
    // Kotlin spec, Declaration visibility: a private constructor is not accessible
    // here. The compilers skip it when a visible applicable constructor exists.
    let java = "package java.io;\n\npublic class File {\n    private File(File parent, String child) {}\n    public File(File parent, Object child) {}\n}\n";
    assert_eq!(parameter_types_of_call_for_bound(java, "File"), vec!["File".to_owned(), "Object".to_owned()]);
}

#[test]
fn a_package_private_constructor_that_fits_is_skipped_for_a_visible_one() {
    // Kotlin spec, Declaration visibility: `demo` is not `java.io`, so the
    // package-private constructor is not accessible here.
    let java = "package java.io;\n\npublic class File {\n    File(File parent, String child) {}\n    public File(File parent, Object child) {}\n}\n";
    assert_eq!(parameter_types_of_call_for_bound(java, "File"), vec!["File".to_owned(), "Object".to_owned()]);
}

/// What hover shows of the `predicate` used in the body of `Core.f`.
fn parameter_usage_hover(provider: Option<&str>, parameter: &str) -> String {
    let mut files = Vec::new();
    let core = format!(
        "package demo\n\nclass Core : Provider {{\n    override fun f(predicate: {parameter}): Boolean = predicate != null\n}}\n"
    );
    let core = match provider {
        Some(_) => core,
        None => core.replacen("class Core : Provider", "class Core", 1).replacen("override fun", "fun", 1),
    };
    if let Some(text) = provider {
        files.push(project_file("Provider.kt", text));
    }
    files.push(project_file("Core.kt", &core));
    let snapshot = Snapshot::new(files);
    let uri = Url::parse("file:///demo/Core.kt").expect("a url");
    let line = core.lines().position(|text| text.contains("= predicate")).expect("the body");
    let column = core.lines().nth(line).and_then(|text| text.find("predicate !=")).expect("the use");
    let at = Position { line: line as u32, column: column as u32 };
    snapshot.hover_at(&uri, at).expect("the hover of the parameter").signature
}

#[test]
fn hover_on_a_nullable_function_type_parameter_shows_the_inherited_default() {
    let provider = "package demo\n\ninterface Provider {\n    fun f(predicate: ((Decl) -> Boolean)? = null): Boolean\n}\n";
    let header = parameter_usage_hover(Some(provider), "((Decl) -> Boolean)?");
    assert_eq!(header, "predicate: ((Decl) -> Boolean)? = ...", "{header}");
}

#[test]
fn hover_on_a_parameter_with_a_written_default_shows_the_default() {
    let header = parameter_usage_hover(None, "Int? = null");
    assert_eq!(header, "predicate: Int? = ...", "{header}");
}

#[test]
fn hover_on_a_parameter_without_a_default_shows_no_default() {
    let header = parameter_usage_hover(None, "Int?");
    assert_eq!(header, "predicate: Int?", "{header}");
}

#[test]
fn a_java_constructor_call_in_a_lambda_with_receiver_takes_the_receiver_as_this() {
    // Kotlin spec, `this` expressions: the receiver of a lambda with receiver is `this`.
    // `File(this, name)` is the `File(File, String)` overload.
    let java = "package java.io;\n\npublic class File {\n    public File(String parent, String child) {}\n    public File(File parent, String child) {}\n}\n";
    let builder = "package demo\n\ninterface Builder<T> {\n    fun <R> get(function: T.() -> R): Builder<R>\n    fun <R> get(description: String, function: T.() -> R): Builder<R>\n}\n";
    let kotlin = "package demo\n\nimport java.io.File\n\nfun <T : File> Builder<T>.childFile(name: String): Builder<File> = get(\"child $name\") { File(this, name) }\n";
    let types = parameter_types_called_by_file(
        &[("java/io/File.java", java, Language::Java), ("Builder.kt", builder, Language::Kotlin), ("Main.kt", kotlin, Language::Kotlin)],
        "Main.kt",
    );
    assert_eq!(types, vec!["File".to_owned(), "String".to_owned()]);
}

/// The header that hover shows for the name that follows `before` in `source`.
fn property_header_before(source: &str, before: &str) -> String {
    let (line, column) = source
        .lines()
        .enumerate()
        .find_map(|(line, text)| text.find(before).map(|column| (line, column + before.len())))
        .expect("the name after the text");
    let snapshot = Snapshot::new(vec![project_file("Main.kt", source)]);
    let uri = Url::parse("file:///demo/Main.kt").expect("a url");
    let found = snapshot
        .declaration_at(&uri, Position { line: line as u32, column: column as u32 })
        .expect("the declaration of the property");
    hover_parts(&snapshot, &found).expect("the hover").0
}

#[test]
fn a_property_with_an_explicit_getter_shows_the_getter_wherever_it_is() {
    // The Kotlin LSP lists the getter of a top level or class property
    // that is not `override`, as it does for an interface member.
    let top = property_header_before("package demo\n\nval a: Int\n    get() = 1\n", "val ");
    assert!(top.contains("\n    get()"), "{top}");
    let member = property_header_before(
        "package demo\n\nclass C {\n    val c: Int\n        get() = 1\n}\n",
        "val ",
    );
    assert!(member.contains("\n    get()"), "{member}");
    let extension = property_header_before(
        "package demo\n\nval String.b: Int\n    get() = 1\n",
        "val String.",
    );
    assert!(extension.contains("\n    get()"), "{extension}");
}

/// A snapshot of Java library files `(path, text)` and the method `name` of
/// the first one, as hover finds it.
fn library_method(files: &[(&str, &str)], name: &str, class_file: bool) -> (String, String) {
    let views = files
        .iter()
        .map(|(path, text)| FileView {
            uri: Url::parse(&format!("file:///lib/{path}")).expect("a url"),
            language: Language::Java,
            text: Arc::new(text.to_string()),
            tree: Arc::new(crate::parser::syntax(Language::Java).tree(text)),
            library: true,
        })
        .collect();
    let snapshot = Snapshot::new(views);
    let (path, text) = files[0];
    let (line, column) = text
        .lines()
        .enumerate()
        .find_map(|(line, text)| text.find(&format!(" {name}(")).map(|column| (line, column + 1)))
        .expect("the method");
    let uri = Url::parse(&format!("file:///lib/{path}")).expect("a url");
    let found = snapshot
        .declaration_at(&uri, Position { line: line as u32, column: column as u32 })
        .expect("the method declaration");
    let owner = snapshot.owner_of(&found).expect("the class");
    crate::feature::kotlin::java_method::annotated(&snapshot, &found, &owner, class_file).expect("the header")
}

const OTHER: &str = "package other;\n\npublic interface Element {\n}\n";

#[test]
fn a_method_of_a_decompiled_class_writes_a_type_of_another_package_in_full() {
    let own = "package a;\n\nimport other.Element;\n\npublic class Base {\n    public Element[] children(Base from, String s) { return null; }\n}\n";
    let (header, _) = library_method(&[("a/Base.java", own), ("other/Element.java", OTHER)], "children", true);
    assert_eq!(
        header,
        "public other.Element[] children(\n    Base from,\n    String s\n)"
    );
}

#[test]
fn a_java_library_constructor_header_shows_the_external_annotations_of_its_signature() {
    // IntelliJ's external annotations for `java.io.File File(File, String)`:
    // `@Contract(pure = true)` on the constructor, and `@NotNull` on `child`.
    let annotations = super::super::jdk_annotations::of_method(
        "java.io.File",
        "File",
        &["File".to_owned(), "String".to_owned()],
    )
    .expect("the annotations of the constructor");
    let header = super::super::java_constructor_hover::header(
        vec!["public".to_owned()],
        "File",
        &[
            ("File parent".to_owned(), annotations.parameters[0]),
            ("String child".to_owned(), annotations.parameters[1]),
        ],
        &annotations.declaration,
    );
    assert_eq!(
        header,
        "@Contract(pure = true) \npublic File(\n    File parent,\n    @NotNull String child\n)"
    );
}

#[test]
fn a_method_of_a_class_with_sources_keeps_the_types_as_written() {
    let own = "package a;\n\nimport other.Element;\n\npublic class Base {\n    public Element[] children(String s) { return null; }\n}\n";
    let (header, _) = library_method(&[("a/Base.java", own), ("other/Element.java", OTHER)], "children", false);
    assert_eq!(header, "public Element[] children(\n    String s\n)");
}

#[test]
fn an_interface_method_of_a_decompiled_class_is_public_and_abstract() {
    // JLS 9.4: a method of an interface with no body is implicitly public and abstract.
    let own = "package a;\n\npublic interface Base {\n    @NotNull\n    String name();\n    default int size() { return 1; }\n}\n";
    let files = [("a/Base.java", own)];
    let (header, _) = library_method(&files, "name", true);
    assert_eq!(header, "@NotNull \npublic abstract String name()");
    let (header, _) = library_method(&files, "size", true);
    assert!(!header.contains("abstract"), "{header}");
    let (header, _) = library_method(&files, "name", false);
    assert!(!header.contains("abstract"), "{header}");
}

#[test]
fn a_method_of_a_decompiled_class_has_the_specified_by_of_its_interface() {
    let files = [
        ("a/Base.java", "package a;\n\npublic abstract class Base implements other.Element {\n    public abstract String name();\n}\n"),
        ("other/Element.java", "package other;\n\npublic interface Element {\n    String name();\n}\n"),
    ];
    let views = files
        .iter()
        .map(|(path, text)| FileView {
            uri: Url::parse(&format!("file:///lib/{path}")).expect("a url"),
            language: Language::Java,
            text: Arc::new(text.to_string()),
            tree: Arc::new(crate::parser::syntax(Language::Java).tree(text)),
            library: true,
        })
        .collect();
    let snapshot = Snapshot::new(views);
    let uri = Url::parse("file:///lib/a/Base.java").expect("a url");
    let found = snapshot
        .declaration_at(&uri, Position { line: 3, column: 28 })
        .expect("the method");
    let section = crate::feature::kotlin::java_method::specified_section(&snapshot, "", &found);
    assert!(section.contains("Specified by"), "{section:?}");
}

#[test]
fn a_java_constructor_header_without_annotations_keeps_one_parameter_to_a_line() {
    let parameters = [("int x".to_owned(), None), ("int y".to_owned(), None)];
    assert_eq!(
        super::super::java_constructor_hover::header(
            vec!["public".to_owned()],
            "Point",
            &parameters,
            &["@Contract(pure = true)".to_owned()],
        ),
        "@Contract(pure = true) \npublic Point(\n    int x,\n    int y\n)"
    );
    assert_eq!(
        super::super::java_constructor_hover::header(vec!["public".to_owned()], "Point", &[], &[]),
        "public Point()"
    );
}

#[test]
fn a_fully_qualified_kotlin_internal_annotation_on_a_type_is_not_written_in_a_signature() {
    // The Kotlin LSP writes `List<R>` for the stdlib's
    // `List<@kotlin.internal.NoInfer R>` (benchmark, konsist, filterIsInstance).
    let internal = property_header_before(
        "package demo\n\nfun <R> Array<*>.filterIsInstance(): List<@kotlin.internal.NoInfer R> = TODO()\n",
        "Array<*>.",
    );
    assert_eq!(internal, "fun <R> Array<*>.filterIsInstance(): List<R>");
    let exact = property_header_before(
        "package demo\n\nfun <R> Array<*>.pick(): List<@kotlin.internal.Exact R> = TODO()\n",
        "Array<*>.",
    );
    assert_eq!(exact, "fun <R> Array<*>.pick(): List<R>");
}

#[test]
fn a_user_annotation_on_a_type_argument_is_written_in_a_signature() {
    let user = property_header_before(
        "package demo\n\nannotation class Tag\n\nfun <R> Array<*>.pick(x: List<@Tag\n    R>): List<@Tag R> = TODO()\n",
        "Array<*>.",
    );
    assert_eq!(user, "fun <R> Array<*>.pick(x: List<@Tag R>): List<@Tag R>");
}

#[test]
fn a_bare_internal_looking_annotation_on_a_type_argument_is_written_in_a_signature() {
    // A bare `@NoInfer` may or may not be `kotlin.internal` (an import decides
    // it, and `type_text` has no imports), so it stays as written.
    let bare = property_header_before(
        "package demo\n\nfun <R> Array<*>.pick(): List<@NoInfer R> = TODO()\n",
        "Array<*>.",
    );
    assert_eq!(bare, "fun <R> Array<*>.pick(): List<@NoInfer R>");
}

#[test]
fn an_annotation_on_a_parameter_is_not_part_of_its_text() {
    let source = "fun <A> A.run(@BuilderInference block: A.() -> Unit, vararg @Foo rest: Int) {}\n";
    let tree = raw_tree(source).unwrap();
    let parameters = tree.walk().into_iter().find(|node| node.kind == "function_value_parameters").unwrap();
    assert_eq!(
        parameter_list_with(parameters, false),
        "block: A.() -> Unit, vararg rest: Int"
    );
}

#[test]
fn a_jdk_method_shows_above_the_listed_nullness_of_the_method_it_overrides() {
    // The external annotations list only `@Contract` for `String.codePoints()`,
    // and `@NotNull` for the `CharSequence.codePoints()` it implements.
    let string = "package java.lang;\n\npublic final class String implements CharSequence {\n    public IntStream codePoints() { return null; }\n}\n";
    let sequence = "package java.lang;\n\npublic interface CharSequence {\n    default IntStream codePoints() { return null; }\n}\n";
    let files = [("java.base/java/lang/String.java", string), ("java.base/java/lang/CharSequence.java", sequence)];
    let (header, kotlin) = library_method(&files, "codePoints", false);
    assert_eq!(
        header,
        "@Contract(value = \"->new\", pure = true) \n@NotNull \npublic IntStream codePoints()"
    );
    assert!(!kotlin.ends_with('!'), "{kotlin}");
}
