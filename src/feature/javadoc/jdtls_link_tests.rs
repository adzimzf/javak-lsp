use super::*;

/// A link of jsoup (a Maven project) to `javax.xml.xpath`, on the JDK
/// at `/usr/lib/jvm/java-25-openjdk-amd64`.
fn xpath(class: &str, line: u32) -> Option<String> {
    jdtls_jdk_link(
        "jsoup",
        true,
        "/usr/lib/jvm/java-25-openjdk-amd64",
        25,
        "java.xml",
        "javax.xml.xpath",
        &format!("{class}.java"),
        &format!("{class}.class"),
        line,
    )
}

/// What jdtls 1.63 answered for a hover of `XPathExpression` in jsoup.
#[test]
fn a_link_to_the_jdk_is_the_one_jdtls_writes() {
    let jdtls = |class: &str, line: u32| {
        format!(
            "jdt://contents/java.xml/javax.xml.xpath/{class}.java?=jsoup/%5C/usr%5C/lib%5C/jvm%5C/java-25-openjdk-amd64%5C/lib%5C/jrt-fs.jar%60java.xml=/javadoc_location=/https:%5C/%5C/docs.oracle.com%5C/en%5C/java%5C/javase%5C/25%5C/docs%5C/api%5C/=/=/maven.pomderived=/true=/%3Cjavax.xml.xpath%28{class}.class#{line}"
        )
    };
    for (class, line, length) in [
        ("XPathVariableResolver", 44, 329),
        ("XPathExpressionException", 35, 335),
        ("XPathFunctionResolver", 52, 329),
        ("XPathConstants", 38, 315),
        ("XPathExpression", 102, 318),
    ] {
        let link = xpath(class, line).unwrap();
        assert_eq!(link, jdtls(class, line));
        assert_eq!(link.len(), length);
    }
}

#[test]
fn a_nested_class_is_its_own_class_file_in_its_top_level_classs_file() {
    let link = jdtls_jdk_link(
        "app",
        true,
        "/jdk",
        21,
        "java.base",
        "java.util",
        "Map.java",
        "Map$Entry.class",
        7,
    )
    .unwrap();
    assert!(
        link.starts_with("jdt://contents/java.base/java.util/Map.java?=app/"),
        "{link}"
    );
    assert!(link.ends_with("%3Cjava.util%28Map$Entry.class#7"), "{link}");
}

#[test]
fn a_path_is_escaped_as_jdt_and_java_net_uri_escape_it() {
    let link = jdtls_jdk_link(
        "my app",
        true,
        "/opt/jdk (21)",
        21,
        "java.base",
        "java.util",
        "List.java",
        "List.class",
        1,
    )
    .unwrap();
    // A space is quoted; the memento's `\(` is quoted, its `(` then
    // escaped by cleanupURL, and `)` left.
    assert!(
        link.contains("=my%20app/%5C/opt%5C/jdk%20%5C%2821)%5C/lib"),
        "{link}"
    );
}

#[test]
fn only_a_maven_project_on_a_jdk_11_or_later_is_known() {
    assert_eq!(
        jdtls_jdk_link(
            "app",
            false,
            "/jdk",
            21,
            "java.base",
            "java.util",
            "List.java",
            "List.class",
            1
        ),
        None
    );
    assert_eq!(
        jdtls_jdk_link(
            "app",
            true,
            "/jdk",
            8,
            "java.base",
            "java.util",
            "List.java",
            "List.class",
            1
        ),
        None
    );
}

/// Links whose jdtls links are 300 characters long.
struct LongLinks;

impl Resolve for LongLinks {
    fn link(&self, target: &str) -> Option<String> {
        Some(format!("<library>/{target}.java"))
    }

    fn value(&self, _target: &str) -> Option<(String, String)> {
        None
    }

    fn link_length(&self, _target: &str) -> Option<usize> {
        Some(300)
    }
}

#[test]
fn a_column_is_as_wide_as_its_widest_cell_with_jdtlss_links() {
    let markdown = javadoc_markdown(
        "/** <table><tr><th>A</th><th>B</th></tr><tr><td>x</td><td>see {@link Foo}</td></tr></table> */",
        &LongLinks,
        None,
    );
    // ` see [Foo](<library>/Foo.java) `, its link 300 long.
    let separator = markdown
        .lines()
        .find(|line| line.starts_with("|-"))
        .unwrap();
    let widths: Vec<usize> = separator
        .trim_matches('|')
        .split('|')
        .map(str::len)
        .collect();
    assert_eq!(widths, vec![3, " see [Foo]() ".len() + 300]);
    assert!(!markdown.contains(LINK_WIDTH), "{markdown:?}");
    assert!(
        markdown.contains("| see [Foo](<library>/Foo.java) |"),
        "{markdown}"
    );
}

#[test]
fn a_link_outside_a_table_has_no_mark() {
    let markdown = javadoc_markdown(
        "/** see {@link Foo}\n<table><tr><td>x</td></tr></table> */",
        &LongLinks,
        None,
    );
    assert!(!markdown.contains(LINK_WIDTH), "{markdown:?}");
    assert!(
        markdown.starts_with("see [Foo](<library>/Foo.java)"),
        "{markdown}"
    );
}

#[test]
fn a_cite_in_a_link_is_one_line_with_no_space_at_its_ends() {
    let markdown = javadoc_markdown(
        "/** See <a href=\"u\"><cite>Java Object\n * Serialization\n * Specification.</cite></a> and <a href=\"v\"><cite>\n * The Spec,</cite></a> end. */",
        &LongLinks,
        None,
    );
    assert!(
        markdown.contains("[Java Object Serialization Specification.](u)"),
        "{markdown:?}"
    );
    assert!(markdown.contains("[The Spec,](v)"), "{markdown:?}");
}
