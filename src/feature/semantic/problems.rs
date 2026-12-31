//! Calls the compiler rejects for what they name or pass: a name nothing
//! declares, a parameter nothing is passed for. Each is reported only
//! where every declaration the call could mean is known and none fits, so
//! a gap in what is read is a missing report, never a false one.

use super::*;
use super::function_types::receiver_function;
use super::type_parameters::{function_with_receiver, squeezed, squeezed_type, type_parameters_of};

mod implicit_it;
mod local_array;
mod lambdas;
mod open_when;
mod receivers;
mod smart_casts;
mod this_receiver;
use lambdas::{implicit_uses_in_lambdas, untyped_lambda_parameters};
pub(super) use lambdas::on_unresolved_result;

/// What is wrong with a call.
pub enum CallProblem {
    /// `receiver.name(…)` where `name` is declared nowhere. `receiver` is
    /// the type of what the call is on, `List<Node>`.
    UnresolvedOn { receiver: String },
    /// `value.name(…)` where `value` is of a type parameter of `function`
    /// and `name` is declared nowhere: `bound` is the one bound the
    /// parameter has (`Comparable<T>`), `parameters` each type parameter
    /// of the function with its bound, as written.
    UnresolvedOnBound {
        bound: String,
        function: String,
        parameters: Vec<(String, Option<String>)>,
    },
    /// `name(…)` with no receiver, where `name` is declared nowhere and
    /// nothing around the call lends it an implicit receiver.
    Unresolved,
    /// An implicit `it` in the lambda of a call that is unresolved.
    UnresolvedIt,
    /// A parameter, written without a type, of a lambda passed to a call
    /// that is unresolved: nothing says what it is.
    CannotInferParameter,
    /// The type parameter `R` of a scope function (`let`) whose lambda ends
    /// with a call that is unresolved: nothing says what the lambda returns.
    CannotInferResult,
    /// A type parameter (`T`) of a call that nothing gives a type: its
    /// receiver or the result of its lambda has no type. `of` is the
    /// function's signature the compiler names, when it names one.
    CannotInferType {
        parameter: String,
        of: Option<String>,
    },
    /// A parameter the call passes nothing for.
    MissingParameter { name: String },
    /// `block()` where `block` is of a function type with a receiver
    /// (`T.() -> R`): the receiver, `p1`, is the one value nothing passes.
    /// `receiver` is that type, `ExpectationBuilder`.
    MissingReceiver { receiver: String },
    /// A call left open before a `->` passes one argument too many.
    TooManyArguments { signature: String },
}

pub struct ReportedCall {
    pub at: Position,
    pub end: Position,
    pub name: String,
    pub problem: CallProblem,
}

/// What a function takes: each parameter, and whether a call may leave it out.
type Takes = Vec<(String, bool)>;

/// Where each word is written in the workspace's files of a language: read
/// once for all the calls of a file, so that a call is looked at closely
/// only where its name leaves something to report.
pub(super) struct Words<'a> {
    files: Vec<&'a FileView>,
    /// The files a word is in and how often.
    at: HashMap<&'a str, Vec<(usize, u32)>>,
    library: std::cell::OnceCell<std::collections::HashSet<String>>,
    libraries: Option<Arc<Libraries>>,
    declarations: std::cell::RefCell<HashMap<String, Vec<Takes>>>,
}

impl<'a> Words<'a> {
    fn of(snapshot: &'a Snapshot, language: crate::language::Language) -> Self {
        let files: Vec<&FileView> = snapshot
            .every_file()
            .filter(|file| !file.library && file.language == language)
            .collect();
        let mut at: HashMap<&str, Vec<(usize, u32)>> = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            let mut here: HashMap<&str, u32> = HashMap::new();
            for word in file
                .text
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|word| !word.is_empty())
            {
                *here.entry(word).or_default() += 1;
            }
            for (word, count) in here {
                at.entry(word).or_default().push((index, count));
            }
        }
        Self {
            files,
            at,
            library: std::cell::OnceCell::new(),
            libraries: snapshot.libraries.clone(),
            declarations: std::cell::RefCell::default(),
        }
    }

    /// How often the workspace writes `word`, and in how many files.
    fn written(&self, word: &str) -> (u32, usize) {
        self.at.get(word).map_or((0, 0), |places| {
            (places.iter().map(|(_, count)| count).sum(), places.len())
        })
    }

    /// How many top-level extension functions called `name` the workspace
    /// declares in files other than `except`. Each writes the name once, so a name written only by the
    /// calls of a file and by these declarations declares nothing else.
    fn extensions_named(&self, name: &str, except: &FileView) -> u32 {
        self.at
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(index, _)| self.files[*index].uri != except.uri)
            .map(|(index, _)| {
                top_level_functions(self.files[*index])
                    .filter(|function| {
                        function.child("receiver").is_some()
                            && function
                                .child("name")
                                .is_some_and(|named| named.text == name)
                    })
                    .count() as u32
            })
            .sum()
    }

    /// The declarations of a function or a type called `name`, with what
    /// each takes.
    pub(super) fn takes(&self, name: &str, here: &FileView) -> Vec<Takes> {
        if let Some(known) = self.declarations.borrow().get(name) {
            return known.clone();
        }
        let mut found = Vec::new();
        for (index, _) in self.at.get(name).into_iter().flatten() {
            let file = self.files[*index];
            // What a file declares at its top and in its types is seen from
            // every file; what a body declares only from the file itself.
            declared_named(&file.tree, name, file.uri == here.uri, &mut found);
        }
        self.declarations
            .borrow_mut()
            .insert(name.to_owned(), found.clone());
        found
    }

    /// Whether the Kotlin standard library is read from its sources and no
    /// dependency is still being resolved: else a call of a function a
    /// library declares (`println`) would look declared nowhere.
    fn reads_kotlin_stdlib(&self) -> bool {
        reads_kotlin_stdlib(self.libraries.as_deref())
    }

    /// Whether a library declares a function or a type called `name`.
    pub(super) fn in_libraries(&self, name: &str) -> bool {
        let Some(libraries) = &self.libraries else {
            return false;
        };
        !libraries.declaring(name).is_empty()
            || !libraries.declaring_function(name).is_empty()
            || self
                .library
                .get_or_init(|| {
                    libraries
                        .functions_starting("")
                        .into_iter()
                        .filter_map(|(key, _)| key.rsplit('.').next().map(str::to_owned))
                        .collect()
                })
                .contains(name)
    }
}

/// Whether the Kotlin standard library is read from its sources and no
/// dependency is still being resolved.
pub(super) fn reads_kotlin_stdlib(libraries: Option<&Libraries>) -> bool {
    let Some(libraries) = libraries else {
        return false;
    };
    !libraries.is_resolving()
        && libraries.declaring("String").iter().any(|file| {
            file.package == "kotlin" && file.language == crate::language::Language::Kotlin
        })
}

/// The functions and types called `name` below `node`, those inside bodies
/// only where `bodies`.
fn declared_named(node: &Syn, name: &str, bodies: bool, found: &mut Vec<Takes>) {
    let mut nodes = Vec::new();
    declared_nodes(node, name, bodies, &mut nodes);
    found.extend(nodes.iter().map(|declared| wanted_parameters(declared).unwrap_or_default()));
}

/// The declarations of a function or a type called `name` under `node`.
fn declared_nodes<'a>(node: &'a Syn, name: &str, bodies: bool, found: &mut Vec<&'a Syn>) {
    for child in &node.children {
        if !bodies && matches!(child.kind.as_str(), "block" | "lambda_literal") {
            continue;
        }
        if (child.kind == "method_declaration" || is_type_declaration(child))
            && child.child("name").is_some_and(|named| named.text == name)
        {
            found.push(child);
        }
        declared_nodes(child, name, bodies, found);
    }
}

/// The parameters of a function or of a class's constructor, each with
/// whether a call may leave it out.
fn wanted_parameters(declaration: &Syn) -> Option<Takes> {
    let parameters = declaration.child("parameters")?;
    let children = &parameters.children;
    let mut wanted = Vec::new();
    for (index, parameter) in children.iter().enumerate() {
        if !matches!(
            parameter.kind.as_str(),
            "formal_parameter" | "spread_parameter"
        ) {
            continue;
        }
        let name = parameter.child("name")?;
        let optional = parameter.kind == "spread_parameter"
            || parameter.text.contains("vararg")
            || parameter.first("=").is_some()
            || children.get(index + 1).is_some_and(|next| next.kind == "=");
        wanted.push((name.text.clone(), optional));
    }
    Some(wanted)
}

/// How many arguments `call` passes by position, or `None` where one is
/// named or spread.
pub(super) fn passed_by_position(call: &Syn) -> Option<usize> {
    let mut passed = call.all("annotated_lambda").count();
    if let Some(arguments) = call.child("arguments") {
        for argument in arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
        {
            if argument.kind == "named_argument" || argument.text.trim_start().starts_with('*') {
                return None;
            }
            passed += 1;
        }
    }
    Some(passed)
}

impl Snapshot {
    /// The problems of the calls in `file`.
    pub fn call_problems(&self, file: &FileView) -> Vec<ReportedCall> {
        let mut reported = Vec::new();
        let calls: Vec<&Syn> = file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "method_invocation")
            .collect();
        let words = Words::of(self, file.language);
        reported.extend(self.open_calls_in_when(file, &words));
        if calls.is_empty() {
            return reported;
        }
        for call in calls.iter().copied() {
            let Some(name) = call.child("name") else {
                continue;
            };
            let (written, _) = words.written(&name.text);
            // A name the workspace declares once, taking more than the call
            // passes: the one function the call could mean.
            let underfed = passed_by_position(call).is_some_and(|passed| {
                let takes = words.takes(&name.text, file);
                takes.len() == 1
                    && takes[0].len() > passed
                    && takes[0].iter().skip(passed).any(|(_, optional)| !optional)
            });
            if underfed {
                if !words.in_libraries(&name.text)
                    && let Some(callee) = self.invoked(call, file)
                {
                    for missing in self.unpassed_parameters(call, &callee, file) {
                        reported.push(ReportedCall {
                            at: name.start,
                            end: name.end,
                            name: name.text.clone(),
                            problem: CallProblem::MissingParameter { name: missing },
                        });
                    }
                }
                continue;
            }
            // A name written only by the calls of this file declares nothing.
            let here = calls
                .iter()
                .filter(|other| {
                    other
                        .child("name")
                        .is_some_and(|named| named.text == name.text)
                })
                .count() as u32;
            if call.child("object").is_none() {
                if self.invoked(call, file).is_none()
                    && let Some(problem) = self.missing_receiver(call, file)
                {
                    reported.push(ReportedCall {
                        at: name.start,
                        end: name.end,
                        name: name.text.clone(),
                        problem,
                    });
                    continue;
                }
                if written == here
                    && name.text.starts_with(char::is_lowercase)
                    && !words.in_libraries(&name.text)
                    && without_implicit_receivers(call, file)
                    && words.reads_kotlin_stdlib()
                    && self.invoked(call, file).is_none()
                {
                    reported.push(ReportedCall {
                        at: name.start,
                        end: name.end,
                        name: name.text.clone(),
                        problem: CallProblem::Unresolved,
                    });
                }
                continue;
            }
            // An extension of another package the file does not import is
            // written elsewhere, yet declares nothing this call can reach:
            // `invoked` below tells whether the file sees it.
            if written != here + words.extensions_named(&name.text, file)
                || words.in_libraries(&name.text)
                || self.invoked(call, file).is_some()
            {
                continue;
            }
            if let Some(problem) = self.unresolved_on(call, file, &words) {
                reported.push(ReportedCall {
                    at: name.start,
                    end: name.end,
                    name: name.text.clone(),
                    problem,
                });
                reported.extend(self.unresolved_result_of_let(call, file));
                reported.extend(untyped_lambda_parameters(call));
                reported.extend(implicit_uses_in_lambdas(call));
            }
        }
        // A call on the result of an unresolved call has a receiver of no
        // type: its lambdas have no `it` either.
        let unresolved: Vec<Position> = reported
            .iter()
            .filter(|call| {
                matches!(
                    call.problem,
                    CallProblem::UnresolvedOn { .. } | CallProblem::UnresolvedOnBound { .. }
                )
            })
            .map(|call| call.at)
            .collect();
        for call in calls.iter().copied() {
            if call
                .child("object")
                .is_some_and(|object| on_unresolved_result(object, &unresolved))
            {
                reported.extend(implicit_uses_in_lambdas(call));
            }
        }
        for call in calls.iter().copied() {
            if call
                .child("name")
                .is_some_and(|name| unresolved.contains(&name.start))
            {
                reported.extend(self.uninferred_after(call, file, &words));
            }
            reported.extend(self.uninferred_on_let(call, file, &words, &unresolved));
            reported.extend(self.uninferred_on_constructor(call, file, &unresolved));
            reported.extend(self.uninferred_on_constructed(call, file, &words, &unresolved));
        }
        reported
    }

    /// `value.let { … name(…) }` (or `use`) where the call to `name` that is unresolved
    /// ends the lambda: the lambda returns nothing the compiler can type, so
    /// `R` of `let` is not inferred, and it says so at `let`.
    fn unresolved_result_of_let(&self, call: &Syn, file: &FileView) -> Option<ReportedCall> {
        let path = path_to(&file.tree, call.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, call))?;
        let lambda = *path.get(index.checked_sub(1)?)?;
        let scope = *path.get(index.checked_sub(3)?)?;
        let name = scope.child("name")?;
        let last = lambda
            .children
            .iter()
            .rev()
            .find(|child| child.kind != "}")?;
        if lambda.kind != "lambda_literal"
            || path.get(index - 2)?.kind != "annotated_lambda"
            || scope.kind != "method_invocation"
            || !matches!(name.text.as_str(), "let" | "use")
            || scope.child("object").is_none()
            || last.start != call.start
        {
            return None;
        }
        // The `let` or `use` of the standard library, not one a project
        // declares.
        let callee = self.invoked(scope, file)?;
        let package = self.package(callee.file);
        if !callee.file.library
            || !matches!(package.as_deref(), Some("kotlin" | "kotlin.io"))
        {
            return None;
        }
        Some(ReportedCall {
            at: name.start,
            end: name.end,
            name: name.text.clone(),
            problem: CallProblem::CannotInferResult,
        })
    }

    /// The header of the receiver of `call` when `name` is nowhere: not a
    /// member of the receiver or of anything it extends, not an extension,
    /// not a function, property or type of the workspace or the libraries.
    fn unresolved_on(&self, call: &Syn, file: &FileView, words: &Words<'_>) -> Option<CallProblem> {
        let object = call.child("object")?;
        if object.kind == "method_invocation" {
            return self.unresolved_on_iterator(call, object, file, words);
        }
        if let Some(problem) = self.unresolved_on_object(call, object, file, words) {
            return Some(problem);
        }
        let at = match object.kind.as_str() {
            "identifier" => object,
            "field_access" => object.child("field")?,
            "this" => return self.unresolved_on_this(call, object, file, words),
            _ => return None,
        };
        let receiver = self.type_of_expression(object, file)?;
        if let Some(problem) = self.on_local_java_array(call, object, file, words, &receiver) {
            return Some(problem);
        }
        if receiver.dimensions == 1
            || (receiver.name == "Array"
                && receiver.dimensions == 0
                && receiver.arguments.len() == 1
                && receiver.arguments[0].wildcard == Some("? extends "))
        {
            return self.unresolved_on_vararg(call, object, file, words, &receiver);
        }
        if receiver.dimensions > 0 || receiver.wildcard.is_some() {
            return None;
        }
        let holder = self.members_holder(&receiver, file, object.start)?;
        // A value of a type parameter has the members of its bound.
        let variable = (holder.node.kind == "type_parameter")
            .then(|| self.bounded_variable(&holder, false))
            .flatten();
        if holder.node.kind == "type_parameter" && variable.is_none() {
            return self.unresolved_on_lambda_parameter(call, object, file, words, &holder);
        }
        let owner = match &variable {
            Some((bound, _)) => bound.clone(),
            None => holder,
        };
        if !self.judges_members_of(&owner, call, file, words)? {
            return None;
        }
        // A value smart cast beside its declared type has the members of both.
        if let Some(declared) = receiver.also.as_deref() {
            let other = self.members_holder(declared, file, object.start)?;
            if !self.judges_members_of(&other, call, file, words)? {
                return None;
            }
        }
        let Some(declaration) = self.declaration_at(&file.uri, at.start) else {
            return self.on_implicit_it(at, &receiver, file);
        };
        if let Some(problem) =
            self.on_generic_lambda_parameter(&declaration, call, at, &receiver, file)
        {
            return Some(problem);
        }
        if let Some(problem) = self.on_concrete_lambda_parameter(&declaration, at, &receiver, file)
        {
            return Some(problem);
        }
        if let Some(problem) = self.on_local_of_call_result(&declaration, &receiver, file, words) {
            return Some(problem);
        }
        if let Some(problem) = self.on_smart_cast_of_any(&declaration, at, &receiver, file) {
            return Some(problem);
        }
        // `value?.name` over a Java getter (`getName()` read as a property)
        // has the getter's type made nullable by the safe call; hover shows
        // the getter, not a written type, so the message names it here.
        if declaration.node.kind == "method_declaration"
            && interop::reads_getter_as_property(file.language, declaration.file.language)
            && object
                .children
                .iter()
                .any(|child| child.kind == "." && child.text == "?.")
            && receiver.arguments.is_empty()
            && variable.is_none()
        {
            return Some(CallProblem::UnresolvedOn {
                receiver: format!("{}?", receiver.name),
            });
        }
        let hovered = self.hover_at(&file.uri, at.start)?.signature;
        let mut header = hovered.lines().next()?.to_owned();
        let squeezed = |text: &str| text.split_whitespace().collect::<String>();
        // Hover shortens a type the declaration writes in full
        // (`io.File` of `java.io.File`): the message names what is written.
        if !squeezed(&declaration.node.text).contains(&squeezed(&header)) {
            let (_, written) = declaration
                .node
                .text
                .split_once(&format!("{}: ", at.text))?;
            header = format!("{}: {}", at.text, written.trim());
        }
        let declared = header.split_once(&format!("{}: ", at.text))?.1;
        // An initializer or a default value is not part of the type.
        let declared = declared.split('=').next()?.trim().trim_end_matches(',');
        // `value?.name()` is judged on the type without its `?`; a plain
        // `value.name()` on a nullable is another error and is not judged.
        let safe = call
            .children
            .iter()
            .any(|child| child.kind == "." && child.text == "?.");
        let declared = match declared.strip_suffix('?') {
            Some(stripped) if safe => stripped,
            _ => declared,
        };
        let base = declared.split('<').next()?.rsplit('.').next()?;
        let named = receiver.name.rsplit('.').next()?;
        // Only a type the declaration writes is the one the receiver has: a
        // type it is inferred as may be another of the same name.
        let written = format!("{}: {declared}", at.text);
        // A delegate (`by`) is not part of a type either, and is not judged.
        let plain = !declared.contains(['?', '!', '(', '&'])
            && !declared.contains(" by ")
            && squeezed(&declaration.node.text).contains(&squeezed(&written));
        if !(plain && base == named) {
            return None;
        }
        if let Some((_, problem)) = variable {
            return Some(problem);
        }
        // The compiler names each type parameter of a function in a
        // declared type with the function it is of (`List<E (of fun …)>`).
        if let Some(problem) = self.of_function_type_parameters(&declaration, declared, file) {
            return Some(problem);
        }
        Some(CallProblem::UnresolvedOn {
            receiver: declared.to_owned(),
        })
    }

    /// The declared type `declared` of a parameter or local of a Kotlin
    /// function when it names a type parameter of that function. Not where
    /// the function has a `where` clause or a type parameter that is not a
    /// plain name.
    fn of_function_type_parameters(
        &self,
        declaration: &Found<'_>,
        declared: &str,
        file: &FileView,
    ) -> Option<CallProblem> {
        if file.language != crate::language::Language::Kotlin || declaration.file.uri != file.uri {
            return None;
        }
        let function = *path_to(&file.tree, declaration.node.start)
            .iter()
            .rev()
            .find(|node| node.kind == "method_declaration")?;
        if function.first("type_constraints").is_some() {
            return None;
        }
        let parameters = type_parameters_of(function)?;
        let names_one = declared
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| parameters.iter().any(|(name, _)| name == word));
        names_one.then_some(CallProblem::UnresolvedOnBound {
            bound: declared.to_owned(),
            function: function_with_receiver(function)?,
            parameters,
        })
    }

    /// `values.name(…)` where `values` is `vararg values: E` of a function
    /// with the type parameter `E`: inside the function it is an
    /// `Array<out E>`, and the message names `E` with the function it is
    /// of. Only a Kotlin function without a `where` clause, whose type
    /// parameters are plain names.
    fn unresolved_on_vararg(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
        receiver: &Type,
    ) -> Option<CallProblem> {
        // A Kotlin vararg is typed `Array<out E>`; `element` is that `E`.
        let element = match receiver.arguments.as_slice() {
            [argument] if receiver.dimensions == 0 => argument,
            [] => receiver,
            _ => return None,
        };
        if file.language != crate::language::Language::Kotlin
            || object.kind != "identifier"
            || !element.arguments.is_empty()
            || element.dimensions > 0
            || element.nullable
            || receiver.wildcard.is_some()
            || receiver.nullable
            || smart_cast(self, object, file).is_some()
        {
            return None;
        }
        let declaration = self.declaration_at(&file.uri, object.start)?;
        if declaration.file.uri != file.uri
            || declaration.node.kind != "spread_parameter"
            || declaration.name.text != object.text
        {
            return None;
        }
        let function = *path_to(&file.tree, declaration.node.start)
            .iter()
            .rev()
            .find(|node| node.kind == "method_declaration")?;
        if function.first("type_constraints").is_some() {
            return None;
        }
        let parameters = type_parameters_of(function)?;
        if !parameters.iter().any(|(name, _)| *name == element.name) {
            return None;
        }
        let array = self.type_named("Array", file)?;
        if !self.judges_members_of(&array, call, file, words)? {
            return None;
        }
        let function = function_with_receiver(function)?;
        Some(CallProblem::UnresolvedOnBound {
            bound: format!("Array<out {}>", element.name),
            function,
            parameters,
        })
    }

    /// `value.name(…)` where `value` is a Kotlin local or property written
    /// without a type (`val copy = subject.toList()`) and its initializer is a call:
    /// the type is the one the call gives, as `unresolved_on_call_result`
    /// reads it, and the message names it.
    fn on_local_of_call_result(
        &self,
        declaration: &Found<'_>,
        receiver: &Type,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<CallProblem> {
        let node = declaration.node;
        let initializer = node
            .all("variable_declarator")
            .find(|declarator| {
                declarator
                    .child("name")
                    .is_some_and(|name| name.text == declaration.name.text)
            })?
            .child("value")?;
        if file.language != crate::language::Language::Kotlin
            || declaration.file.uri != file.uri
            || !matches!(
                node.kind.as_str(),
                "local_variable_declaration" | "field_declaration"
            )
            || node.child("type")?.kind != "inferred_type"
            || !(initializer.kind == "method_invocation"
                || self
                    .type_of_agreeing_branches(initializer, file)
                    .is_some_and(|branches| branches.written() == receiver.written()))
            || !words.reads_kotlin_stdlib()
            || receiver.dimensions > 0
            || receiver.wildcard.is_some()
            || receiver.nullable
        {
            return None;
        }
        self.written_for_message(receiver, file, declaration.name.start, &[])?;
        Some(CallProblem::UnresolvedOn {
            receiver: receiver.written(),
        })
    }

    /// `Name.member(…)` where `Name` is an `object` of the workspace written
    /// in Kotlin, whose supertypes are all read, and no local or property
    /// hides the name. The caller has shown that `member` is declared
    /// nowhere, so the Kotlin compiler cannot resolve it: it words the
    /// error without a receiver type.
    fn unresolved_on_object(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<CallProblem> {
        if file.language != crate::language::Language::Kotlin
            || object.kind != "identifier"
            || !object.text.starts_with(char::is_uppercase)
            || !words.reads_kotlin_stdlib()
            || is_member_of_object(&call.child("name")?.text)
        {
            return None;
        }
        let found = self.type_named(&object.text, file)?;
        // A class of the other language (`Collections` of the JDK) has only
        // its static members: no companion, no extension of one.
        let is_object = |found: &Found<'_>| {
            found.name.text == object.text
                && if found.file.language == file.language {
                    found.node.kind == "class_declaration"
                        && !found.file.library
                        && found.node.children.iter().any(|child| child.kind == "object")
                } else {
                    found.node.kind == "class_declaration"
                }
        };
        if !is_object(&found) || !self.family_is_known(&found) {
            return None;
        }
        // Only here can a local or a property hide the object's name.
        let scoped = self.name_in_scope(&object.text, file, object.start)?;
        (is_object(&scoped)
            && scoped.file.uri == found.file.uri
            && scoped.name.start == found.name.start)
            .then_some(CallProblem::Unresolved)
    }

    /// Whether a name the receiver's `owner` lacks is unresolved: the type is
    /// a declaration whose supertypes are all read, and where it is a class
    /// of the other language (a Java class read from Kotlin) the receiver
    /// also has what this language adds to it: the extensions of the
    /// standard library, and the members the language gives the classes it
    /// maps (`String`, `Iterator`). Neither is judged unless the standard
    /// library is read, nor for a family that holds a mapped class.
    fn judges_members_of(
        &self,
        owner: &Found<'_>,
        call: &Syn,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<bool> {
        if !is_type_declaration(owner.node) || !self.family_is_known(owner) {
            return Some(false);
        }
        let name = call.child("name")?.text.clone();
        Some(
            owner.file.language == file.language
                || !(!words.reads_kotlin_stdlib()
                    || is_member_of_object(&name)
                    || self.with_supertypes(owner).iter().any(|member| {
                        let package = self.package(member.file).unwrap_or_default();
                        crate::interop::is_mapped_java_class(&package, &member.name.text)
                            && crate::interop::kotlin_declares_mapped_member(
                                &package,
                                &member.name.text,
                                &name,
                            )
                            .unwrap_or(true)
                    })),
        )
    }

    /// `it.name(…)` or `subject.name(…)` where the lambda parameter has no
    /// written type and the function type of the lambda gives it a type
    /// parameter of the enclosing function (`T` of `<T : JsonNode>`): its
    /// type is the bound, and the Kotlin compiler words the receiver as the
    /// bound (`JsonNode`). Only a bound without type arguments.
    fn unresolved_on_lambda_parameter(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
        parameter: &Found<'_>,
    ) -> Option<CallProblem> {
        let untyped = match self.declaration_at(&file.uri, object.start) {
            None => object.text == "it" && self.implicit_lambda_parameter(object, file).is_some(),
            Some(declared) => {
                declared.node.kind == "variable_declaration"
                    && declared.node.children.iter().all(|child| {
                        !matches!(
                            child.kind.as_str(),
                            "type_identifier" | "generic_type" | "scoped_type_identifier"
                        )
                    })
                    && self.kotlin_lambda_parameter_type(&declared).is_some()
            }
        };
        let bound = parameter.node.first("type_bound")?;
        // A bound with type arguments (`Iterable<E>`) is named whole, with
        // the function it is of, as for a parameter of that type; the
        // function may be an extension.
        if untyped && bound.children.iter().any(|child| child.kind == "generic_type") {
            let (owner, problem) = self.bounded_variable(parameter, true)?;
            return self.judges_members_of(&owner, call, file, words)?.then_some(problem);
        }
        let mut written = bound
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "extends" | "&" | ":"));
        let (first, rest) = (written.next()?, written.next());
        let named = type_of_node(first);
        if !untyped
            || rest.is_some()
            || !named.arguments.is_empty()
            || named.qualifier.is_some()
            || named.name.contains(['?', '!', '<', '.', '*'])
        {
            return None;
        }
        let owner = self.of_type(&named, parameter.file)?;
        if !self.judges_members_of(&owner, call, file, words)? {
            return None;
        }
        Some(CallProblem::UnresolvedOn {
            receiver: named.name,
        })
    }

    /// `value.name(…)` where `value` is a lambda parameter written without a
    /// type, and the function type of the lambda gives it a type no type
    /// variable is part of (`ArrayList<String>` of `block: (T) -> Unit`
    /// called on a `Builder<ArrayList<String>>`): the message names that type.
    fn on_concrete_lambda_parameter(
        &self,
        declaration: &Found<'_>,
        at: &Syn,
        receiver: &Type,
        file: &FileView,
    ) -> Option<CallProblem> {
        let untyped = declaration.file.uri == file.uri
            && declaration.node.kind == "variable_declaration"
            && declaration.node.text == at.text
            && path_to(&file.tree, declaration.node.start)
                .iter()
                .any(|node| node.kind == "lambda_parameters");
        if !untyped
            || receiver.nullable
            || smart_cast(self, at, file).is_some()
            || !self.is_concrete(receiver, file)
        {
            return None;
        }
        Some(CallProblem::UnresolvedOn {
            receiver: receiver.written(),
        })
    }

    /// Whether `written` and every argument of it name a class, not a type
    /// variable or a type nothing declares.
    fn is_concrete(&self, written: &Type, file: &FileView) -> bool {
        written.wildcard.is_none()
            && self
                .of_type(written, file)
                .is_some_and(|found| found.node.kind != "type_parameter")
            && written
                .arguments
                .iter()
                .all(|argument| self.is_concrete(argument, file))
    }

    /// `value.name(…)` where `value` is a lambda parameter written without a
    /// type and the receiver is a type of the type parameters of the
    /// function around (`Either<L, R>` in `fun <L, R> Builder<Either<L, R>>.isLeft`):
    /// the message names each type parameter with the function it is of.
    /// Not where the value is smart-cast, nor where the function has a
    /// `where` clause or a type parameter that is not a plain name.
    fn on_generic_lambda_parameter(
        &self,
        declaration: &Found<'_>,
        call: &Syn,
        at: &Syn,
        receiver: &Type,
        file: &FileView,
    ) -> Option<CallProblem> {
        if declaration.file.uri != file.uri
            || declaration.node.text != at.text
            || !path_to(&file.tree, declaration.node.start)
                .iter()
                .any(|node| node.kind == "lambda_parameters")
            || receiver.arguments.is_empty()
        {
            return None;
        }
        // A smart cast that keeps the declared type beside the narrowed one
        // is an intersection; any other smart cast is not judged.
        let declared = match (smart_cast(self, at, file), receiver.also.as_deref()) {
            (None, _) => None,
            (Some(_), Some(declared)) => Some(declared),
            (Some(_), None) => return None,
        };
        let function = *path_to(&file.tree, call.start)
            .iter()
            .rev()
            .find(|node| node.kind == "method_declaration")?;
        if function.first("type_constraints").is_some() {
            return None;
        }
        let parameters = type_parameters_of(function)?;
        let shown = declared.unwrap_or(receiver);
        let mut bound = self.written_for_message(shown, file, at.start, &parameters)?;
        if let Some(declared) = declared {
            let narrowed = self.narrowed_for_message(receiver, declared, file, at.start)?;
            if parameters
                .iter()
                .any(|(name, _)| narrowed.split(|c: char| !c.is_alphanumeric()).any(|word| word == name))
            {
                return None;
            }
            bound = format!("{narrowed} & {bound}");
        }
        if !shown
            .arguments
            .iter()
            .any(|argument| parameters.iter().any(|(name, _)| *name == argument.name))
        {
            return None;
        }
        let function = function_with_receiver(function)?;
        Some(CallProblem::UnresolvedOnBound {
            bound,
            function,
            parameters,
        })
    }

    /// `values.iterator().name(…)` where `values` is a read-only Kotlin
    /// collection and `name` is declared nowhere: the iterator Kotlin gives
    /// is a plain `Iterator<T>` (not a platform type), declared by the
    /// standard library, so a name it lacks that no extension and no
    /// declaration of the workspace or the libraries bears is unresolved.
    /// Only where the element type is written out: no type variable,
    /// nullable or platform type.
    fn unresolved_on_iterator(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<CallProblem> {
        const COLLECTIONS: &[&str] = &[
            "Set",
            "List",
            "Collection",
            "Iterable",
            "MutableSet",
            "MutableList",
            "MutableCollection",
            "MutableIterable",
        ];
        let Some(inner) = object.child("object") else {
            return self.unresolved_on_call_result(call, object, file, words);
        };
        if !matches!(
            object.child("name")?.text.as_str(),
            "iterator" | "listIterator"
        ) || is_member_of_object(call.child("name")?.text.as_str())
            || !words.reads_kotlin_stdlib()
        {
            return self.unresolved_on_call_result(call, object, file, words);
        }
        let collection = self.type_of_expression(inner, file)?;
        if collection.qualifier.is_some() || !COLLECTIONS.contains(&collection.name.as_str()) {
            return None;
        }
        let receiver = self.type_of_expression(object, file)?;
        if receiver.qualifier.is_some()
            || receiver.dimensions > 0
            || !matches!(
                receiver.name.as_str(),
                "Iterator" | "ListIterator" | "MutableIterator" | "MutableListIterator"
            )
        {
            return None;
        }
        let owner = self.members_holder(&receiver, file, object.start)?;
        if !is_type_declaration(owner.node) || !self.family_is_known(&owner) {
            return None;
        }
        let written = self.written_for_message(&receiver, file, object.start, &[])?;
        Some(CallProblem::UnresolvedOn { receiver: written })
    }

    /// `inner.map { … }.name(…)` where the receiver is the result of a call
    /// of the standard library whose type is read from the sources, and no
    /// type of its family has `name`.
    fn unresolved_on_call_result(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<CallProblem> {
        if is_member_of_object(call.child("name")?.text.as_str()) || !words.reads_kotlin_stdlib() {
            return None;
        }
        let receiver = self.type_of_expression(object, file)?;
        if receiver.dimensions > 0 || receiver.wildcard.is_some() {
            return None;
        }
        // A type parameter of the function the receiver comes from that the
        // arguments do not bind is not a type the message can name. A bound
        // one is named by what it is bound to, even when that is a type
        // parameter of the same name (`AssertionBuilder(context, s)` written
        // in `AssertionBuilder<T>`, bound to its own `T`).
        if let Some(function) = self.invoked(object, file) {
            let bound = self.call_bindings(&function, object, file);
            let open: Vec<String> = type_parameter_names(function.node)
                .into_iter()
                .filter(|name| !bound.contains_key(name))
                .collect();
            if mentions(&receiver, &open) {
                return None;
            }
        }
        let owner = self.members_holder(&receiver, file, object.start)?;
        // A type of the workspace may be qualified by its own package: the
        // qualifier must then be the package the owner is declared in.
        if let Some(qualifier) = &receiver.qualifier
            && (owner.file.library || self.package(owner.file).as_deref() != Some(qualifier.as_str()))
        {
            return None;
        }
        if !is_type_declaration(owner.node)
            || !self.judges_members_of(&owner, call, file, words)?
        {
            return None;
        }
        // Type arguments that are type parameters of the owner in scope here
        // are named as the Kotlin compiler does (`Holder<T (of class
        // Holder<T>)>`); any other receiver is written as it is.
        let own = receiver.arguments.iter().all(|argument| {
            self.parameter_of_holder(&owner, &argument.name, file, object.start)
        });
        let written = if receiver.arguments.is_empty() {
            self.written_for_message(&receiver, file, object.start, &[])?
        } else if own {
            self.narrowed_for_message(&receiver, &receiver, file, object.start)?
        } else {
            self.written_for_message(&receiver, file, object.start, &[])?
        };
        Some(CallProblem::UnresolvedOn { receiver: written })
    }

    /// A type as the Kotlin compiler words it in a message, `None` where it
    /// holds a type variable, a wildcard or an array: the message would
    /// need what the sources do not give.
    fn written_for_message(
        &self,
        written: &Type,
        file: &FileView,
        at: Position,
        parameters: &[(String, Option<String>)],
    ) -> Option<String> {
        if written.arguments.is_empty()
            && written.qualifier.is_none()
            && parameters.iter().any(|(name, _)| *name == written.name)
        {
            return Some(written.name.clone());
        }
        // The star projection of `Iterable<*>` is a bare `?`, written `*`.
        if written.name == "?"
            && written.arguments.is_empty()
            && written.wildcard.is_none()
            && !written.nullable
        {
            return Some("*".to_owned());
        }
        if written.wildcard.is_some()
            || written.dimensions > 0
            || written.name.contains(['?', '!', '<', '>', '.'])
            || self
                .name_in_scope(&written.name, file, at)
                .is_some_and(|found| found.node.kind == "type_parameter")
        {
            return None;
        }
        let mut text = match &written.qualifier {
            Some(qualifier) => format!("{}.{}", qualifier.rsplit('.').next()?, written.name),
            None => written.name.clone(),
        };
        if !written.arguments.is_empty() {
            let inner: Option<Vec<String>> = written
                .arguments
                .iter()
                .map(|argument| self.written_for_message(argument, file, at, parameters))
                .collect();
            text.push_str(&format!("<{}>", inner?.join(", ")));
        }
        if written.nullable {
            text.push('?');
        }
        Some(text)
    }

    /// The narrowed part of an intersection as the Kotlin compiler words it:
    /// each argument is a type parameter of the class of the declared type,
    /// named with that class (`Either.Left<A (of class Either<out A, out B>)>`).
    fn narrowed_for_message(
        &self,
        narrowed: &Type,
        declared: &Type,
        file: &FileView,
        at: Position,
    ) -> Option<String> {
        let holder = self.members_holder(declared, file, at)?;
        if holder.node.kind != "class_declaration" || narrowed.nullable || narrowed.arguments.is_empty()
        {
            return None;
        }
        let names = type_parameter_names(holder.node);
        let listed = super::signature::type_parameters_of(holder.node);
        let owner = format!("class {}<{}>", holder.name.text, listed.join(", "));
        let arguments = narrowed
            .arguments
            .iter()
            .map(|argument| {
                let plain = argument.arguments.is_empty()
                    && argument.qualifier.is_none()
                    && argument.wildcard.is_none()
                    && argument.dimensions == 0
                    && !argument.nullable
                    && names.contains(&argument.name);
                plain.then(|| format!("{} (of {owner})", argument.name))
            })
            .collect::<Option<Vec<String>>>()?;
        let qualifier = match &narrowed.qualifier {
            Some(qualifier) => format!("{}.", qualifier.rsplit('.').next()?),
            None => String::new(),
        };
        Some(format!("{qualifier}{}<{}>", narrowed.name, arguments.join(", ")))
    }

    /// The declaration of the one bound of a function's type parameter
    /// (`Comparable` of `<T : Comparable<T>>`), and how the call on a value
    /// of it is reported. Only where every type parameter of the function
    /// is a plain name with at most one bound written in `<…>`, the
    /// function has no receiver (unless `extension`), and the bound is a plain type: a nullable,
    /// qualified or function type, a `where` clause, `reified` or a
    /// variance is not judged.
    fn bounded_variable<'a>(
        &'a self,
        variable: &Found<'a>,
        extension: bool,
    ) -> Option<(Found<'a>, CallProblem)> {
        let path = path_to(&variable.file.tree, variable.node.start);
        let function = path.iter().rev().find(|node| {
            node.child("type_parameters").is_some_and(|parameters| {
                parameters
                    .children
                    .iter()
                    .any(|parameter| std::ptr::eq(parameter, variable.node))
            })
        })?;
        if function.kind != "method_declaration"
            || (function.child("receiver").is_some() && !extension)
            || function.first("type_constraints").is_some()
        {
            return None;
        }
        let parameters = type_parameters_of(function)?;
        let bound = variable.node.first("type_bound")?;
        let written = bound.children.first()?;
        let declaration = self.of_type(&type_of_node(written), variable.file)?;
        let problem = CallProblem::UnresolvedOnBound {
            bound: squeezed(bound)?,
            function: match function.child("receiver") {
                Some(on) => format!("{}.{}", squeezed_type(on)?, function.child("name")?.text),
                None => function.child("name")?.text.clone(),
            },
            parameters,
        };
        Some((declaration, problem))
    }

    /// Whether every supertype a type of the family names is read.
    fn family_is_known(&self, owner: &Found<'_>) -> bool {
        let family = self.with_supertypes(owner);
        family.iter().all(|member| {
            let mut written = Vec::new();
            for list in member.node.children.iter().filter(|child| {
                matches!(
                    child.kind.as_str(),
                    "superclass" | "super_interfaces" | "extends_interfaces"
                )
            }) {
                supertype_names(list, &mut written);
            }
            written
                .iter()
                .all(|name| family.iter().any(|known| &known.name.text == name))
        })
    }

    /// The names of the parameters `call` passes nothing for, where `callee`
    /// is the one declaration the call could mean.
    fn unpassed_parameters(&self, call: &Syn, callee: &Found<'_>, file: &FileView) -> Vec<String> {
        if callee.file.language != file.language || callee.file.library {
            return Vec::new();
        }
        let constructor = is_type_declaration(callee.node);
        if callee.node.kind != "method_declaration" && !constructor {
            return Vec::new();
        }
        if constructor
            && (callee.node.text.contains("constructor")
                || self.type_named(&callee.name.text, file).is_none())
        {
            return Vec::new();
        }
        let (Some(passed), Some(wanted)) =
            (passed_by_position(call), wanted_parameters(callee.node))
        else {
            return Vec::new();
        };
        // Positional arguments fill the parameters from the first.
        wanted
            .into_iter()
            .skip(passed)
            .filter(|(_, optional)| !optional)
            .map(|(name, _)| name)
            .collect()
    }
}

/// Whether `name` is a member every Java object has, which Kotlin's
/// mapped types may not show in their sources.
fn is_member_of_object(name: &str) -> bool {
    matches!(
        name,
        "toString"
            | "hashCode"
            | "equals"
            | "getClass"
            | "notify"
            | "notifyAll"
            | "wait"
            | "clone"
            | "finalize"
    )
}

/// The names of the types a list of supertypes writes: `Comparable` of
/// `Comparable<T>`, `Entry` of `Map.Entry<K, V>`.
fn supertype_names(list: &Syn, names: &mut Vec<String>) {
    for child in &list.children {
        match child.kind.as_str() {
            "type_identifier" => names.push(child.text.clone()),
            "generic_type" => {
                if let Some(named) = child.first("type_identifier") {
                    names.push(named.text.clone());
                } else if let Some(scoped) = child.first("scoped_type_identifier") {
                    names.extend(scoped.text.rsplit('.').next().map(str::to_owned));
                }
            }
            "scoped_type_identifier" => {
                names.extend(child.text.rsplit('.').next().map(str::to_owned));
            }
            "interface_type_list" | "type_list" | "superclass" => supertype_names(child, names),
            _ => {}
        }
    }
}

/// Whether a call without a receiver has nothing around it that could be
/// its receiver: it is in no type (members of the type and of what it
/// extends, a companion), no lambda (one may have a receiver), no function
/// or property with a receiver or context parameters, and not in a script
/// (whose calls go to the script's receiver).
fn without_implicit_receivers(call: &Syn, file: &FileView) -> bool {
    if file.uri.path().ends_with(".kts") {
        return false;
    }
    // `import kotlinx.coroutines.*` brings functions of a library whose
    // sources may not be read (`runBlocking`) without naming them.
    let star_import = file.text.lines().any(|line| {
        let line = line.trim();
        line.starts_with("import ")
            && line
                .split_whitespace()
                .nth(1)
                .is_some_and(|name| name.ends_with(".*"))
    });
    if star_import {
        return false;
    }
    path_to(&file.tree, call.start)
        .into_iter()
        .take_while(|node| !std::ptr::eq(*node, call))
        .all(|node| {
            !is_type_declaration(node)
                && !is_anonymous_class(node)
                && !matches!(node.kind.as_str(), "lambda_literal" | "companion_object")
                && node.child("receiver").is_none()
                && !(node.kind == "method_declaration" && has_context_parameters(&node.text))
        })
}

/// Whether a function written `text` has `context(…)` in front of its
/// `fun`: what it lists are receivers of its body. Where no `fun` is found
/// it is taken to have them.
fn has_context_parameters(text: &str) -> bool {
    let keyword = text.match_indices("fun").map(|(at, _)| at).find(|at| {
        let before = text[..*at].chars().next_back();
        let after = text[at + 3..].chars().next();
        before.is_none_or(char::is_whitespace)
            && after.is_some_and(|after| after.is_whitespace() || after == '<')
    });
    keyword.is_none_or(|at| text[..at].contains("context"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::Indexer;
    use crate::indexer::library::Libraries;
    use crate::language::Language;
    use std::io::Write;

    /// What a Kotlin file's calls report, with `sources` (path, text) read as
    /// the libraries' sources.
    pub(super) fn reported(sources: &[(&str, &str)], text: &str) -> Vec<(String, u32, u32)> {
        let directory = tempfile::tempdir().unwrap();
        let jar = directory.path().join("sources.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&jar).unwrap());
        for (path, source) in sources {
            writer
                .start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(source.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("out")));
        indexer.libraries.replace(&[jar]);
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), text.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        snapshot
            .call_problems(file)
            .into_iter()
            .map(|call| (call.name, call.at.line, call.at.column))
            .collect()
    }

    #[test]
    fn a_name_an_object_of_the_file_lacks_is_unresolved_after_a_line_break() {
        let text = "object Provider {\n    fun items() = 1\n}\n\nfun run() = Provider\n    .itemsMissing()\nfun ok() = Provider.items()\n";
        assert_eq!(
            reported(&[KOTLIN], text),
            vec![("itemsMissing".to_owned(), 5, 5)]
        );
    }

    pub(super) const KOTLIN: (&str, &str) = (
        "kotlin/String.kt",
        "package kotlin\n\npublic class String\n",
    );
    const RESULT: (&str, &str) = (
        "kotlin/Result.kt",
        "package kotlin\n\npublic class Result<out T>\npublic inline fun <R> runCatching(block: () -> R): Result<R> = TODO()\n",
    );
    const CATCHING: &str = "package com.demo\n\nclass Builder<T>(val subject: T) {\n    fun isOk(): Boolean = true\n}\n\nfun <T> catching(action: () -> T): Builder<Result<T>> = Builder(runCatching { action() })\n";
    const FILE: (&str, &str) = (
        "java.base/java/io/File.java",
        "package java.io;\n\npublic class File {\n    public String getName() { return \"\"; }\n}\n",
    );
    const NUMBER: (&str, &str) = (
        "java.base/java/lang/Number.java",
        "package java.lang;\n\npublic abstract class Number {\n    public abstract int intValue();\n}\n",
    );
    const READ_TEXT: (&str, &str) = (
        "kotlin/io/Files.kt",
        "package kotlin.io\n\nfun java.io.File.readText(): String = \"\"\n",
    );
    const RUN: &str =
        "package demo\n\nfun run(file: java.io.File) {\n    file.getNameMissing()\n}\n";

    #[test]
    fn an_unknown_member_on_a_java_class_is_reported() {
        let found = reported(&[KOTLIN, FILE], RUN);
        assert_eq!(found, vec![("getNameMissing".to_owned(), 3, 9)]);
    }

    #[test]
    fn a_member_an_extension_or_a_getter_of_a_java_class_is_not_reported() {
        let text = "package demo\n\nfun run(file: java.io.File) {\n    file.getName()\n    file.readText()\n    file.toString()\n}\n";
        let found = reported(&[KOTLIN, FILE, READ_TEXT], text);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_java_class_is_not_judged_before_the_standard_library_is_read() {
        let found = reported(&[FILE], RUN);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_java_class_kotlin_maps_is_not_judged() {
        let text =
            "package demo\n\nfun run(number: java.lang.Number) {\n    number.toIntMissing()\n}\n";
        let found = reported(&[KOTLIN, NUMBER], text);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_call_of_a_java_class_the_sources_lack_is_not_judged() {
        let found = reported(&[KOTLIN], RUN);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_default_value_is_not_part_of_the_receiver_type() {
        let text = "package demo\n\ninterface Shelf\n\nclass Empty : Shelf\n\nclass Library(private val books: Shelf = Empty()) {\n    fun run() {\n        books.finde()\n    }\n}\n";
        let found = reported(&[KOTLIN], text);
        assert_eq!(found, vec![("finde".to_owned(), 8, 14)]);
    }

    #[test]
    fn context_parameters_are_read_in_front_of_fun_only() {
        assert!(has_context_parameters("context(Logger)\nfun run() {}"));
        assert!(!has_context_parameters("fun run() { val context = 1 }"));
        assert!(!has_context_parameters("private fun <T> run() {}"));
        assert!(has_context_parameters("val x = 1"));
    }

    #[test]
    fn a_name_nothing_declares_is_unresolved_on_a_call_result_with_an_inferred_type_argument() {
        let text = format!("{CATCHING}\nfun run(action: () -> Any?): Builder<Result<Any?>> = catching(action).failedWithMissing()\n");
        assert_eq!(reported(&[KOTLIN, RESULT], &text), vec![("failedWithMissing".to_owned(), 8, 70)]);
        let text = format!("{CATCHING}\nfun run(): Int = catching {{ 1 }}.subjectMissing()\n");
        assert_eq!(reported(&[KOTLIN, RESULT], &text), vec![("subjectMissing".to_owned(), 8, 32)]);
    }

    #[test]
    fn a_member_of_a_call_result_with_an_inferred_type_argument_is_not_reported() {
        let text = format!("{CATCHING}\nfun run(action: () -> Any?): Boolean = catching(action).isOk()\n");
        assert!(reported(&[KOTLIN, RESULT], &text).is_empty());
    }

    #[test]
    fn a_call_result_whose_type_argument_is_not_bound_is_not_reported() {
        let text = format!("{CATCHING}\nfun run(action: (() -> Any)?): Builder<Result<Any?>> = catching(action).failedWithMissing()\n");
        assert!(reported(&[KOTLIN, RESULT], &text).is_empty());
    }

    const APPLY: (&str, &str) = (
        "kotlin/Apply.kt",
        "package kotlin\n\npublic inline fun <T> T.apply(block: T.() -> Unit): T = TODO()\n",
    );

    #[test]
    fn a_name_nothing_declares_on_a_suspending_call_result_is_unresolved() {
        // strikt `expectThrows`: `expectCatching(action).failedWith()` where
        // `action` is a suspending lambda.
        let base = "package com.demo\n\nclass Builder<T>(val subject: T)\ninterface Describeable<T> : Builder<T>\nfun <T> catchingAction(action: suspend () -> T): Describeable<Result<T>> = TODO()\ninline fun <reified E : Throwable> Builder<Result<*>>.failedWith(): Builder<E> = TODO()\n";
        let text = format!("{base}fun run(action: suspend () -> Any?): Builder<Result<Any?>> = catchingAction(action).failedWithMissing()\n");
        assert_eq!(reported(&[KOTLIN, RESULT], &text), vec![("failedWithMissing".to_owned(), 6, 84)]);
        let text = format!("{base}fun run(action: suspend () -> Any?): Builder<Result<Any?>> = catchingAction(action).failedWith()\n");
        assert!(reported(&[KOTLIN, RESULT], &text).is_empty());
    }

    #[test]
    fn a_name_nothing_declares_on_a_constructor_bound_to_its_own_type_parameter_is_unresolved() {
        // strikt `AssertionBuilder(composedContext, Collecting).apply { … }`
        // inside `AssertionBuilder<T>`: `T` is bound to the class's own `T`.
        let base = "package com.demo\n\nclass Group<T>(val subject: T)\nclass Node<T>(subject: T) : Group<T>(subject)\nobject Collecting\nfun <T> append(context: Group<T>): Node<T> = Node(context.subject)\nclass Holder<T>(val context: Group<T>, val strategy: Collecting) {\n";
        let text = format!("{base}    fun run(): Holder<T> = Holder(context, Collecting).applyMissing {{ }}\n}}\n");
        assert_eq!(reported(&[KOTLIN, RESULT, APPLY], &text), vec![("applyMissing".to_owned(), 7, 55)]);
        let text = format!("{base}    fun run(): Holder<T> = Holder(context, Collecting).apply {{ }}\n}}\n");
        assert!(reported(&[KOTLIN, RESULT, APPLY], &text).is_empty());
    }
}
