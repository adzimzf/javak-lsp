//! The type of a name a Kotlin lambda destructures: `regex` in
//! `{ (regex, _) -> … }` is a component of the one parameter the lambda has.

use super::*;

impl Snapshot {
    /// The type of `declaration` when it is a name inside `(a, b)` in the
    /// parameters of `lambda`. The outer `None` says it is no such name.
    pub(super) fn destructured_component_type(
        &self,
        lambda: &Syn,
        declaration: &Found<'_>,
    ) -> Option<Option<Type>> {
        let start = declaration.node.start;
        let parameters = lambda.first("lambda_parameters")?;
        let all: Vec<&Syn> = parameters
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "variable_declaration" | "multi_variable_declaration"))
            .collect();
        let at = all.iter().position(|child| {
            child.kind == "multi_variable_declaration" && child.children.iter().any(|part| part.start == start)
        })?;
        let place = all[at]
            .children
            .iter()
            .filter(|part| part.kind == "variable_declaration")
            .position(|part| part.start == start)?;
        let from = declaration.file;
        let whole = match self
            .lambda_signature(lambda, from)
            .or_else(|| self.sam_constructor_parameters(lambda, from))
        {
            Some(types) => types.into_iter().nth(at),
            None => (at == 0).then(|| self.stdlib_lambda_parameter(lambda, from)).flatten(),
        };
        Some(whole.and_then(|whole| self.component_type(&whole, place, from)))
    }

    /// The type of `component<place + 1>()` of `whole`: an argument of a
    /// `Pair`, a `Triple` or a map entry, or the matching primary
    /// constructor property of a data class.
    fn component_type(&self, whole: &Type, place: usize, from: &FileView) -> Option<Type> {
        if whole.dimensions != 0 {
            return None;
        }
        if matches!(whole.name.as_str(), "Pair" | "Triple" | "Entry" | "Map.Entry" | "MutableEntry" | "MutableMap.MutableEntry") {
            let argument = whole.arguments.get(place)?;
            return Some(Type { wildcard: None, ..argument.clone() }).filter(|argument| argument.name != "?");
        }
        let class = self.of_type(whole, from)?;
        let property = super::lookup::data_class_property(&class, place + 1)?;
        let written = property.node.child("type").map(type_of_node)?;
        Some(substituted(written, &class.bindings))
    }
}
