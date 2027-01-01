//! What the name at the cursor means: its declaration, wherever it is.

use super::*;
use super::extensions::{same_module, sees_source_set};
use super::rules::modifiers_say;

/// What the name at the cursor means: its declaration, wherever it is.
impl Snapshot {
    /// Where a go-to-definition at `at` goes: the declaration the name
    /// means, or for a Kotlin type written by its import alias
    /// (`Round` of `import a.Circle as Round`), the alias itself.
    pub fn definition_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        self.alias_at(uri, at).or_else(|| {
            let found = self.declaration_at(uri, at)?;
            Some(self.through_alias(uri, at, found))
        })
    }

    /// The fallback of the Kotlin LSP for a member call or a property read
    /// that no member and no fitting extension answers: every top-level
    /// extension of that name that the file sees, whatever its receiver.
    /// For the cursor at `at`, after [`Self::definition_at`] found nothing.
    pub fn inapplicable_extensions_at(&self, uri: &Url, at: Position) -> Vec<Found<'_>> {
        let mut found = Vec::new();
        let Some(from) = self.file(uri) else {
            return found;
        };
        if !features(from.language).has_extension_properties() {
            return found;
        }
        let Some(name) = identifier_at(&from.tree, at) else {
            return found;
        };
        let path = path_to(&from.tree, name.start);
        let Some(parent) = parent_of(&path, name).filter(|parent| selects(parent, name)) else {
            return found;
        };
        let wanted = match parent.kind.as_str() {
            "method_invocation" => "method_declaration",
            "field_access" => "field_declaration",
            _ => return found,
        };
        let packages = self.packages_seen(from, Some(&name.text));
        // The sources of the workspace: a library has no index of its
        // extensions by name alone.
        let others = self.project_files().filter(|file| {
            file.uri != from.uri
                && !file.library
                && file.language == from.language
                && sees_source_set(&from.uri, &file.uri)
                && packages.contains(&self.package(file).unwrap_or_default())
        });
        for file in std::iter::once(from).chain(others) {
            for declaration in file.tree.children.iter().filter(|node| {
                node.kind == wanted && node.child("receiver").is_some()
            }) {
                let hidden = file.uri != from.uri
                    && (modifiers_say(declaration, "private")
                        || modifiers_say(declaration, "internal")
                            && !same_module(&from.uri, &file.uri));
                let named = if wanted == "field_declaration" {
                    declaration
                        .all("variable_declarator")
                        .find_map(|declarator| declarator.child("name"))
                } else {
                    declaration.child("name")
                };
                if let Some(named) = named.filter(|named| !hidden && named.text == name.text) {
                    found.push(Found {
                        file,
                        node: declaration,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        found
    }

    pub(super) fn alias_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        let file = self.file(uri)?;
        if !features(file.language).has_import_aliases() {
            return None;
        }
        let name = identifier_at(&file.tree, at)?;
        let path = path_to(&file.tree, name.start);
        if path.iter().any(|node| node.kind == "import_declaration") {
            return None;
        }
        // A member selected through a receiver is not the type.
        let parent = parent_of(&path, name)?;
        if selects(parent, name) {
            return None;
        }
        let (import, alias) = file.tree.all("import_declaration").find_map(|import| {
            let alias = import
                .children
                .iter()
                .skip_while(|child| child.kind != "as")
                .find(|child| child.kind == "identifier")?;
            (alias.text == name.text).then_some((import, alias))
        })?;
        // A local or a member of that name hides the alias.
        let means = self.name_in_scope(&name.text, file, name.start)?;
        is_type_declaration(means.node).then_some(Found {
            file,
            node: import,
            name: alias,
            bindings: Bindings::new(),
        })
    }

    /// Whether the call named at `at` is a call of the accessor a Java record
    /// makes for the component `found`, from a file the Kotlin LSP finds no
    /// declaration for it in.
    pub fn is_record_accessor_call(&self, uri: &Url, at: Position, found: &Found<'_>) -> bool {
        let Some(file) = self.file(uri) else {
            return false;
        };
        if !interop::finds_no_record_accessor(file.language, found.file.language) {
            return false;
        }
        let called = path_to(&file.tree, at).iter().rev().any(|node| {
            node.kind == "method_invocation"
                && node.child("name").is_some_and(|name| name.start == at)
        });
        called
            && path_to(&found.file.tree, found.node.start)
                .iter()
                .any(|node| {
                    node.kind == "record_declaration"
                        && components_of(node)
                            .iter()
                            .any(|(component, _)| std::ptr::eq(*component, found.node))
                })
    }

    /// The implicit `it` of a Kotlin lambda the cursor is on: where the
    /// lambda's body begins (the Kotlin LSP's place for the parameter it
    /// declares itself), and whether the type of the parameter is known.
    pub fn implicit_parameter_at(
        &self,
        uri: &Url,
        at: Position,
    ) -> Option<(Position, Position, bool)> {
        let file = self.file(uri)?;
        if !features(file.language).has_implicit_lambda_parameter() {
            return None;
        }
        let name = identifier_at(&file.tree, at).filter(|name| name.text == "it")?;
        if self.name_in_scope("it", file, name.start).is_some() {
            return None;
        }
        let path = path_to(&file.tree, name.start);
        let lambda = path.iter().rev().find(|node| {
            node.kind == "lambda_literal" && node.first("lambda_parameters").is_none()
        })?;
        let open = lambda.children.iter().find(|child| child.kind == "{")?;
        let first = lambda.children.iter().find(|child| {
            child.start >= open.end
                && !matches!(
                    child.kind.as_str(),
                    "{" | "comment" | "block_comment" | "line_comment"
                )
        })?;
        let parameter = self.implicit_lambda_parameter(name, file);
        let known = parameter.is_some_and(|parameter| {
            // A type variable whose bound names nothing is no type.
            let mut declarations: Vec<&Syn> = path.clone();
            if let Some(call) = path
                .iter()
                .rev()
                .find(|node| node.kind == "method_invocation")
                .and_then(|call| self.invoked(call, file))
            {
                declarations.push(call.node);
            }
            !declarations.into_iter().any(|declaration| {
                erased_bound(declaration, &parameter.name)
                    .is_some_and(|bound| self.type_named(&bound.name, file).is_none())
            })
        });
        Some((open.end, first.start, known))
    }

    /// The identifier at `at`, or the one that ends there.
    pub fn identifier_in(&self, uri: &Url, at: Position) -> Option<&Syn> {
        identifier_at(&self.file(uri)?.tree, at)
    }

    pub fn declaration_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        let file = self.file(uri)?;
        // `break`, `continue` and a `{@link}` are not identifiers.
        let at_the_cursor = path_to(&file.tree, at);
        if let Some(found) = self.label_at(&at_the_cursor, file) {
            return Some(found);
        }
        if let Some(found) = self.javadoc_reference_at(&at_the_cursor, file, at) {
            return Some(found);
        }
        if let Some(found) = self.chained_at(&at_the_cursor, file) {
            return Some(found);
        }
        if let Some(found) = self.superclass_at(&at_the_cursor, file) {
            return Some(found);
        }
        let name = identifier_at(&file.tree, at)?;
        if let Some(declared) = self.declares(file, name) {
            return Some(declared);
        }
        let path = path_to(&file.tree, name.start);
        // `com.demo.shapes.Circle` names one type, not four.
        let dotted = path
            .iter()
            .rev()
            .find(|node| node.kind == "scoped_type_identifier");
        if let Some(dotted) = dotted {
            let ends_there = dotted
                .children
                .last()
                .is_some_and(|last| last.start == name.start);
            if ends_there {
                // `new Document.OutputSettings()` calls a constructor.
                if let Some(creation) = creation_naming(&path, dotted) {
                    return self.created(creation, file);
                }
                return self.type_named(&dotted.text, file);
            }
        }
        // `new Box<>()` and `new Box<String>()` call a constructor too: the
        // name is the first child of the generic type the creation names.
        if let Some(creation) = creation_naming(&path, name) {
            return self.created(creation, file);
        }
        let parent = parent_of(&path, name);
        self.meaning_of(name, parent, file)
    }

    /// Whether the identifier is the name of a declaration: then it means
    /// that declaration, whatever else carries the same name.
    pub(super) fn declares<'a>(&'a self, file: &'a FileView, name: &'a Syn) -> Option<Found<'a>> {
        let path = path_to(&file.tree, name.start);
        let declaration = path.iter().rev().find(|node| {
            declared_name(node).is_some_and(|declared| declared.start == name.start)
        })?;
        Some(Found {
            file,
            node: declaration,
            name,
            bindings: Bindings::new(),
        })
    }

    /// The cursor on the `this` or `super` of `this(…)` or `super(…)`: the
    /// constructor it calls, as jdtls answers.
    pub(super) fn chained_at<'a>(
        &'a self,
        path: &[&'a Syn],
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let [.., invocation, keyword] = path else {
            return None;
        };
        if invocation.kind != "explicit_constructor_invocation"
            || !matches!(keyword.kind.as_str(), "this" | "super")
            || invocation.child("constructor")?.start != keyword.start
        {
            return None;
        }
        self.chained(invocation, file)
    }

    /// The cursor on `super`: the class it stands for.
    pub(super) fn superclass_at<'a>(
        &'a self,
        path: &[&'a Syn],
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let at = path.last()?.start;
        let on_super = path
            .iter()
            .flat_map(|node| node.children.iter())
            .any(|child| child.kind == "super" && (child.covers(at) || child.end == at));
        if !on_super {
            return None;
        }
        let class = path.iter().rev().find(|node| is_type_declaration(node))?;
        let of = Found {
            file,
            node: class,
            name: class.child("name")?,
            bindings: Bindings::new(),
        };
        self.supertypes(&of).into_iter().next()
    }

    /// The `break` or `continue` at `at` in `uri`, if the cursor is on one.
    pub fn jump_at(&self, uri: &Url, at: Position) -> Option<&Syn> {
        let file = self.file(uri)?;
        path_to(&file.tree, at)
            .into_iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "break_statement" | "continue_statement"))
    }

    /// `break`/`continue`, with a label or without: the loop they leave.
    pub(super) fn label_at<'a>(
        &'a self,
        path: &[&'a Syn],
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let jump = path
            .iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "break_statement" | "continue_statement"))?;
        let label = jump.children.iter().find(|child| is_identifier(child));
        let loop_or_label = match label {
            Some(label) => path.iter().find(|node| {
                node.kind == "labeled_statement"
                    && node
                        .children
                        .first()
                        .is_some_and(|named| named.text == label.text)
            })?,
            None => path.iter().rev().find(|node| is_loop_or_switch(node))?,
        };
        Some(Found {
            file,
            node: loop_or_label,
            name: loop_or_label.children.first()?,
            bindings: Bindings::new(),
        })
    }

    /// `{@link #area()}` in a javadoc comment: the member it names.
    pub(super) fn javadoc_reference_at<'a>(
        &'a self,
        path: &[&'a Syn],
        file: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        let comment = path
            .iter()
            .rev()
            .find(|node| node.kind == "block_comment")?;
        let line = comment
            .text
            .lines()
            .nth((at.line - comment.start.line) as usize)?;
        let linked = line.split_once("{@link")?.1;
        let name: String = linked
            .trim()
            .trim_start_matches('#')
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        let of = self.enclosing(file, comment.start)?;
        self.member(&of, &name, None)
    }

    /// The declaration the identifier `name` refers to, read from what it
    /// sits in: a call's name is a method of its receiver, a field access
    /// is a member of its object, anything else is resolved by scope.
    pub(super) fn meaning_of<'a>(
        &'a self,
        name: &Syn,
        parent: Option<&'a Syn>,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let parent = parent?;
        let names_it = |field: &str| {
            parent
                .child(field)
                .is_some_and(|child| child.start == name.start)
        };
        match parent.kind.as_str() {
            "method_invocation" if names_it("name") => self.invoked(parent, file).or_else(|| {
                // `action()` of a parameter or a local of a function type
                // (`invoke`) names that variable.
                if !features(file.language).invokes_function_typed_values()
                    || parent.child("object").is_some()
                {
                    return None;
                }
                self.name_in_scope(&name.text, file, name.start)
            }),
            "field_access" if names_it("field") => {
                if let Some(found) = self.navigated_reference(parent, &name.text, file) {
                    return Some(found);
                }
                let object = parent.child("object")?;
                let receiver = self.type_of_expression(object, file);
                // An array has no member of its element type: `names.length`
                // of a `String[]` is not `String.length()`.
                let member = receiver
                    .as_ref()
                    .filter(|receiver| receiver.dimensions == 0)
                    .and_then(|receiver| self.members_holder(receiver, file, object.start))
                    .and_then(|owner| {
                        self.member(&owner, &name.text, None)
                            .filter(|member| !is_private_java_field(member, file))
                            .or_else(|| {
                                assigns_plainly(file, parent)
                                    .then(|| self.java_setter(&owner, &name.text, file))
                                    .flatten()
                                    .or_else(|| self.java_getter(&owner, &name.text, file))
                            })
                    })
                    .or_else(|| {
                        let receiver =
                            self.extension_receiver(receiver.as_ref()?, file, object.start);
                        self.scoped_extension(&receiver, &name.text, true, None, None, file, object.start)
                            .or_else(|| self.extension_property(&receiver, &name.text, file))
                    });
                // `Char::isLowerCase`: a member or an extension of the type
                // the reference names.
                let referenced = || {
                    let is_reference = parent
                        .children
                        .iter()
                        .any(|child| child.kind == "." && child.text == "::");
                    if !is_reference || !is_identifier(object) {
                        return None;
                    }
                    let owner = self
                        .type_named(&object.text, file)
                        .filter(|found| is_type_declaration(found.node))?;
                    self.member(&owner, &name.text, None)
                        .or_else(|| {
                            self.extension(&Type::named(&object.text), &name.text, None, None, file)
                        })
                        .or_else(|| {
                            self.extension_property(&Type::named(&object.text), &name.text, file)
                        })
                };
                // `org.demo.Shape.ORIGIN`: a type named in full.
                member
                    .or_else(referenced)
                    // `Registry.INSTANCE` of Java: the Kotlin object itself.
                    .or_else(|| {
                        interop::reads_singleton_fields(file.language)
                            .then(|| self.kotlin_singleton(parent, file))
                            .flatten()
                    })
                    // `LimitsKt.MAX`: a Kotlin top-level `const val`.
                    .or_else(|| self.facade_field(object, &name.text, file))
                    .or_else(|| self.dotted_type(parent, file))
                    .or_else(|| {
                        let means = self.name_in_scope(&name.text, file, name.start)?;
                        // After a dot Kotlin never means a local or a
                        // parameter of that name, only a type.
                        (features(file.language).name_after_dot_may_be_local()
                            || is_type_declaration(means.node))
                        .then_some(means)
                    })
            }
            // `import static org.demo.Shape.Kind.ROUND;`: the types on the
            // way are named in full.
            "scoped_identifier" if names_it("name") => self
                .dotted_type(parent, file)
                .or_else(|| self.name_in_scope(&name.text, file, name.start)),
            "object_creation_expression" => self.created(parent, file),
            "method_reference" => {
                let receiver = parent.children.first()?;
                let owner = if receiver.start == name.start {
                    return self.name_in_scope(&name.text, file, name.start);
                } else if is_identifier(receiver) {
                    self.type_named(&receiver.text, file).or_else(|| {
                        let written = self.type_of_expression(receiver, file)?;
                        self.of_type(&written, file)
                    })?
                } else {
                    let written = self.type_of_expression(receiver, file)?;
                    self.of_type(&written, file)?
                };
                self.member(&owner, &name.text, None)
            }
            // `printer.print(copies = 2)`: the parameter of the call.
            "named_argument" if names_it("key") => {
                let path = path_to(&file.tree, name.start);
                let call = path
                    .iter()
                    .rev()
                    .find(|node| node.kind == "method_invocation")?;
                let callee = self.invoked(call, file)?;
                parameters_of(callee.node)
                    .into_iter()
                    .find_map(|parameter| {
                        let named = parameter.child("name")?;
                        (named.text == name.text).then_some(Found {
                            file: callee.file,
                            node: parameter,
                            name: named,
                            bindings: Bindings::new(),
                        })
                    })
            }
            "element_value_pair" if names_it("key") => {
                let path = path_to(&file.tree, name.start);
                let annotation = path.iter().rev().find(|node| {
                    matches!(node.kind.as_str(), "annotation" | "marker_annotation")
                })?;
                let declaration = self.type_named(&annotation.child("name")?.text, file)?;
                self.member(&declaration, &name.text, None)
            }
            "switch_label" => {
                let switch = self.switch_of(file, name.start)?;
                self.member(&switch, &name.text, None)
            }
            "callable_reference" if parent.children.last().is_some_and(|last| last.start == name.start) => {
                self.callable_reference(parent, name, file)
            }
            _ => self.name_in_scope(&name.text, file, name.start),
        }
    }

    /// The type a dotted name of identifiers names in full
    /// (`org.demo.Outer.Inner`), if it names one.
    pub(super) fn dotted_type<'a>(&'a self, dotted: &Syn, file: &'a FileView) -> Option<Found<'a>> {
        let written: String = dotted
            .text
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        let is_dotted = written.contains('.')
            && written.split('.').all(|part| {
                !part.is_empty()
                    && part.chars().all(|character| {
                        character.is_alphanumeric() || matches!(character, '_' | '$')
                    })
            });
        if !is_dotted {
            return None;
        }
        self.type_named(&written, file)
    }

    /// The type a `switch` switches on: a `case` label names its members.
    pub(crate) fn switch_of<'a>(&'a self, file: &'a FileView, at: Position) -> Option<Found<'a>> {
        let path = path_to(&file.tree, at);
        let switch = path
            .iter()
            .rev()
            .find(|node| node.kind == "switch_expression")?;
        let condition = switch.child("condition")?;
        let inner = condition
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))?;
        let written = self.type_of_expression(inner, file)?;
        self.of_type(&written, file)
    }
}

/// Whether two methods' erased parameter types agree, a type variable
/// (`?`) agreeing with any type.
pub(super) fn same_erasure(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left == right || left == "?" || right == "?")
}

/// What a `break` or `continue` with no label leaves.
pub(super) fn is_loop_or_switch(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "while_statement"
            | "for_statement"
            | "enhanced_for_statement"
            | "do_statement"
            | "switch_expression"
    )
}

/// What Kotlin knows a variable to be where the cursor is, after an `is`
/// test: in the branch `if (shape is Circle) …` or `when (shape) { is
/// Circle -> … }` runs, and to the right of `shape is Circle && …`.
pub(super) fn smart_cast(world: &Snapshot, variable: &Syn, from: &FileView) -> Option<Type> {
    let at = variable.start;
    let path = path_to(&from.tree, at);
    for (index, node) in path.iter().enumerate().rev() {
        let inside = |part: &Syn| part.start <= at && at < part.end;
        match node.kind.as_str() {
            "if_expression" => {
                let Some(condition) = node.child("condition") else {
                    continue;
                };
                let in_consequence = condition.end <= at
                    && !node
                        .children
                        .iter()
                        .any(|child| child.kind == "else" && child.start <= at);
                if in_consequence {
                    if let Some(written) = narrowed_by(condition, &variable.text) {
                        return Some(type_of_node(written));
                    }
                    if let Some(known) = world.narrowed_by_contract(condition, variable, true, from)
                    {
                        return Some(known);
                    }
                }
            }
            "binary_expression"
                if node
                    .child("operator")
                    .is_some_and(|operator| operator.text == "&&") =>
            {
                let (Some(left), Some(right)) = (node.child("left"), node.child("right")) else {
                    continue;
                };
                if inside(right)
                    && let Some(written) = narrowed_by(left, &variable.text)
                {
                    return Some(type_of_node(written));
                }
                if inside(right)
                    && let Some(known) = world.narrowed_by_contract(left, variable, true, from)
                {
                    return Some(known);
                }
            }
            "when_entry" => {
                // An entry whose body the parser could not place has its
                // first arrow inside the error it makes.
                let arrow = node
                    .children
                    .iter()
                    .flat_map(|child| {
                        let inner = (child.kind == "ERROR").then(|| child.children.iter());
                        std::iter::once(child).chain(inner.into_iter().flatten())
                    })
                    .filter(|child| child.kind == "->")
                    .min_by_key(|arrow| arrow.start);
                let Some(when) = index.checked_sub(1).and_then(|above| path.get(above)) else {
                    continue;
                };
                let subject = when.first("when_subject").and_then(|subject| {
                    subject
                        .children
                        .iter()
                        .find(|child| child.kind == "identifier")
                });
                if let Some(known) = earlier_entries_false(world, when, node, variable, from) {
                    return Some(known);
                }
                let Some(entry) = node.child("condition") else {
                    continue;
                };
                if arrow.is_none_or(|arrow| at < arrow.end) {
                    continue;
                }
                let written = match subject {
                    Some(subject) if subject.text == variable.text && entry.kind == "type_test" => {
                        entry
                            .children
                            .iter()
                            .find(|child| !matches!(child.kind.as_str(), "is" | "!is"))
                            .filter(|_| entry.children.iter().any(|child| child.kind == "is"))
                    }
                    None => narrowed_by(entry, &variable.text),
                    _ => None,
                };
                if let Some(written) = written {
                    return Some(type_of_node(written));
                }
                if subject.is_none()
                    && let Some(known) = world.narrowed_by_contract(entry, variable, true, from)
                {
                    return Some(known);
                }
            }
            // A condition typed so far that the parser could not make an entry
            // of: the entries before it were false all the same.
            "ERROR" => {
                let Some(when) = index
                    .checked_sub(1)
                    .and_then(|above| path.get(above))
                    .filter(|when| when.kind == "when_expression")
                else {
                    continue;
                };
                if let Some(known) = earlier_entries_false(world, when, node, variable, from) {
                    return Some(known);
                }
            }
            _ => {}
        }
    }
    None
}

/// What the conditions of the entries of a subject-less `when` before `at`
/// being false tell about `variable`: an entry is reached only where they were.
fn earlier_entries_false(
    world: &Snapshot,
    when: &Syn,
    at: &Syn,
    variable: &Syn,
    from: &FileView,
) -> Option<Type> {
    if when.first("when_subject").is_some() {
        return None;
    }
    when.children
        .iter()
        .take_while(|earlier| earlier.start < at.start)
        .filter(|earlier| earlier.kind == "when_entry")
        .filter_map(|earlier| earlier.child("condition"))
        .find_map(|earlier| world.narrowed_by_contract(earlier, variable, false, from))
}

/// The type `condition` tests `variable` for with `is`, where it holds in
/// whatever the condition guards: `a is B`, or one of the `&&` operands.
pub(super) fn narrowed_by<'a>(condition: &'a Syn, variable: &str) -> Option<&'a Syn> {
    match condition.kind.as_str() {
        "is_expression" => {
            let left = condition.child("left")?;
            let positive = condition.children.iter().any(|child| child.kind == "is");
            (positive && left.kind == "identifier" && left.text == variable)
                .then(|| condition.child("right"))
                .flatten()
        }
        "parenthesized_expression" => condition
            .children
            .iter()
            .find_map(|inner| narrowed_by(inner, variable)),
        "binary_expression"
            if condition
                .child("operator")
                .is_some_and(|operator| operator.text == "&&") =>
        {
            narrowed_by(condition.child("left")?, variable)
                .or_else(|| narrowed_by(condition.child("right")?, variable))
        }
        _ => None,
    }
}

/// The identifier `at` is in, or the one that ends there.
pub(super) fn identifier_at(tree: &Syn, at: Position) -> Option<&Syn> {
    first_identifier(tree, at, &|node| node.start <= at && at < node.end)
        .or_else(|| first_identifier(tree, at, &|node| node.end == at))
}

/// The first identifier, in tree order, that `accepts`: only the nodes
/// covering `at` are entered, where every identifier asked for lies.
pub(super) fn first_identifier<'a>(
    node: &'a Syn,
    at: Position,
    accepts: &dyn Fn(&Syn) -> bool,
) -> Option<&'a Syn> {
    if is_identifier(node) && accepts(node) {
        return Some(node);
    }
    node.children
        .iter()
        .filter(|child| child.covers(at))
        .find_map(|child| first_identifier(child, at, accepts))
}

/// The identifier a declaration names, where it names one. A field or a
/// local declares one name per declarator, so it is not one of these.
pub(super) fn declared_name(node: &Syn) -> Option<&Syn> {
    let names_itself = matches!(
        node.kind.as_str(),
        "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration"
            | "annotation_type_element_declaration"
            | "enum_constant"
            | "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "variable_declarator"
            | "formal_parameter"
            | "catch_formal_parameter"
            | "catch_block"
            | "resource"
            | "type_pattern"
            | "enhanced_for_statement"
    );
    if names_itself {
        return node.child("name");
    }
    if node.kind == "type_parameter" {
        return node.first("type_identifier");
    }
    if node.kind == "record_pattern_component" {
        return node
            .children
            .last()
            .filter(|name| name.kind == "identifier");
    }
    if node.kind == "spread_parameter" {
        return node
            .all("variable_declarator")
            .next()
            .and_then(|declarator| declarator.child("name"));
    }
    None
}

pub fn is_identifier(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "identifier" | "type_identifier" | "field_identifier"
    )
}

/// `text` on one line, every run of whitespace a single space.
pub(super) fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The object creation whose type is the type name `written`, or a generic
/// type named `written` (`new Box<>()`, `new Box<String>()`, `new a.Box<>()`).
/// JLS 15.9: a class instance creation expression names the class; the
/// type arguments of a diamond or a generic type do not change that name.
pub(super) fn creation_naming<'a>(path: &[&'a Syn], written: &Syn) -> Option<&'a Syn> {
    path.iter().rev().find_map(|node| {
        if node.kind != "object_creation_expression" {
            return None;
        }
        let created = node.child("type")?;
        let named = if created.kind == "generic_type" {
            created.children.first()?
        } else {
            created
        };
        (named.start == written.start && named.end == written.end).then_some(*node)
    })
}

/// The node whose child `name` is, in a path that ends at it.
pub(super) fn parent_of<'a>(path: &[&'a Syn], name: &Syn) -> Option<&'a Syn> {
    let at = path
        .iter()
        .rposition(|node| node.start == name.start && node.kind == name.kind)?;
    path.get(at.checked_sub(1)?).copied()
}

/// Whether the field access `access` is the left side of a plain `=`: a
/// Kotlin property written that way calls the setter.
fn assigns_plainly(file: &FileView, access: &Syn) -> bool {
    let path = path_to(&file.tree, access.start);
    let Some(position) = path.iter().position(|node| std::ptr::eq(*node, access)) else {
        return false;
    };
    let Some(assignment) = path[..position]
        .last()
        .filter(|node| node.kind == "assignment_expression")
    else {
        return false;
    };
    assignment
        .child("left")
        .is_some_and(|left| std::ptr::eq(left, access))
        && assignment
            .child("operator")
            .is_none_or(|operator| operator.text == "=")
}

/// Whether `name` is the member that `parent` selects through a receiver.
pub(super) fn selects(parent: &Syn, name: &Syn) -> bool {
    let is_the = |field: &str| {
        parent
            .child(field)
            .is_some_and(|child| child.start == name.start)
    };
    match parent.kind.as_str() {
        "method_invocation" => is_the("name") && parent.child("object").is_some(),
        "field_access" => is_the("field"),
        _ => false,
    }
}
