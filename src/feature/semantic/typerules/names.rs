//! Generic arguments, type names that do not resolve and imports that miss.

use super::*;

impl Snapshot {
    /// `Map<String>`, and a type argument outside its parameter's bound.
    pub(super) fn generic_rules(&self, file: &FileView, generic: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(head) = generic.children.first() else {
            return reports;
        };
        let Some(arguments) = generic
            .child("type_arguments")
            .or_else(|| generic.first("type_arguments"))
        else {
            return reports;
        };
        let given: Vec<&Syn> = arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ","))
            .collect();
        if given.is_empty() {
            return reports;
        }
        let Some(declaration) = self.type_named(&collapse(&head.text), file) else {
            return reports;
        };
        let declared = super::super::type_parameter_names(declaration.node);
        if declared.is_empty() {
            return reports;
        }
        if declared.len() != given.len() {
            let shown_given: Vec<String> = given
                .iter()
                .map(|argument| shown(&type_of_node(argument)))
                .collect();
            reports.push(error(
                head.start,
                head.end,
                format!(
                    "Incorrect number of arguments for type {}<{}>; it cannot be parameterized with arguments <{}>",
                    declaration.name.text,
                    declared.join(","),
                    shown_given.join(", ")
                ),
            ));
            return reports;
        }
        let bounds = type_parameter_bounds(declaration.node);
        for (argument, (variable, bound)) in given.iter().zip(&bounds) {
            let Some(bound) = bound else { continue };
            if argument.kind == "wildcard" {
                continue;
            }
            let written = type_of_node(argument);
            if self.fits(&written, bound, file) == Some(false) {
                reports.push(error(
                    argument.start,
                    argument.end,
                    format!(
                        "Bound mismatch: The type {} is not a valid substitute for the bounded parameter <{variable} extends {}> of the type {}<{}>",
                        shown(&written),
                        shown(bound),
                        declaration.name.text,
                        declared.join(",")
                    ),
                ));
            }
        }
        reports
    }

    /// A type's name written where it names no type, and a generic type
    /// written raw.
    pub(in crate::feature::semantic) fn type_name_rules(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        if parent.kind == "scoped_type_identifier" {
            let outermost = ancestors
                .len()
                .checked_sub(2)
                .and_then(|at| ancestors.get(at))
                .is_none_or(|above| above.kind != "scoped_type_identifier");
            if outermost
                && parent
                    .children
                    .last()
                    .is_some_and(|last| std::ptr::eq(last, name))
                && let Some(report) = self.invisible_member_type(file, parent)
            {
                return vec![report];
            }
            return self.qualified_type_rules(file, parent, name, ancestors);
        }
        let head_of_generic = parent.kind == "generic_type"
            && parent
                .children
                .first()
                .is_some_and(|first| std::ptr::eq(first, name));
        let position = if head_of_generic {
            ancestors.get(ancestors.len().wrapping_sub(2))
        } else {
            Some(parent)
        };
        let Some(position) = position else {
            return Vec::new();
        };
        let typed_here = match position.kind.as_str() {
            "local_variable_declaration" | "field_declaration" | "formal_parameter" => position
                .child("type")
                .is_some_and(|written| written.start == name.start),
            "method_declaration" => position
                .child("type")
                .is_some_and(|written| written.start == name.start),
            "object_creation_expression" => position
                .child("type")
                .is_some_and(|written| written.start == name.start),
            _ => false,
        };
        // Where a type is named that is no variable's, no method's and no
        // creation's: a supertype, a `throws`, a type argument, a cast. An
        // unknown name is an error there as anywhere, but a raw generic
        // type is warned of only where [`typed_here`] says.
        let named_elsewhere = !typed_here
            && match position.kind.as_str() {
                "superclass" | "type_list" | "throws" | "type_arguments" => true,
                "cast_expression" => position
                    .child("type")
                    .is_some_and(|written| written.start == name.start),
                _ => false,
            };
        if !typed_here && !named_elsewhere {
            return Vec::new();
        }
        let in_scope_variable = ancestors
            .iter()
            .any(|node| super::super::type_parameter_names(node).contains(&name.text));
        if in_scope_variable || name.text == "var" {
            return Vec::new();
        }
        if self.is_ambiguous(&name.text, file) {
            return vec![error(
                name.start,
                name.end,
                format!("The type {} is ambiguous", name.text),
            )];
        }
        // A type of another package only through an import.
        let declaration = self
            .type_named(&name.text, file)
            .filter(|found| self.visible_by_simple_name(found, file));
        let Some(declaration) = declaration else {
            if !self.type_is_missing(&name.text, file) {
                return Vec::new();
            }
            if self.binary_named(&name.text, file) {
                return vec![error(
                    name.start,
                    name.end,
                    format!(
                        "The nested type {} cannot be referenced using its binary name",
                        name.text
                    ),
                )];
            }
            return vec![error(
                name.start,
                name.end,
                format!("{} cannot be resolved to a type", name.text),
            )];
        };
        let declared = super::super::type_parameter_names(declaration.node);
        let raw = typed_here
            && !head_of_generic
            && !declared.is_empty()
            && declaration.node.kind != "annotation_type_declaration";
        if !raw {
            return Vec::new();
        }
        vec![warning(
            name.start,
            name.end,
            format!(
                "{} is a raw type. References to generic type {}<{}> should be parameterized",
                name.text,
                declaration.name.text,
                declared.join(",")
            ),
        )]
    }

    /// `Outer$Inner`, where `Outer` is a type the file sees and `Inner` a
    /// type declared in it: Java names a nested type with a `.`.
    fn binary_named(&self, name: &str, file: &FileView) -> bool {
        let Some((head, _)) = name.split_once('$') else {
            return false;
        };
        if head.is_empty() || name.ends_with('$') || name.contains("$$") {
            return false;
        }
        let head_seen = self
            .type_named(head, file)
            .is_some_and(|found| self.visible_by_simple_name(&found, file));
        head_seen
            && self
                .type_named(&name.replace('$', "."), file)
                .is_some_and(|found| Some(found.name.text.as_str()) == name.rsplit('$').next())
    }

    /// Whether a simple name is a type that two packages a file imports on
    /// demand both declare (`java.lang` among them): the name then is none
    /// of them. Asked only where the name is not the file's own, imported
    /// by name or of the file's package, as those come first.
    fn is_ambiguous(&self, name: &str, file: &FileView) -> bool {
        let on_demand: Vec<String> = imports(file)
            .into_iter()
            .filter(|import| import.wildcard && !import.is_static)
            .map(|import| import.name)
            .collect();
        if on_demand.is_empty() {
            return false;
        }
        let Some(found) = self.type_named(name, file) else {
            return false;
        };
        let public_top_level = |found: &Found<'_>| {
            found.file.language == file.language
                && modifiers_say(found.node, "public")
                && found
                    .file
                    .tree
                    .children
                    .iter()
                    .any(|node| std::ptr::eq(node, found.node))
        };
        if found.file.uri == file.uri || !public_top_level(&found) {
            return false;
        }
        let package = self.package(found.file).unwrap_or_default();
        let own = self.package(file).unwrap_or_default();
        let implicit = crate::feature::features(file.language).implicit_packages();
        let mut packages: Vec<&str> = on_demand.iter().map(String::as_str).collect();
        packages.extend(implicit.iter().copied());
        if package == own
            || !packages.contains(&package.as_str())
            || imports(file)
                .iter()
                .any(|import| !import.wildcard && import.visible_name() == name)
        {
            return false;
        }
        packages.sort_unstable();
        packages.dedup();
        packages
            .into_iter()
            .filter(|other| *other != package)
            .any(|other| {
                self.type_named(&format!("{other}.{name}"), file)
                    .is_some_and(|other_found| {
                        other_found.name.text == name
                            && public_top_level(&other_found)
                            && self.package(other_found.file).as_deref() == Some(other)
                    })
            })
    }

    /// `Box.Secret` where `Secret` is a private member type of a class of
    /// another file: over the whole name.
    pub(super) fn invisible_member_type(&self, file: &FileView, scoped: &Syn) -> Option<Report> {
        if !scoped.text.starts_with(char::is_uppercase) {
            return None;
        }
        let written = collapse(&scoped.text);
        let found = self.type_named(&written, file)?;
        if found.file.uri == file.uri
            || found.file.language != file.language
            || !modifiers_say(found.node, "private")
            || Some(found.name.text.as_str()) != written.rsplit('.').next()
        {
            return None;
        }
        Some(error(
            scoped.start,
            scoped.end,
            format!("The type {written} is not visible"),
        ))
    }

    /// A type written with its package (`java.util.List l`): a raw type
    /// where it is the type of a variable, a parameter or a method and
    /// names a generic type, reported over the whole name.
    fn qualified_type_rules(
        &self,
        file: &FileView,
        scoped: &Syn,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        if !scoped
            .children
            .last()
            .is_some_and(|last| std::ptr::eq(last, name))
            || !scoped.text.starts_with(char::is_lowercase)
        {
            return Vec::new();
        }
        let Some(position) = ancestors
            .len()
            .checked_sub(2)
            .and_then(|at| ancestors.get(at))
        else {
            return Vec::new();
        };
        let typed_here = matches!(
            position.kind.as_str(),
            "local_variable_declaration"
                | "field_declaration"
                | "formal_parameter"
                | "method_declaration"
        ) && position
            .child("type")
            .is_some_and(|written| written.start == scoped.start);
        if !typed_here {
            return Vec::new();
        }
        let Some(declaration) = self.type_named(&scoped.text, file).filter(|found| {
            found.name.text == name.text
                && found
                    .file
                    .tree
                    .children
                    .iter()
                    .any(|node| std::ptr::eq(node, found.node))
        }) else {
            return Vec::new();
        };
        let declared = super::super::type_parameter_names(declaration.node);
        if declared.is_empty() || declaration.node.kind == "annotation_type_declaration" {
            return Vec::new();
        }
        vec![warning(
            scoped.start,
            scoped.end,
            format!(
                "{} is a raw type. References to generic type {}<{}> should be parameterized",
                name.text,
                declaration.name.text,
                declared.join(",")
            ),
        )]
    }

    /// Whether a file names a type by its simple name without importing it:
    /// one of its own, of its package or of `java.lang`, or a member type.
    pub(in crate::feature::semantic) fn visible_by_simple_name(
        &self,
        found: &Found<'_>,
        file: &FileView,
    ) -> bool {
        if found.file.uri == file.uri || found.node.kind == "type_parameter" {
            return true;
        }
        let top_level = found
            .file
            .tree
            .children
            .iter()
            .any(|node| std::ptr::eq(node, found.node));
        if !top_level {
            return true;
        }
        let package = self.package(found.file).unwrap_or_default();
        if package == self.package(file).unwrap_or_default() || package == "java.lang" {
            return true;
        }
        let qualified = if package.is_empty() {
            found.name.text.clone()
        } else {
            format!("{package}.{}", found.name.text)
        };
        imports(file).iter().any(|import| {
            !import.is_static
                && (import.wildcard && import.name == package
                    || !import.wildcard && import.name == qualified)
        })
    }

    /// Whether `file` names a type `name` that nothing answers to: none it
    /// declares, none of its package or of `java.lang`, none an import
    /// brings. Said only where the JDK is read and no import may bring it:
    /// an import of a library not read yet, or of a package all the same,
    /// is no error of the name's.
    pub(in crate::feature::semantic) fn type_is_missing(
        &self,
        name: &str,
        file: &FileView,
    ) -> bool {
        let visible = self
            .type_named(name, file)
            .filter(|found| self.visible_by_simple_name(found, file));
        if visible.is_some() || file.text.contains("lombok") || self.libraries_resolving() {
            return false;
        }
        let jdk_read = self
            .type_named("java.lang.Object", file)
            .is_some_and(|object| object.file.library);
        if !jdk_read {
            return false;
        }
        // A static import may import a member type too.
        !imports(file).iter().any(|import| {
            let brings = import.wildcard || import.last_segment() == name;
            brings
                && (import.is_static
                    || self
                        .import_missing_prefix(&import.name, import.wildcard, file)
                        .is_none())
        })
    }

    /// How many of the supertypes a declaration writes are types nothing
    /// answers to ([`Self::type_is_missing`]): Eclipse leaves them out of
    /// the hierarchy it reads, so the members it finds are those of the
    /// rest.
    pub(in crate::feature::semantic) fn missing_supertypes(&self, of: &Found<'_>) -> usize {
        if of.file.library {
            return 0;
        }
        let mut written: Vec<&Syn> = Vec::new();
        if of.node.kind == "object_creation_expression" {
            written.extend(of.node.child("type"));
        } else {
            for list in of.node.children.iter().filter(|child| {
                matches!(
                    child.kind.as_str(),
                    "superclass"
                        | "super_interfaces"
                        | "extends_interfaces"
                        | "interface_type_list"
                )
            }) {
                written.extend(super::super::outermost_types(list));
            }
        }
        written
            .into_iter()
            .filter(|named| {
                let head = if named.kind == "generic_type" {
                    named.children.first()
                } else {
                    Some(*named)
                };
                head.is_some_and(|head| {
                    head.kind == "type_identifier" && self.type_is_missing(&head.text, of.file)
                })
            })
            .count()
    }

    /// How many leading segments of an import's name make the first
    /// package nothing declares, as Eclipse names it (`org.library` of
    /// `org.library.Base`). `None` where every package the name walks
    /// through is there, or the walk reaches a type. The type itself (the
    /// last segment of a single-type import) is not a package.
    pub(in crate::feature::semantic) fn import_missing_prefix(
        &self,
        written: &str,
        wildcard: bool,
        file: &FileView,
    ) -> Option<usize> {
        // The JDK's own packages are all there in a JDK, however many of its
        // sources are read.
        const JDK_ROOTS: &[&str] = &[
            "java.",
            "javax.",
            "jdk.",
            "sun.",
            "com.sun.",
            "org.w3c.",
            "org.xml.",
            "org.ietf.",
            "org.omg.",
        ];
        if JDK_ROOTS.iter().any(|root| written.starts_with(root)) || self.libraries_resolving() {
            return None;
        }
        let segments: Vec<&str> = written.split('.').collect();
        let packages = if wildcard {
            segments.len()
        } else {
            segments.len().saturating_sub(1)
        };
        let mut prefix = String::new();
        for (index, segment) in segments.iter().take(packages).enumerate() {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(segment);
            // `org` and `com` are packages of any JDK (`org.w3c`, `com.sun`).
            if self.package_exists(&prefix) || index == 0 && matches!(*segment, "org" | "com") {
                continue;
            }
            if self.type_named(&prefix, file).is_some() {
                return None;
            }
            return Some(index + 1);
        }
        None
    }
}
