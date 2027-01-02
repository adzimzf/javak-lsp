//! The type of a field a value reads, as a message writes it: the argument
//! `j.id`, `this.id`, `super.id`, `(j).id` or `j.next.id` of
//! `Objects.equalsMissing(j.id)` is the field's declared type, `Long`. Used
//! by [`super::typecheck`]. Where the type is not certain, it says nothing:
//! a type variable of the field's class that the receiver's type arguments
//! do not give, a value whose type is unknown, and `this` in an anonymous
//! class.

use super::*;

impl Snapshot {
    /// The type of a field a call argument reads through a value, where
    /// certain. `None` when the object names no value (a type name, which
    /// the caller handles), or when the type is not certain.
    pub(super) fn value_field_in_message(&self, access: &Syn, file: &FileView) -> Option<String> {
        let object = access.child("object")?;
        let field = access.child("field")?;
        // `array.length` is an `int`; an array has no other field.
        if field.text == "length"
            && let Some((written, _)) = self.value_declared(object, file)
            && written.kind == "array_type"
        {
            return Some("int".to_owned());
        }
        let (member, written) = self.value_field(access, file)?;
        if self.names_type_variable(&member, written) {
            // A type variable the receiver's type arguments give is its
            // bound (`C extends B<String, Long>`: `c.val` is a `Long`).
            if written.kind != "type_identifier" {
                return None;
            }
            let bound = member.bindings.get(&written.text)?;
            let named = self.type_named(&bound.name, member.file)?;
            return (bound.arguments.is_empty()
                && bound.wildcard.is_none()
                && is_type_declaration(named.node))
            .then(|| bound.written());
        }
        self.rendered(written, member.file, false)
            .or_else(|| self.rendered_captured(written, member.file))
    }

    /// The written type of a value that is a variable, a field or a
    /// parenthesized one, and the file it is written in. `None` for an
    /// array-typed field read (no `length`), a varargs parameter, and a
    /// field whose type a type variable of its class names.
    fn value_declared<'a>(
        &'a self,
        value: &'a Syn,
        file: &'a FileView,
    ) -> Option<(&'a Syn, &'a FileView)> {
        match value.kind.as_str() {
            "parenthesized_expression" => {
                let inner = value
                    .children
                    .iter()
                    .find(|child| !matches!(child.kind.as_str(), "(" | ")"))?;
                self.value_declared(inner, file)
            }
            "identifier" => {
                let found = self.name_in_scope(&value.text, file, value.start)?;
                if is_type_declaration(found.node) {
                    return None;
                }
                let (written, written_in, spread) = self.where_type_is_written(value, file)?;
                (!spread).then_some((written, written_in))
            }
            "field_access" => {
                let (member, written) = self.value_field(value, file)?;
                (!self.names_type_variable(&member, written)).then_some((written, member.file))
            }
            _ => None,
        }
    }

    /// The class or interface a value's type is, where certain.
    fn value_owner<'a>(&'a self, value: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        match value.kind.as_str() {
            "parenthesized_expression" => {
                let inner = value
                    .children
                    .iter()
                    .find(|child| !matches!(child.kind.as_str(), "(" | ")"))?;
                self.value_owner(inner, file)
            }
            "this" => {
                let node = path_to(&file.tree, value.start)
                    .into_iter()
                    .rev()
                    .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
                if is_anonymous_class(node) {
                    return None;
                }
                self.declared(file, node)
            }
            "super" => {
                let class = path_to(&file.tree, value.start)
                    .into_iter()
                    .rev()
                    .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
                if class.kind != "class_declaration" {
                    return None;
                }
                let superclass = class.child("superclass")?;
                let written = superclass
                    .children
                    .iter()
                    .find(|child| child.kind != "extends")?;
                self.written_type(written, file)
            }
            _ => {
                let (written, written_in) = self.value_declared(value, file)?;
                self.written_type(written, written_in)
            }
        }
    }

    /// The field a field access reads through a value, and its written
    /// type. The type may name a type variable; the callers decide.
    fn value_field<'a>(
        &'a self,
        access: &'a Syn,
        file: &'a FileView,
    ) -> Option<(Found<'a>, &'a Syn)> {
        let owner = self.value_owner(access.child("object")?, file)?;
        let field = access.child("field")?;
        let member = self.member(&owner, &field.text, None)?;
        if member.node.child("dimensions").is_some() {
            return None;
        }
        let declared: &'a FileView = member.file;
        let declaration = path_to(&declared.tree, member.name.start)
            .into_iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "field_declaration" | "constant_declaration"))?;
        let written = declaration.child("type")?;
        Some((member, written))
    }

    /// Whether the written type of a field of `member`'s class names one of
    /// that class's type variables.
    fn names_type_variable(&self, member: &Found<'_>, written: &Syn) -> bool {
        let Some(declaring) = path_to(&member.file.tree, member.name.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node))
        else {
            return true;
        };
        let variables = super::typecheck::type_variables(declaring);
        written
            .text
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| variables.iter().any(|variable| variable == word))
    }
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;

    const JOB: &str = "package a;\npublic class Job {\n  public Long id;\n  public Job next;\n  public Long[] ids;\n}\n";

    /// The messages of the last file, with every file opened first.
    fn messages(files: &[(&str, &str)]) -> Vec<String> {
        let indexer = Indexer::new();
        for (uri, text) in files {
            indexer.open(Url::parse(uri).unwrap(), (*text).to_owned(), Language::Java);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot
            .file(&Url::parse(files.last().unwrap().0).unwrap())
            .unwrap();
        snapshot
            .type_reports(file)
            .into_iter()
            .map(|report| report.finding.message)
            .collect()
    }

    /// `body` is the class `Main`; `extra` files are opened before it.
    fn main_with(body: &str, extra: &[(&str, &str)]) -> Vec<String> {
        let base = [
            ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
            ("file:///work/java/lang/Long.java", "package java.lang;\npublic final class Long {}\n"),
            ("file:///work/a/Objects.java", "package a;\npublic final class Objects {}\n"),
            ("file:///work/a/Job.java", JOB),
        ];
        let main = format!("package a;\nclass Main {{\n{body}\n}}\n");
        let mut files: Vec<(&str, &str)> = base.to_vec();
        files.extend_from_slice(extra);
        files.push(("file:///work/a/Main.java", &main));
        messages(&files)
    }

    fn equals_missing(argument: &str) -> String {
        format!("The method equalsMissing({argument}) is undefined for the type Objects")
    }

    fn run(statement: &str) -> Vec<String> {
        main_with(
            &format!("  void run(Job j) {{\n    Objects.equalsMissing({statement});\n  }}"),
            &[],
        )
    }

    #[test]
    fn a_field_read_through_a_local_is_its_declared_type() {
        assert_eq!(run("j.id"), [equals_missing("Long")]);
    }

    #[test]
    fn an_array_field_read_through_a_local_is_an_array_type() {
        assert_eq!(run("j.ids"), [equals_missing("Long[]")]);
    }

    #[test]
    fn the_length_of_an_array_field_is_an_int() {
        assert_eq!(run("j.ids.length"), [equals_missing("int")]);
    }

    #[test]
    fn a_field_read_through_a_chain_is_its_declared_type() {
        assert_eq!(run("j.next.id"), [equals_missing("Long")]);
    }

    #[test]
    fn a_field_read_through_parentheses_is_its_declared_type() {
        assert_eq!(run("(j).id"), [equals_missing("Long")]);
    }

    #[test]
    fn a_field_read_through_this_is_its_declared_type() {
        let source = "package a;\nclass Sub extends Job {\n  void run() {\n    Objects.equalsMissing(this.id);\n  }\n}\n";
        let files = [
            ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
            ("file:///work/java/lang/Long.java", "package java.lang;\npublic final class Long {}\n"),
            ("file:///work/a/Objects.java", "package a;\npublic final class Objects {}\n"),
            ("file:///work/a/Job.java", JOB),
            ("file:///work/a/Sub.java", source),
        ];
        assert_eq!(messages(&files), [equals_missing("Long")]);
    }

    #[test]
    fn a_field_read_through_super_is_its_declared_type() {
        let source = "package a;\nclass Sub extends Job {\n  void run() {\n    Objects.equalsMissing(super.id);\n  }\n}\n";
        let files = [
            ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
            ("file:///work/java/lang/Long.java", "package java.lang;\npublic final class Long {}\n"),
            ("file:///work/a/Objects.java", "package a;\npublic final class Objects {}\n"),
            ("file:///work/a/Job.java", JOB),
            ("file:///work/a/Sub.java", source),
        ];
        assert_eq!(messages(&files), [equals_missing("Long")]);
    }

    #[test]
    fn an_inherited_field_is_its_declared_type() {
        let base = "package a;\npublic class Base {\n  public Long id;\n}\n";
        let sub = "package a;\npublic class Sub extends Base {\n}\n";
        let main = "package a;\nclass Main {\n  void run(Sub s) {\n    Objects.equalsMissing(s.id);\n  }\n}\n";
        let files = [
            ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
            ("file:///work/java/lang/Long.java", "package java.lang;\npublic final class Long {}\n"),
            ("file:///work/a/Objects.java", "package a;\npublic final class Objects {}\n"),
            ("file:///work/a/Base.java", base),
            ("file:///work/a/Sub.java", sub),
            ("file:///work/a/Main.java", main),
        ];
        assert_eq!(messages(&files), [equals_missing("Long")]);
    }

    #[test]
    fn a_type_variable_field_is_its_bound_through_the_type_arguments_of_the_receiver() {
        let base = "package a;\npublic class B<K, V> {\n  public V val;\n}\n";
        let sub = "package a;\npublic class C extends B<String, Long> {\n}\n";
        let main = "package a;\nclass Main {\n  void run(C c) {\n    Objects.equalsMissing(c.val);\n  }\n}\n";
        let files = [
            ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
            ("file:///work/java/lang/Long.java", "package java.lang;\npublic final class Long {}\n"),
            ("file:///work/a/Objects.java", "package a;\npublic final class Objects {}\n"),
            ("file:///work/a/B.java", base),
            ("file:///work/a/C.java", sub),
            ("file:///work/a/Main.java", main),
        ];
        assert_eq!(messages(&files), [equals_missing("Long")]);
    }

    #[test]
    fn a_type_variable_field_of_this_in_a_generic_class_says_nothing() {
        let source = "package a;\nclass G<X> {\n  X x;\n  void run() {\n    Objects.equalsMissing(this.x);\n  }\n}\n";
        let files = [
            ("file:///work/java/lang/Object.java", "package java.lang;\npublic class Object {}\n"),
            ("file:///work/a/Objects.java", "package a;\npublic final class Objects {}\n"),
            ("file:///work/a/G.java", source),
        ];
        assert_eq!(messages(&files), Vec::<String>::new());
    }

    #[test]
    fn this_in_an_anonymous_class_says_nothing() {
        let body = "  void run() {\n    Objects.equalsMissing(new Job() {\n      void go() { Objects.equalsMissing(this.id); }\n    }.id);\n  }";
        assert_eq!(main_with(body, &[]), Vec::<String>::new());
    }
}

