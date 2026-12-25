//! The extensions a call reaches before any top-level one: those declared in
//! a block around it, the member extensions of its implicit receivers, and
//! those an import names out of an object.
//!
//! Kotlin specification, "Overload resolution", "Call with an explicit
//! receiver".

use super::*;

impl Snapshot {
    /// The extension function (or with `property`, extension property)
    /// `name` of a `receiver` written at `at` that is not a top-level one.
    /// The sets are read in the order of the specification, and the first
    /// with an applicable declaration answers: local ones, then those of
    /// each implicit receiver, innermost first, then imported members.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn scoped_extension<'a>(
        &'a self,
        receiver: &Type,
        name: &str,
        property: bool,
        arguments: Option<&Syn>,
        given: Option<usize>,
        from: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        if !features(from.language).has_top_level_functions() {
            return None;
        }
        let wanted = if property {
            "field_declaration"
        } else {
            "method_declaration"
        };
        let extends =
            |found: &Found<'_>| found.node.kind == wanted && found.node.child("receiver").is_some();
        // The receiver's supertypes are read only where a set has a candidate.
        let mut of_receiver = None;
        let mut best = |candidates: Vec<Found<'a>>, generics: &[String]| {
            if candidates.is_empty() {
                return None;
            }
            let (receiver, family) =
                of_receiver.get_or_insert_with(|| self.receiver_family(receiver, from));
            self.nearest_extension(
                receiver, family, candidates, generics, arguments, given, from,
            )
        };
        let path = path_to(&from.tree, at);

        // Declared in a block around the call, before it.
        for ancestor in path.iter().skip(1).rev() {
            if matches!(
                ancestor.kind.as_str(),
                "class_body" | "interface_body" | "enum_body"
            ) {
                continue;
            }
            let locals = ancestor
                .children
                .iter()
                .filter(|child| child.start <= at)
                // A local function is lowered inside an expression statement.
                .map(|child| match child.children.first() {
                    Some(function) if child.kind == "expression_statement" => function,
                    _ => child,
                })
                .filter_map(|child| {
                    let named = child.child("name").filter(|named| named.text == name)?;
                    Some(Found {
                        file: from,
                        node: child,
                        name: named,
                        bindings: Bindings::new(),
                    })
                })
                .filter(|found| extends(found))
                .collect();
            if let Some(found) = best(locals, &[]) {
                return Some(found);
            }
        }

        // The members of the implicit receivers.
        for ancestor in path.iter().rev() {
            let written = match ancestor.kind.as_str() {
                "lambda_literal" => self
                    .lambda_function(ancestor, from)
                    .and_then(|(receiver, _)| receiver),
                "method_declaration" | "field_declaration" => {
                    ancestor.child("receiver").map(type_of_node)
                }
                _ => None,
            };
            let owner = match written {
                Some(written) => self.members_holder(&written, from, at),
                None if is_type_declaration(ancestor) || is_anonymous_class(ancestor) => self
                    .enclosing(from, ancestor.start)
                    .filter(|owner| std::ptr::eq(owner.node, *ancestor)),
                None => None,
            };
            let Some(owner) = owner else {
                continue;
            };
            let family = self.with_supertypes(&owner);
            let generics: Vec<String> = family
                .iter()
                .flat_map(|member| type_parameter_names(member.node))
                .collect();
            // The receiver itself, then the companion objects of its family.
            let mut members = Vec::new();
            self.members_named(&owner, name, &mut members, &mut 0);
            members.retain(&extends);
            if let Some(found) = best(members, &generics) {
                return Some(found);
            }
            for member in &family {
                let companions = member
                    .node
                    .child("body")
                    .into_iter()
                    .flat_map(|body| &body.children)
                    .filter(|child| child.kind == "companion_object");
                for companion in companions {
                    let holder = Found {
                        node: companion,
                        ..member.clone()
                    };
                    let mut members = Vec::new();
                    self.members_named(&holder, name, &mut members, &mut 0);
                    members.retain(&extends);
                    if let Some(found) = best(members, &generics) {
                        return Some(found);
                    }
                }
            }
        }

        // `import demo.Shapes.area`: a member of an object, by its name.
        for import in imports(from) {
            if import.wildcard || import.visible_name() != name {
                continue;
            }
            let Some(owner) = self
                .type_named(import.qualifier(), from)
                .filter(|owner| is_type_declaration(owner.node))
            else {
                continue;
            };
            let mut members = Vec::new();
            self.members_named(&owner, import.last_segment(), &mut members, &mut 0);
            members.retain(&extends);
            if let Some(found) = best(members, &[]) {
                return Some(found);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The line the definition of the name after `|` of `source` is on.
    fn defined_on(source: &str) -> Option<u32> {
        let at = source.find('|').expect("a marked name");
        let before = &source[..at];
        let at = Position {
            line: before.matches('\n').count() as u32,
            column: (at - before.rfind('\n').map_or(0, |end| end + 1)) as u32,
        };
        let indexer = Indexer::new();
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), source.replacen('|', "", 1), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let found = snapshot.definition_at(&uri, at)?;
        Some(found.node.start.line)
    }

    /// A private member extension declared later in a nested object.
    #[test]
    fn a_member_extension_of_the_object_around_the_call() {
        let source = "class Group<T>

sealed class Strategy {
  open fun evaluate(tree: Group<*>) {}
  data object Throwing : Strategy() {
    override fun evaluate(tree: Group<*>) {
      tree.|findNodes()
        .map { it }
    }

    private fun Group<*>.findNodes(): List<Any?> = emptyList()
  }
}
";
        assert_eq!(defined_on(source), Some(10));
    }

    #[test]
    fn a_member_extension_property_of_the_class_around_the_call() {
        let source = "class Group
class Strategy {
  fun evaluate(tree: Group) = tree.|size
  private val Group.size get() = 1
}
";
        assert_eq!(defined_on(source), Some(3));
    }

    #[test]
    fn a_member_extension_of_a_supertype_of_an_outer_class_or_companion() {
        let inherited = "class Group
open class Base<T> {
  fun T.check() = 1
}
class Strategy : Base<Group>() {
  inner class Inner {
    fun evaluate(tree: Group) = tree.|check()
  }
}
";
        assert_eq!(defined_on(inherited), Some(2));
        let companion = "class Group
class Strategy {
  fun evaluate(tree: Group) = tree.|check()
  companion object {
    fun Group.check() = 1
  }
}
";
        assert_eq!(defined_on(companion), Some(4));
    }

    #[test]
    fn a_member_extension_of_a_receiver_of_a_function_or_a_lambda() {
        let source = "class Group
class Scope {
  fun Group.check() = 1
}
fun Scope.evaluate(tree: Group) = tree.|check()
";
        assert_eq!(defined_on(source), Some(2));
        let lambda = "class Group
class Scope {
  fun Group.check() = 1
}
fun scoped(block: Scope.() -> Unit) {}
fun evaluate(tree: Group) = scoped { tree.|check() }
";
        assert_eq!(defined_on(lambda), Some(2));
    }

    #[test]
    fn local_and_member_extensions_come_before_top_level_ones() {
        let member = "class Group
fun Group.check() = 0
class Strategy {
  fun Group.check() = 1
  fun evaluate(tree: Group) = tree.|check()
}
";
        assert_eq!(defined_on(member), Some(3));
        let local = "class Group
class Strategy {
  fun Group.check() = 1
  fun evaluate(tree: Group) {
    fun Group.check() = 2
    tree.|check()
  }
}
";
        assert_eq!(defined_on(local), Some(4));
    }

    #[test]
    fn a_member_extension_of_an_object_is_imported_by_name() {
        let source = "package demo

import demo.Checks.check

class Group
object Checks {
  fun Group.check() = 1
}
fun evaluate(tree: Group) = tree.|check()
";
        assert_eq!(defined_on(source), Some(6));
    }

    /// Outside the class that declares it, a member extension is not in reach.
    #[test]
    fn a_member_extension_of_another_class_is_not_found() {
        let source = "class Group
class Scope {
  fun Group.check() = 1
}
fun evaluate(tree: Group) = tree.|check()
";
        assert_eq!(defined_on(source), None);
    }
}
