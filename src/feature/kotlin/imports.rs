//! What the Kotlin LSP offers after `import `: the types of the package
//! written so far, and the packages one segment below it. A type is
//! `Name (package)`; a package is `name.` with its full name beside it.

use super::completion::Item;
use crate::feature::completion::import_names;
use crate::feature::semantic::{FileView, Snapshot};
use crate::parser::Position;

/// The items for the dotted name written after `import ` and ended at
/// `at`; `None` when the cursor is not in one, or nothing matches.
pub fn items(snapshot: &Snapshot, file: &FileView, at: Position) -> Option<Vec<Item>> {
    let line = file.text.lines().nth(at.line as usize)?;
    let before: String = line.chars().take(at.column as usize).collect();
    let written = before.trim_start().strip_prefix("import ")?.trim_start();
    if !written
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
    {
        return None;
    }
    let (qualifier, prefix) = written.rsplit_once('.').unwrap_or(("", written));
    let (types, packages) = import_names(snapshot, qualifier, prefix);
    let mut items = Vec::new();
    for name in types {
        let qualified = format!("{qualifier}.{name}");
        // Only a top-level type is imported by its name.
        let declared = snapshot.type_named(&qualified, file);
        if declared.as_ref().is_some_and(|found| {
            !found
                .file
                .tree
                .children
                .iter()
                .any(|child| std::ptr::eq(child, found.node))
        }) {
            continue;
        }
        items.push(Item {
            label: name,
            detail: format!(" ({qualifier})"),
            description: String::new(),
            kind: None,
            declaration: declared.map(|found| (found.file.uri.clone(), found.name.start)),
            documented: false,
        });
    }
    for name in packages {
        let last = name.rsplit('.').next().unwrap_or(&name);
        items.push(Item {
            label: format!("{last}."),
            detail: format!(" ({name})"),
            description: String::new(),
            kind: None,
            declaration: None,
            documented: false,
        });
    }
    (!items.is_empty()).then_some(items)
}
