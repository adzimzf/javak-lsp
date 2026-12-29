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
                let Some(function) = self.member(&owner, &name.text, Some((condition, from))) else {
                    // An extension (`isNullOrEmpty` of `CharSequence?`) declares
                    // its contract the same way.
                    return self
                        .extension_candidates(&receiver, from, variable.start)
                        .into_iter()
                        .filter(|candidate| candidate.found.name.text == name.text)
                        .find_map(|candidate| {
                            let written = contract_type(&candidate.found.node.text, truth)?;
                            (written == NOT_NULL).then(|| Type { nullable: false, ..receiver.clone() })
                        });
                };
                let written = contract_type(&function.node.text, truth)?;
                if written == NOT_NULL {
                    return Some(Type { nullable: false, ..receiver });
                }
                let narrowed = written_type(&written, from.language)?;
                Some(self.with_declared_beside(narrowed, receiver, from, variable.start))
            }
            _ => None,
        }
    }
}

impl Snapshot {
    /// `narrowed`, written the way the Kotlin LSP writes a nested class
    /// (`Either.Left<A>`), and with the type the value was declared as beside
    /// it (`Either.Left<A> & Either<L, R>`) when `narrowed` is no subtype of
    /// that: it extends the class with other type arguments. Where the
    /// sources cannot say, `narrowed` stands alone.
    fn with_declared_beside(
        &self,
        mut narrowed: Type,
        declared: Type,
        from: &FileView,
        at: Position,
    ) -> Type {
        let Some(holder) = self.members_holder(&narrowed, from, at) else {
            return narrowed;
        };
        if narrowed.qualifier.is_none() {
            let outer: Vec<&str> = path_to(&holder.file.tree, holder.name.start)
                .into_iter()
                .filter(|node| is_type_declaration(node) && !std::ptr::eq(*node, holder.node))
                .filter_map(|node| node.child("name").map(|name| name.text.as_str()))
                .collect();
            if !outer.is_empty() {
                narrowed.qualifier = Some(outer.join("."));
            }
        }
        let Some(declared_holder) = self.members_holder(&declared, from, at) else {
            return narrowed;
        };
        let names = type_parameter_names(declared_holder.node);
        let differs = self
            .with_supertypes(&holder)
            .iter()
            .find(|above| {
                above.file.uri == declared_holder.file.uri
                    && above.name.start == declared_holder.name.start
            })
            .is_some_and(|above| {
                names.iter().zip(&declared.arguments).any(|(name, argument)| {
                    above
                        .bindings
                        .get(name)
                        .is_some_and(|bound| bound.written() != argument.written())
                })
            });
        if differs {
            narrowed.also = Some(Box::new(declared));
        }
        narrowed
    }
}

/// What `contract_type` returns for `this@f != null`.
const NOT_NULL: &str = "!= null";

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
        if let Some(after) = tested.trim_start().strip_prefix("!=")
            && after.trim_start().strip_prefix("null").is_some_and(|rest| rest.trim_start().starts_with(')'))
        {
            return Some(NOT_NULL.to_owned());
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_false_contract_that_tests_for_null_says_not_null() {
        let text = "fun CharSequence?.isNullOrEmpty(): Boolean {\n contract {\n returns(false) implies (this@isNullOrEmpty != null)\n }\n return this == null\n}";
        assert_eq!(contract_type(text, false).as_deref(), Some(NOT_NULL));
        assert_eq!(contract_type(text, true), None);
    }
}
