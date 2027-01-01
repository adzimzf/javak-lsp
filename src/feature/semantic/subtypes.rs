//! What implements what, what a call could mean for signature help, and what completion asks of the semantic layer.

use super::*;

impl Snapshot {
    /// Where a javadoc `@param` names a parameter: a rename changes the
    /// tag with it.
    pub fn javadoc_tags_of(&self, found: &Found<'_>) -> Vec<(&Url, Position)> {
        let is_parameter = matches!(
            found.node.kind.as_str(),
            "formal_parameter" | "spread_parameter"
        );
        if !is_parameter {
            return Vec::new();
        }
        let Some(method) = path_to(&found.file.tree, found.name.start)
            .into_iter()
            .rev()
            .find(|node| {
                matches!(
                    node.kind.as_str(),
                    "method_declaration" | "constructor_declaration"
                )
            })
        else {
            return Vec::new();
        };
        let Some(comment) = self.comment_above(found.file, method) else {
            return Vec::new();
        };
        let wanted = format!("@param {}", found.name.text);
        comment
            .text
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let tag = line.find(&wanted)?;
                let is_the_whole_word = line[tag + wanted.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| !next.is_alphanumeric() && next != '_');
                is_the_whole_word.then(|| {
                    let column = line[..tag].encode_utf16().count() as u32
                        + "@param ".encode_utf16().count() as u32;
                    (
                        &self.file(&found.file.uri).expect("the file is open").uri,
                        Position {
                            line: comment.start.line + index as u32,
                            column: if index == 0 {
                                comment.start.column + column
                            } else {
                                column
                            },
                        },
                    )
                })
            })
            .collect()
    }

    /// The block comment right above a declaration: the last one before
    /// it with nothing but blank space between.
    pub(super) fn comment_above<'a>(
        &self,
        file: &'a FileView,
        declaration: &Syn,
    ) -> Option<&'a Syn> {
        let comment = last_comment(&file.tree, declaration.start).flatten()?;
        let mut lines = file
            .text
            .lines()
            .enumerate()
            .skip(comment.end.line as usize)
            .take((declaration.start.line - comment.end.line) as usize + 1);
        let between = lines.all(|(line, text)| {
            let line = line as u32;
            let from = if line == comment.end.line {
                comment.end.column as usize
            } else {
                0
            };
            let to = if line == declaration.start.line {
                declaration.start.column as usize
            } else {
                usize::MAX
            };
            // A line comment between them (`// Implicitly …`) leaves the
            // Javadoc the declaration's, as JDT reads it.
            let text: String = text
                .chars()
                .skip(from)
                .take(to.saturating_sub(from))
                .collect();
            let code = text.split("//").next().unwrap_or_default();
            code.chars().all(char::is_whitespace)
        });
        between.then_some(comment)
    }
}

/// The last block comment under `node` that ends before `before`, read
/// backwards from there. `Some(None)` where code stands before `before`
/// with no block comment between: none is right above it then, and the rest
/// of the file is not worth reading.
fn last_comment(node: &Syn, before: Position) -> Option<Option<&Syn>> {
    for child in node.children.iter().rev() {
        if child.is_generated() || child.start >= before {
            continue;
        }
        let ended = child.end <= before;
        match child.kind.as_str() {
            "block_comment" if ended => return Some(Some(child)),
            "block_comment" | "line_comment" => {}
            _ if child.children.is_empty() => {
                if ended && !child.text.trim().is_empty() {
                    return Some(None);
                }
            }
            _ => {
                let found = last_comment(child, before);
                if found.is_some() {
                    return found;
                }
            }
        }
    }
    None
}

/// What implements what: the subtypes of a type, and the methods that
/// implement a method.
impl Snapshot {
    /// Every type declared below `of`, however deep.
    pub fn subtypes_of<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let wanted = (&of.file.uri, of.name.start);
        let extending = self.extending.get_or_init(|| {
            let mut listed = Vec::new();
            for (index, file) in self.files.iter().enumerate() {
                if !file.library {
                    extending_paths(&file.tree, &mut Vec::new(), &mut |path| {
                        listed.push((index, path))
                    });
                }
            }
            listed
        });
        // Each one's supertypes are resolved, so each core takes a share.
        across_cores(extending, |(index, path)| {
            let file = &self.files[*index];
            let Some(declaration) = at_path(&file.tree, path) else {
                return Vec::new();
            };
            let named = if is_anonymous_class(declaration) {
                declaration.child("type")
            } else {
                declaration.child("name")
            };
            let candidate = named
                .filter(|named| (&file.uri, named.start) != wanted)
                .map(|named| Found {
                    file,
                    node: declaration,
                    name: named,
                    bindings: Bindings::new(),
                });
            // Through a library type too: `extends ArrayList` is a
            // `Collection`.
            candidate
                .filter(|candidate| {
                    self.ancestors(candidate)
                        .iter()
                        .any(|(uri, at)| (uri, *at) == (wanted.0, wanted.1))
                })
                .into_iter()
                .collect()
        })
    }

    /// The types below `of` in the workspace, and in Java in the
    /// libraries too.
    pub fn subtypes_everywhere<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut below = self.subtypes_of(of);
        if features(of.file.language).searches_library_sources() {
            below.extend(self.library_subtypes_of(of, false));
        }
        below
    }

    /// The library types below `of`: those naming it among their
    /// supertypes, then those naming one of them, and so on — each found
    /// from the library files that write its name. Only the first ones
    /// with `direct`.
    pub fn library_subtypes_of<'a>(&'a self, of: &Found<'a>, direct: bool) -> Vec<Found<'a>> {
        let mut found: Vec<Found<'a>> = Vec::new();
        let mut queue = vec![of.clone()];
        let mut seen: Vec<(Url, Position)> = vec![(of.file.uri.clone(), of.name.start)];
        while let Some(above) = queue.pop() {
            let place = (&above.file.uri, above.name.start);
            let name = above
                .name
                .text
                .split('<')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned();
            for file in self.library_files_extending(&name) {
                let declarations = file.tree.walk().into_iter().filter_map(|node| {
                    let named = if is_type_declaration(node) {
                        node.child("name")?
                    } else if is_anonymous_class(node) {
                        node.child("type")?
                    } else {
                        return None;
                    };
                    // A cheap look before resolving: the name is written in
                    // what it extends.
                    let lists = node.children.iter().filter(|child| {
                        matches!(
                            child.kind.as_str(),
                            "superclass"
                                | "super_interfaces"
                                | "extends_interfaces"
                                | "interface_type_list"
                        )
                    });
                    let names_it = if is_anonymous_class(node) {
                        named.text.contains(name.as_str())
                    } else {
                        lists
                            .into_iter()
                            .any(|list| list.text.contains(name.as_str()))
                    };
                    names_it.then_some((node, named))
                });
                for (node, named) in declarations {
                    let candidate = Found {
                        file,
                        node,
                        name: named,
                        bindings: Bindings::new(),
                    };
                    let here = (candidate.file.uri.clone(), candidate.name.start);
                    if seen.contains(&here) {
                        continue;
                    }
                    let extends_it = self
                        .supertypes(&candidate)
                        .iter()
                        .any(|supertype| (&supertype.file.uri, supertype.name.start) == place);
                    if extends_it {
                        seen.push(here);
                        if !direct && !is_anonymous_class(candidate.node) {
                            queue.push(candidate.clone());
                        }
                        found.push(candidate);
                    }
                }
            }
            if seen.len() > 5000 {
                break;
            }
        }
        found
    }

    /// Every type above `of`, however far, as places; worked out once per
    /// snapshot.
    pub(super) fn ancestors(&self, of: &Found<'_>) -> &[(Url, Position)] {
        let key = std::ptr::from_ref(of.node) as usize;
        if let Some(known) = self.ancestors.get(&key) {
            return known;
        }
        let mut seen: Vec<(Url, Position)> = Vec::new();
        let mut queue: std::collections::VecDeque<Found<'_>> = self.supertypes(of).into();
        while let Some(supertype) = queue.pop_front() {
            let place = (supertype.file.uri.clone(), supertype.name.start);
            if seen.contains(&place) || seen.len() > 64 {
                continue;
            }
            seen.push(place);
            queue.extend(self.supertypes(&supertype));
        }
        self.ancestors.insert(key, seen)
    }

    /// The declarations `textDocument/implementation` answers with: the
    /// subtypes of a type, the methods implementing a method. A use of a
    /// type names the type too; its declaration does not.
    pub fn implementations_at(&self, uri: &Url, at: Position) -> Vec<Found<'_>> {
        let Some(found) = self.declaration_at(uri, at) else {
            return Vec::new();
        };
        let Some(file) = self.file(uri) else {
            return Vec::new();
        };
        let at_its_declaration =
            found.file.uri == *uri && (found.name.covers(at) || found.name.end == at);
        // `new Point(…)` of a constructor Point declares is that
        // constructor, as jdtls answers it; of one it does not declare, the
        // class (below).
        if is_constructor(found.node) {
            if at_its_declaration {
                return Vec::new();
            }
            return vec![Found {
                file: found.file,
                node: found.node,
                name: found.name,
                bindings: Bindings::new(),
            }];
        }
        let itself = || Found {
            file: found.file,
            node: found.node,
            name: found.name,
            bindings: Bindings::new(),
        };
        if is_type_declaration(found.node) {
            // A use of a class names the class too; an interface or an
            // abstract class only when nothing is below it.
            let mut answer = Vec::new();
            let concrete = found.node.kind != "interface_declaration"
                && found.node.kind != "annotation_type_declaration"
                && !found.node.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|word| word == "abstract")
                });
            if !at_its_declaration && concrete {
                answer.push(itself());
            }
            answer.extend(self.subtypes_everywhere(&found));
            if answer.is_empty() && !at_its_declaration {
                answer.push(itself());
            }
            return answer;
        }
        if declares_kotlin_property(&found) {
            return self.accessors_implementing(&found);
        }
        if found.node.kind != "method_declaration" {
            return Vec::new();
        }
        // `super.m()` names one method: the one it calls.
        let through_super = path_to(&file.tree, at)
            .iter()
            .any(|node| node.children.iter().any(|child| child.kind == "super"));
        let mut answer = Vec::new();
        if !is_abstract(found.node) && !at_its_declaration {
            answer.push(itself());
        }
        if through_super {
            return answer;
        }
        let Some(owner) = self.owning_type(&found) else {
            return answer;
        };
        let wanted = self.erased_parameter_types(&found);
        for subtype in self.subtypes_everywhere(&owner) {
            let implementing = members_of(subtype.node)
                .into_iter()
                .find(|(member, named)| {
                    member.kind == "method_declaration"
                        && named.text == found.name.text
                        && !is_abstract(member)
                        && self.erased_parameter_types(&Found {
                            file: subtype.file,
                            node: member,
                            name: named,
                            bindings: Bindings::new(),
                        }) == wanted
                });
            if let Some((member, named)) = implementing {
                answer.push(Found {
                    file: subtype.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                });
            }
        }
        if answer.is_empty() && !at_its_declaration {
            answer.push(found);
        }
        answer
    }
}

impl Snapshot {
    /// The getters and setters the other language writes in the subtypes of
    /// the type that declares the Kotlin property `property`: a Java
    /// `getName()` implements `val name` of a Kotlin interface.
    fn accessors_implementing<'a>(&'a self, property: &Found<'a>) -> Vec<Found<'a>> {
        let Some((other, names)) = interop::accessor_names(
            property.file.language,
            &property.name.text,
            true,
            false,
            None,
        ) else {
            return Vec::new();
        };
        let Some(owner) = self.owning_type(property) else {
            return Vec::new();
        };
        let mut answer = Vec::new();
        for subtype in self.subtypes_everywhere(&owner) {
            if subtype.file.language != other {
                continue;
            }
            for (member, named) in members_of(subtype.node) {
                if member.kind == "method_declaration" && names.contains(&named.text) {
                    answer.push(Found {
                        file: subtype.file,
                        node: member,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        answer
    }
}

/// A method with no body of its own.
pub(super) fn is_abstract(method: &Syn) -> bool {
    method.child("body").is_none()
}

/// What a call could mean, for signature help.
impl Snapshot {
    /// Every method of a type and its supertypes called `name`.
    pub fn members_called<'a>(&'a self, of: &Found<'a>, name: &str) -> Vec<Found<'a>> {
        let mut found = Vec::new();
        self.members_named(of, name, &mut found, &mut 0);
        found
    }

    /// The constructors of a type: the ones it declares, the canonical one
    /// of a record, or the default one. A constructor `from` cannot call
    /// is left out: a private one outside its file, a package-private one
    /// outside its package, and a protected one there too unless it is
    /// called as `super(…)`.
    pub fn constructors_of<'a>(
        &'a self,
        of: &Found<'a>,
        from: &FileView,
        as_super: bool,
    ) -> Vec<Found<'a>> {
        let same_package = self.package(of.file) == self.package(from);
        let declared: Vec<Found<'a>> = members_of(of.node)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .filter(|(member, _)| {
                let says = |word: &str| {
                    member.first("modifiers").is_some_and(|modifiers| {
                        modifiers
                            .text
                            .split_whitespace()
                            .any(|written| written == word)
                    })
                };
                if says("private") {
                    of.file.uri == from.uri
                } else if says("protected") {
                    same_package || as_super
                } else if says("public") {
                    true
                } else {
                    same_package
                }
            })
            .map(|(member, named)| Found {
                file: of.file,
                node: member,
                name: named,
                bindings: of.bindings.clone(),
            })
            .collect();
        if !declared.is_empty() {
            return declared;
        }
        // A record's components are its canonical constructor; a class
        // with none gets the default one — the declaration itself stands
        // for both, as it has the parameters each would take. jdtls lists
        // a record's `Edge()` beside its canonical one: its name stands
        // for that, as it has no parameters.
        let mut constructors = vec![Found {
            file: of.file,
            node: of.node,
            name: of.name,
            bindings: of.bindings.clone(),
        }];
        if of.node.kind == "record_declaration" {
            constructors.push(Found {
                file: of.file,
                node: of.name,
                name: of.name,
                bindings: of.bindings.clone(),
            });
        }
        constructors
    }

    pub fn supertype_of<'a>(&'a self, of: &Found<'a>) -> Option<Found<'a>> {
        self.supertypes(of).into_iter().next()
    }

    /// The parameters of a declaration as its language writes them, with
    /// the bindings of its receiver filled in.
    /// The types of a declaration's parameters, with the bindings of its
    /// receiver filled in: what tells one overload from another.
    pub fn parameter_types(&self, found: &Found<'_>) -> Vec<String> {
        parameters(found.node, &found.bindings)
            .into_iter()
            .map(|parameter| parameter.written)
            .collect()
    }

    /// A method's return type as written, with the bindings of its
    /// receiver filled in; `None` for a constructor.
    pub fn return_written(&self, found: &Found<'_>) -> Option<String> {
        if found.node.kind != "method_declaration" {
            return None;
        }
        let written = found.node.child("type").map(type_of_node)?;
        Some(substituted(written, &found.bindings).written())
    }

    /// `return_written`, as a Java file writes it.
    pub fn return_seen_from_java(&self, found: &Found<'_>) -> Option<String> {
        if found.node.kind != "method_declaration" {
            return None;
        }
        let written = found
            .node
            .child("type")
            .map(|node| substituted(type_of_node(node), &found.bindings).written())
            // A method that writes no type but has an expression body
            // (`fun twice(x: Int) = x * 2`) returns what the body has.
            .or_else(|| {
                self.type_of_declaration(found)
                    .map(|inferred| substituted(inferred, &found.bindings).written())
            });
        Some(features(found.file.language).return_seen_from_java(written))
    }

    /// `parameters_written`, as a Java file writes them. A Kotlin extension
    /// takes its receiver first, named `$this$` and the function's name, as
    /// the Kotlin compiler names it.
    pub fn parameters_seen_from_java(&self, found: &Found<'_>) -> Vec<String> {
        let language = features(found.file.language);
        self.receiver_parameter(found)
            .into_iter()
            .chain(parameters(found.node, &found.bindings))
            .map(|parameter| language.parameter_seen_from_java(&parameter))
            .collect()
    }

    /// The receiver of a Kotlin extension as the parameter a Java file
    /// passes first, named `$this$` and the function's name.
    pub fn receiver_parameter(&self, found: &Found<'_>) -> Option<Parameter> {
        found.node.child("receiver").map(|receiver| Parameter {
            written: substituted(type_of_node(receiver), &found.bindings).written(),
            name: format!("$this${}", found.name.text),
            spread: false,
            annotations: String::new(),
        })
    }

    pub fn parameters_written(&self, found: &Found<'_>) -> Vec<String> {
        let language = features(found.file.language);
        parameters(found.node, &found.bindings)
            .iter()
            .map(|parameter| language.parameter(parameter))
            .collect()
    }
}

/// What completion asks of the semantic layer.
impl Snapshot {
    /// A type and its supertypes, nearest first.
    pub fn with_supertypes<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut family = vec![Found {
            file: of.file,
            node: of.node,
            name: of.name,
            bindings: of.bindings.clone(),
        }];
        // Bounded, but past `Collection`'s depth: `ArrayList` alone has
        // nine types above it before `Iterable`.
        let mut at = 0;
        while at < family.len() && at < 64 {
            for supertype in self.supertypes(&family[at]) {
                let known = family.iter().any(|found| {
                    found.file.uri == supertype.file.uri && found.name.start == supertype.name.start
                });
                if !known {
                    family.push(supertype);
                }
            }
            at += 1;
        }
        family
    }

    /// The type a `switch` around `at` switches on.
    pub fn switched_type<'a>(&'a self, file: &'a FileView, at: Position) -> Option<Found<'a>> {
        self.switch_of(file, at)
    }

    /// The locals and parameters in scope at `at`, nearest first.
    pub fn names_in_scope(&self, file: &FileView, at: Position) -> Vec<String> {
        let mut names = Vec::new();
        for ancestor in path_to(&file.tree, at).iter().rev() {
            let mut here: Vec<(Position, String)> = locals_of(ancestor)
                .into_iter()
                .filter(|(_, named)| named.start <= at)
                .map(|(_, named)| (named.start, named.text.clone()))
                .collect();
            here.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (_, name) in here {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }
}

/// The package a file declares.
pub fn package_of(snapshot: &Snapshot, file: &FileView) -> Option<String> {
    snapshot.package(file)
}

/// Whether a type name is one of Java's primitive types.
pub(super) fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "int" | "long" | "short" | "byte" | "char" | "float" | "double" | "boolean"
    )
}
