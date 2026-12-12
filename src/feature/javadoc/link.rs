/// The link jdtls writes to a declaration of the JDK, in a project built
/// by Maven (m2e marks the JDK's entry `maven.pomderived`) on a JDK 11 or
/// later (whose javadoc jdtls names by its version): its class file's
/// handle (JDT's memento of the project, the JDK's `jrt-fs.jar` and
/// module, the entry's attributes, the package and the class file) as the
/// query of a `jdt://contents/<module>/<package>/<source file>` URI, and
/// the line of the declaration's name as its fragment. `None` for
/// any other project or JDK.
#[allow(clippy::too_many_arguments)]
pub fn jdtls_jdk_link(
    project: &str,
    maven: bool,
    jdk_home: &str,
    jdk_major: u32,
    module: &str,
    package: &str,
    source_file: &str,
    class_file: &str,
    line: u32,
) -> Option<String> {
    if !maven || jdk_major < 11 {
        return None;
    }
    let javadoc = format!("https://docs.oracle.com/en/java/javase/{jdk_major}/docs/api/");
    let mut handle = String::from("=");
    memento_escaped(&mut handle, project);
    handle.push('/');
    memento_escaped(
        &mut handle,
        &format!("{}/lib/jrt-fs.jar", jdk_home.trim_end_matches('/')),
    );
    handle.push('`');
    memento_escaped(&mut handle, module);
    for (name, value) in [
        ("javadoc_location", javadoc.as_str()),
        ("maven.pomderived", "true"),
    ] {
        handle.push_str("=/");
        memento_escaped(&mut handle, name);
        handle.push_str("=/");
        memento_escaped(&mut handle, value);
        handle.push_str("=/");
    }
    handle.push('<');
    memento_escaped(&mut handle, package);
    handle.push('(');
    memento_escaped(&mut handle, class_file);
    let mut uri = String::from("jdt://contents");
    uri_quoted(
        &mut uri,
        &format!("/{module}/{package}/{source_file}"),
        ";/:@&=+$,",
    );
    uri.push('?');
    uri_quoted(&mut uri, &handle, ";/?:@&=+$,[]");
    // JDTUtils.cleanupURL: every `(` escaped, else every `)`.
    let mut uri = if uri.contains('(') {
        uri.replace('(', "%28")
    } else {
        uri.replace(')', "%29")
    };
    uri.push_str(&format!("#{line}"));
    Some(uri)
}

/// `name` as JDT writes it in a handle: each delimiter of a handle after
/// a `\\` (`MementoTokenizer.escape`).
fn memento_escaped(out: &mut String, name: &str) {
    for character in name.chars() {
        if "!#%'(/<=@[\\]^`{|}~".contains(character) {
            out.push('\\');
        }
        out.push(character);
    }
}

/// `text` as `java.net.URI` quotes a part of a URI: a letter, a digit, a
/// mark (`-_.!~*'()`) or one of `allowed` as it is, any other character
/// as its UTF-8 bytes, `%` and two capital hex digits each.
fn uri_quoted(out: &mut String, text: &str, allowed: &str) {
    for character in text.chars() {
        if character.is_ascii_alphanumeric()
            || "-_.!~*'()".contains(character)
            || allowed.contains(character)
        {
            out.push(character);
        } else {
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
}
