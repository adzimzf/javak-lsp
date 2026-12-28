//! Lombok on an enum: Lombok 1.18.36 accepts `@Getter`, the constructor
//! annotations and `@ToString` there, and the constructor is private.

use crate::parser::Syntax;

fn generated(source: &str) -> Vec<String> {
    let tree = super::super::Java.tree(source);
    tree.walk()
        .into_iter()
        .filter(|node| {
            matches!(
                node.kind.as_str(),
                "class_body" | "enum_body" | "enum_body_declarations"
            )
        })
        .flat_map(|body| body.children.iter().filter(|child| child.is_generated()))
        .map(|member| member.text.clone())
        .collect()
}

#[test]
fn getter_on_the_enum_generates_a_getter_per_field() {
    let source = "import lombok.Getter;\n@Getter\nenum E {\n    A(1);\n    private final Integer dbValue;\n    E(Integer v) { dbValue = v; }\n}\n";
    assert_eq!(generated(source), ["public Integer getDbValue() {}"]);
}

#[test]
fn getter_on_a_field_of_an_enum() {
    let source = "import lombok.Getter;\nenum E {\n    A(1);\n    @Getter private final int n;\n    private int m;\n    E(int v) { n = v; }\n}\n";
    assert_eq!(generated(source), ["public int getN() {}"]);
}

#[test]
fn a_written_getter_stops_the_generated_one() {
    let source = "import lombok.Getter;\n@Getter\nenum E {\n    A;\n    private int n;\n    int getN() { return n; }\n}\n";
    assert!(generated(source).is_empty());
}

#[test]
fn all_args_constructor_of_an_enum_is_private() {
    let source = "import lombok.*;\n@AllArgsConstructor(access = AccessLevel.PUBLIC)\nenum E {\n    A(1);\n    private final int n;\n}\n";
    assert_eq!(generated(source), ["private E(int n) {}"]);
}

#[test]
fn a_constant_with_a_body_does_not_change_the_members() {
    let source = "import lombok.Getter;\n@Getter\nenum E {\n    A(1) { void f() {} };\n    private final int n;\n    E(int v) { n = v; }\n}\n";
    assert_eq!(generated(source), ["public int getN() {}"]);
}

#[test]
fn an_enum_nested_in_a_class() {
    let source = "import lombok.Getter;\nclass C {\n    @Getter\n    enum E {\n        A(1);\n        private final int n;\n    }\n}\n";
    assert_eq!(generated(source), ["public int getN() {}"]);
}

#[test]
fn an_enum_without_a_semicolon_gets_a_constructor() {
    let source = "import lombok.NoArgsConstructor;\n@NoArgsConstructor\nenum E {\n    A, B\n}\n";
    assert_eq!(generated(source), ["private E() {}"]);
}

#[test]
fn annotations_lombok_rejects_on_an_enum_generate_nothing() {
    for annotation in [
        "Setter",
        "Data",
        "Value",
        "Builder",
        "EqualsAndHashCode",
    ] {
        let source = format!(
            "import lombok.{annotation};\n@{annotation}\nenum E {{\n    A(1);\n    private int n;\n}}\n"
        );
        assert!(generated(&source).is_empty(), "@{annotation}");
    }
}
