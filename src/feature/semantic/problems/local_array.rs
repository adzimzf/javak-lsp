//! An unknown member called on a Kotlin local that holds a Java array.

use super::*;

impl Snapshot {
    /// `value.name(…)` where `value` is a Kotlin local written without a
    /// type (`val trace = error.stackTrace`) and its initializer reads a Java
    /// member that gives an array (`StackTraceElement[]`): Kotlin sees it as
    /// `Array<StackTraceElement!>`, and the message names that type.
    pub(super) fn on_local_java_array(
        &self,
        call: &Syn,
        object: &Syn,
        file: &FileView,
        words: &Words<'_>,
        receiver: &Type,
    ) -> Option<CallProblem> {
        if file.language != crate::language::Language::Kotlin
            || object.kind != "identifier"
            || receiver.dimensions != 1
            || receiver.nullable
            || receiver.wildcard.is_some()
            || !receiver.arguments.is_empty()
            || !words.reads_kotlin_stdlib()
            || smart_cast(self, object, file).is_some()
        {
            return None;
        }
        let declaration = self.declaration_at(&file.uri, object.start)?;
        let node = declaration.node;
        if declaration.file.uri != file.uri
            || !matches!(node.kind.as_str(), "local_variable_declaration")
            || node.child("type")?.kind != "inferred_type"
        {
            return None;
        }
        let initializer = node
            .all("variable_declarator")
            .find(|declarator| {
                declarator
                    .child("name")
                    .is_some_and(|name| name.text == declaration.name.text)
            })?
            .child("value")?;
        if !matches!(initializer.kind.as_str(), "field_access" | "method_invocation") {
            return None;
        }
        let array = self.type_named("Array", file)?;
        if !self.judges_members_of(&array, call, file, words)? {
            return None;
        }
        let shown = crate::feature::kotlin::platform_array(receiver);
        Some(CallProblem::UnresolvedOn {
            receiver: shown.written(),
        })
    }
}
