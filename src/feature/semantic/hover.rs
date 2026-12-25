//! What hover shows of the name at a place, and the documentation it carries.

use super::*;

/// What hover shows of the name at a place.
pub struct HoverText<'a> {
    pub found: Found<'a>,
    pub signature: String,
    /// The declaration's javadoc as markdown, if it has one.
    pub documentation: Option<String>,
    /// The signature is how the file asked from reads the declaration of
    /// another language, so that file's language words the answer.
    pub in_asking_language: bool,
}

impl Snapshot {
    /// The declaration of the name at `at`, its signature as jdtls shows
    /// it there and its documentation.
    pub fn hover_at(&self, uri: &Url, at: Position) -> Option<HoverText<'_>> {
        self.hover_at_with(uri, at, &|_| None)
    }

    /// [`Self::hover_at`], `java_level` giving the Java level of the project
    /// a file is in. JDT parses a Javadoc comment at the level of the
    /// project of the element it documents: the declaring file's for a
    /// workspace one, the asking file's for a library's (its class file is
    /// on that project's class path). An unknown level is the latest.
    pub fn hover_at_with(
        &self,
        uri: &Url,
        at: Position,
        java_level: &dyn Fn(&Url) -> Option<u32>,
    ) -> Option<HoverText<'_>> {
        let Some(found) = self.declaration_at(uri, at) else {
            // A `typealias` of the workspace is no type the lookup lists.
            let found = self.project_alias_at(uri, at)?;
            let (signature, documentation) = features(found.file.language).hover_parts(self, &found)?;
            return Some(HoverText {
                found,
                signature,
                documentation,
                in_asking_language: false,
            });
        };
        if let Some((alias, declared)) = self.actual_alias_of(&found) {
            let documentation = features(found.file.language)
                .hover_parts(self, &found)
                .and_then(|(_, documentation)| documentation);
            return Some(HoverText {
                signature: self.actual_alias_header(&alias, &declared),
                found: alias,
                documentation,
                in_asking_language: false,
            });
        }
        // A file of another language reads the declaration as its own
        // language writes it, not as the language it is declared in does.
        let asking = self.file(uri);
        let same_language = asking.is_none_or(|asking| asking.language == found.file.language);
        if !same_language
            && let Some(written) = self.identifier_in(uri, at)
            && let Some(signature) = features(found.file.language).hover_seen_from_java(
                self,
                &found,
                &written.text,
                self.names_created_type(uri, written),
            )
        {
            return Some(HoverText {
                found,
                signature,
                documentation: None,
                in_asking_language: true,
            });
        }
        if same_language
            && let Some((signature, documentation)) =
                features(found.file.language).hover_parts(self, &found)
        {
            return Some(HoverText {
                found,
                signature,
                documentation,
                in_asking_language: false,
            });
        }
        // A type of the workspace in a `java` package (one only the JDK may
        // declare) is none JDT's search finds, and jdtls shows nothing.
        if features(found.file.language).reserves_java_packages_for_jdk()
            && !found.file.library
            && is_type_declaration(found.node)
            && self
                .package(found.file)
                .is_some_and(|package| package == "java" || package.starts_with("java."))
        {
            return None;
        }
        // Where a generic Java method is called, jdtls shows it with its
        // type parameters as the call binds them.
        let arguments = self
            .file(uri)
            .and_then(|file| self.type_arguments_of_call(&found, file, at));
        let mut signature = match &arguments {
            Some(arguments) => self.method_signature(&found, Some(arguments)),
            None => self.signature_of(&found)?,
        };
        // jdtls names a Java type with its package and the types it is in,
        // and where it is used, with the type arguments written there.
        if features(found.file.language).qualifies_hover_names() && is_type_declaration(found.node)
        {
            let name = self.qualified_type_name(found.file, found.node);
            let arguments = self
                .file(uri)
                .and_then(|file| type_arguments_at_use(file, at, &found));
            signature = match arguments {
                Some(arguments) => format!("{name}{arguments}"),
                None => format!("{name}{}", &signature[found.name.text.len()..]),
            };
        }
        // Asked only of a comment with a snippet: it reads the build file.
        let snippet_tags = || {
            java_level(if found.file.library {
                uri
            } else {
                &found.file.uri
            })
            .is_none_or(|level| level >= SNIPPET_LEVEL)
        };
        // JDT cannot parse a sealed type below Java 17: its Javadoc is lost.
        let level_of = || {
            java_level(if found.file.library {
                uri
            } else {
                &found.file.uri
            })
        };
        let documentation = if features(found.file.language).parses_sealed_types_by_level()
            && is_type_declaration(found.node)
            && is_sealed(found.node)
            && level_of().is_some_and(|level| level < SEALED_LEVEL)
        {
            None
        } else {
            self.javadoc_with(&found, &snippet_tags)
        };
        Some(HoverText {
            found,
            signature,
            documentation,
            in_asking_language: false,
        })
    }
}

impl Snapshot {
    /// Whether `name` is written in the type of a `new` expression
    /// (`new Point(1, 2)`), not in its arguments.
    fn names_created_type(&self, uri: &Url, name: &Syn) -> bool {
        let Some(file) = self.file(uri) else {
            return false;
        };
        path_to(&file.tree, name.start).iter().any(|node| {
            node.kind == "object_creation_expression"
                && node
                    .child("type")
                    .is_some_and(|created| created.start <= name.start && name.end <= created.end)
        })
    }

    /// What the call of a generic Java method at `at` binds each of the
    /// method's type parameters to: the type arguments written in the call
    /// (`Collections.<String>emptyList()`), else what its arguments give
    /// (`singletonList(name)` binds `T` to `String`), a primitive boxed.
    /// `None` at the declaration, for a method with no type parameters of
    /// its own, and where the arguments leave one unbound or bind it to a
    /// wildcard: there the declaration's own form stands.
    pub(super) fn type_arguments_of_call(
        &self,
        method: &Found<'_>,
        file: &FileView,
        at: Position,
    ) -> Option<Bindings> {
        if !features(method.file.language).binds_type_parameters_in_hover()
            || !features(file.language).binds_type_parameters_in_hover()
            || method.node.kind != "method_declaration"
        {
            return None;
        }
        let introduced = type_parameter_names(method.node);
        if introduced.is_empty() {
            return None;
        }
        let name = identifier_at(&file.tree, at)?;
        let path = path_to(&file.tree, name.start);
        let call = path
            .iter()
            .rev()
            .find(|node| node.kind == "method_invocation")
            .filter(|call| {
                call.child("name")
                    .is_some_and(|named| named.start == name.start && named.end == name.end)
            })?;
        let bindings = match call.child("type_arguments") {
            Some(written) => {
                let arguments: Vec<Type> = written
                    .children
                    .iter()
                    .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | "," | "comment"))
                    .map(type_of_node)
                    .collect();
                if arguments.len() != introduced.len() {
                    return None;
                }
                introduced.iter().cloned().zip(arguments).collect()
            }
            None => self.bound_by_arguments(method, call, file)?,
        };
        introduced
            .iter()
            .map(|parameter| {
                let bound = bindings.get(parameter)?;
                if bound.wildcard.is_some()
                    || bound.name == "?"
                    || mentions(bound, &["?".to_owned()])
                {
                    return None;
                }
                let boxed = (bound.dimensions == 0)
                    .then(|| typerules::boxed(&bound.name))
                    .flatten()
                    .map(Type::named);
                Some((parameter.clone(), boxed.unwrap_or_else(|| bound.clone())))
            })
            .collect()
    }

    /// A Java declaration's Javadoc as Markdown, as jdtls's hover shows it.
    /// A method with none of its own (or only a `///` comment, which jdtls
    /// does not read) shows what the method it overrides says.
    pub fn javadoc_of(&self, found: &Found<'_>) -> Option<String> {
        self.javadoc_with(found, &|| true)
    }

    /// [`Self::javadoc_of`], `snippet_tags` saying whether the level the
    /// comment is read at knows `{@snippet}` ([`SNIPPET_LEVEL`]).
    pub(super) fn javadoc_with(
        &self,
        found: &Found<'_>,
        snippet_tags: &dyn Fn() -> bool,
    ) -> Option<String> {
        // jdtls shows a type parameter the Javadoc of what declares it.
        if features(found.file.language).documents_type_parameters_by_owner()
            && found.node.kind == "type_parameter"
        {
            let owner = path_to(&found.file.tree, found.node.start)
                .into_iter()
                .rev()
                .find(|node| is_type_declaration(node) || node.kind == "method_declaration")?;
            let name = owner.child("name")?;
            return self.javadoc_with(
                &Found {
                    file: found.file,
                    node: owner,
                    name,
                    bindings: found.bindings.clone(),
                },
                snippet_tags,
            );
        }
        let is_method = features(found.file.language).inherits_method_documentation()
            && found.node.kind == "method_declaration";
        // What the method overrides: jdtls says so under the description.
        let nearest = if is_method {
            self.overridden_nearest(found)
        } else {
            Vec::new()
        };
        let relation = (!nearest.is_empty()).then(|| {
            nearest
                .iter()
                .map(overriding_line)
                .collect::<Vec<_>>()
                .join(", ")
        });
        // What Lombok documents a member with, jdtls's hover does not
        // show: it reads the source, where the member is not.
        if let Some(comment) = self
            .javadoc_comment(found)
            .filter(|_| !found.node.is_generated())
            // A method whose comment has no description (only tags, as
            // `@throws X {@inheritDoc}`) shows, as one with no comment, what
            // the method it overrides says.
            .filter(|comment| {
                !is_method
                    || !description_of(comment).is_empty()
                    || self.documenting_overridden(found).is_none()
            })
        {
            // `{@throws X {@inheritDoc}}` says what the method it overrides says.
            let inherited = is_method
                .then(|| {
                    crate::feature::javadoc::with_inherited_tags(comment, &|tag, name| {
                        self.inherited_tag(found, tag, name)
                    })
                })
                .flatten();
            let comment = inherited.as_deref().unwrap_or(comment);
            let type_parameters = if is_method {
                type_parameter_names(found.node)
            } else {
                Vec::new()
            };
            // A type parameter it says nothing of is what the method it
            // overrides says of it.
            let with_type_parameters = is_method
                .then(|| {
                    crate::feature::javadoc::with_inherited_type_parameters(
                        comment,
                        &type_parameters,
                        &|name| self.inherited_tag(found, "param", name),
                    )
                })
                .flatten();
            let comment = with_type_parameters.as_deref().unwrap_or(comment);
            // What the signature declares jdtls lists too, whatever the
            // comment says of it.
            let (names, thrown): (Vec<String>, Vec<String>) = if is_method {
                (
                    parameters(found.node, &Bindings::new())
                        .into_iter()
                        .map(|parameter| parameter.name)
                        .collect(),
                    found
                        .node
                        .first("throws")
                        .map(|throws| {
                            throws
                                .children
                                .iter()
                                .filter(|child| child.kind != "throws" && child.kind != ",")
                                .map(|child| child.text.clone())
                                .collect()
                        })
                        .unwrap_or_default(),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let markdown = crate::feature::javadoc::javadoc_markdown_of_method(
                comment,
                &Linker {
                    snapshot: self,
                    from: found,
                },
                relation.as_deref(),
                &type_parameters,
                &names,
                &thrown,
                !comment.contains("{@snippet") || snippet_tags(),
            );
            return Some(markdown).filter(|markdown| !markdown.is_empty());
        }
        if !is_method {
            return None;
        }
        // A method with no Javadoc of its own (or only a `///` comment,
        // which jdtls does not read) shows what the method it overrides
        // says: its description and what it says of the parameters.
        let overridden = self.documenting_overridden(found)?;
        let comment = self.javadoc_comment(&overridden)?;
        let linker = Linker {
            snapshot: self,
            from: &overridden,
        };
        let overridden_names: Vec<String> = parameters(overridden.node, &Bindings::new())
            .into_iter()
            .map(|parameter| parameter.name)
            .collect();
        // jdtls names the parameters as this method does, and lists what it
        // declares to throw.
        let own_names: Vec<String> = parameters(found.node, &Bindings::new())
            .into_iter()
            .map(|parameter| parameter.name)
            .collect();
        let names: Vec<(String, String)> = if own_names.len() == overridden_names.len() {
            own_names.into_iter().zip(overridden_names).collect()
        } else {
            overridden_names
                .into_iter()
                .map(|name| (name.clone(), name))
                .collect()
        };
        let mut thrown: Vec<String> = found
            .node
            .first("throws")
            .map(|throws| {
                throws
                    .children
                    .iter()
                    .filter(|child| child.kind != "throws" && child.kind != ",")
                    .map(|child| child.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        // What its own comment says it throws, declared or not.
        for name in self
            .javadoc_comment(found)
            .map(crate::feature::javadoc::thrown_names)
            .unwrap_or_default()
        {
            if !thrown.contains(&name) {
                thrown.push(name);
            }
        }
        let returns = overridden
            .node
            .child("type")
            .is_some_and(|written| written.text != "void");
        let markdown = crate::feature::javadoc::javadoc_inherited(
            comment,
            &linker,
            relation.as_deref(),
            &names,
            &thrown,
            returns,
        );
        Some(markdown).filter(|markdown| !markdown.is_empty())
    }

    /// What the `tag` of `name` says in the nearest method `found`
    /// overrides that says something of it, up its supertypes.
    pub(super) fn inherited_tag(&self, found: &Found<'_>, tag: &str, name: &str) -> Option<String> {
        let mut current = self.documenting_overridden(found)?;
        for _ in 0..8 {
            if let Some(text) = self
                .javadoc_comment(&current)
                .and_then(|comment| crate::feature::javadoc::tag_text(comment, tag, name))
                .filter(|text| text != "{@inheritDoc}" && !text.is_empty())
            {
                return Some(text);
            }
            current = self.documenting_overridden(&current)?;
        }
        None
    }

    /// What jdtls says a method overrides: the nearest interface method it
    /// implements, then the nearest class method it overrides, `Object`'s
    /// among them.
    pub(super) fn overridden_nearest<'a>(&'a self, method: &Found<'a>) -> Vec<Found<'a>> {
        if method.node.kind != "method_declaration" {
            return Vec::new();
        }
        let specified = self.overridden_in(method, Some(true));
        let overridden = self
            .overridden_in(method, Some(false))
            .or_else(|| self.object_method_overridden(method));
        specified.into_iter().chain(overridden).collect()
    }

    /// A Java declaration's Javadoc as a completion item shows it.
    /// A method with none of its own shows what the method it overrides
    /// says, as the hover does.
    pub fn javadoc_summary_of(&self, found: &Found<'_>) -> Option<String> {
        if let Some(comment) = self.javadoc_comment(found) {
            // jdtls reads a completion item's documentation within 750 ms
            // (`CompletionResolveHandler`, `SimpleTimeLimiter.callWithTimeout`)
            // and sends none for what it cannot convert in that time:
            // `java.util.Formatter`'s 89,000-character Javadoc, three times
            // the next largest one the JDK's types have.
            if comment.len() > JDTLS_DOCUMENTATION_LIMIT {
                return None;
            }
            // `{@inheritDoc}` in its description is the description of the
            // method it overrides.
            let inherited = self.description_inherited(found, comment);
            let comment = inherited.as_deref().unwrap_or(comment);
            let markdown = crate::feature::javadoc::javadoc_summary(
                comment,
                &Linker {
                    snapshot: self,
                    from: found,
                },
                self.snippet_tags(comment),
            );
            return Some(markdown).filter(|markdown| !markdown.is_empty());
        }
        if !features(found.file.language).inherits_method_documentation()
            || found.node.kind != "method_declaration"
        {
            return None;
        }
        let overridden = self
            .documented_overridden(found)
            .or_else(|| self.documenting_overridden(found))?;
        let comment = self.javadoc_comment(&overridden)?;
        let markdown = crate::feature::javadoc::javadoc_summary(
            comment,
            &Linker {
                snapshot: self,
                from: &overridden,
            },
            self.snippet_tags(comment),
        );
        Some(markdown).filter(|markdown| !markdown.is_empty())
    }

    /// Whether a Java method has a parameter whose type is written with an
    /// enclosing type as qualifier (`Document.OutputSettings`, or an array
    /// of it). jdtls gives such a method no documentation in a completion
    /// list; this mirrors that. A nested type written by simple name, as a
    /// type argument, or behind a package (`java.lang.String`) is not
    /// affected, nor is a qualified return type, nor a JDK or library method
    /// (jdtls reads those docs from attached sources:
    /// `String.resolveConstantDesc(MethodHandles.Lookup)` keeps its own).
    pub fn has_member_type_qualified_parameter(&self, method: &Found<'_>) -> bool {
        if method.file.library
            || !features(method.file.language).hides_docs_of_member_qualified_parameters()
            || method.node.kind != "method_declaration"
        {
            return false;
        }
        parameters_of(method.node).into_iter().any(|parameter| {
            if parameter.kind != "formal_parameter" {
                return false;
            }
            let Some(mut written) = parameter.child("type") else {
                return false;
            };
            if written.kind == "array_type" {
                match written.child("element") {
                    Some(element) => written = element,
                    None => return false,
                }
            }
            written.kind == "scoped_type_identifier"
                && written.children.len() >= 2
                && self
                    .type_named(&written.children[0].text, method.file)
                    .is_some()
        })
    }

    /// Whether `comment` is read at a Java level that knows `{@snippet}`:
    /// the level of the project completion is asked from, which reads the
    /// build file only for a comment with a snippet.
    pub(super) fn snippet_tags(&self, comment: &str) -> bool {
        !comment.contains("{@snippet")
            || self
                .project
                .as_ref()
                .and_then(LinkProject::compiler_level)
                .is_none_or(|level| level >= SNIPPET_LEVEL)
    }

    /// `comment` with the `{@inheritDoc}` of its description, or its missing
    /// description, replaced by the description of the nearest method
    /// `found` overrides that has one.
    pub(super) fn description_inherited(&self, found: &Found<'_>, comment: &str) -> Option<String> {
        // `{@inheritDoc}`, or `{@inheritDoc CharSequence}` naming the type.
        const INHERIT: &str = "{@inheritDoc";
        if found.node.kind != "method_declaration" {
            return None;
        }
        let own = description_of(comment);
        let missing = own.is_empty();
        if !missing && !own.contains(INHERIT) {
            return None;
        }
        let overridden = self.documented_overridden(found)?;
        let description = description_of(self.javadoc_comment(&overridden)?).replace('\n', "\n * ");
        if missing {
            // Only block tags (`@throws X {@inheritDoc}`): the description goes
            // above them.
            let (opening, rest) = comment.split_once('\n')?;
            return (opening.trim() == "/**")
                .then(|| format!("{opening}\n * {description}\n{rest}"));
        }
        let start = comment.find(INHERIT)?;
        let end = start + comment[start..].find('}')? + 1;
        Some(format!(
            "{}{description}{}",
            &comment[..start],
            &comment[end..]
        ))
    }

    /// The method whose description a method's completion item takes where
    /// it has none of its own, or `{@inheritDoc}`: the nearest one up its
    /// supertypes that says something, what it specifies (an interface's)
    /// before what it overrides, as jdtls reads it.
    pub(crate) fn documented_overridden<'a>(&'a self, method: &Found<'a>) -> Option<Found<'a>> {
        let mut level = self.overridden_nearest(method);
        for _ in 0..8 {
            if let Some(found) = level.iter().find(|candidate| {
                self.javadoc_comment(candidate).is_some_and(|comment| {
                    let description = description_of(comment);
                    !description.is_empty() && !description.contains("{@inheritDoc")
                })
            }) {
                return Some(found.clone());
            }
            level = level
                .iter()
                .flat_map(|above| self.overridden_nearest(above))
                .collect();
            if level.is_empty() {
                break;
            }
        }
        None
    }

    pub(crate) fn javadoc_comment<'a>(&self, found: &Found<'a>) -> Option<&'a str> {
        if !features(found.file.language).has_javadoc() {
            return None;
        }
        // A field's comment is above its declaration, not its declarator.
        let declaration = if found.node.kind == "variable_declarator" {
            path_to(&found.file.tree, found.node.start)
                .into_iter()
                .rev()
                .find(|node| {
                    matches!(
                        node.kind.as_str(),
                        "field_declaration" | "constant_declaration"
                    )
                })
                .unwrap_or(found.node)
        } else {
            found.node
        };
        // A member Lombok generates carries the Javadoc it gives it.
        if declaration.is_generated() {
            return declaration
                .first("block_comment")
                .filter(|comment| comment.text.starts_with("/**"))
                .map(|comment| comment.text.as_str());
        }
        self.comment_above(found.file, declaration)
            .filter(|comment| comment.text.starts_with("/**"))
            .map(|comment| comment.text.as_str())
    }
}

/// A Javadoc comment's description: what comes before its first block tag,
/// one line each, without the comment's own markup.
pub(super) fn description_of(comment: &str) -> String {
    let body = |line: &str| {
        line.trim_start()
            .trim_start_matches('*')
            .trim_start()
            .to_owned()
    };
    let lines: Vec<String> = comment
        .lines()
        .map(|line| {
            line.trim_start()
                .trim_start_matches("/**")
                .trim_end()
                .trim_end_matches("*/")
        })
        .map(body)
        .take_while(|line| !line.starts_with('@'))
        .skip_while(String::is_empty)
        .collect();
    lines.join("\n").trim().to_owned()
}

/// How jdtls says a method overrides another under its description:
/// `**Overrides:** toString() in Object`, or `**Specified by:**` where the
/// other is an interface's. The parameters are `...`.
pub(super) fn overriding_line(overridden: &Found<'_>) -> String {
    let path = path_to(&overridden.file.tree, overridden.name.start);
    let owner = path.iter().rev().find(|node| is_type_declaration(node));
    let owner_name = owner
        .and_then(|owner| owner.child("name"))
        .map(|name| name.text.as_str())
        .unwrap_or_default();
    let label = match owner.map(|owner| owner.kind.as_str()) {
        Some("interface_declaration" | "annotation_type_declaration") => "Specified by",
        _ => "Overrides",
    };
    let takes = if parameters_of(overridden.node).is_empty() {
        ""
    } else {
        "..."
    };
    format!(
        "**{label}:** {}({takes}) in {owner_name}",
        overridden.name.text
    )
}
