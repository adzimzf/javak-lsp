//! An unknown member called on the implicit `it` of a lambda.

use super::*;

impl Snapshot {
    /// `it.name(…)` where `it` is the implicit parameter of a Kotlin lambda
    /// and the function type of the lambda gives it a type no type variable
    /// is part of (`ByteArray` of `(T) -> Boolean` called on a
    /// `Builder<ByteArray>`): the message names that type. Not where `it`
    /// is smart-cast or nullable.
    pub(super) fn on_implicit_it(
        &self,
        at: &Syn,
        receiver: &Type,
        file: &FileView,
    ) -> Option<CallProblem> {
        if at.text != "it"
            || file.language != crate::language::Language::Kotlin
            || receiver.nullable
            || smart_cast(self, at, file).is_some()
            || self.implicit_lambda_parameter(at, file).is_none()
            || !self.is_concrete(receiver, file)
        {
            return None;
        }
        Some(CallProblem::UnresolvedOn {
            receiver: receiver.written(),
        })
    }
}
