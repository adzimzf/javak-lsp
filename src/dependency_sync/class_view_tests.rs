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
    let head = view.text.strip_suffix(" {\n}").unwrap().to_owned();
    let [place] = view.places.as_slice() else {
        panic!("one place expected: {:?}", view.places);
    };
    assert_eq!((&place.class, &place.member), (&Vec::new(), &Member::Class));
    let line = view.text.split('\n').nth(place.line as usize).unwrap();
    let units: Vec<u16> = line.encode_utf16().skip(place.column as usize).collect();
    let simple = top.rsplit('/').next().unwrap();
    assert!(String::from_utf16(&units).unwrap().starts_with(simple));
    head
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
fn a_column_counts_utf16_units() {
    let mut writer = Writer::default();
    writer.push("a\n𝕏 ");
    writer.name("N", Vec::new(), Member::Class);
    let place = &writer.view.places[0];
    assert_eq!((place.line, place.column), (1, 3));
}
