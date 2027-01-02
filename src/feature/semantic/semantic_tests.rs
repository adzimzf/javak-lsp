mod library_search_tests {
    use crate::feature::semantic::{decoded_unicode_escapes, labels_case, writes_word};

    #[test]
    fn a_library_integer_constant_is_decimal() {
        assert_eq!(
            crate::feature::semantic::decimal_integer("0x00000100", "int").as_deref(),
            Some("256")
        );
        assert_eq!(
            crate::feature::semantic::decimal_integer("0xFFFFFFFF", "int").as_deref(),
            Some("-1")
        );
        assert_eq!(
            crate::feature::semantic::decimal_integer("1_000L", "long").as_deref(),
            Some("1000")
        );
        assert_eq!(
            crate::feature::semantic::decimal_integer("-0b11", "int").as_deref(),
            Some("-3")
        );
        assert_eq!(
            crate::feature::semantic::decimal_integer("1 << 3", "int"),
            None
        );
    }

    #[test]
    fn a_unicode_escape_of_a_constant_is_the_character() {
        assert_eq!(decoded_unicode_escapes("'\\uFFFD'"), "'\u{fffd}'");
        assert_eq!(decoded_unicode_escapes("\"\\uuu0041b\""), "\"Ab\"");
        assert_eq!(
            decoded_unicode_escapes("\"\\uD83D\\uDE00\""),
            "\"\u{1F600}\""
        );
        // Escaped backslash, a lone surrogate, other escapes and plain text.
        assert_eq!(decoded_unicode_escapes("\"\\\\u0041\""), "\"\\\\u0041\"");
        assert_eq!(decoded_unicode_escapes("'\\uD83D'"), "'\\uD83D'");
        assert_eq!(decoded_unicode_escapes("'\\n' + 1"), "'\\n' + 1");
        assert_eq!(decoded_unicode_escapes("\"\\u00zz\""), "\"\\u00zz\"");
    }

    #[test]
    fn a_case_label_names_its_constant() {
        assert!(labels_case("switch (p) {\n  case RUNTIME:\n}", "RUNTIME"));
        assert!(!labels_case("switch (p) { case RUNTIME_ONLY: }", "RUNTIME"));
        assert!(!labels_case("String showcase RUNTIME;", "RUNTIME"));
        assert!(!labels_case("int caseRUNTIME;", "RUNTIME"));
    }

    #[test]
    fn a_word_is_written_whole() {
        assert!(writes_word(
            "import org.springframework.http.HttpStatus;",
            "HttpStatus"
        ));
        assert!(!writes_word("HttpStatusCode code;", "HttpStatus"));
    }
}

mod hover_type_arguments {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    fn hover(source: &str, line: u32, column: u32) -> String {
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Holder.java").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Java);
        let snapshot = indexer.snapshot();
        snapshot
            .hover_at(&uri, Position { line, column })
            .map(|hover| hover.signature)
            .unwrap_or_default()
    }

    /// jdtls writes `Box<Item>` for a `Box<Holder.Item>`.
    #[test]
    fn a_nested_type_argument_is_named_by_its_simple_name() {
        let source = "class Holder {\n  class Item {}\n  class Box<T> {}\n  void m() {\n    Box<Holder.Item> b = null;\n  }\n}\n";
        assert_eq!(hover(source, 4, 5), "Holder.Box<Item>");
    }

    #[test]
    fn a_constructor_hover_lists_what_it_throws() {
        let source = "class Holder {\n  Holder(int n) throws java.io.IOException, IllegalStateException {}\n  void m() throws Exception { new Holder(1); }\n}\n";
        assert_eq!(
            hover(source, 2, 38),
            "Holder.Holder(int n) throws java.io.IOException, IllegalStateException"
        );
    }

    #[test]
    fn a_qualified_bound_of_a_type_parameter_is_its_simple_name() {
        let source = "class Holder {\n  <T extends java.lang.Number & java.lang.Comparable<T>> T m(T t) { return t; }\n  void n() { m(1); }\n}\n";
        assert_eq!(
            hover(source, 1, 59),
            "<T extends Number & Comparable<T>> T Holder.m(T t)"
        );
    }

    /// Where a generic method is called, jdtls shows the type arguments the
    /// call binds in place of its type parameters, a primitive boxed.
    #[test]
    fn a_call_shows_the_type_arguments_it_binds() {
        let source = "class Holder {\n  <T extends java.lang.Number & java.lang.Comparable<T>> T m(T t) { return t; }\n  <T> T get(String key, Class<T> type) { return null; }\n  <T> java.util.List<T> one(T o) { return null; }\n  void n(String s) {\n    m(1);\n    get(s, String.class);\n    one(s);\n    this.<Integer>one(null);\n  }\n}\n";
        assert_eq!(hover(source, 5, 4), "<Integer> Integer Holder.m(Integer t)");
        assert_eq!(
            hover(source, 6, 5),
            "<String> String Holder.get(String key, Class<String> type)"
        );
        assert_eq!(
            hover(source, 7, 5),
            "<String> List<String> Holder.one(String o)"
        );
        assert_eq!(
            hover(source, 8, 20),
            "<Integer> List<Integer> Holder.one(Integer o)"
        );
    }

    /// A comment is read at the Java level of its project: below 18 a
    /// snippet is text.
    #[test]
    fn a_snippet_is_text_below_java_18() {
        let source = "class Holder {\n  /**\n   * Runs {@snippet :\n   * go();\n   * }\n   * @throws Error if bad\n   */\n  void run() throws Error {}\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Holder.java").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Java);
        let snapshot = indexer.snapshot();
        let documentation = |level: Option<u32>| {
            snapshot
                .hover_at_with(&uri, Position { line: 7, column: 8 }, &|_| level)
                .and_then(|hover| hover.documentation)
                .unwrap_or_default()
        };
        assert!(
            documentation(Some(8)).starts_with("Runs {@snippet : go();"),
            "{}",
            documentation(Some(8))
        );
        assert!(
            documentation(Some(8)).contains("  * Error if bad\n  * **Error**"),
            "{}",
            documentation(Some(8))
        );
        assert!(!documentation(Some(18)).contains("{@snippet"));
        assert!(!documentation(None).contains("{@snippet"));
    }

    /// At its declaration a generic method shows its type parameters.
    #[test]
    fn the_declaration_shows_its_type_parameters() {
        let source = "class Holder {\n  <T> java.util.List<T> one(T o) { return null; }\n  void n(String s) {\n    one(s);\n  }\n}\n";
        assert_eq!(hover(source, 1, 25), "<T> List<T> Holder.one(T o)");
    }

    #[test]
    fn nested_arguments_and_wildcards_keep_their_form() {
        let source = "class Holder {\n  class Box<T, U> {}\n  void m() {\n    Box<Holder.Box<String, Integer>, ? extends Number> b = null;\n  }\n}\n";
        assert_eq!(
            hover(source, 3, 5),
            "Holder.Box<Box<String, Integer>, ? extends Number>"
        );
    }
}

mod definition_of_a_nested_enum_constant {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// `Syntax.html` names the enum constant, not the `html()` method of the
    /// class that imports `Syntax`.
    #[test]
    fn an_imported_nested_enum_constant_is_not_a_method_of_the_same_name() {
        let document = "package org.demo;\npublic class Document {\n  public static class OutputSettings {\n    public enum Syntax {html, xml}\n  }\n}\n";
        let attribute = "package org.demo;\nimport org.demo.Document.OutputSettings.Syntax;\npublic class Attribute {\n  public String html() { return \"\"; }\n  boolean m(Syntax syntax) {\n    return syntax == Syntax.html;\n  }\n}\n";
        let indexer = Indexer::new();
        let document_uri = Url::parse("file:///work/org/demo/Document.java").unwrap();
        let attribute_uri = Url::parse("file:///work/org/demo/Attribute.java").unwrap();
        indexer.open(document_uri.clone(), document.to_owned(), Language::Java);
        indexer.open(attribute_uri.clone(), attribute.to_owned(), Language::Java);
        let snapshot = indexer.snapshot();
        let found = snapshot
            .declaration_at(
                &attribute_uri,
                Position {
                    line: 5,
                    column: 29,
                },
            )
            .expect("a declaration");
        assert_eq!(found.file.uri, document_uri);
        assert_eq!(found.name.start.line, 3);
    }
}

mod contract_smart_casts {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    const EITHER: &str = "package demo

sealed class Either<out A, out B> {
    fun isLeft(): Boolean {
        contract {
            returns(true) implies (this@Either is Left<A>)
            returns(false) implies (this@Either is Right<B>)
        }
        return this is Left<A>
    }
    fun isRight(): Boolean {
        contract {
            returns(true) implies (this@Either is Right<B>)
            returns(false) implies (this@Either is Left<A>)
        }
        return this is Right<B>
    }
}
class Left<out A>(val value: A) : Either<A, Nothing>()
class Right<out B>(val value: B) : Either<Nothing, B>()
";

    /// The type the receiver of the `.` before the `$` has, with the
    /// `$` removed from `body`.
    fn receiver_type(body: &str) -> String {
        let at = body.find('$').unwrap();
        let before = &body[..at];
        let line = before.matches('\n').count() as u32;
        let column = (before.len() - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
        let source = format!("{EITHER}\n{}{}", before, &body[at + 1..]);
        let line = line + EITHER.matches('\n').count() as u32 + 1;
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source, Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let site =
            crate::feature::completion::member_site(&snapshot, file, Position { line, column })
                .expect("a member site");
        site.receiver.name
    }

    #[test]
    fn a_true_call_narrows_in_the_if_branch() {
        let body =
            "fun run(e: Either<String, Int>) {\n    if (e.isLeft()) {\n        e.$\n    }\n}\n";
        assert_eq!(receiver_type(body), "Left");
        let body =
            "fun run(e: Either<String, Int>) {\n    if (e.isRight()) {\n        e.$\n    }\n}\n";
        assert_eq!(receiver_type(body), "Right");
    }

    #[test]
    fn a_true_call_narrows_right_of_and() {
        let body = "fun run(e: Either<String, Int>) = e.isRight() && e.$\n";
        assert_eq!(receiver_type(body), "Right");
    }

    #[test]
    fn earlier_false_calls_narrow_a_later_when_entry() {
        let condition = "fun run(e: Either<String, Int>) {\n    when {\n        e.isRight() -> 1\n        e.$\n    }\n}\n";
        assert_eq!(receiver_type(condition), "Left");
        let body = "fun run(e: Either<String, Int>) {\n    when {\n        e.isRight() -> 1\n        else -> e.$\n    }\n}\n";
        assert_eq!(receiver_type(body), "Left");
    }

    #[test]
    fn a_call_without_a_contract_narrows_nothing() {
        let body = "fun run(e: Either<String, Int>) {\n    if (e.hashCode() == 1) {\n        e.$\n    }\n}\n";
        assert_eq!(receiver_type(body), "Either");
    }
}

mod implicit_receiver_bound {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// An extension of a JDK class called on the implicit receiver `T` of
    /// `T.() -> R`, where `T : File`, is found through the bound.
    #[test]
    fn an_extension_of_the_bound_is_called_on_the_implicit_receiver() {
        let source = "package demo\n\nimport java.io.File\n\nfun File.slurp(): String = \"\"\n\nclass Builder<T> {\n    fun <R> get(function: T.() -> R): R? = null\n}\n\nfun <T : File> Builder<T>.text(): String? =\n    get { slurp() }\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let found = snapshot
            .definition_at(&uri, Position { line: 11, column: 11 })
            .expect("slurp resolves");
        assert_eq!(found.name.text, "slurp");
        assert_eq!(found.node.start.line, 4);
    }
}

#[cfg(test)]
mod vararg_overloads {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The line of the declaration hover and definition pick for the call
    /// of `pick` on the last line of `source`.
    fn declared_line(name: &str, declarations: &str, call: &str) -> u32 {
        let indexer = Indexer::new();
        let uri = Url::parse(&format!("file:///work/{name}")).unwrap();
        let source = format!("{declarations}{call}\n");
        indexer.open(uri.clone(), source.clone(), Language::of_path(name).unwrap());
        let at = Position {
            line: source.lines().count() as u32 - 1,
            column: call.find("pick(").unwrap() as u32,
        };
        let snapshot = indexer.snapshot();
        let found = snapshot.declaration_at(&uri, at).unwrap();
        let hover = snapshot.hover_at(&uri, at).unwrap();
        assert_eq!(hover.found.name.start, found.name.start);
        found.name.start.line
    }

    #[test]
    fn a_kotlin_call_picks_by_argument_count_and_applicability() {
        let declarations = "class Layer\n\
            fun <T : Any> pick(element: T?): List<T> = TODO()\n\
            fun <T : Any> pick(vararg elements: T?): List<T> = TODO()\n";
        let pick = |call: &str| declared_line("Pick.kt", declarations, call);
        assert_eq!(pick("fun two(a: Layer, b: Layer) = pick(a, b)"), 2);
        assert_eq!(pick("fun three(a: Layer) = pick(a, null, a)"), 2);
        assert_eq!(pick("fun none(): List<Layer> = pick()"), 2);
        assert_eq!(pick("fun one(a: Layer) = pick(a)"), 1);
        assert_eq!(pick("fun spread(a: Array<Layer>) = pick(*a)"), 2);
    }

    /// JLS 8.4.1: a modifier or an annotation is not the type of `T... x`.
    #[test]
    fn a_modified_varargs_parameter_keeps_its_type() {
        for (written, expected) in [
            ("String... x", "String"),
            ("final String... x", "String"),
            ("final int... x", "int"),
            ("@SuppressWarnings(\"unused\") String... x", "String"),
            ("@SuppressWarnings(\"unused\") final String... x", "String"),
            ("final java.lang.String... x", "String"),
            ("final java.util.List<String>... x", "List<String>"),
            ("final String[]... x", "String[]"),
        ] {
            let source = format!("class C {{ void m({written}) {{}} }}");
            let java = crate::language::Language::of_path("C.java").unwrap();
            let tree = crate::parser::syntax(java).tree(&source);
            let method = tree
                .walk()
                .into_iter()
                .find(|node| node.kind == "method_declaration")
                .unwrap();
            let parameters = crate::feature::semantic::parameters(method, &Default::default());
            assert_eq!(parameters[0].written, expected, "{written}");
            assert!(parameters[0].spread);
        }
    }

    /// JLS 15.12.2: variable arity is only the third phase.
    #[test]
    fn a_java_call_of_one_argument_needs_no_varargs() {
        let declarations = "class Pick {\n\
            static <E> void pick(E... elements) {}\n\
            static <E> void pick(E element) {}\n";
        let pick = |call: &str| declared_line("Pick.java", declarations, call);
        assert_eq!(pick("  void one() { pick(\"a\"); } }"), 2);
        assert_eq!(pick("  void two() { pick(\"a\", \"b\"); } }"), 1);
    }

    /// Kotlin spec, Function declaration: a `vararg` that is not last takes
    /// the arguments from its position on. The parameters after it take a
    /// name, a default value or the trailing lambda. Both declaration orders.
    #[test]
    fn a_kotlin_vararg_that_is_not_last_takes_the_rest_by_position() {
        let vararg = "fun pick(name: String, vararg names: String, flag: Boolean = false) {}\n";
        let collection = "fun pick(names: Collection<String>) {}\n";
        let calls = [
            ("pick(\"a\")", true),
            ("pick(\"a\", \"b\")", true),
            ("pick(\"a\", flag = true)", true),
            ("pick(\"a\", \"b\", flag = true)", true),
            ("pick(name = \"a\")", true),
            ("pick(\"a\", *arrayOf(\"b\"))", true),
            ("pick(listOf(\"a\"))", false),
            ("pick(names = listOf(\"a\"))", false),
        ];
        for (declarations, vararg_line, collection_line) in [
            (format!("{vararg}{collection}"), 0, 1),
            (format!("{collection}{vararg}"), 1, 0),
        ] {
            for (call, vararg_wins) in calls {
                let source_call = format!("fun run_it() {{ {call} }}");
                let line = declared_line("Pick.kt", &declarations, &source_call);
                let expected = if vararg_wins { vararg_line } else { collection_line };
                assert_eq!(line, expected, "{call} with {declarations}");
            }
        }
    }
}

#[cfg(test)]
mod overridden_java_getter {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The file and line of the definition of `body` in `value.body`, where
    /// `value` is of type `written`.
    fn declared(written: &str) -> (String, u32) {
        let indexer = Indexer::new();
        let open = |name: &str, source: String| {
            let uri = Url::parse(&format!("file:///work/demo/{name}")).unwrap();
            indexer.open(uri.clone(), source, Language::of_path(name).unwrap());
            uri
        };
        let base = "package demo;\npublic interface Base {\n    String getBody();\n}\n";
        open("Base.java", base.to_owned());
        let middle = "package demo\ninterface Plain : Base\nopen class Own : Base {\n    override fun getBody(): String = \"\"\n}\n";
        open("Own.kt", middle.to_owned());
        let child = "package demo;\npublic class Child extends Own {\n    public String getBody() { return \"\"; }\n}\n";
        open("Child.java", child.to_owned());
        let lower = "package demo\nclass Below : Own()\nclass Diamond : Own(), Plain\nclass Unrelated { fun getBody(): String = \"\" }\n";
        open("Below.kt", lower.to_owned());
        let line = format!("fun read(value: {written}) = value.body");
        let column = line.len() as u32 - 2;
        let uri = open("Main.kt", format!("package demo\n{line}\n"));
        let snapshot = indexer.snapshot();
        snapshot
            .definition_at(&uri, Position { line: 1, column })
            .map(|found| {
                let file = found.file.uri.path().rsplit('/').next().unwrap();
                (file.to_owned(), found.name.start.line)
            })
            .unwrap_or_default()
    }

    #[test]
    fn a_property_read_goes_to_the_most_derived_override() {
        assert_eq!(declared("Base"), ("Base.java".to_owned(), 2));
        assert_eq!(declared("Plain"), ("Base.java".to_owned(), 2));
        assert_eq!(declared("Own"), ("Own.kt".to_owned(), 3));
        assert_eq!(declared("Below"), ("Own.kt".to_owned(), 3));
        assert_eq!(declared("Diamond"), ("Own.kt".to_owned(), 3));
        assert_eq!(declared("Child"), ("Child.java".to_owned(), 2));
        // No Java getter, so no property.
        assert_eq!(declared("Unrelated"), (String::new(), 0));
    }
}

#[cfg(test)]
mod java_getter_on_a_catch_parameter {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The file of the definition of the name at `$` in `kotlin`, with the
    /// Java files `java` (name, source) opened first. `None` when none is found.
    fn definition(java: &[(&str, &str)], kotlin: &str) -> Option<String> {
        let indexer = Indexer::new();
        let open = |name: &str, source: String| {
            let uri = Url::parse(&format!("file:///work/demo/{name}")).unwrap();
            indexer.open(uri.clone(), source, Language::of_path(name).unwrap());
            uri
        };
        for (name, source) in java {
            open(name, (*source).to_owned());
        }
        let at = kotlin.find('$').unwrap();
        let before = &kotlin[..at];
        let line = before.matches('\n').count() as u32;
        let column = (before.len() - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
        let uri = open("Main.kt", kotlin.replacen('$', "", 1));
        indexer
            .snapshot()
            .definition_at(&uri, Position { line, column })
            .map(|found| found.file.uri.path().rsplit('/').next().unwrap().to_owned())
    }

    const FAILURE: &str = "package demo;\nclass Failure extends RuntimeException {\n    public String getBody() {\n        return \"\";\n    }\n}\n";

    #[test]
    fn a_getter_is_read_as_a_property_of_a_catch_parameter() {
        let kotlin = "package demo\n\nfun run() {}\n\nfun f() {\n    try {\n        run()\n    } catch (ex: Failure) {\n        val s = ex.bo$dy\n    }\n}\n";
        assert_eq!(definition(&[("Failure.java", FAILURE)], kotlin).as_deref(), Some("Failure.java"));
    }

    #[test]
    fn a_boolean_is_getter_is_read_as_a_property_of_a_catch_parameter() {
        let java = "package demo;\nclass Failure extends RuntimeException {\n    public boolean isOpen() { return true; }\n}\n";
        let kotlin = "package demo\n\nfun run() {}\n\nfun f() {\n    try {\n        run()\n    } catch (ex: Failure) {\n        val s = ex.isOp$en\n    }\n}\n";
        assert_eq!(definition(&[("Failure.java", java)], kotlin).as_deref(), Some("Failure.java"));
    }

    #[test]
    fn an_inherited_getter_is_read_as_a_property_of_a_catch_parameter() {
        let base = "package demo;\npublic class Base extends RuntimeException {\n    public String getBody() { return \"\"; }\n}\n";
        let java = "package demo;\nclass Failure extends Base {\n}\n";
        let kotlin = "package demo\n\nfun run() {}\n\nfun f() {\n    try {\n        run()\n    } catch (ex: Failure) {\n        val s = ex.bo$dy\n    }\n}\n";
        assert_eq!(definition(&[("Base.java", base), ("Failure.java", java)], kotlin).as_deref(), Some("Base.java"));
    }

    #[test]
    fn a_getter_of_a_nested_class_catch_is_read_in_each_catch_block() {
        let outer = "package demo;\npublic class Outer extends RuntimeException {\n    public String getBody() { return \"\"; }\n    public static class NotFound extends Outer {}\n}\n";
        let kotlin = "package demo\n\nfun run() {}\n\nfun fetch() {\n    try {\n        run()\n    } catch (ex: Outer.NotFound) {\n        val s = ex.bo$dy\n    } catch (ex: Outer) {\n        val t = ex.body\n    }\n}\n";
        assert_eq!(definition(&[("Outer.java", outer)], kotlin).as_deref(), Some("Outer.java"));
        let kotlin = "package demo\n\nfun run() {}\n\nfun fetch() {\n    try {\n        run()\n    } catch (ex: Outer.NotFound) {\n        val s = ex.body\n    } catch (ex: Outer) {\n        val t = ex.bo$dy\n    }\n}\n";
        assert_eq!(definition(&[("Outer.java", outer)], kotlin).as_deref(), Some("Outer.java"));
    }

    #[test]
    fn a_getter_with_parameters_is_not_a_property_of_a_catch_parameter() {
        let java = "package demo;\nclass Failure extends RuntimeException {\n    public String getBody(int n) { return \"\"; }\n}\n";
        let kotlin = "package demo\n\nfun run() {}\n\nfun f() {\n    try {\n        run()\n    } catch (ex: Failure) {\n        val s = ex.bo$dy\n    }\n}\n";
        assert_eq!(definition(&[("Failure.java", java)], kotlin), None);
    }

    #[test]
    fn a_getter_is_read_in_a_try_expression_and_with_a_finally() {
        let kotlin = "package demo\n\nfun run() {}\n\nfun f() {\n    val s = try {\n        run()\n        \"\"\n    } catch (ex: Failure) {\n        ex.bo$dy\n    }\n}\n";
        assert_eq!(definition(&[("Failure.java", FAILURE)], kotlin).as_deref(), Some("Failure.java"));
        let kotlin = "package demo\n\nfun run() {}\n\nfun f() {\n    try {\n        run()\n    } catch (ex: Failure) {\n        val s = ex.bo$dy\n    } finally {\n        run()\n    }\n}\n";
        assert_eq!(definition(&[("Failure.java", FAILURE)], kotlin).as_deref(), Some("Failure.java"));
    }
}

mod expected_type_tests {
    use crate::feature::semantic::{FileView, Snapshot, path_to};
    use crate::language::Language;

    fn wanted(statement: &str) -> Option<String> {
        let text = format!("class A {{\n void a(boolean ok) {{\n  {statement};\n }}\n}}\n");
        let file = FileView {
            uri: tower_lsp::lsp_types::Url::parse("file:///demo/A.java").expect("a url"),
            language: Language::Java,
            text: std::sync::Arc::new(text.clone()),
            tree: std::sync::Arc::new(crate::parser::syntax(Language::Java).tree(&text)),
            library: false,
        };
        let snapshot = Snapshot::new(vec![file.clone()]);
        let offset = text.find("m()").expect("the call");
        let line = text[..offset].matches('\n').count() as u32;
        let column = (offset - text[..offset].rfind('\n').map_or(0, |at| at + 1)) as u32;
        let path = path_to(&file.tree, crate::parser::Position { line, column });
        let call = path.iter().rev().find(|node| node.kind == "method_invocation")?;
        snapshot
            .expected_type_of(call, &file)
            .map(|wanted| wanted.written())
    }

    #[test]
    fn an_operand_of_a_conditional_and_or_is_a_boolean() {
        for statement in [
            "Object o = ok && T.m()",
            "int n = ok || (T.m())",
            "if (ok && (ok || T.m())) {}",
            "while ((ok || T.m()) && ok) {}",
        ] {
            assert_eq!(wanted(statement).as_deref(), Some("boolean"), "{statement}");
        }
        assert_ne!(wanted("int n = 1 + T.m()").as_deref(), Some("boolean"));
    }

    #[test]
    fn an_operand_of_an_equality_is_not_wanted_as_the_returned_type() {
        for statement in [
            "return ok && T.m() != null ? 1 : 2",
            "return ok && null == (T.m()) ? 1 : 2",
            "return T.m().length() == 0",
        ] {
            assert_eq!(wanted(statement), None, "{statement}");
        }
        assert_eq!(wanted("return ok ? T.m() : 2").as_deref(), Some("void"));
    }
}

#[cfg(test)]
mod inapplicable_extensions {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// An extension that the file cannot see is no answer: a `private` one
    /// of another file, and one of a package that is not imported.
    #[test]
    fn a_hidden_extension_is_not_a_candidate() {
        let indexer = Indexer::new();
        let open = |name: &str, source: &str| {
            let uri = Url::parse(&format!("file:///demo/{name}")).unwrap();
            indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
            uri
        };
        open(
            "Other.kt",
            "package demo\n\nprivate val Int.size: Int get() = 1\ninternal val Long.size: Int get() = 2\n",
        );
        open("Far.kt", "package far\n\nval Byte.size: Int get() = 3\n");
        let uri = open("Main.kt", "package demo\n\nclass Task\n\nfun run(t: Task) = t.size\n");
        let snapshot = indexer.snapshot();
        let found = snapshot.inapplicable_extensions_at(&uri, Position { line: 4, column: 21 });
        let lines: Vec<u32> = found.iter().map(|found| found.name.start.line).collect();
        assert_eq!(lines, [3]);
    }
}

mod nested_builder_of_another_package {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    const API: &str = "package demo.api\n\ninterface Assertion {\n    interface Builder<T> {\n        val subject: T\n        val prop: Builder<T>\n        fun self(): Builder<T>\n        fun dotted(): Assertion.Builder<T>\n        fun listed(): Pair2<Builder<T>>\n        fun scope(block: Builder<T>.() -> Unit): Unit\n        fun param(block: (Builder<T>) -> Unit): Unit\n        fun mark(): Unit\n    }\n}\nclass Pair2<A> { fun first(): A = TODO() }\n";
    const LOCALE: &str = "package aaa.other\n\nclass Locale {\n    class Builder { }\n}\n";
    /// The `mark()` of `API` is on line 11.
    const MARK_LINE: u32 = 11;

    /// The file and line of the definition found at `needle` on `line` of
    /// `body`, a file of `demo.ext` that imports only `demo.api.Assertion`.
    fn found_mark(body: &str, line: u32, needle: &str, competing_first: bool) -> Option<(String, u32)> {
        let indexer = Indexer::new();
        let open = |path: &str, source: &str| {
            let uri = Url::parse(&format!("file:///demo/{path}")).unwrap();
            indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
            uri
        };
        let (uri, _) = if competing_first {
            open("aaa/Locale.kt", LOCALE);
            let api_uri = open("api/Assertion.kt", API);
            (open("ext/Ext.kt", body), api_uri)
        } else {
            let api_uri = open("api/Assertion.kt", API);
            open("aaa/Locale.kt", LOCALE);
            (open("ext/Ext.kt", body), api_uri)
        };
        let text = body.lines().nth(line as usize)?;
        let column = text.find(needle)? as u32 + 1;
        let snapshot = indexer.snapshot();
        snapshot
            .definition_at(&uri, Position { line, column })
            .map(|found| {
                let file = found.file.uri.path().rsplit('/').next().unwrap().to_owned();
                (file, found.name.start.line)
            })
    }

    const EXT: &str = "package demo.ext\n\nimport demo.api.Assertion\n\nfun <R : Any> Assertion.Builder<R>.a() {\n  self().mark()\n  dotted().mark()\n  listed().first().mark()\n  scope { mark() }\n  param { it.mark() }\n  param { b -> b.mark() }\n  val v = self()\n  v.mark()\n}\nfun other(q: Assertion.Builder<String>) {\n  q.scope { mark() }\n}\n";

    /// Each call of the extension resolves to `mark` of `Assertion.Builder`,
    /// with the other package's `Builder` present, in either indexing order.
    #[test]
    fn a_member_of_the_nested_builder_is_found_past_a_competing_builder() {
        // (line, the text to point into)
        let calls = [
            (5, "mark()"),
            (6, "mark()"),
            (7, "mark()"),
            (8, "mark()"),
            (9, "mark()"),
            (10, "mark()"),
            (12, "mark()"),
            (15, "mark()"),
        ];
        for competing_first in [false, true] {
            for (line, needle) in calls {
                let found = found_mark(EXT, line, needle, competing_first);
                assert_eq!(
                    found,
                    Some(("Assertion.kt".to_owned(), MARK_LINE)),
                    "line {line}, competing first {competing_first}"
                );
            }
        }
    }

    /// A top-level class of the same name in another package is not the
    /// one the file imports: the member of the imported class is found.
    #[test]
    fn a_top_level_type_of_the_same_name_in_another_package_is_not_used() {
        let indexer = Indexer::new();
        let open = |path: &str, source: &str| {
            let uri = Url::parse(&format!("file:///demo/{path}")).unwrap();
            indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
            uri
        };
        let api_uri = open(
            "api/Box.kt",
            "package demo.api\n\nclass Box<T> {\n    fun pick(): T? = null\n    fun <R> get(function: T.() -> R): Box<R> = TODO()\n}\n",
        );
        open("aaa/Box.kt", "package aaa.other\n\nclass Box<T> {\n    fun pick(): T? = null\n}\n");
        let body = "package demo.ext\n\nimport demo.api.Box\n\nfun <R : Any> Box<R>.a() = get { pick() }\n";
        let uri = open("ext/Ext.kt", body);
        let column = body.lines().nth(4).unwrap().find("pick()").unwrap() as u32 + 1;
        let snapshot = indexer.snapshot();
        let found = snapshot
            .definition_at(&uri, Position { line: 4, column })
            .expect("pick resolves");
        assert_eq!(found.file.uri, api_uri);
        assert_eq!(found.name.start.line, 3);
    }
}

#[cfg(test)]
mod own_name_of_a_declaration {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// `FilePeek` names the object of `strikt.internal`, not the class of the
    /// same name that its own file imports. The object's member is found.
    #[test]
    fn an_object_is_not_read_as_an_import_of_its_own_name() {
        let indexer = Indexer::new();
        let open = |path: &str, source: &str| {
            let uri = Url::parse(&format!("file:///demo/{path}")).unwrap();
            indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
            uri
        };
        open("filepeek/FilePeek.kt", "package filepeek\n\nclass FilePeek(val paths: List<String>) {\n    fun getCallerFileInfo(): Info = Info()\n}\nclass Info(val line: Int)\n");
        let object_uri = open("strikt/internal/FilePeek.kt", "package strikt.internal\n\nimport filepeek.FilePeek\n\ninternal object FilePeek {\n  val filePeek by lazy {\n    FilePeek(listOf(\"a\"))\n  }\n}\n");
        let body = "package strikt.api\n\nimport strikt.internal.FilePeek\n\nfun f() {\n  val line = FilePeek.filePeek.getCallerFileInfo().line\n}\n";
        let uri = open("strikt/api/Assertion.kt", body);
        let snapshot = indexer.snapshot();
        let found = snapshot
            .definition_at(&uri, Position { line: 5, column: 24 })
            .expect("filePeek resolves");
        assert_eq!(found.file.uri, object_uri);
        assert_eq!(found.name.start.line, 5);
    }
}

/// Kotlin 1.9 "Using lambda return type to refine function applicability":
/// the overload whose function type the lambda's return type fits.
#[cfg(test)]
mod lambda_return_overloads {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The line of the `change` declaration that the call `body` (the last
    /// line of the file) goes to. Line 1 is the `Char` overload, line 3 the
    /// `CharSequence` one, line 5 the `Unit` one.
    fn picked_line(body: &str) -> u32 {
        let declarations = "@OverloadResolutionByLambdaReturnType\n\
            fun String.change(transform: (Char) -> Char): String = TODO()\n\
            @OverloadResolutionByLambdaReturnType\n\
            fun String.change(transform: (Char) -> CharSequence): String = TODO()\n\
            @OverloadResolutionByLambdaReturnType\n\
            fun String.change(transform: (Char) -> Unit): String = TODO()\n";
        picked_in(declarations, body, "change")
    }

    /// Like `picked_line`, for the overloads that `declarations` holds and
    /// the function `name` that the call `body` names.
    fn picked_in(declarations: &str, body: &str, name: &str) -> u32 {
        let indexer = Indexer::new();
        let stdlib = "package kotlin\nclass Unit\nclass Char\ninterface CharSequence\nclass String : CharSequence\n";
        indexer.open(Url::parse("file:///work/kotlin/Stdlib.kt").unwrap(), stdlib.to_owned(), Language::Kotlin);
        let uri = Url::parse("file:///work/Change.kt").unwrap();
        let source = format!("{declarations}{body}\n");
        indexer.open(uri.clone(), source.clone(), Language::Kotlin);
        let at = Position {
            line: source.lines().count() as u32 - 1,
            column: body.find(name).unwrap() as u32,
        };
        let snapshot = indexer.snapshot();
        snapshot
            .definition_at(&uri, at)
            .map(|found| found.name.start.line)
            .unwrap_or(u32::MAX)
    }

    #[test]
    fn a_string_result_picks_the_char_sequence_overload() {
        assert_eq!(picked_line("fun f(s: String) = s.change { \"x\" }"), 3);
    }

    #[test]
    fn a_char_result_picks_the_char_overload() {
        assert_eq!(picked_line("fun f(s: String) = s.change { it }"), 1);
    }

    #[test]
    fn an_empty_or_assigning_body_and_a_bare_label_return_are_unit() {
        assert_eq!(picked_line("fun f(s: String) = s.change { }"), 5);
        assert_eq!(picked_line("fun f(s: String) = s.change { var z = it; z = it }"), 5);
        assert_eq!(picked_line("fun f(s: String) = s.change { return@change }"), 5);
        assert_eq!(picked_line("fun f(s: String) = s.change { return@change \"x\" }"), 3);
    }

    #[test]
    fn every_branch_of_a_value_is_typed() {
        assert_eq!(picked_line("fun f(s: String) = s.change { if (it == 'a') \"x\" else \"y\" }"), 3);
        assert_eq!(picked_line("fun f(s: String) = s.change { when { it == 'a' -> \"x\" else -> \"y\" } }"), 3);
        assert_eq!(picked_line("fun f(s: String) = s.change { try { \"x\" } catch (e: Exception) { \"y\" } }"), 3);
        assert_eq!(picked_line("fun f(s: String) = s.change { if (it == 'a') \"x\" else throw Exception() }"), 3);
        assert_eq!(picked_line("fun f(s: String) = s.change { if (it == 'a') \"x\" else 'c' }"), 1);
    }

    #[test]
    fn a_lambda_in_parentheses_or_named_is_chosen_by_its_result() {
        assert_eq!(picked_line("fun f(s: String) = s.change({ \"x\" })"), 3);
        assert_eq!(picked_line("fun f(s: String) = s.change(transform = { \"x\" })"), 3);
    }

    #[test]
    fn a_typed_lambda_parameter_is_chosen_by_its_result() {
        assert_eq!(picked_line("fun f(s: String) = s.change { c: Char -> \"x\" }"), 3);
    }

    #[test]
    fn an_anonymous_function_is_chosen_by_its_result() {
        assert_eq!(picked_line("fun f(s: String) = s.change(fun(c: Char): String { return \"x\" })"), 3);
    }

    #[test]
    fn an_anonymous_function_without_a_written_result_is_typed_by_its_returns() {
        assert_eq!(picked_line("fun f(s: String) = s.change(fun(c: Char) { return \"x\" })"), 3);
        assert_eq!(picked_line("fun f(s: String) = s.change(fun(c: Char) { })"), 5);
    }

    #[test]
    fn a_nested_lambda_is_typed_by_its_own_result() {
        assert_eq!(picked_line("fun f(s: String) = s.change { s.change { \"x\" }; \"y\" }"), 3);
    }

    #[test]
    fn a_member_overload_is_chosen_by_its_result() {
        let declarations = "class Box {\n\
            @OverloadResolutionByLambdaReturnType\n\
            fun change(transform: (Char) -> Char): String = TODO()\n\
            @OverloadResolutionByLambdaReturnType\n\
            fun change(transform: (Char) -> CharSequence): String = TODO()\n\
            }\n";
        let indexer = Indexer::new();
        let stdlib = "package kotlin\nclass Unit\nclass Char\ninterface CharSequence\nclass String : CharSequence\n";
        indexer.open(Url::parse("file:///work/kotlin/Stdlib.kt").unwrap(), stdlib.to_owned(), Language::Kotlin);
        let uri = Url::parse("file:///work/Box.kt").unwrap();
        let body = "fun f() = Box().change { \"x\" }";
        let source = format!("{declarations}{body}\n");
        indexer.open(uri.clone(), source.clone(), Language::Kotlin);
        let at = Position {
            line: source.lines().count() as u32 - 1,
            column: body.find("change").unwrap() as u32,
        };
        let snapshot = indexer.snapshot();
        let line = snapshot.definition_at(&uri, at).map(|found| found.name.start.line);
        assert_eq!(line, Some(4));
    }

    /// The stdlib header of `String.replaceFirstChar`: a KDoc comment and
    /// several annotations before `@kotlin.internal.InlineOnly`.
    #[test]
    fn a_stdlib_header_with_a_long_annotation_run_is_annotated() {
        let header = |jvm_name: &str, result: &str| {
            format!(
                "/**\n * Replaces the first character.\n */\n\
                @SinceKotlin(\"1.5\")\n\
                @WasExperimental(ExperimentalStdlibApi::class)\n\
                @OptIn(kotlin.experimental.ExperimentalTypeInference::class)\n\
                @OverloadResolutionByLambdaReturnType\n\
                @JvmName(\"{jvm_name}\")\n\
                @kotlin.internal.InlineOnly\n\
                public inline fun String.replaceFirstChar(transform: (Char) -> {result}): String = TODO()\n"
            )
        };
        let declarations = format!(
            "package demo\n\nclass Marker\n\n{}{}",
            header("replaceFirstCharWithChar", "Char"),
            header("replaceFirstCharWithCharSequence", "CharSequence"),
        );
        assert_eq!(
            picked_in(&declarations, "fun f(s: String) = s.replaceFirstChar { \"x\" }", "replaceFirstChar"),
            declarations.lines().position(|line| line.contains("-> CharSequence): String")).unwrap() as u32,
        );
        assert_eq!(
            picked_in(&declarations, "fun f(s: String) = s.replaceFirstChar { it }", "replaceFirstChar"),
            declarations.lines().position(|line| line.contains("-> Char): String")).unwrap() as u32,
        );
    }
}

#[cfg(test)]
mod implicit_package_types_stay_bare {
    use tower_lsp::lsp_types::Url;

    use crate::feature::semantic::Type;
    use crate::indexer::Indexer;
    use crate::language::Language;

    /// `Iterator` of `kotlin.collections` is written bare: its package is
    /// implicit in every file. `Box` of `demo.api` keeps its qualifier.
    #[test]
    fn a_top_level_type_of_an_implicit_package_has_no_qualifier() {
        let indexer = Indexer::new();
        let open = |path: &str, source: &str| {
            let uri = Url::parse(&format!("file:///demo/{path}")).unwrap();
            indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
            uri
        };
        open(
            "kotlin/collections/Iterator.kt",
            "package kotlin.collections\n\ninterface Iterator<out T>\n",
        );
        open("api/Box.kt", "package demo.api\n\nclass Box<T>\n");
        let uri = open(
            "ext/Ext.kt",
            "package demo.ext\n\nimport demo.api.Box\n\nfun f() {}\n",
        );
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let iterator = snapshot.anchored(Type::named("Iterator"), file, &[]);
        assert_eq!(iterator.qualifier, None);
        let box_type = snapshot.anchored(Type::named("Box"), file, &[]);
        assert_eq!(box_type.qualifier.as_deref(), Some("demo.api"));
    }
}

/// The type of `this` in Kotlin. Kotlin spec, `this` expressions and labels.
mod this_type_tests {
    use tower_lsp::lsp_types::Url;

    use crate::feature::semantic::{Type, path_to};
    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The type of the `this` that the `$` before it marks, as written.
    /// None when the `this` has no type.
    fn this_type(source: &str) -> Option<String> {
        let at = source.find('$').expect("a `$` before the `this`");
        let before = &source[..at];
        let line = before.matches('\n').count() as u32;
        let column = (before.len() - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
        let text = source.replacen('$', "", 1);
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), text, Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri)?;
        let node = path_to(&file.tree, Position { line, column })
            .into_iter()
            .rev()
            .find(|node| node.kind == "this")?;
        snapshot
            .type_of_expression(node, file)
            .map(|found| written(&found))
    }

    fn written(found: &Type) -> String {
        if found.arguments.is_empty() {
            return found.name.clone();
        }
        let arguments: Vec<String> = found.arguments.iter().map(written).collect();
        format!("{}<{}>", found.name, arguments.join(", "))
    }

    #[test]
    fn this_of_a_lambda_with_receiver_is_its_receiver() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun f() {\n    get { $this }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_of_a_lambda_takes_the_class_type_argument_of_its_receiver() {
        let source = "package demo\n\nclass File\n\nclass Holder<T> {\n    fun get(function: T.() -> Unit) {}\n}\n\nfun f(holder: Holder<File>) {\n    holder.get { $this }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_of_a_lambda_takes_a_receiver_bound_by_an_argument() {
        let source = "package demo\n\nclass File\n\nfun <T> with(receiver: T, block: T.() -> Unit) {}\n\nfun f(file: File) {\n    with(file) { $this }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_of_an_extension_lambda_takes_the_receiver_of_the_extension() {
        let source = "package demo\n\nclass File\n\nfun <T> T.apply(block: T.() -> Unit): T = this\n\nfun f(file: File) {\n    file.apply { $this }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_of_a_nested_receiver_lambda_is_the_inner_receiver() {
        let source = "package demo\n\nclass File\n\nclass Line\n\nfun get(function: File.() -> Unit) {}\n\nfun each(function: Line.() -> Unit) {}\n\nfun f() {\n    get { each { $this } }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("Line"));
    }

    #[test]
    fn this_at_the_label_of_the_outer_lambda_is_the_outer_receiver() {
        let source = "package demo\n\nclass File\n\nclass Line\n\nfun get(function: File.() -> Unit) {}\n\nfun each(function: Line.() -> Unit) {}\n\nfun f() {\n    get { each { $this@get } }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_in_a_lambda_without_receiver_inside_one_with_receiver_is_the_outer_receiver() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun plain(function: () -> Unit) {}\n\nfun f() {\n    get { plain { $this } }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_in_a_lambda_in_parentheses_is_its_receiver() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun f() {\n    get({ $this })\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_in_a_local_function_inside_a_lambda_is_the_lambda_receiver() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun f() {\n    get { fun local() = $this }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_in_a_class_inside_a_lambda_is_that_class() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun f() {\n    get { class Local { fun f() = $this } }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("Local"));
    }

    #[test]
    fn this_in_an_extension_property_getter_is_its_receiver() {
        let source = "package demo\n\nclass File\n\nval File.twice: File get() = $this\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn this_in_a_class_without_receivers_is_the_class() {
        let source = "package demo\n\nclass Box {\n    fun f() = $this\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("Box"));
    }

    #[test]
    fn a_label_of_an_extension_function_names_its_receiver() {
        let source = "package demo\n\nclass File\n\nfun plain(function: () -> Unit) {}\n\nfun File.ext() {\n    plain { $this@ext }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn a_label_of_an_outer_class_names_that_class() {
        let source = "package demo\n\nclass Outer {\n    inner class Inner {\n        fun f() = $this@Outer\n    }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("Outer"));
    }

    #[test]
    fn an_explicit_lambda_label_names_its_receiver() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun f() {\n    get foo@{ $this@foo }\n}\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn an_explicit_lambda_label_replaces_the_function_name() {
        let source = "package demo\n\nclass File\n\nfun get(function: File.() -> Unit) {}\n\nfun f() {\n    get foo@{ $this@get }\n}\n";
        assert_eq!(this_type(source), None);
    }

    #[test]
    fn a_label_of_a_property_names_its_receiver() {
        let source = "package demo\n\nclass File\n\nval File.twice: File get() = $this@twice\n";
        assert_eq!(this_type(source).as_deref(), Some("File"));
    }

    #[test]
    fn a_label_that_names_no_scope_has_no_type() {
        let source = "package demo\n\nclass Box {\n    fun f() = $this@Nope\n}\n";
        assert_eq!(this_type(source), None);
    }
}

#[cfg(test)]
mod diamond_constructor_definition {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    const BOX: &str = "package demo;\n\nclass Box<T> {\n    Box() {}\n    Box(T value) {}\n    static class Inner<U> {\n        Inner() {}\n        Inner(int n) {}\n    }\n}\n";

    /// The line and name of the declaration that the name at `$` in a file
    /// with `BOX` and a class `Main` means.
    fn declared_at(body: &str) -> (u32, String) {
        let java = format!("{BOX}\nclass Main {{\n    Object f() {{\n        return {body};\n    }}\n}}\n");
        let at = java.find('$').unwrap();
        let before = &java[..at];
        let line = before.matches('\n').count() as u32;
        let column = (before.len() - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
        let source = java.replacen('$', "", 1);
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.java").unwrap();
        indexer.open(uri.clone(), source, Language::Java);
        let snapshot = indexer.snapshot();
        let found = snapshot
            .definition_at(&uri, Position { line, column })
            .expect("the creation resolves");
        (found.node.start.line, found.name.text.clone())
    }

    /// JLS 15.9.3: a diamond creation calls the constructor that its
    /// arguments pick, as a creation with no type arguments does.
    #[test]
    fn a_diamond_creation_names_the_constructor_with_no_arguments() {
        assert_eq!(declared_at("new B$ox<>()"), (3, "Box".to_owned()));
    }

    #[test]
    fn explicit_type_arguments_pick_the_constructor_of_the_arguments() {
        assert_eq!(declared_at("new B$ox<String>(\"x\")"), (4, "Box".to_owned()));
    }

    #[test]
    fn a_qualified_diamond_creation_names_the_constructor() {
        assert_eq!(declared_at("new demo.B$ox<>()"), (3, "Box".to_owned()));
    }

    #[test]
    fn a_nested_diamond_creation_names_the_nested_constructor() {
        assert_eq!(declared_at("new Box.In$ner<>(1)"), (7, "Inner".to_owned()));
    }

    #[test]
    fn a_diamond_creation_with_a_body_names_the_constructor() {
        assert_eq!(declared_at("new B$ox<>() { }"), (3, "Box".to_owned()));
    }
}

/// Kotlin specification, overload resolution: the members of an implicit
/// receiver come before a top-level function, also where the receiver's type
/// is not on the classpath.
#[cfg(test)]
mod unresolved_implicit_receiver {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    const STDLIB: &str = "package kotlin\nfun assert(value: Boolean) {}\n\
        fun assert(value: Boolean, lazyMessage: () -> Any) {}\n";
    const OTHER: &str = "package other\nclass Builder<T>\n";
    const ASSERTION: &str = "package p\ninterface Assertion {\n\
        interface Builder<T> {\n\
        fun assert(description: String, expected: Any, block: () -> Unit): Builder<T>\n\
        }\n}\n";
    const CALL: &str = "import p.Assertion\n\
        fun <T> Assertion.Builder<T>.succeeded() = assert(\"a\", 1) { }\n";

    /// Where the last `name` of `source` goes to, as file name and line.
    fn goes_to(others: &[(&str, &str)], source: &str, name: &str) -> Option<(String, u32)> {
        let indexer = Indexer::new();
        for (path, text) in others {
            let uri = Url::parse(&format!("file:///work/{path}")).unwrap();
            indexer.open(uri, (*text).to_owned(), Language::Kotlin);
        }
        let uri = Url::parse("file:///work/Use.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let (line, text) = source
            .lines()
            .enumerate()
            .filter(|(_, text)| text.contains(name))
            .last()
            .unwrap();
        let at = Position {
            line: line as u32,
            column: text.rfind(name).unwrap() as u32,
        };
        indexer.snapshot().definition_at(&uri, at).map(|found| {
            let file = found.file.uri.path().rsplit('/').next().unwrap().to_owned();
            (file, found.name.start.line)
        })
    }

    fn at(file: &str, line: u32) -> Option<(String, u32)> {
        Some((file.to_owned(), line))
    }

    #[test]
    fn a_missing_receiver_has_no_top_level_function_of_fewer_parameters() {
        let others = [("kotlin/A.kt", STDLIB), ("Builder.kt", OTHER)];
        assert_eq!(goes_to(&others, CALL, "assert"), None);
    }

    #[test]
    fn a_present_receiver_has_its_member() {
        let others = [("kotlin/A.kt", STDLIB), ("Builder.kt", OTHER), ("p/Assertion.kt", ASSERTION)];
        assert_eq!(goes_to(&others, CALL, "assert"), at("Assertion.kt", 3));
    }

    #[test]
    fn a_missing_receiver_keeps_a_function_that_takes_the_arguments() {
        let source = "import p.Assertion\n\
            fun <T> Assertion.Builder<T>.succeeded() = assert(true)\n";
        let others = [("kotlin/A.kt", STDLIB)];
        assert_eq!(goes_to(&others, source, "assert"), at("A.kt", 1));
    }

    #[test]
    fn a_missing_receiver_keeps_a_vararg_function() {
        let source = "import p.Assertion\n\
            fun <T> Assertion.Builder<T>.succeeded() = log(1, 2, 3)\n";
        let others = [("Log.kt", "fun log(vararg values: Any) {}\n")];
        assert_eq!(goes_to(&others, source, "log"), at("Log.kt", 0));
    }

    #[test]
    fn an_inherited_member_type_of_an_import_is_found() {
        let outer = "package p\nopen class Base {\nclass Inner {\nfun run() {}\n}\n}\n\
            class Outer : Base()\n";
        let source = "import p.Outer\nfun f(i: Outer.Inner) = i.run()\n";
        let others = [("p/Outer.kt", outer)];
        assert_eq!(goes_to(&others, source, "run"), at("Outer.kt", 3));
    }
}

#[cfg(test)]
mod inferred_type_cycle {
    use tower_lsp::lsp_types::Url;

    use crate::feature::semantic::path_to;
    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The type, as written, of the identifier that the `$` before it marks.
    /// None when the identifier has no type.
    fn identifier_type(source: &str) -> Option<String> {
        let at = source.find('$').expect("a `$` before the identifier");
        let before = &source[..at];
        let line = before.matches('\n').count() as u32;
        let column = (before.len() - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
        let text = source.replacen('$', "", 1);
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), text, Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri)?;
        let node = path_to(&file.tree, Position { line, column })
            .into_iter()
            .rev()
            .find(|node| node.kind == "identifier")?;
        snapshot
            .type_of_expression(node, file)
            .map(|found| found.name)
    }

    /// Kotlin: a property whose type comes from the other one, and back, has
    /// no inferred type ("Type checking has run into a recursive problem").
    /// The unknown type is `var`, as for any declaration with no inferred
    /// type. It must not overflow the stack.
    #[test]
    fn properties_that_infer_each_other_have_no_type() {
        let source = "package demo\n\nclass Other {\n    val first = second.pick()\n    val second = first.pick()\n    fun use() = $first\n}\n\nfun Other.pick() = this\n";
        assert_eq!(identifier_type(source), Some("var".to_owned()));
    }
}

#[cfg(test)]
mod lambda_receiver_from_expected_type {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    const LIB: &str = "package lib\n\nclass Scope\nclass Stub<T, B>\ninfix fun <T, B> Stub<T, B>.returns(v: T): Unit {}\ninline fun <reified T : Any> mockk(name: String? = null, relaxed: Boolean = false, vararg more: Any, block: T.() -> Unit = {}): T = TODO()\nfun <T> every(stubBlock: Scope.() -> T): Stub<T, T> = TODO()\ninterface P { fun x(): Boolean\n fun y(): P? }\n";

    /// The name of the declaration that the `$` before `x` in `body` resolves
    /// to, with `lib.*` imported. None when it does not resolve.
    fn resolved(body: &str) -> Option<String> {
        let source = format!("package demo\n\nimport lib.*\n\n{body}\n");
        let at = source.find('$').expect("a `$` before the call");
        let before = &source[..at];
        let line = before.matches('\n').count() as u32;
        let column = (before.len() - before.rfind('\n').map_or(0, |n| n + 1)) as u32;
        let text = source.replacen('$', "", 1);
        let indexer = Indexer::new();
        indexer.open(Url::parse("file:///lib/Lib.kt").unwrap(), LIB.to_owned(), Language::Kotlin);
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), text, Language::Kotlin);
        indexer
            .snapshot()
            .definition_at(&uri, Position { line, column })
            .map(|found| found.name.text.clone())
    }

    /// The receiver of `mockk` is bound by the expected type, so `x` resolves.
    #[test]
    fn the_expected_type_binds_the_receiver_of_a_lambda() {
        for body in [
            "fun f() { val p: P = mockk { $x() } }",
            "class C { val p: P = mockk { $x() } }",
            "fun f() { val p: P? = mockk { this?.$x() } }",
            "fun f(): P = mockk { $x() }",
            "fun f(): P { return mockk { $x() } }",
            "fun g(p: P) {}\nfun f() { g(mockk { $x() }) }",
            "fun f() { val p: P = mockk(relaxed = true) { $x() } }",
            "fun f() { val p: P = mockk { every { $x() } returns true } }",
            "fun g(p: P) {}\nfun g(s: String) {}\nfun f() { g(mockk { $x() }) }",
        ] {
            assert_eq!(resolved(body).as_deref(), Some("x"), "{body}");
        }
    }

    /// Without an expected type, or when a plain type parameter is the only
    /// binding, the receiver stays unknown.
    #[test]
    fn no_expected_type_leaves_the_receiver_unknown() {
        for body in [
            "fun f() { mockk { $x() } }",
            "fun <T> g(t: T) {}\nfun f() { g(mockk { $x() }) }",
        ] {
            assert_eq!(resolved(body), None, "{body}");
        }
    }
}

#[cfg(test)]
mod type_use_annotation_tests {
    use crate::feature::semantic::type_of_node;
    use crate::language::Language;
    use crate::parser::Syn;

    fn find<'a>(node: &'a Syn, kind: &str) -> Option<&'a Syn> {
        if node.kind == kind {
            return Some(node);
        }
        node.children.iter().find_map(|child| find(child, kind))
    }

    fn written(found: &crate::feature::semantic::Type) -> String {
        let mut text = found.wildcard.unwrap_or("").to_owned();
        if let Some(qualifier) = &found.qualifier {
            text.push_str(qualifier);
            text.push('.');
        }
        text.push_str(&found.name);
        if !found.arguments.is_empty() {
            let arguments: Vec<String> = found.arguments.iter().map(written).collect();
            text.push_str(&format!("<{}>", arguments.join(", ")));
        }
        text.push_str(&"[]".repeat(found.dimensions));
        text
    }

    /// The written type of the return type of the one method in `source`.
    fn returned(source: &str) -> String {
        let text = format!("class A {{\n {source}\n}}\n");
        let tree = crate::parser::syntax(Language::Java).tree(&text);
        let method = find(&tree, "method_declaration").expect("a method");
        written(&type_of_node(method.child("type").expect("a return type")))
    }

    /// The written type of the first parameter of the one method in `source`.
    fn parameter(source: &str) -> String {
        let text = format!("class A {{\n {source}\n}}\n");
        let tree = crate::parser::syntax(Language::Java).tree(&text);
        let parameter = find(&tree, "formal_parameter").expect("a parameter");
        written(&type_of_node(parameter.child("type").expect("a type")))
    }

    #[test]
    fn a_type_use_annotation_on_a_type_argument_is_not_in_the_name() {
        assert_eq!(returned("List<@Ann V> multi();"), "List<V>");
        assert_eq!(returned("List<@Ann(\"x\") V> bad();"), "List<V>");
    }

    #[test]
    fn a_type_use_annotation_on_a_wildcard_bound_is_not_in_the_name() {
        assert_eq!(parameter("void put(Map<? extends @Ann K, ? super @Ann V> map);"), "Map<? extends K, ? super V>");
    }

    #[test]
    fn a_type_use_annotation_on_a_return_type_is_not_in_the_name() {
        assert_eq!(returned("@Ann V one();"), "V");
        assert_eq!(returned("@Ann String[] arr();"), "String[]");
    }

    #[test]
    fn a_type_use_annotation_on_an_array_element_or_dimension_is_not_in_the_name() {
        assert_eq!(parameter("void arr(String @Ann [] in);"), "String[]");
        assert_eq!(parameter("void arr(@Ann String[] in);"), "String[]");
    }

    #[test]
    fn a_type_use_annotation_on_a_qualified_nested_type_is_not_in_the_name() {
        assert_eq!(parameter("void plain(Map.@Ann Entry<@Ann K, V> e);"), "Map.Entry<K, V>");
    }

    #[test]
    fn a_declaration_annotation_on_a_parameter_is_not_a_type_use() {
        assert_eq!(parameter("V one(@Ann K key);"), "K");
    }
}
