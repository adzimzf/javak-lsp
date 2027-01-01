//! A call on a value of a function type with a receiver (`T.() -> R`)
//! that nothing passes the receiver to.

use super::*;

impl Snapshot {
    /// `block()` where `block` is a value of a function type with a receiver
    /// and no parameter but the receiver (`T.() -> R`), and the call passes
    /// nothing. Kotlin spec, function types: the receiver is the first
    /// parameter of the function type, and only an implicit receiver can
    /// stand for it. Judged only where every implicit receiver in scope is
    /// known and none is a subtype of `T` (`receiver_in_scope_fits`), so a
    /// legal call is never reported.
    pub(super) fn missing_receiver(&self, call: &Syn, file: &FileView) -> Option<CallProblem> {
        let name = call.child("name")?;
        if passed_by_position(call)? != 0 || file.uri.path().ends_with(".kts") {
            return None;
        }
        let declaration = self.name_in_scope(&name.text, file, name.start)?;
        let written = self.type_of_declaration(&declaration)?;
        let function = receiver_function(&written.name)?;
        if written.dimensions > 0 || !function.parameters.is_empty() {
            return None;
        }
        match self.receiver_in_scope_fits(call, file, &function.receiver) {
            Some(false) => Some(CallProblem::MissingReceiver {
                receiver: function.receiver,
            }),
            _ => None,
        }
    }

    /// Whether an implicit receiver around `call` is `wanted` (`T` of
    /// `T.() -> R`) or a subtype of it: `Some(true)`. `Some(false)` where
    /// every receiver in scope is known and none fits. `None` where one
    /// cannot be told: a lambda of a call that is not read, an anonymous
    /// object, a companion, or a type that is not found.
    fn receiver_in_scope_fits(&self, call: &Syn, file: &FileView, wanted: &str) -> Option<bool> {
        let expected = self.of_type(&Type::named(wanted), file)?;
        let fits = |receiver: &Type| -> Option<bool> {
            let found = self.of_type(receiver, file)?;
            self.is_subtype(&found, &expected)
        };
        let path = path_to(&file.tree, call.start);
        let mut unknown = false;
        for node in path
            .iter()
            .copied()
            .take_while(|node| !std::ptr::eq(*node, call))
        {
            let implicit: Option<Type> = match node.kind.as_str() {
                "lambda_literal" => match self.lambda_function(node, file) {
                    Some((receiver, _)) => receiver,
                    // A lambda of an unresolved call has no receiver.
                    None if self.lambda_call_unresolved(node, file) => None,
                    None => {
                        unknown = true;
                        None
                    }
                },
                "method_declaration" if has_context_parameters(&node.text) => {
                    unknown = true;
                    None
                }
                "method_declaration" | "field_declaration" => {
                    node.child("receiver").map(type_of_node)
                }
                "companion_object" | "object_declaration" => {
                    unknown = true;
                    None
                }
                _ if is_anonymous_class(node) => {
                    unknown = true;
                    None
                }
                _ if is_type_declaration(node) => {
                    node.child("name").map(|name| Type::named(&name.text))
                }
                _ => None,
            };
            if let Some(receiver) = implicit {
                match fits(&receiver) {
                    Some(true) => return Some(true),
                    Some(false) => {}
                    None => unknown = true,
                }
            }
        }
        if unknown { None } else { Some(false) }
    }

    /// Whether the call a Kotlin lambda is passed to is one `call_problems`
    /// reports as unresolved: such a lambda has no receiver.
    fn lambda_call_unresolved(&self, lambda: &Syn, file: &FileView) -> bool {
        let path = path_to(&file.tree, lambda.start);
        let Some(index) = path.iter().rposition(|node| std::ptr::eq(*node, lambda)) else {
            return false;
        };
        let Some(call) = index.checked_sub(2).and_then(|at| path.get(at)).copied() else {
            return false;
        };
        call.kind == "method_invocation" && self.reported_unresolved(call, file)
    }

    /// Whether `call_problems` reports `call` as unresolved: its name is in
    /// no source the file can reach, and the same tests hold as in the loop.
    fn reported_unresolved(&self, call: &Syn, file: &FileView) -> bool {
        let Some(name) = call.child("name") else {
            return false;
        };
        let words = Words::of(self, file.language);
        if words.in_libraries(&name.text) || self.invoked(call, file).is_some() {
            return false;
        }
        let (written, _) = words.written(&name.text);
        let here = file
            .tree
            .walk()
            .into_iter()
            .filter(|node| {
                node.kind == "method_invocation"
                    && node
                        .child("name")
                        .is_some_and(|named| named.text == name.text)
            })
            .count() as u32;
        if call.child("object").is_some() {
            return written == here + words.extensions_named(&name.text, file)
                && self.unresolved_on(call, file, &words).is_some();
        }
        written == here
            && name.text.starts_with(char::is_lowercase)
            && without_implicit_receivers(call, file)
            && words.reads_kotlin_stdlib()
    }
}
