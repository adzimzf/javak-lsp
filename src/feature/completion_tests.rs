use super::*;
use crate::language::Language;

#[test]
fn a_name_that_runs_on_comes_before_its_prefix() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    assert_eq!(jdt_name_order("ProcessBuilder", "Process"), Less);
    assert_eq!(jdt_name_order("Process", "ProcessBuilder"), Greater);
    assert_eq!(jdt_name_order("Package", "Process"), Less);
    assert_eq!(jdt_name_order("Paint", "Paint"), Equal);
}

#[test]
fn the_sort_text_is_jdtls_s() {
    // A keyword spelled as typed, a type of `java.lang`, one to import.
    assert_eq!(
        jdt_sort_text(jdt_sort_value(
            49,
            Some(ItemKind::Keyword),
            OfferKind::Keyword
        )),
        "999999213"
    );
    assert_eq!(
        jdt_sort_text(jdt_sort_value(44, Some(ItemKind::Class), OfferKind::Type)),
        "999999292"
    );
    assert_eq!(
        jdt_sort_text(jdt_sort_value(41, Some(ItemKind::Class), OfferKind::Type)),
        "999999340"
    );
    assert_eq!(jdt_sort_text(0), "999999999");
}

fn offer(name: &str, qualified: Option<&str>, kind: OfferKind, relevance: Option<i32>) -> Offer {
    Offer {
        name: name.to_owned(),
        kind,
        qualified: qualified.map(str::to_owned),
        relevance,
        ..Offer::default()
    }
}

#[test]
fn ranked_offers_are_ordered_by_relevance_then_qualified_name_templates_last() {
    let template = Offer {
        shown: Shown {
            kind: Some(ItemKind::Snippet),
            ..Shown::default()
        },
        ..offer("psvm", None, OfferKind::Keyword, None)
    };
    let offers = vec![
        template,
        offer("Paint", Some("java.awt.Paint"), OfferKind::Type, Some(41)),
        offer(
            "Process",
            Some("java.lang.Process"),
            OfferKind::Type,
            Some(44),
        ),
        offer(
            "PaintContext",
            Some("java.awt.PaintContext"),
            OfferKind::Type,
            Some(41),
        ),
        offer("public", None, OfferKind::Keyword, Some(49)),
        offer(
            "ProcessBuilder",
            Some("java.lang.ProcessBuilder"),
            OfferKind::Type,
            Some(44),
        ),
    ];
    let (proposals, incomplete) = proposals(offers, "p");
    let order: Vec<(&str, &str)> = proposals
        .iter()
        .map(|proposal| (proposal.name.as_str(), proposal.sort.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("public", "999999213"),
            ("ProcessBuilder", "999999292"),
            ("Process", "999999292"),
            ("PaintContext", "999999340"),
            ("Paint", "999999340"),
            ("psvm", "999999999"),
        ]
    );
    assert!(!incomplete);
}

#[test]
fn an_offer_without_relevance_keeps_the_server_s_own_order() {
    let offers = vec![
        offer("value", None, OfferKind::Local, None),
        offer("Paint", Some("java.awt.Paint"), OfferKind::Type, Some(41)),
    ];
    let (proposals, _) = proposals(offers, "");
    let sorts: Vec<&str> = proposals
        .iter()
        .map(|proposal| proposal.sort.as_str())
        .collect();
    assert_eq!(sorts, ["0000", "0001"]);
}

/// `Element.html(String)` is not an override of `Node.html(T)`, `T` being
/// the method's own variable (an `Appendable` once erased): both are
/// offered, and the override of `html(T)` once.
#[test]
fn an_overload_is_not_an_override_of_a_method_with_a_type_variable_of_its_own() {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let indexer = Indexer::new();
    let files = [
        (
            "file:///work/p/Node.java",
            "package p;\npublic abstract class Node {\n  public <T extends Appendable> T html(T appendable) { return appendable; }\n}\n",
        ),
        (
            "file:///work/p/Element.java",
            "package p;\npublic class Element extends Node {\n  public String html() { return \"\"; }\n  public Element html(String html) { return this; }\n  @Override public <T extends Appendable> T html(T appendable) { return appendable; }\n}\n",
        ),
        (
            "file:///work/p/Use.java",
            "package p;\nclass Use {\n  void m(Element e) {\n    e.h\n  }\n}\n",
        ),
    ];
    for (uri, text) in files {
        indexer.open(Url::parse(uri).unwrap(), text.to_owned(), Language::Java);
    }
    let snapshot = indexer.snapshot();
    let file = snapshot
        .file(&Url::parse("file:///work/p/Use.java").unwrap())
        .unwrap();
    let offers = offers(&snapshot, file, Position { line: 3, column: 7 }, None);
    let html = offers
        .iter()
        .find(|offer| offer.name == "html")
        .expect("html is offered");
    assert_eq!(html.declarations.len(), 3);
}

/// A static method of an interface is not a member of what implements it.
#[test]
fn a_static_method_of_an_interface_is_not_inherited() {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let names = |statement: &str| -> Vec<String> {
        let indexer = Indexer::new();
        let files = [
            (
                "file:///work/p/Seq.java",
                "package p;\npublic interface Seq {\n  static int compare(Seq a, Seq b) { return 0; }\n  default int length() { return 0; }\n}\n".to_owned(),
            ),
            (
                "file:///work/p/Text.java",
                "package p;\npublic class Text implements Seq {\n  public static Text of() { return null; }\n}\n".to_owned(),
            ),
            (
                "file:///work/p/Use.java",
                format!("package p;\nclass Use {{\n  void m(Text t) {{\n    {statement}\n  }}\n}}\n"),
            ),
        ];
        let column = 4 + statement.len() as u32;
        for (uri, text) in files {
            indexer.open(Url::parse(uri).unwrap(), text, Language::Java);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot
            .file(&Url::parse("file:///work/p/Use.java").unwrap())
            .unwrap();
        offers(&snapshot, file, Position { line: 3, column }, None)
            .into_iter()
            .map(|offer| offer.name)
            .collect()
    };
    let on_the_class = names("Text.");
    assert!(on_the_class.contains(&"of".to_owned()), "{on_the_class:?}");
    assert!(
        !on_the_class.contains(&"compare".to_owned()),
        "{on_the_class:?}"
    );
    let on_a_value = names("t.");
    assert!(on_a_value.contains(&"length".to_owned()), "{on_a_value:?}");
    assert!(
        !on_a_value.contains(&"compare".to_owned()),
        "{on_a_value:?}"
    );
    let on_the_interface = names("Seq.");
    assert!(
        on_the_interface.contains(&"compare".to_owned()),
        "{on_the_interface:?}"
    );
}

#[test]
fn a_receivers_members_weigh_the_case_even_where_nothing_is_typed() {
    let member = |name: &str| Offer {
        member: true,
        shown: Shown {
            kind: Some(ItemKind::Method),
            ..Shown::default()
        },
        ..offer(name, None, OfferKind::Method, None)
    };
    // JDT adds the case's points to a name any prefix, the empty one too,
    // begins: 39 + 10, sixteen times, and 4 for a method.
    let (bare, _) = proposals(vec![member("length")], "");
    assert_eq!(bare[0].sort, "999999211");
    let (typed, _) = proposals(vec![member("length")], "l");
    assert_eq!(typed[0].sort, "999999211");
}

/// The name `var` gives to a call's value. jdtls 1.63.0 runs
/// `StubUtility.getBaseNameFromExpression`: a method name loses one of
/// the verbs `get`, `is`, `to`, `current`, ... when an upper-case letter
/// follows (`currentThread` is `thread`); other names stay. Measured
/// against jdtls 1.63.0 (rows R1, R4, R5, R6, R7, R12, R14, R16, R17).
#[test]
fn var_names_a_call_without_its_verb_prefix_as_jdtls() {
    let var_of = |body: &str| -> String {
        postfix_at(body)
            .into_iter()
            .find(|(name, _)| name == "var")
            .map(|(_, text)| text)
            .unwrap_or_default()
    };
    // R1: the jsoup case, a call in a condition.
    assert_eq!(
        var_of("if (Holder.currentThread().|()) {}"),
        "Holder ${1:thread} = Holder.currentThread();${0}"
    );
    // R4, R5, R6: `get`, `is`, `to`.
    assert_eq!(var_of("node.getName().|"), "String ${1:name} = node.getName();${0}");
    assert_eq!(var_of("node.isAlive().|"), "boolean ${1:alive} = node.isAlive();${0}");
    assert_eq!(var_of("node.toHolder().|"), "Holder ${1:holder} = node.toHolder();${0}");
    // R17: the prefix of the last call only.
    assert_eq!(
        var_of("Holder.currentThread().getName().|"),
        "String ${1:name} = Holder.currentThread().getName();${0}"
    );
    // Names that do not start with a prefix and an upper-case letter stay
    // (R3, R7, R2); a name that is only a prefix stays too.
    assert_eq!(var_of("node.trim().|"), "Holder ${1:trim} = node.trim();${0}");
    assert_eq!(var_of("node.emptyList().|"), "Holder ${1:emptyList} = node.emptyList();${0}");
    assert_eq!(var_of("node.cur().|"), "Holder ${1:cur} = node.cur();${0}");
    assert_eq!(var_of("node.make().|"), "Holder ${1:make} = node.make();${0}");
}

/// `statement` with `|` where the cursor stands, in a method of a class
/// that holds `Holder make()`: what the first method item `name` writes
/// and where its call statement ends (past its `;`), if jdtls rewrites it.
fn written_at(body: &str, name: &str) -> (String, Option<Position>) {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let (before, after) = body.split_once('|').expect("the cursor is marked");
    let text = format!(
        "package p;\nclass Holder {{\n  Holder make() {{ return this; }}\n  Holder add(String key) {{ return this; }}\n  void clear() {{}}\n  void m(Holder node) {{\n    {before}{after}\n  }}\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/p/Holder.java").unwrap();
    indexer.open(uri.clone(), text, Language::Java);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let at = Position {
        line: 6,
        column: 4 + before.encode_utf16().count() as u32,
    };
    let (proposals, _) = items(&snapshot, file, at, None);
    let proposal = proposals
        .into_iter()
        .find(|proposal| proposal.name == name)
        .unwrap_or_else(|| panic!("{name} is offered in {body}"));
    (
        proposal.shown.insert.unwrap_or(proposal.name),
        proposal.shown.call_ends,
    )
}

/// A call that begins a statement, on a receiver that is an expression, is
/// written whole by jdtls, replaced up to its `;`; on a plain name, only in
/// a body JDT recovers its parse of; else the name is all it writes.
#[test]
fn a_call_statement_on_an_expression_is_rewritten_whole() {
    let ends = |line: u32, column: u32| Some(Position { line, column });
    // `    make().a|dd("x");`: the statement ends at column 20.
    assert_eq!(
        written_at("make().a|dd(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 20))
    );
    // Whatever stands in the word after the cursor, the whole call goes.
    assert_eq!(
        written_at("make().ad|d(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 20))
    );
    // A `void` method's call ends the statement.
    assert_eq!(
        written_at("make().cl|ear();", "clear"),
        ("clear();".to_owned(), ends(6, 19))
    );
    // A blank between `)` and `;` changes nothing.
    assert_eq!(written_at("make().a|dd(\"x\") ;", "add").1, ends(6, 21));
    // Not the whole statement, or not ended by a `;`: the name alone.
    assert_eq!(
        written_at("make().a|dd(\"x\").make();", "add"),
        ("add".to_owned(), None)
    );
    assert_eq!(
        written_at("Holder h = make().a|dd(\"x\");", "add"),
        ("add".to_owned(), None)
    );
    assert_eq!(
        written_at("make().a|dd(\"x\")", "add"),
        ("add".to_owned(), None)
    );
    // A plain name receiver, in a method's own body, a `try`, a block, or an
    // enhanced `for`: the name alone.
    assert_eq!(
        written_at("node.a|dd(\"x\");", "add"),
        ("add".to_owned(), None)
    );
    assert_eq!(
        written_at("try { node.a|dd(\"x\"); } finally { }", "add"),
        ("add".to_owned(), None)
    );
    assert_eq!(
        written_at("for (Holder n : x) node.a|dd(\"x\");", "add"),
        ("add".to_owned(), None)
    );
    assert_eq!(
        written_at("for (;;) node.a|dd(\"x\");", "add"),
        ("add".to_owned(), None)
    );
    // In a recovered body, the plain name's call is rewritten as well.
    assert_eq!(
        written_at("if (node != null) node.a|dd(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 36))
    );
    assert_eq!(
        written_at("for (int i = 0; i < 1; i++) node.a|dd(\"x\");", "add").0,
        "add(${1:key})"
    );
}

/// Nothing typed after the `.` is read as one typed: the call statement is
/// rewritten the same way, and its end is in the written file.
#[test]
fn a_call_statement_is_rewritten_before_a_name_is_typed() {
    let ends = |line: u32, column: u32| Some(Position { line, column });
    // `    make().("x");`: the statement ends at column 17. A call with no
    // arguments on a plain name or on nothing (`make()`) is read as a plain
    // name while no name is typed (jdtls, `ops().|("a", "b")`): the name alone.
    assert_eq!(
        written_at("make().|(\"x\");", "add"),
        ("add".to_owned(), None)
    );
    assert_eq!(
        written_at("node.make().|(\"x\");", "add"),
        ("add".to_owned(), None)
    );
    // In a recovered body the same call is rewritten.
    assert_eq!(
        written_at("if (node != null) make().|(\"x\");", "add").0,
        "add(${1:key})"
    );
    // A call with an argument, or on `this` or on a call, is an expression.
    assert_eq!(
        written_at("this.make().|(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 22))
    );
    assert_eq!(
        written_at("make().make().|(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 24))
    );
    assert_eq!(
        written_at("node.add(\"y\").|(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 24))
    );
    // A plain name receiver, in a recovered body: `    if (node != null) node.("x");`.
    assert_eq!(
        written_at("if (node != null) node.|(\"x\");", "add"),
        ("add(${1:key})".to_owned(), ends(6, 33))
    );
    // A plain name receiver in a method's own body: the name alone.
    assert_eq!(
        written_at("node.|(\"x\");", "add"),
        ("add".to_owned(), None)
    );
}

/// A raw type's members are written as JDT erases them: type arguments
/// dropped, type variables as `Object`.
#[test]
fn a_raw_types_members_are_erased() {
    assert_eq!(erased("add(E e) : boolean"), "add(Object e) : boolean");
    assert_eq!(
        erased("addAll(Collection<? extends E> c) : boolean"),
        "addAll(Collection c) : boolean"
    );
    assert_eq!(
        erased("toArray(T[] a) : T[]"),
        "toArray(Object[] a) : Object[]"
    );
    assert_eq!(erased("get(int index) : E"), "get(int index) : Object");
}

/// A primitive that converts to the wanted one without a cast is a
/// compatible type; the same one, or a narrower, is not.
#[test]
fn a_primitive_widens_to_a_wider_one_only() {
    assert!(widens_to("int", "double"));
    assert!(widens_to("char", "int"));
    assert!(!widens_to("int", "int"));
    assert!(!widens_to("double", "int"));
    assert!(!widens_to("char", "short"));
}

/// A Kotlin function, completed in Java, takes and returns the JVM types:
/// each Kotlin primitive is Java's, or its box where it can be null, and
/// `Unit`, or no type with a block body, is `void`.
#[test]
fn a_kotlin_function_seen_from_java_has_jvm_types() {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let indexer = Indexer::new();
    let files = [
        (
            "file:///work/p/Shape.kt",
            "package p\n\ninterface Outline {\n    fun draw()\n}\n\nclass Shape : Outline {\n    fun names(): List<String> { return listOf() }\n    fun take(items: List<String>, label: String) {}\n    fun area(): Double = 1.0\n    fun sides(): Int = 3\n    fun big(): Long = 3L\n    fun small(): Short = 1\n    fun tiny(): Byte = 1\n    fun ratio(): Float = 1f\n    fun round(): Boolean = true\n    fun mark(): Char = 'a'\n    fun maybe(): Int? = null\n    fun reset(): Unit {}\n    fun clear() {}\n    fun scale(by: Double, times: Int?): Shape = this\n}\n",
            Language::Kotlin,
        ),
        (
            "file:///work/p/Use.java",
            "package p;\nclass Use {\n  void m(Shape s) {\n    s.\n  }\n}\n",
            Language::Java,
        ),
    ];
    for (uri, text, language) in files {
        indexer.open(Url::parse(uri).unwrap(), text.to_owned(), language);
    }
    let snapshot = indexer.snapshot();
    let file = snapshot
        .file(&Url::parse("file:///work/p/Use.java").unwrap())
        .unwrap();
    let offers = offers(&snapshot, file, Position { line: 3, column: 6 }, None);
    let shown = |name: &str| -> (Option<String>, Option<String>) {
        let proposed = &offers
            .iter()
            .find(|offer| offer.name == name)
            .unwrap_or_else(|| panic!("{name} is offered"))
            .declarations[0];
        (proposed.returns.clone(), proposed.shown.detail.clone())
    };
    for (name, returns) in [
        ("area", "double"),
        ("sides", "int"),
        ("big", "long"),
        ("small", "short"),
        ("tiny", "byte"),
        ("ratio", "float"),
        ("round", "boolean"),
        ("mark", "char"),
        ("maybe", "Integer"),
        ("reset", "void"),
        ("clear", "void"),
    ] {
        assert_eq!(
            shown(name),
            (
                Some(returns.to_owned()),
                Some(format!("Shape.{name}() : {returns}"))
            )
        );
    }
    // A type Kotlin names as Java does is written as for a Java method.
    assert_eq!(
        shown("names").1.as_deref(),
        Some("Shape.names() : List<String>")
    );
    assert_eq!(
        shown("take").1.as_deref(),
        Some("Shape.take(List<String> items, String label) : void")
    );
    assert_eq!(shown("draw").1.as_deref(), Some("Outline.draw() : void"));
    assert_eq!(
        shown("scale").1.as_deref(),
        Some("Shape.scale(double by, Integer times) : Shape")
    );
}

/// The postfix templates jdtls offers at `body`'s `|`, by name.
fn postfix_at(body: &str) -> Vec<(String, String)> {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let (before, after) = body.split_once('|').expect("the cursor is marked");
    let text = format!(
        "package p;\nclass Holder {{\n  static void check(Object o) {{}}\n  Holder add(String key) {{ return this; }}\n  void clear() {{}} static Holder currentThread() {{ return null; }} String getName() {{ return \"\"; }} boolean isAlive() {{ return true; }} Holder toHolder() {{ return this; }} Holder make() {{ return this; }} Holder trim() {{ return this; }} Holder emptyList() {{ return this; }} Holder cur() {{ return this; }}\n  void m(Holder node, Object key) {{\n    {before}{after}\n  }}\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/p/Holder.java").unwrap();
    indexer.open(uri.clone(), text, Language::Java);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let at = Position {
        line: 6,
        column: 4 + before.encode_utf16().count() as u32,
    };
    let (proposals, _) = items(&snapshot, file, at, None);
    proposals
        .into_iter()
        .filter(|proposal| proposal.shown.kind == Some(ItemKind::Snippet))
        .map(|proposal| {
            let insert = proposal.shown.insert.clone().unwrap_or_default();
            (proposal.name, insert)
        })
        .collect()
}

/// JLS 6.5.1: a type name left of `.` before `(`. jdtls recovers
/// `Type.|(x);` as the statement `Type`, of no known type: the templates
/// that fit any expression. Measured against jdtls 1.63.0.
#[test]
fn a_type_name_before_parentheses_that_end_the_statement_gets_untyped_templates() {
    let names = |body: &str| -> Vec<String> {
        let mut names: Vec<String> = postfix_at(body).into_iter().map(|(name, _)| name).collect();
        names.sort();
        names
    };
    assert_eq!(names("Holder.|(key);"), ["cast", "par", "var"]);
    // What each writes, as jdtls.
    let written = postfix_at("Holder.|(key);");
    assert!(written.contains(&("cast".to_owned(), "((${1})Holder)${0}".to_owned())), "{written:?}");
    assert!(written.contains(&("var".to_owned(), "Object ${1:holder} = Holder;${0}".to_owned())), "{written:?}");
    assert!(written.contains(&("par".to_owned(), "(Holder)".to_owned())), "{written:?}");
    assert!(names("Holder.|(key).toString();").is_empty());
    assert!(names("Holder.|;").is_empty());
    assert!(names("Holder.|").is_empty());
    assert!(names("return Holder.|(key);").is_empty());
}

/// `statement` with `|` where the cursor stands, in a method of a class
/// with the static field `MAX`: whether `MAX` is offered after the dot.
fn offers_static_field(body: &str) -> bool {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let (before, after) = body.split_once('|').expect("the cursor is marked");
    let text = format!(
        "package p;\nclass Holder {{\n  static final int MAX = 1;\n  Holder f;\n  Holder make() {{ return this; }}\n  void m(Holder t, boolean x, Holder[] ts, Object o) {{\n    {before}{after}\n  }}\n  boolean take(Object o) {{ return true; }}\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/p/Holder.java").unwrap();
    indexer.open(uri.clone(), text, Language::Java);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let at = Position {
        line: 6,
        column: 4 + before.encode_utf16().count() as u32,
    };
    let (proposals, _) = items(&snapshot, file, at, None);
    assert!(
        proposals.iter().any(|proposal| proposal.name == "make"),
        "members are offered in {body}"
    );
    proposals.iter().any(|proposal| proposal.name == "MAX")
}

/// JLS 14.9, 14.11, 14.12, 14.13, 14.14.1 and 15.11.1: `R.|()` that is the
/// whole condition of an `if`, `while`, `do` or `for`, or the selector of
/// a `switch`, offers the static fields, as jdtls does. In a body jdtls
/// recovers its parse of, and as one part of a condition, it is a call.
#[test]
fn a_whole_condition_offers_static_fields() {
    for body in [
        "if (t.|()) {}",
        "if (make().|()) {}",
        "while (t.|()) {}",
        "for (; t.|(); ) {}",
        "switch (t.|()) {}",
        "do {} while (t.|());",
        "if (!t.|()) {}",
        "if (t.f.|()) {}",
        "if ((t).|()) {}",
        "if (((Holder) o).|()) {}",
        "if (new Holder().|()) {}",
        "if (t.|) {}",
        "t.|();",
        "for (;;) { make().|(); }",
    ] {
        assert!(offers_static_field(body), "fields are offered in {body}");
    }
    for body in [
        "if (x) { make().|(); }",
        "if (x) { t.|(); }",
        "while (x) { t.|(); }",
        "switch (1) { default: t.|(); }",
        "Runnable r = () -> { t.|(); };",
        "synchronized (t) { make().|(); }",
        "if (ts[0].|()) {}",
        "while (ts[0].|()) {}",
        "if (this.f.|()) {}",
        "if (x && t.|()) {}",
        "if (x && ts[0].|()) {}",
        "if (x == take(t.|())) {}",
    ] {
        assert!(!offers_static_field(body), "methods only in {body}");
    }
}

/// `statement` with `|` where the cursor stands, in a method of a class
/// `Holder`: the keyword item `new`, as (insert text, sort text).
fn new_keyword_after_dot(body: &str) -> Option<(Option<String>, Option<String>)> {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let (before, after) = body.split_once('|').expect("the cursor is marked");
    let text = format!(
        "package p;\nclass Holder {{\n  Holder f;\n  Holder make() {{ return this; }}\n  void m(Holder t, boolean x, Holder[] ts, Object o) {{\n    {before}{after}\n  }}\n  boolean take(Object o) {{ return true; }}\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/p/Holder.java").unwrap();
    indexer.open(uri.clone(), text, Language::Java);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let at = Position {
        line: 5,
        column: 4 + before.encode_utf16().count() as u32,
    };
    let (proposals, _) = items(&snapshot, file, at, None);
    proposals
        .into_iter()
        .find(|proposal| proposal.name == "new" && proposal.kind == OfferKind::Keyword)
        .map(|proposal| (proposal.shown.insert, Some(proposal.sort)))
}

/// JLS 15.9.1: `Primary.new Inner()` is a qualified instance creation. jdtls
/// offers the keyword `new` after a dot where the receiver is a value that
/// is no name and the list reads a member access. Not for a name, a type, an
/// array, or a call that reads methods only.
#[test]
fn new_is_offered_after_a_value_receiver_that_reads_members() {
    for body in [
        "make().|;",
        "make().|",
        "if (make().|()) {}",
        "if (new Holder().|()) {}",
        "if (make().n|;",
        "take(make().|);",
        "this.|;",
        "(t).|;",
        "new Holder().|;",
        "Holder.this.|;",
        "while (make().|()) {}",
    ] {
        assert_eq!(
            new_keyword_after_dot(body),
            Some((Some("new ".to_owned()), Some("999999213".to_owned()))),
            "new is offered in {body}"
        );
    }
    for body in [
        "t.|;",
        "t.f.|;",
        "ts.|;",
        "Holder.|;",
        "if (t.|()) {}",
        "make().n|();",
        "if (x) { make().|(); }",
        "make().x|;",
    ] {
        assert_eq!(new_keyword_after_dot(body), None, "no new in {body}");
    }
}

/// JLS 8.9, 8.9.3 and 15.11: a value of an enum type has the members of
/// `Enum<E>`, and reaches the enum's static constants and methods.
#[test]
fn a_value_of_an_enum_has_the_members_of_enum_and_the_static_ones() {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let indexer = Indexer::new();
    let files = [
        (
            "file:///work/java/lang/Enum.java",
            "package java.lang;\npublic abstract class Enum<E> {\n  public final int ordinal() { return 0; }\n  public final int compareTo(E o) { return 0; }\n  public static <T> T valueOf(Class<T> type, String name) { return null; }\n}\n",
        ),
        (
            "file:///work/q/Suit.java",
            "package q;\npublic enum Suit {\n  HEARTS, SPADES;\n  public static Suit valueOf(int rank) { return HEARTS; }\n}\n",
        ),
        (
            "file:///work/p/Use.java",
            "package p;\nimport q.Suit;\nclass Use {\n  void m(Suit s) {\n    s.\n  }\n}\n",
        ),
    ];
    for (uri, text) in files {
        indexer.open(Url::parse(uri).unwrap(), text.to_owned(), Language::Java);
    }
    let snapshot = indexer.snapshot();
    let file = snapshot
        .file(&Url::parse("file:///work/p/Use.java").unwrap())
        .unwrap();
    let offers = offers(&snapshot, file, Position { line: 4, column: 6 }, None);
    let written = |name: &str| -> Vec<String> {
        offers
            .iter()
            .filter(|offer| offer.name == name)
            .flat_map(|offer| &offer.declarations)
            .filter_map(|declared| declared.parameters.as_ref())
            .map(|parameters| parameters.join(", "))
            .collect()
    };
    for name in ["HEARTS", "SPADES", "ordinal", "values"] {
        assert!(offers.iter().any(|offer| offer.name == name), "{name}");
    }
    assert_eq!(written("compareTo"), ["Suit o"]);
    assert_eq!(
        written("valueOf"),
        ["String name", "int rank", "Class<T> type, String name"]
    );
}

/// JLS 4.5.1: a type argument list is `<T1,...,Tn>`; jdtls writes a
/// variable's type from its signature with no space after the comma,
/// nested arguments too. The expression keeps the text as written.
#[test]
fn var_writes_the_type_arguments_of_its_variable_without_a_space_after_the_comma() {
    let var_of = |body: &str| -> String {
        postfix_at(body)
            .into_iter()
            .find(|(name, _)| name == "var")
            .map(|(_, text)| text)
            .unwrap_or_default()
    };
    assert!(
        var_of("Map<String, Integer> m = null; m.|").starts_with("Map<String,Integer> ${1:"),
        "{}",
        var_of("Map<String, Integer> m = null; m.|")
    );
    let nested = var_of("Map<String, List<Integer>> m = null; m.|");
    assert!(nested.starts_with("Map<String,List<Integer>> ${1:"), "{nested}");
}

/// The sort text jdtls gives `name` at the `|` of `body`, a statement in a
/// `Holder` method (`make()` returns a `Holder`, `clear()` nothing).
fn sort_at(body: &str, name: &str) -> String {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let (before, after) = body.split_once('|').expect("the cursor is marked");
    let text = format!(
        "package p;\nclass Holder {{\n  Holder make() {{ return this; }}\n  void clear() {{}}\n  void m(Holder node) {{\n    {before}{after}\n  }}\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/p/Holder.java").unwrap();
    indexer.open(uri.clone(), text, Language::Java);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let at = Position {
        line: 5,
        column: 4 + before.encode_utf16().count() as u32,
    };
    let (proposals, _) = items(&snapshot, file, at, None);
    proposals
        .into_iter()
        .find(|proposal| proposal.name == name)
        .unwrap_or_else(|| panic!("{name} is offered in {body}"))
        .sort
}

/// JLS 15.21: the right operand of `==` or `!=` is wanted as the type of
/// the left one (as a cast reads it), so a method returning that type
/// ranks before one returning nothing; a left `null` gives no points, so
/// both rank alike.
#[test]
fn the_right_operand_of_an_equality_is_wanted_as_the_left_type() {
    let ranks_first = sort_at("Holder h = null; if (make() == h.|) {}", "make")
        < sort_at("Holder h = null; if (make() == h.|) {}", "clear");
    assert!(ranks_first);
    let alike = sort_at("Holder h = null; if (null == h.|) {}", "make")
        == sort_at("Holder h = null; if (null == h.|) {}", "clear");
    assert!(alike);
}
