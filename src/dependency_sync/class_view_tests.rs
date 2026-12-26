use super::*;
use crate::dependency_sync::stubs::{read_classes, tests::compiled};

/// The classes `javac --release 17` makes of `sources`; `None` where there
/// is no `javac`.
fn classes_of(sources: &[(&str, &str)]) -> Option<HashMap<String, ClassFile>> {
    let directory = tempfile::tempdir().unwrap();
    let jar = compiled(directory.path(), sources, &["--release", "17"])?;
    read_classes(&jar, None).unwrap()
}

/// The view of `top` up to the end of its declaration line, checking the
/// shape of the rest and the place of the class name.
fn declared(classes: &HashMap<String, ClassFile>, top: &str) -> String {
    let view = render(classes, top).unwrap();
    let (head, _) = view.text.split_once(" {\n").unwrap();
    let place = &view.places[0];
    assert_eq!((&place.class, &place.member), (&Vec::new(), &Member::Class));
    let line = view.text.split('\n').nth(place.line as usize).unwrap();
    let units: Vec<u16> = line.encode_utf16().skip(place.column as usize).collect();
    let simple = top.rsplit('/').next().unwrap();
    assert!(String::from_utf16(&units).unwrap().starts_with(simple));
    head.to_owned()
}

/// The body of `top` without its braces, checking the place of each member.
fn body_of(classes: &HashMap<String, ClassFile>, top: &str) -> String {
    let view = render(classes, top).unwrap();
    let lines: Vec<&str> = view.text.split('\n').collect();
    for place in &view.places[1..] {
        let (name, ends): (&str, &[char]) = match &place.member {
            Member::Field(name) => (name, &[';', ',', ' ']),
            Member::Method { name, .. } if name == "<init>" => {
                (top.rsplit('/').next().unwrap(), &['('])
            }
            Member::Method { name, .. } => (name, &['(']),
            Member::Class => panic!("a member expected: {place:?}"),
        };
        assert!(place.class.is_empty());
        let units: Vec<u16> = lines[place.line as usize]
            .encode_utf16()
            .skip(place.column as usize)
            .collect();
        let at = String::from_utf16(&units).unwrap();
        let after = at.strip_prefix(name).unwrap();
        assert!(after.starts_with(ends), "{name}: {at}");
    }
    let (_, body) = view.text.split_once(" {").unwrap();
    body.strip_suffix("\n}").unwrap().to_owned()
}

/// The declaration line alone.
fn line_of(classes: &HashMap<String, ClassFile>, top: &str) -> String {
    let head = declared(classes, top);
    head.rsplit('\n').next().unwrap().to_owned()
}

#[test]
fn the_header_and_declaration_are_those_of_the_kotlin_lsp() {
    let Some(classes) = classes_of(&[
        (
            "p/Shapes.java",
            "package p;\n\
             import java.util.*;\n\
             import java.util.function.*;\n\
             @Deprecated\n\
             public abstract class Shapes<T extends Number & Comparable<T>, U> extends AbstractList<T>\n\
             \x20   implements Runnable, Supplier<Map.Entry<? extends T, ? super U>> {}\n",
        ),
        ("p/Empty.java", "package p;\npublic class Empty {}\n"),
        (
            "NoPkg.java",
            "public interface NoPkg { int a(); int b(); }\n",
        ),
    ]) else {
        return;
    };
    // The `@java.lang.Deprecated` line of the reference comes with annotations.
    assert_eq!(
        declared(&classes, "p/Shapes"),
        "\n  // IntelliJ API Decompiler stub source generated from a class file\n\
         \x20 // Implementation of methods is not available\n\
         \n\
         package p;\n\
         \n\
         /**\n\
         \x20* @deprecated\n\
         \x20*/\n\
         public abstract class Shapes <T extends java.lang.Number & java.lang.Comparable<T>, U> \
         extends java.util.AbstractList<T> implements java.lang.Runnable, \
         java.util.function.Supplier<java.util.Map.Entry<? extends T,? super U>>"
    );
    assert_eq!(
        declared(&classes, "p/Empty"),
        "\n  // IntelliJ API Decompiler stub source generated from a class file\n\
         \x20 // Implementation of methods is not available\n\
         \n\
         package p;\n\
         \n\
         public class Empty"
    );
    assert_eq!(
        declared(&classes, "NoPkg"),
        "\n  // IntelliJ API Decompiler stub source generated from a class file\n\
         \x20 // Implementation of methods is not available\n\
         \n\
         public interface NoPkg"
    );
    assert_eq!(render(&classes, "p/Missing"), None);
}

#[test]
fn each_kind_of_class_has_its_keyword_and_clauses() {
    let Some(classes) = classes_of(&[(
        "p/Kinds.java",
        "package p;\n\
         class Outer { static class Base<X> { class In {} } }\n\
         final class Sub extends Outer.Base<int[][]> {}\n\
         class Deep extends Outer.Base<String>.In { Deep() { new Outer.Base<String>().super(); } }\n\
         interface Both<E extends Object> extends Runnable, Comparable<Class<?>> {}\n\
         @interface Tag {}\n\
         enum E {}\n\
         enum Anonymous { ONE { } }\n\
         sealed interface Seal permits Kinds.A {}\n\
         class Kinds { static final class A implements Seal {} }\n\
         record Rec<Z>(int a, Z... b) implements Runnable { public void run() {} }\n\
         record Plain(String[] names) {}\n",
    )]) else {
        return;
    };
    for (top, line) in [
        ("p/Sub", "final class Sub extends p.Outer.Base<int[][]>"),
        (
            "p/Deep",
            "class Deep extends p.Outer.Base<java.lang.String>.In",
        ),
        (
            "p/Both",
            "interface Both <E> extends java.lang.Runnable, java.lang.Comparable<java.lang.Class<?>>",
        ),
        ("p/Tag", "@interface Tag"),
        ("p/E", "enum E"),
        ("p/Anonymous", "sealed enum Anonymous permits p.Anonymous$1"),
        ("p/Seal", "sealed interface Seal permits p.Kinds.A"),
        (
            "p/Rec",
            "final record Rec<Z>(int a, Z... b) implements java.lang.Runnable",
        ),
        ("p/Plain", "final record Plain(java.lang.String[] names)"),
    ] {
        assert_eq!(line_of(&classes, top), line);
    }
}

#[test]
fn fields_are_those_of_the_kotlin_lsp() {
    let Some(classes) = classes_of(&[
        (
            "p/Shapes.java",
            r#"package p;
import java.util.*;
public abstract class Shapes<T, U> {
  public static final int A = 1; public static final long L = -5L; public static final float F = 1.5f; static final double D = Double.NaN;
  protected static final String S = "a\"b\n\t\u00e9"; private static final char C = '\''; static final boolean B = true; static final byte BY = 3; static final short SH = 4;
  static final double PI = Double.POSITIVE_INFINITY; static final float FN = Float.NEGATIVE_INFINITY; static final int MIN = Integer.MIN_VALUE;
  static final Object O = null; transient volatile int[] arr[]; @Deprecated T t; List<? extends U>[] g;
  static { System.out.println(); }
  Object anon = new Object() {};
}
"#,
        ),
        ("p/E.java", "package p;\npublic enum E {}\n"),
        ("p/Empty.java", "package p;\npublic class Empty {}\n"),
    ]) else {
        return;
    };
    // The reference lines, but for `@java.lang.Deprecated`.
    assert_eq!(
        body_of(&classes, "p/Shapes"),
        r#"
    public static final int A = 1;
    public static final long L = -5L;
    public static final float F = 1.5f;
    static final double D = 0.0d / 0.0;
    protected static final java.lang.String S = "a\"b\n\té";
    private static final char C = '\'';
    static final boolean B = true;
    static final byte BY = 3;
    static final short SH = 4;
    static final double PI = 1.0 / 0.0;
    static final float FN = -1.0f / 0.0;
    static final int MIN = -2147483648;
    static final java.lang.Object O;
    transient volatile int[][] arr;
    /**
     * @deprecated
     */
    T t;
    java.util.List<? extends U>[] g;
    java.lang.Object anon;

    public Shapes() { /* compiled code */ }"#
    );
    // The reference lines.
    assert_eq!(
        body_of(&classes, "p/E"),
        "\n    ;\n\n    private E() { /* compiled code */ }"
    );
    assert_eq!(
        body_of(&classes, "p/Empty"),
        "\n    public Empty() { /* compiled code */ }"
    );
}

#[test]
fn enum_interface_and_record_fields() {
    let Some(classes) = named_classes_of(&[(
        "p/Kind.java",
        "package p;\n\
         public enum Kind { ONE, @Deprecated TWO, THREE; int v; }\n\
         enum Only { A, B }\n\
         enum NoConstant { ; static int n; }\n\
         interface I { int K = 2; }\n\
         record Rec(int a) { static int s; }\n",
    )]) else {
        return;
    };
    for (top, body) in [
        (
            "p/Kind",
            "\n    ONE, /**\n     * @deprecated\n     */\n    TWO, THREE;\n\n    int v;\n\n    \
             private Kind() { /* compiled code */ }",
        ),
        (
            "p/Only",
            "\n    A, B;\n\n    private Only() { /* compiled code */ }",
        ),
        (
            "p/NoConstant",
            "\n    static int n;\n\n    private NoConstant() { /* compiled code */ }",
        ),
        ("p/I", "\n    int K = 2;"),
        (
            "p/Rec",
            "\n    static int s;\n\n    Rec(int a) { /* compiled code */ }\n\n    \
             public int a() { /* compiled code */ }",
        ),
    ] {
        assert_eq!(body_of(&classes, top), body);
    }
}

#[test]
fn a_column_counts_utf16_units() {
    let mut writer = Writer::default();
    writer.push("a\n𝕏 ");
    writer.name("N", Vec::new(), Member::Class);
    let place = &writer.view.places[0];
    assert_eq!((place.line, place.column), (1, 3));
}

/// The classes of `sources`, with the parameter names of the source.
fn named_classes_of(sources: &[(&str, &str)]) -> Option<HashMap<String, ClassFile>> {
    let directory = tempfile::tempdir().unwrap();
    let options = ["--release", "17", "-parameters"];
    let jar = compiled(directory.path(), sources, &options)?;
    read_classes(&jar, None).unwrap()
}

/// The reference lines have the parameter names IntelliJ makes up, so the
/// sources here declare those names; method annotations are left out.
#[test]
fn methods_are_those_of_the_kotlin_lsp() {
    let Some(classes) = named_classes_of(&[
        (
            "p/Shapes.java",
            r#"package p;
import java.util.*;
import java.util.function.*;
public abstract class Shapes<T extends Number & Comparable<T>, U> extends AbstractList<T>
    implements Runnable, Supplier<Map.Entry<? extends T, ? super U>> {
  Object last;
  static { System.out.println(); }
  protected Shapes(int i, String... strings) throws java.io.IOException {}
  Shapes() {}
  @Deprecated public <X extends Throwable, Y> Map<X, Y[]> m(X x, List<Y> list) throws X, IllegalStateException { return null; }
  public abstract void abs();
  public final synchronized native void nat();
  static strictfp void st(int[]... ints) {}
  public void run() {}
}
"#,
        ),
        (
            "p/Uses.java",
            "package p;\nimport java.util.*;\ninterface Uses { String a(List<String> list, \
             String[] strings, Map.Entry<String, ?> entry); }\n",
        ),
    ]) else {
        return;
    };
    assert_eq!(
        body_of(&classes, "p/Shapes"),
        r#"
    java.lang.Object last;

    protected Shapes(int i, java.lang.String... strings) throws java.io.IOException { /* compiled code */ }

    Shapes() { /* compiled code */ }

    /**
     * @deprecated
     */
    public <X extends java.lang.Throwable, Y> java.util.Map<X,Y[]> m(X x, java.util.List<Y> list) throws X, java.lang.IllegalStateException { /* compiled code */ }

    public abstract void abs();

    public final native synchronized void nat();

    static void st(int[]... ints) { /* compiled code */ }

    public void run() { /* compiled code */ }"#
    );
    assert_eq!(
        body_of(&classes, "p/Uses"),
        "\n    java.lang.String a(java.util.List<java.lang.String> list, java.lang.String[] strings, \
         java.util.Map.Entry<java.lang.String,?> entry);"
    );
    let view = render(&classes, "p/Shapes").unwrap();
    let constructor = Member::Method {
        name: "<init>".to_owned(),
        parameters: vec!["int".to_owned(), "java.lang.String...".to_owned()],
    };
    assert!(view.places.iter().any(|place| place.member == constructor));
}

#[test]
fn interface_record_and_annotation_methods() {
    let Some(classes) = named_classes_of(&[(
        "p/I.java",
        "package p;\n\
         public interface I { void f(); default int d() { return 1; } static void s() {} private void pr() {} }\n\
         record Rec(int a) { void m() {} }\n\
         record Own(int a) { public String toString() { return \"\"; } public final int hashCode() { return a; } }\n\
         class Bridge implements Comparable<Bridge> { public int compareTo(Bridge other) { return 0; } }\n\
         @interface Tag { String value() default \"d\"; int[] n() default {}; Class<?> c() default Object.class; \
         Deprecated a() default @Deprecated; E e() default E.ONE; }\n\
         enum E { ONE; E() {} static E of(int i) { return ONE; } }\n",
    )]) else {
        return;
    };
    for (top, body) in [
        (
            "p/I",
            "\n    void f();\n\n    default int d() { /* compiled code */ }\n\n    \
             static void s() { /* compiled code */ }\n\n    \
             private default void pr() { /* compiled code */ }",
        ),
        (
            "p/Rec",
            "\n    Rec(int a) { /* compiled code */ }\n\n    void m() { /* compiled code */ }\n\n    \
             public int a() { /* compiled code */ }",
        ),
        (
            "p/Own",
            "\n    Own(int a) { /* compiled code */ }\n\n    \
             public java.lang.String toString() { /* compiled code */ }\n\n    \
             public final int hashCode() { /* compiled code */ }\n\n    \
             public int a() { /* compiled code */ }",
        ),
        (
            "p/Bridge",
            "\n    Bridge() { /* compiled code */ }\n\n    \
             public int compareTo(p.Bridge other) { /* compiled code */ }",
        ),
        (
            "p/Tag",
            "\n    java.lang.String value() default \"d\";\n\n    int[] n() default {};\n\n    \
             java.lang.Class<?> c() default java.lang.Object.class;\n\n    \
             java.lang.Deprecated a() default @java.lang.Deprecated;\n\n    \
             p.E e() default p.E.ONE;",
        ),
        (
            "p/E",
            "\n    ONE;\n\n    private E() { /* compiled code */ }\n\n    \
             static p.E of(int i) { /* compiled code */ }",
        ),
    ] {
        assert_eq!(body_of(&classes, top), body);
    }
}

#[test]
fn an_unknown_parameter_name_is_its_number() {
    let Some(classes) = classes_of(&[(
        "p/A.java",
        "package p;\ninterface A { void f(int x, long y); }\n",
    )]) else {
        return;
    };
    assert_eq!(body_of(&classes, "p/A"), "\n    void f(int p1, long p2);");
}

#[test]
fn a_constructor_does_not_show_the_outer_instance() {
    let Some(classes) = classes_of(&[(
        "p/A.java",
        "package p;\nclass A { class In { In(int x) {} } static class Nested { Nested(A a) {} } }\n",
    )]) else {
        return;
    };
    for (top, parameters) in [("p/A$In", "int"), ("p/A$Nested", "p.A")] {
        let view = render(&classes, top).unwrap();
        let constructor = Member::Method {
            name: "<init>".to_owned(),
            parameters: vec![parameters.to_owned()],
        };
        assert_eq!(view.places[1].member, constructor);
    }
}
