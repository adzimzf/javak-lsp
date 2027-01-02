use super::*;

/// JLS 15.21: the operands of `==` and `!=`. For the right operand of an
/// equality, JDT wants the type of the left one, and it reads a type in
/// both directions, as for a cast (`expectedTypesFilter = 3` in JDT's
/// `computeExpectedTypes`: operators 18 and 20). A left operand `null`
/// gives no points, so nothing is wanted.
///
/// Returns `None` when `access` is not the right operand of `==` or `!=`.
/// Otherwise `Some(wanted)`, where `wanted` is the type the left operand
/// has, or `None` when it has none the sources tell (a `null`).
pub(super) fn equality_right_operand(
    snapshot: &Snapshot,
    file: &FileView,
    path: &[&Syn],
    access: &Syn,
) -> Option<Option<Type>> {
    let at = path.iter().rposition(|node| {
        node.start == access.start && node.end == access.end && node.kind == access.kind
    })?;
    let parent = path.get(at.checked_sub(1)?)?;
    if parent.kind != "binary_expression"
        || parent.child("right").is_none_or(|right| right.start != access.start || right.end != access.end)
        || !parent
            .child("operator")
            .is_some_and(|operator| matches!(operator.text.as_str(), "==" | "!="))
    {
        return None;
    }
    let left = parent.child("left")?;
    if left.kind == "null_literal" {
        return Some(None);
    }
    Some(snapshot.type_of_expression(left, file))
}
