//! Where a place in the JDK or a library is shown as: the one name both
//! servers' answers are written with, and none of the machine's paths.

/// How [`library_place`] starts, so a place in a library is told apart.
pub(super) const LIBRARY: &str = "<library>";

/// What a place in the JDK or a library is shown as: `<library>/`, then the
/// module or jar and the file's path inside it
/// (`<library>/java.base/java/lang/reflect/Array.java`). Each server has its
/// own copy of those files, and jdtls points at a class file
/// (`jdt://contents/java.base/java.lang.reflect/Array.class?…`) where
/// javak-lsp points at the source it extracted
/// (`file:///…/sources/src-…/java.base/java/lang/reflect/Array.java`), so
/// the file is what the two can agree on, not the line.
pub(super) fn library_place(uri: &str) -> Option<String> {
    if let Some(contents) = uri.strip_prefix("jdt://contents/") {
        let class = contents.split('?').next()?;
        let (container, rest) = class.split_once('/')?;
        let (package, file) = rest.rsplit_once('/')?;
        // jdtls names the class file (`Array.class`) or, since 1.5x, the
        // source file it would show (`Array.java`, the top-level class's
        // file for a nested one).
        // A Kotlin file is named with its own extension.
        if let Some(name) = file.strip_suffix(".kt") {
            return Some(format!(
                "{LIBRARY}/{container}/{}/{name}.kt",
                package.replace('.', "/")
            ));
        }
        let name = file
            .strip_suffix(".class")
            .or_else(|| file.strip_suffix(".java"))?;
        // A nested class's own class file (`Flags$StringJoiner.class`),
        // named where its class file does not say which source file it
        // comes from (compiled without `SourceFile`, as bcprov and xerces
        // are): it is in its top-level class's file.
        // Only a class file is named so; a class may begin its own name
        // with `$` (gson's `$Gson$Types`).
        let name = match (
            file.ends_with(".class"),
            name.get(1..).and_then(|rest| rest.find('$')),
        ) {
            (true, Some(at)) => &name[..at + 1],
            _ => name,
        };
        return Some(format!(
            "{LIBRARY}/{container}/{}/{name}.java",
            package.replace('.', "/")
        ));
    }
    // The Kotlin LSP points into the sources jar a library publishes
    // (`jar:///…/kotlin-stdlib-2.4.21-sources.jar!/jvmMain/kotlin/String.kt`),
    // where javak-lsp points at the same file extracted from it. The jar is
    // named as javak-lsp names it (`kotlin-stdlib-2.4.21.jar`). A class file
    // in a binary jar is no source file, and is left as it is.
    if let Some(jar) = uri.strip_prefix("jar://") {
        let (jar, inside) = jar.split_once("!/")?;
        // The JDK's own sources (`<jdk>/src.zip!/java.base/java/lang/
        // Throwable.java`, or `<jdk>/lib/src.zip!/…` in older JDKs) are named
        // as javak-lsp's copy of them is: by module, not by where the JDK is
        // installed.
        if jar.ends_with("/src.zip") && !inside.is_empty() {
            return Some(format!("{LIBRARY}/{inside}"));
        }
        let file = jar.rsplit('/').next()?;
        if inside.is_empty() {
            return None;
        }
        // A class file in a binary jar (`jackson-databind-2.17.1.jar!/com/
        // fasterxml/jackson/databind/JsonNode.class`) is where the Kotlin
        // LSP points for a library without sources in its cache; javak-lsp
        // points at the source of the same class
        // (`<library>/jackson-databind-2.17.1.jar/…/JsonNode.java`). The
        // place is named as the source file of the class (a nested class
        // is in its top-level class's file), and the range stays what each
        // server says: a line of decompiled text is not a line of the source.
        if let (Some(jar_name), Some(class)) = (file.strip_suffix(".jar"), inside.strip_suffix(".class"))
            && !jar_name.is_empty()
            && !jar_name.ends_with("-sources")
        {
            let (directory, stem) = class.rsplit_once('/').unwrap_or(("", class));
            let stem = match stem.get(1..).and_then(|rest| rest.find('$')) {
                Some(at) => &stem[..at + 1],
                None => stem,
            };
            let directory = if directory.is_empty() {
                String::new()
            } else {
                format!("{directory}/")
            };
            return Some(format!("{LIBRARY}/{file}/{directory}{stem}.java"));
        }
        // The Kotlin LSP's own binary description of `Boolean`, `String`…
        // (`util-8.jar!/kotlin/kotlin.kotlin_builtins`) where a project's
        // stdlib has no sources attached: a place of its own, named by jar.
        if file.ends_with(".jar") && inside.ends_with(".kotlin_builtins") {
            return Some(format!("{LIBRARY}/{file}/{inside}"));
        }
        let name = file.strip_suffix("-sources.jar")?;
        if name.is_empty() {
            return None;
        }
        return Some(format!("{LIBRARY}/{name}.jar/{inside}"));
    }
    let path = uri.strip_prefix("file://")?;
    let (_, extracted) = path.split_once("/sources/")?;
    let (folder, inside) = extracted.split_once('/')?;
    // A jar's folder is `<name>-sources-<16 hex digits>`; jdtls names the
    // jar (`spring-web-5.3.39.jar`) where the JDK has its module.
    if let Some((name, hash)) = folder.rsplit_once("-sources-")
        && !name.is_empty()
        && hash.len() == 16
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some(format!("{LIBRARY}/{name}.jar/{inside}"));
    }
    Some(format!("{LIBRARY}/{inside}"))
}

/// `text` with every place in the JDK or a library in it — a whole `uri`,
/// or a link inside hover markdown — named as [`library_place`] names it,
/// so jdtls's `jdt://contents/…?=<project>/<JDK path>` and javak-lsp's
/// extracted `file:///…/sources/…` compare equal, and neither holds a path
/// of the machine that recorded it. A place below a masked directory (the
/// fixture, its project) is the fixture's, not a library's, and is left.
pub(super) fn libraries_named(text: &str, prefixes: &[(String, String)]) -> String {
    let text = encoded_places_named(text);
    let text = text.as_str();
    const STARTS: [&str; 3] = ["jdt://contents/", "file://", "jar://"];
    // Where a URI ends inside markdown or a signature: a link's `)`, a
    // quote, a space.
    let ends = |c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '`' | '<' | '>');
    let mut named = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = STARTS.iter().filter_map(|scheme| rest.find(scheme)).min() {
        named.push_str(&rest[..start]);
        let uri = &rest[start..];
        let length = uri.find(ends).unwrap_or(uri.len());
        let (uri, after) = uri.split_at(length);
        let ours = prefixes
            .iter()
            .any(|(from, _)| uri.starts_with(from.as_str()));
        match library_place(uri).filter(|_| !ours) {
            Some(place) => named.push_str(&place),
            None => named.push_str(uri),
        }
        rest = after;
    }
    named.push_str(rest);
    named
}

/// The places the Kotlin LSP writes into a hover's `command:` links, where
/// the whole JSON of the command is URL-encoded
/// (`command:jetbrains.navigateToLocation?%5B%22jar%3A%2F%2F%2Fusr%2Flib%2F…
/// %2Flib%2Fsrc.zip%21%2Fjava.base%2Fjava%2Flang%2FThrowable.java%22%2C114%2C13%5D`):
/// each `jar:///…` one named as [`library_place`] names it, and encoded
/// again, so the machine's path to the JDK or the Gradle cache is gone. A
/// place that is not a library's is left as it is.
fn encoded_places_named(text: &str) -> String {
    const START: &str = "%22jar%3A%2F%2F";
    let mut named = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(START) {
        let after_quote = start + "%22".len();
        let Some(length) = rest[after_quote..].find("%22") else {
            break;
        };
        named.push_str(&rest[..after_quote]);
        let encoded = &rest[after_quote..after_quote + length];
        match library_place(&percent_decoded(encoded)) {
            Some(place) => named.push_str(&percent_encoded(&place)),
            None => named.push_str(encoded),
        }
        rest = &rest[after_quote + length..];
    }
    named.push_str(rest);
    named
}

pub(super) fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let pair = bytes
            .get(at + 1..at + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[at], pair) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                at += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

pub(super) fn percent_encoded(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                char::from(byte).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

#[test]
fn a_library_place_is_named_the_same_for_both_servers() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let jdtls = "jdt://contents/java.base/java.lang/String.java?=compat/%5C/usr%5C/lib%5C/jvm%5C/java-25%3Cjava.lang(String.class";
    let javak = "file:///tmp/x/sources/src-1a2b/java.base/java/lang/String.java";
    assert_eq!(
        libraries_named(jdtls, &prefixes),
        "<library>/java.base/java/lang/String.java"
    );
    assert_eq!(
        libraries_named(javak, &prefixes),
        "<library>/java.base/java/lang/String.java"
    );
    assert_eq!(
        libraries_named(
            &format!("see [String]({jdtls}) and [it]({javak})."),
            &prefixes
        ),
        "see [String](<library>/java.base/java/lang/String.java) and [it](<library>/java.base/java/lang/String.java)."
    );
}

#[test]
fn a_jar_place_names_the_jar() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let javak = "file:///tmp/x/sources/spring-web-5.3.39-sources-0123456789abcdef/org/springframework/web/Foo.java";
    assert_eq!(
        libraries_named(javak, &prefixes),
        "<library>/spring-web-5.3.39.jar/org/springframework/web/Foo.java"
    );
}

#[test]
fn a_sources_jar_place_of_the_kotlin_lsp_names_the_jar_like_javak_lsp_does() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let kotlin_lsp = "jar:///root/.gradle/caches/modules-2/files-2.1/org.jetbrains.kotlin/kotlin-stdlib/2.4.21/31672572c7a0ed30a6050ad8a607887719890381/kotlin-stdlib-2.4.21-sources.jar!/jvmMain/kotlin/String.kt";
    let javak = "file:///tmp/x/sources/kotlin-stdlib-2.4.21-sources-0123456789abcdef/jvmMain/kotlin/String.kt";
    let named = "<library>/kotlin-stdlib-2.4.21.jar/jvmMain/kotlin/String.kt";
    assert_eq!(libraries_named(kotlin_lsp, &prefixes), named);
    assert_eq!(libraries_named(javak, &prefixes), named);
    assert_eq!(
        libraries_named(
            "jar:///root/.gradle/caches/modules-2/files-2.1/io.arrow-kt/arrow-core-jvm/1.2.4/280e89f3ac4588495a48469f3b77fab7b0e4aec0/arrow-core-jvm-1.2.4-sources.jar!/commonMain/arrow/core/Either.kt",
            &prefixes
        ),
        "<library>/arrow-core-jvm-1.2.4.jar/commonMain/arrow/core/Either.kt"
    );
}

#[test]
fn a_place_in_the_jdk_sources_of_the_kotlin_lsp_names_the_module_like_javak_lsp_does() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let kotlin_lsp = "jar:///usr/lib/jvm/java-25-openjdk-amd64/lib/src.zip!/java.base/java/lang/Throwable.java";
    let javak = "file:///tmp/x/sources/src-0123456789abcdef/java.base/java/lang/Throwable.java";
    let named = "<library>/java.base/java/lang/Throwable.java";
    assert_eq!(libraries_named(kotlin_lsp, &prefixes), named);
    assert_eq!(libraries_named(javak, &prefixes), named);
}

#[test]
fn a_jdk_source_zip_at_the_top_of_the_jdk_is_named_by_module_like_javak_lsp_does() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let named = "<library>/java.base/java/util/concurrent/ConcurrentHashMap.java";
    let javak = "file:///tmp/x/sources/src-0123456789abcdef/java.base/java/util/concurrent/ConcurrentHashMap.java";
    assert_eq!(
        libraries_named(
            "jar:///usr/lib/jvm/temurin-25-jdk-amd64/src.zip!/java.base/java/util/concurrent/ConcurrentHashMap.java",
            &prefixes
        ),
        named
    );
    assert_eq!(libraries_named(javak, &prefixes), named);
    assert_eq!(
        libraries_named(
            "jar:///usr/lib/jvm/temurin-21-jdk-amd64/src.zip!/java.base/java/util/concurrent/ConcurrentHashMap.java",
            &prefixes
        ),
        named
    );
    // The same zip in a command link, its path URL-encoded.
    assert_eq!(
        libraries_named(
            "command:jetbrains.navigateToLocation?%5B%22jar%3A%2F%2F%2Fusr%2Flib%2Fjvm%2Ftemurin-25-jdk-amd64%2Fsrc.zip%21%2Fjava.base%2Fjava%2Futil%2Fconcurrent%2FConcurrentHashMap.java%22%2C974%2C19%5D",
            &prefixes
        ),
        "command:jetbrains.navigateToLocation?%5B%22%3Clibrary%3E%2Fjava.base%2Fjava%2Futil%2Fconcurrent%2FConcurrentHashMap.java%22%2C974%2C19%5D"
    );
    // A zip that is not a JDK's source zip is left as it is.
    let other = "jar:///x/mysrc.zip!/a/B.java";
    assert_eq!(libraries_named(other, &prefixes), other);
}

#[test]
fn a_class_file_in_a_binary_jar_is_named_as_the_source_file_of_its_class() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let class = "jar:///root/.gradle/caches/modules-2/files-2.1/com.fasterxml.jackson.core/jackson-databind/2.17.1/524dcbcc/jackson-databind-2.17.1.jar!/com/fasterxml/jackson/databind/JsonNode.class";
    let javak = "file:///tmp/x/sources/jackson-databind-2.17.1-sources-0123456789abcdef/com/fasterxml/jackson/databind/JsonNode.java";
    let named = "<library>/jackson-databind-2.17.1.jar/com/fasterxml/jackson/databind/JsonNode.java";
    assert_eq!(libraries_named(class, &prefixes), named);
    assert_eq!(libraries_named(javak, &prefixes), named);
    // A nested class is in its top-level class's file.
    assert_eq!(
        libraries_named(
            "jar:///x/a-1.jar!/org/a/Outer$Inner.class",
            &prefixes
        ),
        "<library>/a-1.jar/org/a/Outer.java"
    );
}

#[test]
fn the_kotlin_lsps_builtins_are_a_place_named_by_their_jar() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let builtins = "jar:///root/.cache/javak-lsp/kotlin-lsp/271.6135.0/kotlin-server-271.6135.0/lib/util-8.jar!/kotlin/kotlin.kotlin_builtins";
    assert_eq!(
        libraries_named(builtins, &prefixes),
        "<library>/util-8.jar/kotlin/kotlin.kotlin_builtins"
    );
}

#[test]
fn a_place_in_an_encoded_command_link_names_the_library_not_the_machine() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let hover = "From class: [`java.lang.Throwable`](command:jetbrains.navigateToLocation?%5B%22jar%3A%2F%2F%2Fusr%2Flib%2Fjvm%2Fjava-25-openjdk-amd64%2Flib%2Fsrc.zip%21%2Fjava.base%2Fjava%2Flang%2FThrowable.java%22%2C114%2C13%5D)";
    assert_eq!(
        libraries_named(hover, &prefixes),
        "From class: [`java.lang.Throwable`](command:jetbrains.navigateToLocation?%5B%22%3Clibrary%3E%2Fjava.base%2Fjava%2Flang%2FThrowable.java%22%2C114%2C13%5D)"
    );
    // Not a place of a library: left as it is.
    let other = "command:x?%5B%22jar%3A%2F%2F%2Ftmp%2Fa.txt%22%5D";
    assert_eq!(libraries_named(other, &prefixes), other);
}

