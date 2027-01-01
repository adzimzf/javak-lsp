//! The re-entry guard of `inferred`: a declaration whose type is already
//! being inferred is in a cycle, so the inner visit gets no type.

use super::*;

/// Runs `infer` for `declaration`, unless the same declaration is already
/// being inferred further up the stack. That inner visit returns `None`.
pub(super) fn guarded(
    declaration: &Found<'_>,
    infer: impl FnOnce() -> Option<Type>,
) -> Option<Type> {
    guarded_at(declaration.file, declaration.name.start, infer)
}

/// Runs `infer` for the node at `at` in `file`, unless the same node is
/// already being inferred further up the stack. That inner visit returns
/// `None`. Used for declarations (keyed by the name) and for calls (keyed
/// by the call start); the two never start at the same position.
pub(super) fn guarded_at(
    file: &FileView,
    at: Position,
    infer: impl FnOnce() -> Option<Type>,
) -> Option<Type> {
    // A node whose type is already being inferred is in a cycle
    // (`val x = x.foo()` through a name that finds itself): it has no
    // type on the inner visit. The entry is removed on every exit.
    thread_local! {
        static INFERRING: std::cell::RefCell<std::collections::HashSet<(String, u32, u32)>> =
            std::cell::RefCell::new(std::collections::HashSet::new());
    }
    let key = (file.uri.to_string(), at.line, at.column);
    if !INFERRING.with(|set| set.borrow_mut().insert(key.clone())) {
        return None;
    }
    let inferred = infer();
    INFERRING.with(|set| set.borrow_mut().remove(&key));
    inferred
}
