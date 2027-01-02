//! The type a call returns, where the method returns a type that names a
//! type parameter of its class: `c.box()` of a `B<String,Long>` returns
//! `Box<String,Long>`, as a message names it. The receiver's type arguments
//! take the parameters' places, one `extends` step at a time (JLS 4.5.2,
//! 4.10.2). A raw receiver gives the erasure of an instance method's result
//! (JLS 4.8); a static method's result is not erased. An unqualified call
//! searches the type of `E.this` (JLS 15.12.1). Used by [`super::typecheck`].

use super::declarations::mentions;
use super::signature::type_parameter_names;
use super::typecheck::plain_name;
use super::*;

impl Snapshot {
    /// The type the call `call` returns and the type as a message names
    /// it, where the call's method is found and its result has no type
    /// parameter left unbound. `None` where any part is unknown.
    pub(super) fn call_result_type<'a>(
        &'a self,
        call: &'a Syn,
        file: &'a FileView,
    ) -> Option<(Found<'a>, String)> {
        if call.kind != "method_invocation" {
            return None;
        }
        let name = call.child("name")?;
        let (receiver, raw) = self.call_receiver(call, file)?;
        let method = self.member(&receiver, &name.text, Some((call, file)))?;
        if method.node.kind != "method_declaration" {
            return None;
        }
        let is_static = method.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "static")
        });
        let mut returned = self.type_of_declaration(&method)?;
        // JLS 4.8: an instance method of a raw type returns the erasure.
        if raw && !is_static {
            returned.arguments.clear();
        }
        // A type parameter still in the result is not bound: no type.
        let mut parameters = type_parameter_names(method.node);
        for owner in self.with_supertypes(&receiver) {
            parameters.extend(type_parameter_names(owner.node));
        }
        if mentions(&returned, &parameters) {
            return None;
        }
        let shown = self.rendered_result(&returned, method.file)?;
        let found = self.of_type(&returned, method.file)?;
        Some((found, shown))
    }

    /// Whether the call `call` searches the members of a raw type (JLS 4.8),
    /// where its result is the erasure even when the method names no
    /// type parameter.
    pub(super) fn is_call_on_raw(&self, call: &Syn, file: &FileView) -> bool {
        call.kind == "method_invocation"
            && self
                .call_receiver(call, file)
                .is_some_and(|(_, raw)| raw)
    }

    /// The type whose members the call `call` searches (JLS 15.12.1), and
    /// whether that type is raw.
    fn call_receiver<'a>(&'a self, call: &'a Syn, file: &'a FileView) -> Option<(Found<'a>, bool)> {
        let Some(object) = call.child("object") else {
            // Unqualified: the type of `E.this`, the innermost class.
            let innermost = path_to(&file.tree, call.start)
                .into_iter()
                .rev()
                .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
            if !is_type_declaration(innermost) {
                return None;
            }
            return Some((self.declared(file, innermost)?, false));
        };
        // A type's name in front of a call is a static call: not a value.
        if object.kind == "identifier"
            && self
                .name_in_scope(&object.text, file, object.start)
                .is_none_or(|found| is_type_declaration(found.node))
        {
            return None;
        }
        let written = self.type_of_expression(object, file)?;
        // An array has the members of `Object`, not of its element type.
        if written.dimensions != 0 {
            return None;
        }
        let found = self.of_type(&written, file)?;
        let raw = written.arguments.is_empty() && found.node.child("type_parameters").is_some();
        Some((found, raw))
    }

    /// A result type as a message writes it: `Box<String,Long>`, `Outer.Kind`,
    /// `Box` for a raw type. A wildcard argument is a capture, which this
    /// gives no text for yet: `None`.
    fn rendered_result(&self, written: &Type, file: &FileView) -> Option<String> {
        if written.name == "?" || written.wildcard.is_some() {
            return None;
        }
        let base = self.of_type(
            &Type {
                arguments: Vec::new(),
                ..written.clone()
            },
            file,
        )?;
        let mut shown = plain_name(&base);
        if !written.arguments.is_empty() {
            let arguments = written
                .arguments
                .iter()
                .map(|argument| self.rendered_result(argument, file))
                .collect::<Option<Vec<String>>>()?;
            shown = format!("{shown}<{}>", arguments.join(","));
        }
        shown.push_str(&"[]".repeat(written.dimensions));
        Some(shown)
    }
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;

    /// The classes of the qa-04 cases: `Box<K,V>`, `B<K,V>` with three
    /// methods, `C extends B<String,Long>`, `D<T> extends B<T,String>`.
    const FILES: [(&str, &str); 7] = [
        ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
        ("file:///work/java/lang/String.java", "package java.lang;\npublic final class String {}\n"),
        ("file:///work/java/lang/Long.java", "package java.lang;\npublic final class Long {}\n"),
        ("file:///work/com/demo/Box.java", "package com.demo;\npublic class Box<K,V> {}\n"),
        (
            "file:///work/com/demo/B.java",
            "package com.demo;\npublic class B<K,V> {\n  public Box<K,V> box() { return null; }\n  public Box<String,V> half() { return null; }\n  public Box<String,String> full() { return null; }\n}\n",
        ),
        (
            "file:///work/com/demo/C.java",
            "package com.demo;\npublic class C extends B<String,Long> {}\n",
        ),
        (
            "file:///work/com/demo/D.java",
            "package com.demo;\npublic class D<T> extends B<T,String> {}\n",
        ),
    ];

    /// The messages of a `Main.java` that holds `body` inside `class Main`
    /// or the class `header` names.
    fn messages(header: &str, body: &str) -> Vec<String> {
        let indexer = Indexer::new();
        let main = Url::parse("file:///work/com/demo/Main.java").unwrap();
        let text = format!("package com.demo;\n{header} {{\n{body}\n}}\n");
        for (uri, text) in FILES {
            indexer.open(Url::parse(uri).unwrap(), text.to_owned(), Language::Java);
        }
        indexer.open(main.clone(), text, Language::Java);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&main).unwrap();
        snapshot
            .type_reports(file)
            .into_iter()
            .map(|report| report.finding.message)
            .collect()
    }

    fn undefined_on(type_name: &str) -> String {
        format!("The method missing(int) is undefined for the type {type_name}")
    }

    #[test]
    fn a_method_of_a_parameterized_type_names_its_type_arguments() {
        let body = "  void run(B<String,Long> c) {\n    c.box().missing(1);\n    c.half().missing(1);\n  }";
        assert_eq!(
            messages("class Main", body),
            [undefined_on("Box<String,Long>"), undefined_on("Box<String,Long>")]
        );
    }

    #[test]
    fn a_method_of_a_parameterized_subclass_goes_through_its_extends_step() {
        let body = "  void run(C c) {\n    c.box().missing(1);\n    c.half().missing(1);\n  }";
        assert_eq!(
            messages("class Main", body),
            [undefined_on("Box<String,Long>"), undefined_on("Box<String,Long>")]
        );
    }

    #[test]
    fn a_method_of_a_generic_subclass_binds_its_own_parameter() {
        let body = "  void run(D<Long> c) {\n    c.box().missing(1);\n    c.half().missing(1);\n  }";
        assert_eq!(
            messages("class Main", body),
            [undefined_on("Box<Long,String>"), undefined_on("Box<String,String>")]
        );
    }

    #[test]
    fn an_unqualified_call_in_a_subclass_uses_the_subclass_arguments() {
        let body = "  void run() {\n    box().missing(1);\n  }";
        assert_eq!(
            messages("class Main extends C", body),
            [undefined_on("Box<String,Long>")]
        );
    }

    #[test]
    fn a_method_of_a_raw_type_is_the_erased_box() {
        let body = "  void run(B c) {\n    c.full().missing(1);\n    c.half().missing(1);\n  }";
        let messages = messages("class Main", body);
        assert_eq!(
            messages
                .iter()
                .filter(|message| message.starts_with("The method "))
                .cloned()
                .collect::<Vec<String>>(),
            [undefined_on("Box"), undefined_on("Box")]
        );
    }

    #[test]
    fn a_method_of_a_wildcard_type_with_a_known_result_names_its_arguments() {
        let body = "  void run(B<?,Long> c) {\n    c.half().missing(1);\n  }";
        assert_eq!(
            messages("class Main", body),
            [undefined_on("Box<String,Long>")]
        );
    }
}
