//! A call on an unlabeled `this` of a Kotlin class or lambda receiver.

use super::*;

impl Snapshot {
    /// `this.name(…)` where `this` is the class, or the receiver of a lambda
    /// or function, it has there (`type_of_this`). Kotlin spec, "this
    /// expressions": an unlabeled `this` is the innermost receiver. Only a
    /// type the message can name: a generic class is named with its own type
    /// parameters (`Builder<T (of class Builder<T>)>`).
    pub(super) fn unresolved_on_this(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<CallProblem> {
        if !features(file.language).judges_this_receiver() || object.text != "this" {
            return None;
        }
        let receiver = self.type_of_expression(object, file)?;
        if receiver.dimensions > 0 || receiver.wildcard.is_some() {
            return None;
        }
        let holder = self.members_holder(&receiver, file, object.start)?;
        // A lambda's written receiver is qualified by the package it is in:
        // that must be the package of the class, and the message leaves it out.
        if let Some(qualifier) = &receiver.qualifier
            && self.package(holder.file).as_deref() != Some(qualifier.as_str())
        {
            return None;
        }
        let receiver = Type {
            qualifier: None,
            ..receiver
        };
        if !is_type_declaration(holder.node)
            || !self.judges_members_of(&holder, call, file, words)?
        {
            return None;
        }
        let written = if receiver.arguments.is_empty() {
            self.written_for_message(&receiver, file, object.start, &[])?
        } else {
            self.narrowed_for_message(&receiver, &receiver, file, object.start)?
        };
        Some(CallProblem::UnresolvedOn { receiver: written })
    }

    /// Whether `name` in scope at `at` is a type parameter of the class
    /// `holder`, and not one of another declaration of the same name.
    pub(super) fn parameter_of_holder(
        &self,
        holder: &Found<'_>,
        name: &str,
        file: &FileView,
        at: Position,
    ) -> bool {
        self.name_in_scope(name, file, at).is_some_and(|found| {
            found.node.kind == "type_parameter"
                && path_to(&file.tree, found.node.start)
                    .iter()
                    .any(|ancestor| std::ptr::eq(*ancestor, holder.node))
        })
    }
}
