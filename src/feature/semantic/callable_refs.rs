//! The overload a Kotlin callable reference names: a candidate must fit
//! the function type the reference is expected to have. javak checks the
//! number of parameters, not their types.

use super::*;
use crate::feature::semantic::calls::takes_arguments;

impl Snapshot {
    /// What `Type::name` or `value::name` names, read as a lowered
    /// `field_access`, where the expected function type tells the
    /// overloads apart. `None` where no expected type or no candidate fits.
    pub(super) fn navigated_reference<'a>(
        &'a self,
        parent: &'a Syn,
        name: &str,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        if !parent.children.iter().any(|child| child.kind == "." && child.text == "::") {
            return None;
        }
        let arity = self.expected_arity(parent, file)?;
        self.of_receiver(parent.child("object")?, name, Some(arity), file)
    }

    /// What a lowered `callable_reference` names: `::name`, and `Type::name`
    /// where the grammar reads the receiver as a type (a property's value).
    pub(super) fn callable_reference<'a>(
        &'a self,
        reference: &'a Syn,
        name: &Syn,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let arity = self.expected_arity(reference, file);
        match reference.children.first()? {
            first if first.kind == "::" => self.of_scope(name, arity, file),
            object => self.of_receiver(object, &name.text, arity, file),
        }
    }

    /// The member or extension `name` of what is written before the `::`.
    fn of_receiver<'a>(
        &'a self,
        object: &'a Syn,
        name: &str,
        arity: Option<usize>,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        // `List<Int>::size` names `List`.
        let written = object.text.split('<').next()?.trim();
        let value = self
            .name_in_scope(written, file, object.start)
            .filter(|found| !is_type_declaration(found.node));
        let named = value
            .is_none()
            .then(|| self.type_named(written, file))
            .flatten()
            .filter(|found| is_type_declaration(found.node));
        // `Type::name` is unbound: the receiver is the first parameter of
        // the function type. `value::name` and `Object::name` are bound.
        let (owner, receiver, given) = match (value, named) {
            (None, Some(owner)) => {
                let is_object = owner.node.children.iter().any(|child| child.kind == "object");
                let given = match arity {
                    Some(arity) if !is_object => Some(arity.checked_sub(1)?),
                    arity => arity,
                };
                (Some(owner), Type::named(written), given)
            }
            (value, _) => {
                let receiver = match value {
                    Some(value) => self.type_of_declaration(&value),
                    None => self.type_of_expression(object, file),
                };
                match receiver {
                    Some(receiver) => {
                        let owner = self.members_holder(&receiver, file, object.start);
                        let receiver = self.extension_receiver(&receiver, file, object.start);
                        (owner, receiver, arity)
                    }
                    // A type no source declares (`Int::inc`).
                    None => {
                        let given = arity.and_then(|arity| arity.checked_sub(1));
                        (None, Type::named(written), given)
                    }
                }
            }
        };
        // A member wins over an extension, where it fits.
        if let Some(owner) = owner {
            let mut members = Vec::new();
            self.members_named(&owner, name, &mut members, &mut 0);
            if let Some(member) = fitting(members, given) {
                return Some(member);
            }
        }
        self.extension(&receiver, name, None, given, file)
            .filter(|found| given.is_none_or(|given| takes_arguments(found.node, given)))
            .or_else(|| self.extension_property(&receiver, name, file))
    }

    /// What `::name` names: a variable or property, else a function of a
    /// class around it, else a top-level function.
    fn of_scope<'a>(
        &'a self,
        name: &Syn,
        arity: Option<usize>,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let in_scope = self.name_in_scope(&name.text, file, name.start);
        if let Some(found) = &in_scope
            && found.node.kind != "method_declaration"
        {
            return in_scope;
        }
        for ancestor in path_to(&file.tree, name.start).into_iter().rev() {
            if !is_type_declaration(ancestor) {
                continue;
            }
            if let Some(owner) = self.declared(file, ancestor) {
                let mut members = Vec::new();
                self.members_named(&owner, &name.text, &mut members, &mut 0);
                if let Some(member) = fitting(members, arity) {
                    return Some(member);
                }
            }
        }
        let functions = self
            .functions_named(&name.text, file, None)
            .into_iter()
            .filter(|found| found.node.child("receiver").is_none())
            .collect();
        fitting(functions, arity).or(in_scope)
    }

    /// The number of parameters, the receiver included, of the function
    /// type that the place of `reference` expects.
    fn expected_arity(&self, reference: &Syn, file: &FileView) -> Option<usize> {
        let path = path_to(&file.tree, reference.start);
        let index = path.iter().rposition(|node| {
            node.start == reference.start && node.end == reference.end && node.kind == reference.kind
        })?;
        let parent = *path.get(index.checked_sub(1)?)?;
        match parent.kind.as_str() {
            "variable_declarator" => {
                function_arity(path.get(index.checked_sub(2)?)?.child("type")?)
            }
            "return_statement" => {
                let function = path[..index].iter().rev().find(|node| {
                    matches!(node.kind.as_str(), "method_declaration" | "lambda_literal")
                })?;
                function_arity(function.child("type")?)
            }
            "argument_list" | "named_argument" => {
                let list = path[..=index].iter().rposition(|node| node.kind == "argument_list")?;
                let argument = *path.get(list + 1)?;
                let call = *path.get(list.checked_sub(1)?)?;
                let callee = match call.kind.as_str() {
                    "method_invocation" => self.invoked(call, file),
                    "object_creation_expression" => self.created(call, file),
                    _ => None,
                }?;
                let parameters = parameters_of(callee.node);
                let parameter = if argument.kind == "named_argument" {
                    let key = &argument.child("key")?.text;
                    parameters.into_iter().find(|parameter| {
                        parameter.child("name").is_some_and(|name| name.text == *key)
                    })?
                } else {
                    let at = path[list]
                        .children
                        .iter()
                        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                        .position(|child| child.start == argument.start)?;
                    *parameters.get(at)?
                };
                function_arity(parameter.child("type")?)
            }
            _ => None,
        }
    }
}

/// The parameters of a written function type: 2 for `A.(B) -> C`.
fn function_arity(written: &Syn) -> Option<usize> {
    if written.kind != "function_type" {
        // `((A) -> B)?`
        return written
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | "?"))
            .find_map(function_arity);
    }
    let at = written
        .children
        .iter()
        .position(|child| child.kind == "function_type_parameters")?;
    let parameters = written.children[at]
        .children
        .iter()
        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
        .count();
    Some(parameters + usize::from(at > 0))
}

/// The candidate that takes `given` arguments: one with exactly that many
/// parameters before one that needs a default value or a `vararg`. A
/// property takes none. The first where nothing tells how many.
fn fitting<'a>(candidates: Vec<Found<'a>>, given: Option<usize>) -> Option<Found<'a>> {
    let Some(given) = given else {
        return candidates.into_iter().next();
    };
    let exact = candidates.iter().position(|found| match found.node.kind.as_str() {
        "method_declaration" => parameters_of(found.node).len() == given,
        "field_declaration" => given == 0,
        _ => false,
    });
    let at = exact.or_else(|| {
        candidates.iter().position(|found| {
            found.node.kind == "method_declaration" && takes_arguments(found.node, given)
        })
    })?;
    candidates.into_iter().nth(at)
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The line of the declaration that the last `name` of `use_site` means.
    fn declaration_line(declarations: &str, use_site: &str, name: &str) -> u32 {
        let source = format!("{declarations}{use_site}\n");
        let line = declarations.lines().count() as u32;
        let column = use_site.rfind(name).expect("name in the use") as u32;
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/A.kt").unwrap();
        indexer.open(uri.clone(), source, Language::Kotlin);
        let snapshot = indexer.snapshot();
        snapshot
            .definition_at(&uri, Position { line, column })
            .map(|found| found.name.start.line)
            .unwrap_or_else(|| panic!("no definition of {use_site}"))
    }

    const DECLARATIONS: &str = "class Text
fun Text.cut(keep: (Char) -> Boolean): Text = this
fun Text.cut(vararg chars: Char): Text = this
fun Text.cut(): Text = this
class Box<T> {
    fun <R> get(function: T.() -> R): Box<R> = TODO()
    fun put(one: Int) {}
    fun put(one: Int, two: Int) {}
}
fun twice(one: Int) = one
fun twice(one: Int, two: Int) = one
fun take(first: (Int, Int) -> Unit) {}
";

    #[test]
    fn an_unbound_reference_takes_its_receiver_from_the_expected_type() {
        let line = |used| declaration_line(DECLARATIONS, used, "cut");
        // The receiver of `T.() -> R` is the only parameter.
        assert_eq!(line("fun a(box: Box<Text>) = box.get(Text::cut)"), 3);
        assert_eq!(line("val b: (Text) -> Text = Text::cut"), 3);
        assert_eq!(line("val c: Text.() -> Text = Text::cut"), 3);
        assert_eq!(line("val d: ((Text) -> Text)? = Text::cut"), 3);
        assert_eq!(line("val e: (Text, (Char) -> Boolean) -> Text = Text::cut"), 1);
        assert_eq!(line("fun f(): (Text) -> Text { return Text::cut }"), 3);
    }

    #[test]
    fn hover_shows_the_overload_that_definition_names() {
        let used = "fun a(box: Box<Text>) = box.get(Text::cut)";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/A.kt").unwrap();
        indexer.open(uri.clone(), format!("{DECLARATIONS}{used}\n"), Language::Kotlin);
        let at = Position { line: 12, column: used.rfind("cut").unwrap() as u32 };
        let snapshot = indexer.snapshot();
        let hover = snapshot.hover_at(&uri, at).expect("a hover");
        assert!(hover.signature.contains("cut(): Text"), "{}", hover.signature);
    }

    #[test]
    fn a_vararg_takes_what_no_exact_overload_takes() {
        let used = "val a: (Text, Char, Char) -> Text = Text::cut";
        assert_eq!(declaration_line(DECLARATIONS, used, "cut"), 2);
    }

    #[test]
    fn a_bound_reference_has_no_receiver_parameter() {
        let line = |used| declaration_line(DECLARATIONS, used, "put");
        assert_eq!(line("fun a(box: Box<Int>) { val f: (Int) -> Unit = box::put }"), 6);
        assert_eq!(line("fun b(box: Box<Int>) { take(box::put) }"), 7);
        assert_eq!(line("fun c(box: Box<Int>) { take(first = box::put) }"), 7);
        let extension = "fun d(text: Text) { val f: () -> Text = text::cut }";
        assert_eq!(declaration_line(DECLARATIONS, extension, "cut"), 3);
    }

    #[test]
    fn a_reference_in_a_function_body_fits_the_expected_type() {
        let line = |used, name| declaration_line(DECLARATIONS, used, name);
        assert_eq!(line("fun a() { val f: (Text) -> Text = Text::cut }", "cut"), 3);
        assert_eq!(line("fun b() { val f: (Int, Int) -> Int = ::twice }", "twice"), 10);
    }

    #[test]
    fn a_reference_without_a_receiver_fits_the_expected_type() {
        let line = |used| declaration_line(DECLARATIONS, used, "twice");
        assert_eq!(line("val a: (Int) -> Int = ::twice"), 9);
        assert_eq!(line("val b: (Int, Int) -> Int = ::twice"), 10);
    }
}
