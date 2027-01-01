use std::io::Read;
use std::path::Path;

use super::*;
use crate::dependency_sync::stubs::tests::compiled;

/// The classes `javac --release 17` makes of `sources`; `None` where there
/// is no `javac`.
fn classes_of(sources: &[(&str, &str)]) -> Option<HashMap<String, ClassFile>> {
    let directory = tempfile::tempdir().unwrap();
    let jar = compiled(directory.path(), sources, &["--release", "17"])?;
    Some(with_type_annotations(&jar))
}

fn with_type_annotations(jar: &Path) -> HashMap<String, ClassFile> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar).unwrap()).unwrap();
    let mut classes = HashMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        if !entry.name().ends_with(".class") {
            continue;
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).unwrap();
        let class = classfile::parse_with_type_annotations(&bytes).unwrap();
        classes.insert(class.name.clone(), class);
    }
    classes
}

/// The view of `top` up to the end of its declaration line, checking the
/// shape of the rest and the place of the class name.
fn declared(classes: &HashMap<String, ClassFile>, top: &str) -> String {
    let view = render(classes, top, 4).unwrap();
    let (head, _) = view.text.split_once(" {\n").unwrap();
    let place = &view.places[0];
    assert_eq!((&place.class, &place.member), (&Vec::new(), &Member::Class));
    let line = view.text.split('\n').nth(place.line as usize).unwrap();
    let units: Vec<u16> = line.encode_utf16().skip(place.column as usize).collect();
    let simple = top.rsplit('/').next().unwrap();
    assert!(String::from_utf16(&units).unwrap().starts_with(simple));
    head.to_owned()
}

/// Check that the name of each place is where the place says, after the
/// class names of its path.
fn check_places(view: &ClassView, top: &str) {
    let lines: Vec<&str> = view.text.split('\n').collect();
    let top = top.rsplit('/').next().unwrap();
    for place in &view.places {
        let class = place.class.last().map_or(top, String::as_str);
        let (name, ends): (&str, &[char]) = match &place.member {
            Member::Class => (class, &[' ', '<', '(']),
            Member::Field(name) => (name, &[';', ',', ' ']),
            Member::Method { name, .. } if name == "<init>" => (class, &['(']),
            Member::Method { name, .. } => (name, &['(']),
        };
        let units: Vec<u16> = lines[place.line as usize]
            .encode_utf16()
            .skip(place.column as usize)
            .collect();
        let at = String::from_utf16(&units).unwrap();
        let after = at.strip_prefix(name).unwrap();
        assert!(after.starts_with(ends), "{name}: {at}");
    }
}

/// The body of `top` without its braces, checking the place of each member.
fn body_of(classes: &HashMap<String, ClassFile>, top: &str) -> String {
    let view = render(classes, top, 4).unwrap();
    check_places(&view, top);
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
         @java.lang.Deprecated\n\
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
    assert_eq!(render(&classes, "p/Missing", 4), None);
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
    // The reference lines.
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
    @java.lang.Deprecated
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
            "\n    ONE, /**\n     * @deprecated\n     */\n    @java.lang.Deprecated\n    TWO, THREE;\n\n    int v;\n\n    \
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
    Some(with_type_annotations(&jar))
}

/// The reference lines have the parameter names IntelliJ makes up, so the
/// sources here declare those names.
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
    @java.lang.Deprecated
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
    let view = render(&classes, "p/Shapes", 4).unwrap();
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
        let view = render(&classes, top, 4).unwrap();
        let constructor = Member::Method {
            name: "<init>".to_owned(),
            parameters: vec![parameters.to_owned()],
        };
        assert_eq!(view.places[1].member, constructor);
    }
}

/// The whole reference texts. The sources declare the parameter names
/// IntelliJ makes up.
#[test]
fn the_whole_text_is_that_of_the_kotlin_lsp() {
    let Some(classes) = named_classes_of(&[
        (
            "p/Shapes.java",
            r#"package p;
import java.lang.annotation.*;
import java.util.*;
import java.util.function.*;
@Deprecated
@SuppressWarnings("x")
public abstract class Shapes<T extends Number & Comparable<T>, U> extends AbstractList<T> implements Runnable, Supplier<Map.Entry<? extends T, ? super U>> {
  public static final int A = 1; public static final long L = -5L; public static final float F = 1.5f; static final double D = Double.NaN;
  protected static final String S = "a\"b\n\té"; private static final char C = '\''; static final boolean B = true; static final byte BY = 3; static final short SH = 4;
  static final double PI = Double.POSITIVE_INFINITY; static final float FN = Float.NEGATIVE_INFINITY; static final int MIN = Integer.MIN_VALUE;
  static final Object O = null; transient volatile int[] arr[]; @Deprecated T t; List<? extends U>[] g;
  static { System.out.println(); }
  protected Shapes(int i, String... strings) throws java.io.IOException {}
  Shapes() {}
  @Deprecated public <X extends Throwable, Y> Map<X, Y[]> m(final X x, @Tag(value="q", n={1,2}, k=Kind.TWO, c=String.class, a=@Deprecated) List<Y> list) throws X, IllegalStateException { return null; }
  public abstract void abs();
  public final synchronized native void nat();
  static strictfp void st(int[]... ints) {}
  public void run() {}
  private class Inner { int z; class Deep {} }
  static class Nested<Q> { Q q; Nested(Q q) {} }
  interface I { int K = 2; void f(); default int d() { return 1; } static void s() {} private void pr() {} }
  enum Kind { ONE, TWO { void z() {} }; int v; Kind() {} void z() {} }
  @Retention(RetentionPolicy.RUNTIME) @Target({ElementType.PARAMETER, ElementType.METHOD}) @interface Tag { String value() default "d"; int[] n() default {}; Kind k() default Kind.ONE; Class<?> c() default Object.class; Deprecated a() default @Deprecated; }
  record Rec<Z>(int a, @Tag Z... b) { static int s; Rec { } void m() {} }
  sealed interface Seal permits P1, P2 {} static final class P1 implements Seal {} static non-sealed class P2 implements Seal {}
  Object anon = new Object() {};
}
"#,
        ),
        (
            "p/Uses.java",
            r#"package p;
import java.lang.annotation.*;
import java.util.*;
@Target({ElementType.TYPE_USE}) @interface Ann {}
interface Uses { @Ann String a(@Ann List<@Ann String> list, String @Ann [] strings, Map.@Ann Entry<String, ?> entry); }
"#,
        ),
        ("p/E.java", "package p;\npublic enum E {}\n"),
        ("p/Empty.java", "package p;\npublic class Empty {}\n"),
        (
            "NoPkg.java",
            r#"public interface NoPkg { int a(); int b(); }
"#,
        ),
    ]) else {
        return;
    };
    for (top, text) in [
        (
            "p/Shapes",
            r#"
  // IntelliJ API Decompiler stub source generated from a class file
  // Implementation of methods is not available

package p;

/**
 * @deprecated
 */
@java.lang.Deprecated
public abstract class Shapes <T extends java.lang.Number & java.lang.Comparable<T>, U> extends java.util.AbstractList<T> implements java.lang.Runnable, java.util.function.Supplier<java.util.Map.Entry<? extends T,? super U>> {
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
    @java.lang.Deprecated
    T t;
    java.util.List<? extends U>[] g;
    java.lang.Object anon;

    protected Shapes(int i, java.lang.String... strings) throws java.io.IOException { /* compiled code */ }

    Shapes() { /* compiled code */ }

    /**
     * @deprecated
     */
    @java.lang.Deprecated
    public <X extends java.lang.Throwable, Y> java.util.Map<X,Y[]> m(X x, @p.Shapes.Tag(value = "q", n = {1, 2}, k = p.Shapes.Kind.TWO, c = java.lang.String.class, a = @java.lang.Deprecated) java.util.List<Y> list) throws X, java.lang.IllegalStateException { /* compiled code */ }

    public abstract void abs();

    public final native synchronized void nat();

    static void st(int[]... ints) { /* compiled code */ }

    public void run() { /* compiled code */ }

    static class P2 implements p.Shapes.Seal {
        P2() { /* compiled code */ }
    }

    static final class P1 implements p.Shapes.Seal {
        P1() { /* compiled code */ }
    }

    static sealed interface Seal permits p.Shapes.P1, p.Shapes.P2 {
    }

    static final record Rec<Z>(int a, Z... b) {
        static int s;

        Rec(int a, @p.Shapes.Tag Z... b) { /* compiled code */ }

        void m() { /* compiled code */ }

        public int a() { /* compiled code */ }

        @p.Shapes.Tag
        public Z[] b() { /* compiled code */ }
    }

    @java.lang.annotation.Retention(java.lang.annotation.RetentionPolicy.RUNTIME)
    @java.lang.annotation.Target({java.lang.annotation.ElementType.PARAMETER, java.lang.annotation.ElementType.METHOD})
    static @interface Tag {
        java.lang.String value() default "d";

        int[] n() default {};

        p.Shapes.Kind k() default p.Shapes.Kind.ONE;

        java.lang.Class<?> c() default java.lang.Object.class;

        java.lang.Deprecated a() default @java.lang.Deprecated;
    }

    static sealed enum Kind permits p.Shapes$Kind$1 {
        ONE, TWO;

        int v;

        private Kind() { /* compiled code */ }

        void z() { /* compiled code */ }
    }

    static interface I {
        int K = 2;

        void f();

        default int d() { /* compiled code */ }

        static void s() { /* compiled code */ }

        private default void pr() { /* compiled code */ }
    }

    static class Nested <Q> {
        Q q;

        Nested(Q q) { /* compiled code */ }
    }

    private class Inner {
        int z;

        private Inner() { /* compiled code */ }

        class Deep {
            Deep() { /* compiled code */ }
        }
    }
}"#,
        ),
        (
            "p/E",
            r#"
  // IntelliJ API Decompiler stub source generated from a class file
  // Implementation of methods is not available

package p;

public enum E {
    ;

    private E() { /* compiled code */ }
}"#,
        ),
        (
            "p/Empty",
            r#"
  // IntelliJ API Decompiler stub source generated from a class file
  // Implementation of methods is not available

package p;

public class Empty {
    public Empty() { /* compiled code */ }
}"#,
        ),
        (
            "p/Uses",
            r#"
  // IntelliJ API Decompiler stub source generated from a class file
  // Implementation of methods is not available

package p;

interface Uses {
    java.lang.@p.Ann String a(java.util.@p.Ann List<java.lang.@p.Ann String> list, java.lang.String @p.Ann [] strings, java.util.Map.@p.Ann Entry<java.lang.String,?> entry);
}"#,
        ),
        (
            "NoPkg",
            r#"
  // IntelliJ API Decompiler stub source generated from a class file
  // Implementation of methods is not available

public interface NoPkg {
    int a();

    int b();
}"#,
        ),
    ] {
        let view = render(&classes, top, 4).unwrap();
        assert_eq!(view.text, text);
        check_places(&view, top);
    }
}

#[test]
fn a_place_has_the_path_of_its_nested_class() {
    let Some(classes) = classes_of(&[(
        "p/A.java",
        "package p;\n\
         public interface A { @Deprecated class B { public enum C { ; static class D { int f; } } } }\n",
    )]) else {
        return;
    };
    let view = render(&classes, "p/A", 4).unwrap();
    check_places(&view, "p/A");
    let (_, body) = view.text.split_once("public interface A {").unwrap();
    assert_eq!(
        body,
        r#"
    /**
     * @deprecated
     */
    @java.lang.Deprecated
    static class B {
        public B() { /* compiled code */ }

        public static enum C {
            ;

            private C() { /* compiled code */ }

            static class D {
                int f;

                D() { /* compiled code */ }
            }
        }
    }
}"#
    );
    let field = view
        .places
        .iter()
        .find(|place| place.member == Member::Field("f".to_owned()))
        .unwrap();
    assert_eq!(field.class, ["B", "C", "D"]);
    let classes: Vec<String> = view
        .places
        .iter()
        .filter(|place| place.member == Member::Class)
        .map(|place| place.class.join("."))
        .collect();
    assert_eq!(classes, ["", "B", "B.C", "B.C.D"]);
}

const MARKS: &str = r#"package p;
import java.lang.annotation.*;
import java.util.*;
@Target({ElementType.TYPE_USE, ElementType.TYPE_PARAMETER}) @interface A {}
@Retention(RetentionPolicy.RUNTIME) @interface V {}
@interface I {}
"#;

/// Each place a type annotation can be (JVMS 4.7.20.1 targets, 4.7.20.2
/// paths), outside `Code`.
#[test]
fn a_type_annotation_is_before_the_simple_name_of_its_type() {
    let Some(classes) = named_classes_of(&[
        ("p/A.java", MARKS),
        (
            "p/T.java",
            r#"package p;
import java.util.*;
class Outer<X> { class In { class Deep {} } static class Nested {} }
abstract class T<@A K, V extends @A Object & @A Comparable<V>> extends @A AbstractList<K> implements @A Runnable {
  int @A [] @A [] a; int[] @A [] b; @A int c; List<@A ?> d; List<@A ? extends @A K> e; List<? super @A String>[] f;
  Outer.@A Nested g; Outer<@A K>.@A In h; Outer<K>.In.@A Deep i; Map<String, @A Integer[]> j;
  T() {}
  abstract <@A X extends @A Number> @A X m(@A String @A ... s) throws @A Exception;
  abstract void n(int x, @A K k) throws @A RuntimeException, Error;
}
"#,
        ),
    ]) else {
        return;
    };
    assert_eq!(
        line_of(&classes, "p/T"),
        "abstract class T <@p.A K, V extends java.lang.@p.A Object & \
         java.lang.@p.A Comparable<V>> extends java.util.@p.A AbstractList<K> \
         implements java.lang.@p.A Runnable"
    );
    assert_eq!(
        body_of(&classes, "p/T"),
        r#"
    int @p.A [] @p.A [] a;
    int[] @p.A [] b;
    @p.A int c;
    java.util.List<@p.A ?> d;
    java.util.List<@p.A ? extends @p.A K> e;
    java.util.List<? super java.lang.@p.A String>[] f;
    p.Outer.@p.A Nested g;
    p.Outer<@p.A K>.@p.A In h;
    p.Outer<K>.In.@p.A Deep i;
    java.util.Map<java.lang.String,java.lang.@p.A Integer[]> j;

    T() { /* compiled code */ }

    abstract <@p.A X extends java.lang.@p.A Number> @p.A X m(java.lang.@p.A String @p.A ... s) throws java.lang.@p.A Exception;

    abstract void n(int x, @p.A K k) throws java.lang.@p.A RuntimeException, java.lang.Error;"#
    );
    // A place names the types without annotations.
    let view = render(&classes, "p/T", 4).unwrap();
    let method = Member::Method {
        name: "m".to_owned(),
        parameters: vec!["java.lang.String...".to_owned()],
    };
    assert!(view.places.iter().any(|place| place.member == method));
}

/// Visible annotations are first; the parameters javac adds to an inner
/// class's or an enum's constructor do not move an annotation.
#[test]
fn annotations_of_declarations_and_parameters() {
    let Some(classes) = named_classes_of(&[
        ("p/A.java", MARKS),
        (
            "p/T.java",
            r#"package p;
@I @V class T {
  class In { In(@I @V String s, @A int n) {} }
  enum E { @V ONE(1); E(@V int n) {} }
  record R(@V int a) {}
}
"#,
        ),
    ]) else {
        return;
    };
    let text = render(&classes, "p/T", 4).unwrap().text;
    for part in [
        "\n@p.V\n@p.I\nclass T {",
        "In(@p.V @p.I java.lang.String s, @p.A int n)",
        "        @p.V\n        ONE;",
        "private E(@p.V int n)",
        "record R(@p.V int a)",
    ] {
        assert!(text.contains(part), "{part} not in {text}");
    }
}

#[test]
fn an_annotation_only_a_compiler_names_is_left_out() {
    let annotation = |descriptor: &str| Annotation {
        descriptor: descriptor.to_owned(),
        elements: Vec::new(),
    };
    assert!(shows_annotation(&annotation("La/B;")));
    assert!(!shows_annotation(&annotation("La/B+C;")));
    assert!(!shows_annotation(&annotation("La/B-C;")));
}

#[test]
fn each_level_is_indented_by_the_indent_size() {
    let Some(classes) = classes_of(&[(
        "p/A.java",
        "package p; public class A { public static class B { @Deprecated public int c; } }",
    )]) else {
        return;
    };
    let view = render(&classes, "p/A", 2).unwrap();
    check_places(&view, "p/A");
    assert!(view.text.contains(
        "\n  public static class B {\n    /**\n     * @deprecated\n     */\n    \
         @java.lang.Deprecated\n    public int c;\n"
    ));
}

/// JLS 8.4.1: an annotation between the type and `...` is still a variable
/// arity parameter, of the array type `Object[]`.
#[test]
fn an_annotated_varargs_parameter_is_a_varargs_parameter() {
    let Some(classes) = named_classes_of(&[
        ("p/A.java", MARKS),
        (
            "p/W.java",
            r#"package p;
class W { void m(int x, Object @A ... args) {} void n(@A String @A ... s) {} }
"#,
        ),
    ]) else {
        return;
    };
    let view = render(&classes, "p/W", 4).unwrap();
    assert!(view.text.contains("void m(int x, java.lang.Object @p.A ... args)"));
    let method = |name: &str, parameters: &[&str]| Member::Method {
        name: name.to_owned(),
        parameters: parameters.iter().map(|p| (*p).to_owned()).collect(),
    };
    let m = method("m", &["int", "java.lang.Object..."]);
    assert!(view.places.iter().any(|place| place.member == m));
    assert!(view.places.iter().any(|place| place.member == method("n", &["java.lang.String..."])));
}
