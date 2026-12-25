//! The overload a Kotlin callable reference names: a candidate must fit
//! the function type the reference is expected to have. javak rejects a
//! parameter type only where it can tell that the types do not fit.

use super::*;
use crate::feature::kotlin::platform_array;
use crate::feature::semantic::calls::takes_arguments;
use crate::feature::semantic::signature::type_parameter_names;

/// The parameter types of the expected function type, the receiver first,
/// and the file that writes them.
#[derive(Clone)]
struct Expected<'a> {
    types: Vec<Type>,
    file: &'a FileView,
}

impl Expected<'_> {
    /// Without the first parameter: that of an unbound reference's receiver.
    fn after_receiver(mut self) -> Option<Self> {
        (!self.types.is_empty()).then(|| self.types.remove(0))?;
        Some(self)
    }
}

/// Built-in Kotlin types that are final and unrelated to each other.
const PRIMITIVE_NAMES: [&str; 8] = [
    "Int", "Long", "Short", "Byte", "Char", "Float", "Double", "Boolean",
];

/// The Kotlin name of a built-in type: `int[]` of Java is `IntArray`.
fn builtin(written: &Type) -> Option<String> {
    let written = platform_array(written);
    let name = written.name.trim_end_matches(['!', '?']);
    let name = match name {
        "int" | "Integer" => "Int",
        "char" | "Character" => "Char",
        "long" => "Long",
        "short" => "Short",
        "byte" => "Byte",
        "float" => "Float",
        "double" => "Double",
        "boolean" => "Boolean",
        other => other,
    };
    let element = name.strip_suffix("Array").unwrap_or(name);
    let known = PRIMITIVE_NAMES.contains(&element) || name == "String" || name == "Array";
    (known && written.dimensions == 0).then(|| name.to_owned())
}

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
        if !parent
            .children
            .iter()
            .any(|child| child.kind == "." && child.text == "::")
        {
            return None;
        }
        let expected = self.expected_parameters(parent, file)?;
        self.of_receiver(parent.child("object")?, name, Some(expected), file)
    }

    /// What a lowered `callable_reference` names: `::name`, and `Type::name`
    /// where the grammar reads the receiver as a type (a property's value).
    pub(super) fn callable_reference<'a>(
        &'a self,
        reference: &'a Syn,
        name: &Syn,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let expected = self.expected_parameters(reference, file);
        match reference.children.first()? {
            first if first.kind == "::" => self.of_scope(name, expected, file),
            object => self.of_receiver(object, &name.text, expected, file),
        }
    }

    /// The member or extension `name` of what is written before the `::`.
    fn of_receiver<'a>(
        &'a self,
        object: &'a Syn,
        name: &str,
        expected: Option<Expected<'a>>,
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
                let is_object = owner
                    .node
                    .children
                    .iter()
                    .any(|child| child.kind == "object");
                let given = match expected {
                    Some(expected) if !is_object => Some(expected.after_receiver()?),
                    expected => expected,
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
                        (owner, receiver, expected)
                    }
                    // A type no source declares (`Int::inc`).
                    None => {
                        let given = expected.and_then(Expected::after_receiver);
                        (None, Type::named(written), given)
                    }
                }
            }
        };
        // A member wins over an extension, where it fits.
        if let Some(owner) = owner {
            let mut members = Vec::new();
            self.members_named(&owner, name, &mut members, &mut 0);
            if let Some(member) = self.fitting(members, given.as_ref()) {
                return Some(member);
            }
        }
        let count = given.as_ref().map(|given| given.types.len());
        let fits = |found: &Found<'a>| {
            given
                .as_ref()
                .is_none_or(|given| self.fit(found, given).is_some())
        };
        self.extension_where(&receiver, name, None, count, file, &fits)
            .or_else(|| self.extension_property(&receiver, name, file))
    }

    /// What `::name` names: a variable or property, else a function of a
    /// class around it, else a top-level function.
    fn of_scope<'a>(
        &'a self,
        name: &Syn,
        expected: Option<Expected<'a>>,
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
                if let Some(member) = self.fitting(members, expected.as_ref()) {
                    return Some(member);
                }
            }
        }
        let functions = self
            .functions_named(&name.text, file, None)
            .into_iter()
            .filter(|found| found.node.child("receiver").is_none())
            .collect();
        self.fitting(functions, expected.as_ref()).or(in_scope)
    }

    /// The candidate that fits the expected function type: one that takes
    /// it as written before one that needs a default value or a `vararg`
    /// element by element. The first where nothing tells the type.
    fn fitting<'a>(
        &'a self,
        candidates: Vec<Found<'a>>,
        expected: Option<&Expected<'a>>,
    ) -> Option<Found<'a>> {
        let Some(expected) = expected else {
            return candidates.into_iter().next();
        };
        let fits: Vec<_> = candidates
            .iter()
            .map(|found| self.fit(found, expected))
            .collect();
        let at = fits
            .iter()
            .position(|fit| *fit == Some(true))
            .or_else(|| fits.iter().position(Option::is_some))?;
        candidates.into_iter().nth(at)
    }

    /// Whether a candidate fits: `Some(true)` as written, `Some(false)`
    /// with defaults or with the elements of a `vararg`, else `None`.
    fn fit<'a>(&'a self, found: &Found<'a>, expected: &Expected<'a>) -> Option<bool> {
        let given = expected.types.len();
        match found.node.kind.as_str() {
            "method_declaration" => {}
            "field_declaration" => return (given == 0).then_some(true),
            _ => return None,
        }
        let parameters = parameters_of(found.node);
        let spread = parameters
            .last()
            .filter(|last| last.kind == "spread_parameter");
        if !takes_arguments(found.node, given) {
            return None;
        }
        let fixed = parameters.len() - usize::from(spread.is_some());
        let fixed_fit =
            expected
                .types
                .iter()
                .zip(&parameters[..fixed])
                .all(|(value, parameter)| {
                    parameter.child("type").is_none_or(|written| {
                        self.value_fits(value, expected.file, &type_of_node(written), found)
                    })
                });
        if !fixed_fit {
            return None;
        }
        let Some(element) = spread.and_then(|spread| spread_element_type(spread)) else {
            return Some(given == parameters.len());
        };
        // Kotlin spec, variable length parameters: `vararg x: T` has the
        // type `Array<out T>`, or `IntArray` and the like for a primitive.
        let rest = &expected.types[fixed..];
        if let [array] = rest
            && self.is_array_of(array, expected.file, &element, found)
        {
            return Some(true);
        }
        rest.iter()
            .all(|value| self.value_fits(value, expected.file, &element, found))
            .then_some(false)
    }

    /// Whether `array` is the array type of a `vararg` of `element`.
    fn is_array_of<'a>(
        &'a self,
        array: &Type,
        file: &'a FileView,
        element: &Type,
        found: &Found<'a>,
    ) -> bool {
        let primitive = builtin(element)
            .filter(|name| !element.nullable && PRIMITIVE_NAMES.contains(&name.as_str()));
        match (builtin(array), primitive) {
            (Some(array), Some(primitive)) => array == format!("{primitive}Array"),
            (Some(name), None) if name == "Array" => platform_array(array)
                .arguments
                .first()
                .is_none_or(|value| self.value_fits(value, file, element, found)),
            _ => false,
        }
    }

    /// Whether a parameter of type `declared` takes a value of type
    /// `value`: `false` only where the two types are known to be unrelated.
    fn value_fits<'a>(
        &'a self,
        value: &Type,
        file: &'a FileView,
        declared: &Type,
        found: &Found<'a>,
    ) -> bool {
        // A function type takes no built-in value.
        if declared.name.contains("->") {
            return builtin(value).is_none();
        }
        if type_parameter_names(found.node).contains(&declared.name) {
            return true;
        }
        // A class or interface of the project's own sources.
        let own = |written: &Type, from: &'a FileView| {
            self.of_type(written, from).filter(|class| {
                !class.file.library
                    && matches!(
                        class.node.kind.as_str(),
                        "class_declaration" | "interface_declaration"
                    )
            })
        };
        match (builtin(value), builtin(declared)) {
            (Some(given), Some(taken)) if given == "Array" && taken == "Array" => {
                let element = |array: &Type| platform_array(array).arguments.first().cloned();
                match (element(value), element(declared)) {
                    (Some(value), Some(declared)) => {
                        self.value_fits(&value, file, &declared, found)
                    }
                    _ => true,
                }
            }
            (Some(given), Some(taken)) => given == taken,
            (Some(_), None) => own(declared, found.file).is_none(),
            (None, Some(_)) => own(value, file).is_none(),
            (None, None) => match (own(value, file), own(declared, found.file)) {
                (Some(value), Some(declared)) => self.is_subtype(&value, &declared) != Some(false),
                _ => true,
            },
        }
    }

    /// The parameter types, the receiver first, of the function type that
    /// the place of `reference` expects.
    fn expected_parameters<'a>(
        &'a self,
        reference: &Syn,
        file: &'a FileView,
    ) -> Option<Expected<'a>> {
        let written = |types: Vec<Type>| Expected { types, file };
        let path = path_to(&file.tree, reference.start);
        let index = path.iter().rposition(|node| {
            node.start == reference.start
                && node.end == reference.end
                && node.kind == reference.kind
        })?;
        let parent = *path.get(index.checked_sub(1)?)?;
        match parent.kind.as_str() {
            "variable_declarator" => {
                function_parameter_types(path.get(index.checked_sub(2)?)?.child("type")?)
                    .map(written)
            }
            "return_statement" => {
                let function = path[..index].iter().rev().find(|node| {
                    matches!(node.kind.as_str(), "method_declaration" | "lambda_literal")
                })?;
                function_parameter_types(function.child("type")?).map(written)
            }
            "argument_list" | "named_argument" => {
                let list = path[..=index]
                    .iter()
                    .rposition(|node| node.kind == "argument_list")?;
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
                        parameter
                            .child("name")
                            .is_some_and(|name| name.text == *key)
                    })?
                } else {
                    let at = path[list]
                        .children
                        .iter()
                        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                        .position(|child| child.start == argument.start)?;
                    *parameters.get(at)?
                };
                let types = function_parameter_types(parameter.child("type")?)?;
                Some(Expected {
                    types,
                    file: callee.file,
                })
            }
            _ => None,
        }
    }
}

/// The parameter types of a written function type: `A, B` for `A.(B) -> C`.
fn function_parameter_types(written: &Syn) -> Option<Vec<Type>> {
    if written.kind != "function_type" {
        // `((A) -> B)?`
        return written
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | "?"))
            .find_map(function_parameter_types);
    }
    let at = written
        .children
        .iter()
        .position(|child| child.kind == "function_type_parameters")?;
    let receiver = written.children[..at].first();
    let parameters = written.children[at]
        .children
        .iter()
        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
        // `(name: A) -> B`
        .map(|child| match child.kind.as_str() {
            "parameter" => child.children.last().unwrap_or(child),
            _ => child,
        });
    Some(
        receiver
            .into_iter()
            .chain(parameters)
            .map(type_of_node)
            .collect(),
    )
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
        assert_eq!(
            line("val e: (Text, (Char) -> Boolean) -> Text = Text::cut"),
            1
        );
        assert_eq!(line("fun f(): (Text) -> Text { return Text::cut }"), 3);
    }

    #[test]
    fn hover_shows_the_overload_that_definition_names() {
        let used = "fun a(box: Box<Text>) = box.get(Text::cut)";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/A.kt").unwrap();
        indexer.open(
            uri.clone(),
            format!("{DECLARATIONS}{used}\n"),
            Language::Kotlin,
        );
        let at = Position {
            line: 12,
            column: used.rfind("cut").unwrap() as u32,
        };
        let snapshot = indexer.snapshot();
        let hover = snapshot.hover_at(&uri, at).expect("a hover");
        assert!(
            hover.signature.contains("cut(): Text"),
            "{}",
            hover.signature
        );
    }

    #[test]
    fn a_vararg_takes_what_no_exact_overload_takes() {
        let used = "val a: (Text, Char, Char) -> Text = Text::cut";
        assert_eq!(declaration_line(DECLARATIONS, used, "cut"), 2);
        let used = "val b: (Text, CharArray) -> Text = Text::cut";
        assert_eq!(declaration_line(DECLARATIONS, used, "cut"), 2);
    }

    #[test]
    fn the_parameter_types_pick_between_overloads_of_equal_count() {
        let declarations = "class A
class B
fun total(value: Int) = value
fun total(vararg values: Int) = 0
fun join(value: String) = value
fun join(vararg values: String) = \"\"
fun pick(a: A) {}
fun pick(b: B) {}
fun run(keep: (IntArray) -> Int) {}
";
        let line = |used, name| declaration_line(declarations, used, name);
        assert_eq!(line("val a: (IntArray) -> Int = ::total", "total"), 3);
        assert_eq!(line("val b: (Int) -> Int = ::total", "total"), 2);
        assert_eq!(line("val c: (Int, Int) -> Int = ::total", "total"), 3);
        assert_eq!(
            line("val d: (values: IntArray) -> Int = ::total", "total"),
            3
        );
        assert_eq!(line("val e: (Array<String>) -> String = ::join", "join"), 5);
        assert_eq!(
            line("val f: (Array<out String>) -> String = ::join", "join"),
            5
        );
        assert_eq!(line("val g: (String) -> String = ::join", "join"), 4);
        assert_eq!(line("fun h() { run(::total) }", "total"), 3);
        assert_eq!(line("val i: (B) -> Unit = ::pick", "pick"), 7);
    }

    #[test]
    fn a_bound_reference_has_no_receiver_parameter() {
        let line = |used| declaration_line(DECLARATIONS, used, "put");
        assert_eq!(
            line("fun a(box: Box<Int>) { val f: (Int) -> Unit = box::put }"),
            6
        );
        assert_eq!(line("fun b(box: Box<Int>) { take(box::put) }"), 7);
        assert_eq!(line("fun c(box: Box<Int>) { take(first = box::put) }"), 7);
        let extension = "fun d(text: Text) { val f: () -> Text = text::cut }";
        assert_eq!(declaration_line(DECLARATIONS, extension, "cut"), 3);
    }

    #[test]
    fn a_reference_in_a_function_body_fits_the_expected_type() {
        let line = |used, name| declaration_line(DECLARATIONS, used, name);
        assert_eq!(
            line("fun a() { val f: (Text) -> Text = Text::cut }", "cut"),
            3
        );
        assert_eq!(
            line("fun b() { val f: (Int, Int) -> Int = ::twice }", "twice"),
            10
        );
    }

    #[test]
    fn a_reference_without_a_receiver_fits_the_expected_type() {
        let line = |used| declaration_line(DECLARATIONS, used, "twice");
        assert_eq!(line("val a: (Int) -> Int = ::twice"), 9);
        assert_eq!(line("val b: (Int, Int) -> Int = ::twice"), 10);
    }
}
