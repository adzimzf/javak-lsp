//! The view of one library class as the Kotlin LSP shows it: the IntelliJ
//! "decompiler stub" text of its class file, with the position of each name
//! written while the text is built. Types are fully qualified, unlike the
//! stubs of [`super::stubs`].

use std::collections::HashMap;

use super::stubs::{primitive, split_internal};
use crate::classfile::{ClassFile, RecordComponent, access};

const HEADER: &str = "\n  // IntelliJ API Decompiler stub source generated from a class file\n  \
                      // Implementation of methods is not available\n\n";

/// The text of a top-level class and where its names are.
#[derive(Debug, Default, PartialEq)]
pub(super) struct ClassView {
    pub text: String,
    pub places: Vec<Place>,
}

/// Where one declared name is.
#[derive(Debug, PartialEq)]
pub(super) struct Place {
    /// The simple names of the nested classes from the top class to the
    /// declaring class; empty for the top class.
    pub class: Vec<String>,
    pub member: Member,
    /// From 0, as in LSP.
    pub line: u32,
    /// From 0, in UTF-16 units.
    pub column: u32,
}

/// What a [`Place`] names.
#[derive(Debug, PartialEq)]
pub(super) enum Member {
    Class,
    Field(String),
    Method {
        name: String,
        parameters: Vec<String>,
    },
}

/// The view of the top-level class `top` (internal name); `None` where
/// `classes` has no such class.
pub(super) fn render(classes: &HashMap<String, ClassFile>, top: &str) -> Option<ClassView> {
    let class = classes.get(top)?;
    let (package, simple) = split_internal(&class.name);
    let mut writer = Writer::default();
    writer.push(HEADER);
    if !package.is_empty() {
        writer.push(&format!("package {};\n\n", package.replace('/', ".")));
    }
    declaration(class, simple, &mut writer);
    writer.push(" {\n}");
    Some(writer.view)
}

/// Text that knows its current line, so a place costs only its own line.
#[derive(Default)]
struct Writer {
    view: ClassView,
    line: u32,
    line_start: usize,
}

impl Writer {
    fn push(&mut self, text: &str) {
        if let Some(last) = text.rfind('\n') {
            self.line += text.matches('\n').count() as u32;
            self.line_start = self.view.text.len() + last + 1;
        }
        self.view.text.push_str(text);
    }

    /// Write `name` and record its place.
    fn name(&mut self, name: &str, class: Vec<String>, member: Member) {
        let column = self.view.text[self.line_start..].encode_utf16().count() as u32;
        self.view.places.push(Place {
            class,
            member,
            line: self.line,
            column,
        });
        self.push(name);
    }
}

/// Everything of a top-level class before its `{`.
fn declaration(class: &ClassFile, simple: &str, writer: &mut Writer) {
    let is_interface = class.access & access::INTERFACE != 0;
    let is_annotation = class.access & access::ANNOTATION != 0;
    let is_enum =
        class.access & access::ENUM != 0 && class.super_class.as_deref() == Some("java/lang/Enum");
    let is_record = class.record.is_some();

    if class.deprecated {
        writer.push("/**\n * @deprecated\n */\n");
    }
    if class.access & access::PUBLIC != 0 {
        writer.push("public ");
    }
    if class.access & access::ABSTRACT != 0 && !is_interface {
        writer.push("abstract ");
    }
    if class.access & access::FINAL != 0 && !is_enum {
        writer.push("final ");
    }
    if !class.permitted.is_empty() {
        writer.push("sealed ");
    }
    writer.push(if is_annotation {
        "@interface "
    } else if is_interface {
        "interface "
    } else if is_enum {
        "enum "
    } else if is_record {
        "record "
    } else {
        "class "
    });
    writer.name(simple, Vec::new(), Member::Class);

    let generic = class
        .signature
        .as_deref()
        .and_then(|signature| Signature::new(class, signature).class());
    let (type_parameters, super_class, interfaces) = generic.unwrap_or_else(|| {
        (
            String::new(),
            class
                .super_class
                .as_deref()
                .map(|name| type_name(class, name)),
            class
                .interfaces
                .iter()
                .map(|name| type_name(class, name))
                .collect(),
        )
    });
    // A record's type parameters touch its name and its components.
    if !type_parameters.is_empty() {
        if !is_record {
            writer.push(" ");
        }
        writer.push(&type_parameters);
    }
    if let Some(components) = &class.record {
        writer.push(&format!("({})", record_components(class, components)));
    }
    let implicit_super = matches!(
        class.super_class.as_deref(),
        None | Some("java/lang/Object") | Some("java/lang/Enum") | Some("java/lang/Record")
    );
    if !is_interface
        && !implicit_super
        && let Some(super_class) = super_class
    {
        writer.push(&format!(" extends {super_class}"));
    }
    // An annotation interface's `java.lang.annotation.Annotation` is implicit.
    if !is_annotation && !interfaces.is_empty() {
        let keyword = if is_interface {
            "extends"
        } else {
            "implements"
        };
        writer.push(&format!(" {keyword} {}", interfaces.join(", ")));
    }
    if !class.permitted.is_empty() {
        let permitted: Vec<String> = class
            .permitted
            .iter()
            .map(|name| type_name(class, name))
            .collect();
        writer.push(&format!(" permits {}", permitted.join(", ")));
    }
}

/// `int a, java.lang.String... b`: the header of a record.
fn record_components(class: &ClassFile, components: &[RecordComponent]) -> String {
    // The canonical constructor says whether the last component is varargs.
    let canonical: String = components
        .iter()
        .map(|component| component.descriptor.as_str())
        .collect();
    let canonical = format!("({canonical})V");
    let varargs = class.methods.iter().any(|method| {
        method.name == "<init>"
            && method.descriptor == canonical
            && method.access & access::VARARGS != 0
    });
    let rendered: Vec<String> = components
        .iter()
        .enumerate()
        .map(|(index, component)| {
            let signature = component
                .signature
                .as_deref()
                .unwrap_or(&component.descriptor);
            let mut kind = Signature::new(class, signature)
                .kind()
                .unwrap_or_else(|| signature.to_owned());
            if varargs
                && index + 1 == components.len()
                && let Some(element) = kind.strip_suffix("[]")
            {
                kind = format!("{element}...");
            }
            format!("{kind} {}", component.name)
        })
        .collect();
    rendered.join(", ")
}

/// The source name of the internal name `internal`, as `class` names it:
/// `a/Outer$Inner` → `a.Outer.Inner` where `InnerClasses` (JVMS 4.7.6) says
/// it is a member class; a local or anonymous class keeps its `$`.
fn type_name(class: &ClassFile, internal: &str) -> String {
    let member = class
        .inner_classes
        .iter()
        .find(|inner| inner.inner == internal)
        .and_then(|inner| Some((inner.outer.as_deref()?, inner.name.as_deref()?)));
    match member {
        Some((outer, name)) => format!("{}.{name}", type_name(class, outer)),
        None => internal.replace('/', "."),
    }
}

/// A generic signature (JVMS 4.7.9.1), or a field descriptor, which is one
/// without generics, read into fully qualified Java types.
struct Signature<'a> {
    class: &'a ClassFile,
    rest: &'a str,
}

impl<'a> Signature<'a> {
    fn new(class: &'a ClassFile, rest: &'a str) -> Self {
        Self { class, rest }
    }

    fn eat(&mut self, byte: char) -> bool {
        self.rest
            .strip_prefix(byte)
            .inspect(|rest| self.rest = rest)
            .is_some()
    }

    /// The text before the first of `stops`.
    fn identifier(&mut self, stops: &[char]) -> Option<&'a str> {
        let end = self.rest.find(stops)?;
        let (identifier, rest) = self.rest.split_at(end);
        self.rest = rest;
        (!identifier.is_empty()).then_some(identifier)
    }

    /// A `ClassSignature`: type parameters, superclass, interfaces.
    fn class(mut self) -> Option<(String, Option<String>, Vec<String>)> {
        let type_parameters = self.type_parameters()?;
        let super_class = self.kind()?;
        let mut interfaces = Vec::new();
        while !self.rest.is_empty() {
            interfaces.push(self.kind()?);
        }
        Some((type_parameters, Some(super_class), interfaces))
    }

    /// `<T extends A & B, U>`, empty where there are none.
    fn type_parameters(&mut self) -> Option<String> {
        if !self.eat('<') {
            return Some(String::new());
        }
        let mut parameters = Vec::new();
        while !self.eat('>') {
            let name = self.identifier(&[':'])?;
            let mut bounds = Vec::new();
            // The class bound, which may be empty, then interface bounds.
            while self.eat(':') {
                if self.rest.starts_with(['L', 'T', '[']) {
                    bounds.push(self.kind()?);
                }
            }
            bounds.retain(|bound| bound != "java.lang.Object");
            parameters.push(if bounds.is_empty() {
                name.to_owned()
            } else {
                format!("{name} extends {}", bounds.join(" & "))
            });
        }
        Some(format!("<{}>", parameters.join(", ")))
    }

    /// One type.
    fn kind(&mut self) -> Option<String> {
        let first = self.rest.chars().next()?;
        self.rest = &self.rest[first.len_utf8()..];
        match first {
            'L' => {
                let internal = self.identifier(&['<', '.', ';'])?;
                let mut text = type_name(self.class, internal);
                text.push_str(&self.type_arguments()?);
                while self.eat('.') {
                    text.push('.');
                    text.push_str(self.identifier(&['<', '.', ';'])?);
                    text.push_str(&self.type_arguments()?);
                }
                self.eat(';').then_some(text)
            }
            'T' => {
                let name = self.identifier(&[';'])?;
                self.eat(';').then(|| name.to_owned())
            }
            '[' => Some(format!("{}[]", self.kind()?)),
            other => primitive(u8::try_from(other).ok()?).map(str::to_owned),
        }
    }

    /// `<A,? extends B>`, empty where there are none.
    fn type_arguments(&mut self) -> Option<String> {
        if !self.eat('<') {
            return Some(String::new());
        }
        let mut arguments = Vec::new();
        while !self.eat('>') {
            arguments.push(if self.eat('*') {
                "?".to_owned()
            } else if self.eat('+') {
                format!("? extends {}", self.kind()?)
            } else if self.eat('-') {
                format!("? super {}", self.kind()?)
            } else {
                self.kind()?
            });
        }
        Some(format!("<{}>", arguments.join(",")))
    }
}

#[cfg(test)]
#[path = "class_view_tests.rs"]
mod tests;
