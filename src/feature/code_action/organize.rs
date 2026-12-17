use super::*;
use crate::feature::semantic::Import;

// --------------------------------------------------------- organize imports

/// The imports the file needs, each once, unused ones gone, in jdtls's
/// order: static imports, then `java`, `javax`, `org`, `com` and the rest,
/// a blank line between groups.
pub(super) fn organize_imports(snapshot: &Snapshot, file: &FileView) -> Vec<Action> {
    let declarations: Vec<&Syn> = file.tree.all("import_declaration").collect();
    let missing = imports::missing(snapshot, file);
    let (first, last) = match (declarations.first(), declarations.last()) {
        (Some(first), Some(last)) => (first.start, last.end),
        _ if missing.is_empty() => return Vec::new(),
        // No import yet: after the package declaration, or at the top.
        _ => {
            let at = file
                .tree
                .first("package_declaration")
                .map_or(Position { line: 0, column: 0 }, |package| package.end);
            (at, at)
        }
    };
    let used = used_names(file);
    let mut kept: Vec<String> = missing
        .iter()
        .map(|name| format!("import {name};"))
        .collect();
    for import in imports(file) {
        // A static import of a member type is spelled as the type's import,
        // as jdtls rewrites it.
        let names_type = import.is_static
            && !import.wildcard
            && snapshot
                .type_named(&import.name, file)
                .is_some_and(|found| is_type_declaration(found.node));
        let line = if import.is_static && !names_type {
            format!(
                "import static {}{};",
                import.name,
                if import.wildcard { ".*" } else { "" }
            )
        } else {
            format!(
                "import {}{};",
                import.name,
                if import.wildcard { ".*" } else { "" }
            )
        };
        let needed = if import.wildcard {
            wildcard_needed(snapshot, file, &import, &used)
        } else {
            used.contains(import.last_segment())
        };
        if needed && !kept.contains(&line) {
            kept.push(line);
        }
    }
    kept.sort_by_key(|line| import_order_key(line));
    let mut text = String::new();
    let mut group = None;
    for line in &kept {
        let this_group = import_order_key(line).0;
        if group.is_some_and(|group| group != this_group) {
            text.push('\n');
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(line);
        group = Some(this_group);
    }
    // Offered only where it changes something, as jdtls offers it: a
    // wildcard import is always spelled out into the names it brings,
    // where it names something there is.
    let wildcard = imports(file)
        .iter()
        .any(|import| import.wildcard && imports::resolves(snapshot, file, import));
    if !wildcard && missing.is_empty() && text == file.text_between(first, last) {
        return Vec::new();
    }
    if declarations.is_empty() {
        text = format!("\n\n{text}");
    }
    // Nothing left of the imports: jdtls removes their lines, the line break
    // after the last one with them.
    let last = if text.is_empty() {
        let next = Position {
            line: last.line + 1,
            column: 0,
        };
        if file.text.lines().count() > next.line as usize {
            next
        } else {
            last
        }
    } else {
        last
    };
    let mut actions = vec![single(
        file,
        "Organize imports",
        ORGANIZE_IMPORTS,
        vec![Edit {
            start: first,
            end: last,
            text: text.clone(),
        }],
    )];
    if !missing.is_empty() {
        actions.push(single(
            file,
            "Add all missing imports",
            SOURCE,
            vec![Edit {
                start: first,
                end: last,
                text,
            }],
        ));
    }
    actions
}

/// Whether an on-demand import brings a name the file writes: one that
/// names nothing there is, or a static one, stays as written; a type's or
/// package's goes where none of the names used is a type of it.
fn wildcard_needed(
    snapshot: &Snapshot,
    file: &FileView,
    import: &Import,
    used: &std::collections::HashSet<String>,
) -> bool {
    if import.is_static || !imports::resolves(snapshot, file, import) {
        return true;
    }
    used.iter().any(|name| {
        snapshot
            .type_named(&format!("{}.{name}", import.name), file)
            .is_some()
    })
}

/// Where an import line sorts: its group (static, `java`, `javax`, `org`,
/// `com`, the rest), then its name.
pub(super) fn import_order_key(line: &str) -> (u8, String) {
    let name = line
        .trim()
        .trim_start_matches("import")
        .trim()
        .trim_end_matches(';')
        .trim()
        .to_owned();
    if let Some(name) = name.strip_prefix("static ") {
        return (0, name.trim().to_owned());
    }
    let group = match name.split('.').next().unwrap_or_default() {
        "java" => 1,
        "javax" => 2,
        "org" => 3,
        "com" => 4,
        _ => 5,
    };
    (group, name)
}

/// The simple names a file's code and javadoc write, outside its imports
/// and package declaration.
fn used_names(file: &FileView) -> std::collections::HashSet<String> {
    let mut used = std::collections::HashSet::new();
    for node in file.tree.walk() {
        let in_header = matches!(
            node.kind.as_str(),
            "import_declaration" | "package_declaration"
        );
        if in_header {
            continue;
        }
        if matches!(node.kind.as_str(), "identifier" | "type_identifier") {
            let in_import = path_to(&file.tree, node.start).iter().any(|around| {
                matches!(
                    around.kind.as_str(),
                    "import_declaration" | "package_declaration"
                )
            });
            if !in_import {
                used.insert(node.text.clone());
            }
        }
        if node.kind == "block_comment" && node.text.starts_with("/**") {
            for word in node
                .text
                .split(|character: char| !(character.is_alphanumeric() || character == '_'))
            {
                if !word.is_empty() {
                    used.insert(word.to_owned());
                }
            }
        }
    }
    used
}
