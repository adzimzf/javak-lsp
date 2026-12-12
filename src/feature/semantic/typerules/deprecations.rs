//! Deprecated types and imports, wrapper leaks, null and unclosed resources.

use super::*;

impl Snapshot {
    /// A use of a type that is deprecated, from another file and outside
    /// anything deprecated itself.
    pub(super) fn deprecated_type_rules(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        if matches!(
            parent.kind.as_str(),
            "scoped_type_identifier" | "import_declaration" | "scoped_identifier"
        ) || is_type_declaration(parent)
            && parent
                .child("name")
                .is_some_and(|declared| declared.start == name.start)
        {
            return Vec::new();
        }
        // Of the types the file imports by name.
        let Some(import) = imports(file).into_iter().find(|import| {
            !import.is_static
                && !import.wildcard
                && import.name.rsplit('.').next() == Some(name.text.as_str())
        }) else {
            return Vec::new();
        };
        let Some(found) = self
            .type_named(&import.name, file)
            .filter(|found| is_type_declaration(found.node) && found.name.text == name.text)
        else {
            return Vec::new();
        };
        if found.file.uri == file.uri
            || !super::super::tokens::is_deprecated(found.file, found.node)
        {
            return Vec::new();
        }
        if ancestors.iter().any(|around| {
            matches!(
                around.kind.as_str(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
                    | "method_declaration"
                    | "constructor_declaration"
                    | "field_declaration"
            ) && super::super::tokens::is_deprecated(file, around)
        }) {
            return Vec::new();
        }
        vec![warning(
            name.start,
            name.end,
            type_deprecation_message(&name.text, &found),
        )]
    }

    /// An import of a deprecated type (which Eclipse reports below Java 9).
    pub(super) fn deprecated_import_rules(&self, file: &FileView, import: &Syn) -> Vec<Report> {
        if import
            .children
            .iter()
            .any(|child| matches!(child.kind.as_str(), "static" | "asterisk"))
        {
            return Vec::new();
        }
        let Some(name) = import
            .children
            .iter()
            .find(|child| child.kind == "scoped_identifier")
        else {
            return Vec::new();
        };
        let written = collapse(&name.text);
        let Some(found) = self
            .type_named(&written, file)
            .filter(|found| is_type_declaration(found.node))
        else {
            return Vec::new();
        };
        if found.file.uri == file.uri
            || !super::super::tokens::is_deprecated(found.file, found.node)
        {
            return Vec::new();
        }
        let simple = written.rsplit('.').next().unwrap_or(&written);
        vec![warning(
            name.start,
            name.end,
            type_deprecation_message(simple, &found),
        )]
    }

    /// An import of a type its package does not have.
    pub(super) fn import_rules(&self, file: &FileView, import: &Syn) -> Vec<Report> {
        let is = |kind: &str| import.children.iter().any(|child| child.kind == kind);
        if is("static") {
            return Vec::new();
        }
        let wildcard = is("asterisk");
        let Some(name) = import.children.iter().find(|child| {
            child.kind == "scoped_identifier" || wildcard && child.kind == "identifier"
        }) else {
            return Vec::new();
        };
        // A package nothing declares: Eclipse names the first one that is not
        // there, from the start of the name to the end of that segment.
        let jdk_read = self
            .type_named("java.lang.Object", file)
            .is_some_and(|object| object.file.library);
        if jdk_read
            && !file.text.contains("lombok")
            && let Some(count) = self.import_missing_prefix(&collapse(&name.text), wildcard, file)
        {
            let mut ends = Vec::new();
            segment_ends(name, &mut ends);
            if let Some(end) = ends.get(count - 1) {
                let written: Vec<String> = collapse(&name.text)
                    .split('.')
                    .take(count)
                    .map(str::to_owned)
                    .collect();
                return vec![error(
                    name.start,
                    *end,
                    format!("The import {} cannot be resolved", written.join(".")),
                )];
            }
        }
        if wildcard {
            return Vec::new();
        }
        let written = collapse(&name.text);
        let Some((package, _)) = written.rsplit_once('.') else {
            return Vec::new();
        };
        if self.type_named(&written, file).is_some()
            || !self.package_exists(package)
            || self.package_exists(&written)
        {
            return Vec::new();
        }
        // A name the file goes on to use may be a type these sources leave
        // out of a package they only have part of: said where it is sure,
        // of an import nothing names.
        let simple = written.rsplit('.').next().unwrap_or(&written);
        let mentioned = file.text.match_indices(simple).any(|(at, _)| {
            !file.text[..at].ends_with('.') && !file.text[..at].trim_end().ends_with("import")
        });
        let named_elsewhere = file.text.matches(simple).count() > 1
            || mentioned && file.text.matches(simple).count() > 1;
        if named_elsewhere {
            return Vec::new();
        }
        vec![error(
            name.start,
            name.end,
            format!("The import {written} cannot be resolved"),
        )]
    }

    /// A closeable created in the arguments of a wrapper's constructor (a
    /// class that is a `FilterInputStream`): the wrapper takes the first
    /// argument over, the others are never closed.
    pub(super) fn wrapper_argument_leaks(&self, file: &FileView, creation: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(arguments) = creation.child("arguments") else {
            return reports;
        };
        let candidates: Vec<&Syn> = arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .skip(1)
            .filter(|argument| {
                argument.kind == "object_creation_expression"
                    && !argument
                        .children
                        .iter()
                        .any(|child| child.kind == "class_body")
            })
            .collect();
        if candidates.is_empty() {
            return reports;
        }
        let Some(wrapper) = self
            .certain(creation, file)
            .and_then(|typed| self.of_type(&typed, file))
        else {
            return reports;
        };
        if !self
            .with_supertypes(&wrapper)
            .iter()
            .any(|above| above.file.library && above.name.text == "FilterInputStream")
        {
            return reports;
        }
        for argument in candidates {
            let Some(class) = self
                .certain(argument, file)
                .and_then(|typed| self.of_type(&typed, file))
            else {
                continue;
            };
            if RESOURCE_FREE_TYPES.contains(&class.name.text.as_str()) {
                continue;
            }
            if self
                .with_supertypes(&class)
                .iter()
                .any(|above| matches!(above.name.text.as_str(), "AutoCloseable" | "Closeable"))
            {
                reports.push(warning(
                    argument.start,
                    argument.end,
                    "Resource leak: '<unassigned Closeable value>' is never closed".to_string(),
                ));
            }
        }
        reports
    }

    /// The null a local can only hold where it is dereferenced, and a
    /// resource a local holds that it never closes.
    pub(super) fn null_and_resource_rules(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        // A closeable created and dropped on the spot.
        for statement in file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "expression_statement")
        {
            let Some(created) = statement
                .children
                .iter()
                .find(|child| child.kind == "object_creation_expression")
            else {
                continue;
            };
            if created
                .children
                .iter()
                .any(|child| child.kind == "class_body")
            {
                continue;
            }
            let Some(typed) = self.certain(created, file) else {
                continue;
            };
            let Some(class) = self.of_type(&typed, file) else {
                continue;
            };
            if !class.file.library || RESOURCE_FREE_TYPES.contains(&class.name.text.as_str()) {
                continue;
            }
            if self
                .with_supertypes(&class)
                .iter()
                .any(|above| matches!(above.name.text.as_str(), "AutoCloseable" | "Closeable"))
            {
                reports.push(warning(
                    created.start,
                    created.end,
                    "Resource leak: '<unassigned Closeable value>' is never closed".to_string(),
                ));
            }
        }
        for creation in file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "object_creation_expression")
        {
            reports.extend(self.wrapper_argument_leaks(file, creation));
        }
        for declaration in file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "local_variable_declaration")
        {
            let path = path_to(&file.tree, declaration.start);
            let Some(block) = path
                .iter()
                .rev()
                .find(|node| matches!(node.kind.as_str(), "block" | "constructor_body"))
            else {
                continue;
            };
            if !block
                .children
                .iter()
                .any(|child| std::ptr::eq(child, declaration))
            {
                continue;
            }
            for declarator in declaration.all("variable_declarator") {
                let (Some(name), Some(value)) =
                    (declarator.child("name"), declarator.child("value"))
                else {
                    continue;
                };
                let after: Vec<&Syn> = block
                    .children
                    .iter()
                    .filter(|child| child.start >= declaration.end)
                    .collect();
                let mentions: Vec<(&Syn, Vec<&Syn>)> = after
                    .iter()
                    .flat_map(|statement| {
                        let mut found = Vec::new();
                        each_with_ancestors(statement, &mut Vec::new(), &mut |node, ancestors| {
                            if node.kind == "identifier" && node.text == name.text {
                                found.push((node, ancestors.to_vec()));
                            }
                        });
                        found
                    })
                    .collect();
                let assigned_again = mentions.iter().any(|(node, ancestors)| {
                    ancestors.last().is_some_and(|parent| {
                        parent.kind == "assignment_expression"
                            && parent
                                .child("left")
                                .is_some_and(|left| left.start == node.start)
                            || parent.kind == "update_expression"
                    })
                });
                if assigned_again {
                    continue;
                }
                if value.kind == "null_literal" {
                    // The first dereference in a statement of the block itself.
                    for (node, ancestors) in &mentions {
                        let Some(parent) = ancestors.last() else {
                            continue;
                        };
                        let dereferenced =
                            matches!(parent.kind.as_str(), "method_invocation" | "field_access")
                                && parent.child("object").is_some_and(|object| {
                                    object.start == node.start && object.end == node.end
                                });
                        let straight = !ancestors.iter().any(|around| {
                            matches!(
                                around.kind.as_str(),
                                "if_statement"
                                    | "while_statement"
                                    | "for_statement"
                                    | "enhanced_for_statement"
                                    | "do_statement"
                                    | "lambda_expression"
                                    | "try_statement"
                                    | "switch_expression"
                                    | "ternary_expression"
                                    | "binary_expression"
                                    | "class_body"
                            )
                        });
                        let compared = mentions.iter().any(|(_, ancestors)| {
                            ancestors
                                .last()
                                .is_some_and(|parent| parent.kind == "binary_expression")
                        });
                        if dereferenced && straight && !compared {
                            reports.push(warning(node.start, node.end, format!("Null pointer access: The variable {} can only be null at this location", name.text)));
                        }
                        break;
                    }
                    continue;
                }
                if value.kind != "object_creation_expression" {
                    continue;
                }
                let Some(created) = self.certain(value, file) else {
                    continue;
                };
                let Some(class) = self.of_type(&created, file) else {
                    continue;
                };
                if !class.file.library || RESOURCE_FREE_TYPES.contains(&class.name.text.as_str()) {
                    continue;
                }
                let closeable = self
                    .with_supertypes(&class)
                    .iter()
                    .any(|above| matches!(above.name.text.as_str(), "AutoCloseable" | "Closeable"));
                if !closeable {
                    continue;
                }
                // Closed, handed on or kept: then it is not this method's to close.
                let escapes = mentions.iter().any(|(node, ancestors)| {
                    let Some(parent) = ancestors.last() else {
                        return true;
                    };
                    match parent.kind.as_str() {
                        "method_invocation" => {
                            parent
                                .child("object")
                                .is_none_or(|object| object.start != node.start)
                                || parent
                                    .child("name")
                                    .is_some_and(|called| called.text == "close")
                        }
                        "field_access" | "array_access" => false,
                        _ => true,
                    }
                });
                if !escapes {
                    reports.push(warning(
                        name.start,
                        name.end,
                        format!("Resource leak: '{}' is never closed", name.text),
                    ));
                }
            }
        }
        reports
    }
}
