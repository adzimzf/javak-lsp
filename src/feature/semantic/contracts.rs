//! What a call tells about its receiver, by the contract its function declares:
//! `contract { returns(true) implies (this is Left<A>) }`.

use super::*;
use crate::language::Language;

impl Snapshot {
    /// The type `variable` has where `condition` evaluates to `truth`, when
    /// `condition` is (or, for `true`, is `&&` of) a call `variable.f()` whose
    /// function declares a contract that says so.
    pub(super) fn narrowed_by_contract(
        &self,
        condition: &Syn,
        variable: &Syn,
        truth: bool,
        from: &FileView,
    ) -> Option<Type> {
        match condition.kind.as_str() {
            "parenthesized_expression" => condition
                .children
                .iter()
                .find_map(|inner| self.narrowed_by_contract(inner, variable, truth, from)),
            "binary_expression"
                if truth
                    && condition
                        .child("operator")
                        .is_some_and(|operator| operator.text == "&&") =>
            {
                self.narrowed_by_contract(condition.child("left")?, variable, truth, from)
                    .or_else(|| {
                        self.narrowed_by_contract(condition.child("right")?, variable, truth, from)
                    })
            }
            "method_invocation" => {
                let object = condition.child("object")?;
                if object.kind != "identifier" || object.text != variable.text {
                    return None;
                }
                let name = condition.child("name")?;
                let declared = self.name_in_scope(&variable.text, from, variable.start)?;
                let receiver = self.type_of_declaration(&declared)?;
                let owner = self.members_holder(&receiver, from, variable.start)?;
                let function = self.member(&owner, &name.text, Some((condition, from)))?;
                let written = contract_type(&function.node.text, truth)?;
                written_type(&written, from.language)
            }
            _ => None,
        }
    }
}

/// The type a contract of `function` says its receiver has when the function
/// returns `truth`: `Left<A>` of `returns(true) implies (this@Either is Left<A>)`.
fn contract_type(function: &str, truth: bool) -> Option<String> {
    let body = &function[function.find("contract")?..];
    let wanted = if truth {
        "returns(true)"
    } else {
        "returns(false)"
    };
    let mut rest = body;
    while let Some(at) = rest.find(wanted) {
        rest = &rest[at + wanted.len()..];
        let Some(after) = rest.trim_start().strip_prefix("implies") else {
            continue;
        };
        let Some(inside) = after.trim_start().strip_prefix('(') else {
            continue;
        };
        let Some(tested) = inside.trim_start().strip_prefix("this") else {
            continue;
        };
        let tested = match tested.strip_prefix('@') {
            Some(labelled) => {
                labelled.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_')
            }
            None => tested,
        };
        let Some(written) = tested
            .strip_prefix(char::is_whitespace)
            .and_then(|tested| tested.trim_start().strip_prefix("is "))
        else {
            continue;
        };
        let mut depth = 0usize;
        let end = written.char_indices().find_map(|(at, c)| match c {
            '(' => {
                depth += 1;
                None
            }
            ')' if depth == 0 => Some(at),
            ')' => {
                depth -= 1;
                None
            }
            _ => None,
        })?;
        return Some(written[..end].trim().to_owned());
    }
    None
}

/// The type `written` spells, as the parser reads it in a declaration.
fn written_type(written: &str, language: Language) -> Option<Type> {
    fn find(node: &Syn) -> Option<&Syn> {
        if node.field.as_deref() == Some("type") {
            return Some(node);
        }
        node.children.iter().find_map(find)
    }
    let tree = crate::parser::syntax(language).tree(&format!("val x: {written}"));
    find(&tree).map(type_of_node)
}
