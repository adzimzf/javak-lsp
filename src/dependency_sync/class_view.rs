//! The view of one library class as the Kotlin LSP shows it: the IntelliJ
//! "decompiler stub" text of its class file, with the position of each name
//! written while the text is built. Types are fully qualified, unlike the
//! stubs of [`super::stubs`].

use std::collections::HashMap;

use super::stubs::{constant_literal, primitive, split_internal};
use crate::classfile::{
    self, Annotation, ClassFile, Constant, ElementValue, Field, InnerClass, Method,
    RecordComponent, TypeAnnotation, TypePathStep, TypeTarget, access,
};

const HEADER: &str = "\n  // IntelliJ API Decompiler stub source generated from a class file\n  \
                      // Implementation of methods is not available\n\n";

/// `ACC_STRICT` of a method, in class files before Java 17 (JVMS 4.6-A).
const STRICT: u16 = 0x0800;

/// The text of a top-level class and where its names are.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct ClassView {
    pub text: String,
    pub places: Vec<Place>,
}

/// Where one declared name is.
#[derive(Debug, PartialEq)]
pub(crate) struct Place {
    /// The simple names of the nested classes from the top class to the
    /// declaring class, or to the class itself for [`Member::Class`]; empty
    /// for the top class.
    pub class: Vec<String>,
    pub member: Member,
    /// From 0, as in LSP.
    pub line: u32,
    /// From 0, in UTF-16 units.
    pub column: u32,
}

/// What a [`Place`] names.
#[derive(Debug, PartialEq)]
pub(crate) enum Member {
    Class,
    Field(String),
    Method {
        name: String,
        parameters: Vec<String>,
    },
}

/// The view of the top-level class `top` (internal name), each level of it
/// indented by `indent_size` spaces; `None` where `classes` has no such class.
pub(crate) fn render(
    classes: &HashMap<String, ClassFile>,
    top: &str,
    indent_size: usize,
) -> Option<ClassView> {
    let class = classes.get(top)?;
    let (package, simple) = split_internal(&class.name);
    let mut writer = Writer {
        indent_size,
        ..Writer::default()
    };
    writer.push(HEADER);
    if !package.is_empty() {
        writer.push(&format!("package {};\n\n", package.replace('/', ".")));
    }
    View {
        classes,
        path: Vec::new(),
    }
    .class(class, class.access, false, simple, &mut writer);
    Some(writer.view)
}

/// Where the walk of a top-level class and its member classes is.
struct View<'a> {
    classes: &'a HashMap<String, ClassFile>,
    /// As in [`Place::class`].
    path: Vec<String>,
}

impl View<'_> {
    /// One class, from its `@deprecated` comment to its `}`. `flags` are
    /// those of its declaration.
    fn class(
        &mut self,
        class: &ClassFile,
        flags: u16,
        in_interface: bool,
        simple: &str,
        writer: &mut Writer,
    ) {
        let indent = writer.indent(self.path.len());
        declaration(class, flags, in_interface, simple, &self.path, writer);
        writer.push(" {");
        fields(self.classes, class, &self.path, writer);
        methods(class, simple, &self.path, writer);
        self.member_classes(class, writer);
        writer.push(&format!("\n{indent}}}"));
    }

    /// The member classes of `class`, each after a blank line but the first
    /// thing of the body.
    fn member_classes(&mut self, class: &ClassFile, writer: &mut Writer) {
        let in_interface = class.access & access::INTERFACE != 0;
        for (entry, member) in member_classes(self.classes, class) {
            let Some(name) = entry.name.as_deref() else {
                continue;
            };
            writer.separate();
            self.path.push(name.to_owned());
            writer.push(&format!("\n{}", writer.indent(self.path.len())));
            self.class(member, entry.access, in_interface, name, writer);
            self.path.pop();
        }
    }
}

/// The member classes `InnerClasses` (JVMS 4.7.6) gives `class`, in its
/// order, without the compiler's own; local and anonymous classes have no
/// outer class or no name there.
fn member_classes<'a>(
    classes: &'a HashMap<String, ClassFile>,
    class: &'a ClassFile,
) -> impl Iterator<Item = (&'a InnerClass, &'a ClassFile)> {
    class
        .inner_classes
        .iter()
        .filter(|entry| {
            entry.outer.as_deref() == Some(class.name.as_str())
                && entry.name.is_some()
                && entry.access & access::SYNTHETIC == 0
        })
        .filter_map(|entry| Some((entry, classes.get(&entry.inner)?)))
}

/// Text that knows its current line, so a place costs only its own line.
#[derive(Default)]
struct Writer {
    view: ClassView,
    line: u32,
    line_start: usize,
    indent_size: usize,
}

impl Writer {
    /// The spaces before a line that is `depth` levels in. The Kotlin LSP
    /// writes spaces even where the project indents with tabs.
    fn indent(&self, depth: usize) -> String {
        " ".repeat(self.indent_size * depth)
    }

    /// A blank line before anything but the first thing of a body.
    fn separate(&mut self) {
        if !self.view.text.ends_with('{') {
            self.push("\n");
        }
    }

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

    /// The `@deprecated` comment before a declaration at `indent`.
    fn deprecated(&mut self, indent: &str) {
        self.push(&format!(
            "/**\n{indent} * @deprecated\n{indent} */\n{indent}"
        ));
    }
}

fn is_enum(class: &ClassFile) -> bool {
    class.access & access::ENUM != 0 && class.super_class.as_deref() == Some("java/lang/Enum")
}

/// Everything of a class before its `{`. `flags` are those of the class
/// file for a top-level class, and of `InnerClasses` for a member class.
fn declaration(
    class: &ClassFile,
    flags: u16,
    in_interface: bool,
    simple: &str,
    path: &[String],
    writer: &mut Writer,
) {
    let is_interface = class.access & access::INTERFACE != 0;
    let is_annotation = class.access & access::ANNOTATION != 0;
    let is_enum = is_enum(class);
    let is_record = class.record.is_some();

    if class.deprecated {
        writer.deprecated(&writer.indent(path.len()));
    }
    annotation_lines(
        class,
        &class.annotations,
        &writer.indent(path.len()),
        writer,
    );
    for (flag, word) in [
        (access::PUBLIC, "public "),
        (access::PROTECTED, "protected "),
        (access::PRIVATE, "private "),
        (access::STATIC, "static "),
        (access::ABSTRACT, "abstract "),
        (access::FINAL, "final "),
    ] {
        let implicit = flag == access::PUBLIC && in_interface
            || flag == access::ABSTRACT && is_interface
            || flag == access::FINAL && is_enum;
        if flags & flag != 0 && !implicit {
            writer.push(word);
        }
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
    writer.name(simple, path.to_vec(), Member::Class);

    let notes = &class.type_annotations;
    let generic = class
        .signature
        .as_deref()
        .and_then(|signature| Signature::new(class, signature).class(notes));
    let (type_parameters, super_class, interfaces) = generic.unwrap_or_else(|| {
        let supertype = |name: &str, index| {
            class_type(class, name, &marks(notes, TypeTarget::Supertype(index)))
        };
        (
            String::new(),
            class
                .super_class
                .as_deref()
                .map(|name| supertype(name, u16::MAX)),
            class
                .interfaces
                .iter()
                .zip(0..)
                .map(|(name, index)| supertype(name, index))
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
            let mut kind = written_type(
                class,
                component.signature.as_deref(),
                &component.descriptor,
                &marks(&component.type_annotations, TypeTarget::Field),
            );
            if varargs
                && index + 1 == components.len()
                && let Some(element) = kind.strip_suffix("[]")
            {
                kind = format!("{element}...");
            }
            let annotations = inline_annotations(class, &component.annotations);
            format!("{annotations}{kind} {}", component.name)
        })
        .collect();
    rendered.join(", ")
}

/// The type of a field or record component, from its generic signature where
/// it has one, with its type annotations `marks`.
fn written_type(
    class: &ClassFile,
    signature: Option<&str>,
    descriptor: &str,
    marks: &[Mark],
) -> String {
    let signature = signature.unwrap_or(descriptor);
    Signature::new(class, signature)
        .kind(marks)
        .unwrap_or_else(|| signature.to_owned())
}

/// The class `internal` as a type with its type annotations `marks`.
fn class_type(class: &ClassFile, internal: &str, marks: &[Mark]) -> String {
    let signature = format!("L{internal};");
    Signature::new(class, &signature)
        .kind(marks)
        .unwrap_or_else(|| type_name(class, internal))
}

/// Whether the view writes `annotation`: not one of a name with `+` or `-`,
/// which only a compiler makes.
fn shows_annotation(annotation: &Annotation) -> bool {
    !annotation.descriptor.contains(['+', '-'])
}

/// The annotations of a class, method or field: one per line.
fn annotation_lines(
    class: &ClassFile,
    annotations: &[Annotation],
    indent: &str,
    writer: &mut Writer,
) {
    for annotation in annotations.iter().filter(|a| shows_annotation(a)) {
        writer.push(&format!("{}\n{indent}", annotation_text(class, annotation)));
    }
}

/// `@a.B @a.C `: the annotations of a parameter or record component.
fn inline_annotations(class: &ClassFile, annotations: &[Annotation]) -> String {
    annotations
        .iter()
        .filter(|a| shows_annotation(a))
        .map(|annotation| format!("{} ", annotation_text(class, annotation)))
        .collect()
}

/// A type annotation and the path (JVMS 4.7.20.2) left to the type it is on.
type Mark<'a> = (&'a [TypePathStep], &'a Annotation);

/// The type annotations of `notes` on `target`.
fn marks(notes: &[TypeAnnotation], target: TypeTarget) -> Vec<Mark<'_>> {
    notes
        .iter()
        .filter(|note| note.target == target && shows_annotation(&note.annotation))
        .map(|note| (note.path.as_slice(), &note.annotation))
        .collect()
}

/// The marks of `marks` within the part of the type `step` leads to.
fn within<'a>(marks: &[Mark<'a>], step: &TypePathStep) -> Vec<Mark<'a>> {
    marks
        .iter()
        .filter_map(|(path, annotation)| {
            let (first, rest) = path.split_first()?;
            (first == step).then_some((rest, *annotation))
        })
        .collect()
}

/// The enum constants and fields of the class at `path`, each from a new
/// line.
fn fields(
    classes: &HashMap<String, ClassFile>,
    class: &ClassFile,
    path: &[String],
    writer: &mut Writer,
) {
    let indent = writer.indent(path.len() + 1);
    let is_enum = is_enum(class);
    let is_interface = class.access & access::INTERFACE != 0;
    // Compiler-made fields, and those a record's components declare.
    let shown = |field: &&Field| {
        field.access & access::SYNTHETIC == 0
            && !(class.record.is_some() && field.access & access::FINAL != 0)
    };
    let (constants, others): (Vec<&Field>, Vec<&Field>) = class
        .fields
        .iter()
        .filter(shown)
        .partition(|field| is_enum && field.access & access::ENUM != 0);
    for (index, field) in constants.iter().enumerate() {
        if index == 0 {
            writer.push(&format!("\n{indent}"));
        } else {
            writer.push(", ");
        }
        if field.deprecated {
            writer.deprecated(&indent);
        }
        annotation_lines(class, &field.annotations, &indent, writer);
        writer.name(
            &field.name,
            path.to_vec(),
            Member::Field(field.name.clone()),
        );
    }
    if !constants.is_empty() {
        writer.push(";");
        if !others.is_empty() {
            writer.push("\n");
        }
    } else if is_enum && others.is_empty() && has_enum_members(classes, class) {
        writer.push(&format!("\n{indent};"));
    }
    for field in others {
        writer.push(&format!("\n{indent}"));
        if field.deprecated {
            writer.deprecated(&indent);
        }
        annotation_lines(class, &field.annotations, &indent, writer);
        for (flag, word) in [
            (access::PUBLIC, "public "),
            (access::PROTECTED, "protected "),
            (access::PRIVATE, "private "),
            (access::STATIC, "static "),
            (access::FINAL, "final "),
            (access::TRANSIENT, "transient "),
            (access::VOLATILE, "volatile "),
        ] {
            // An interface's fields are all `public static final`.
            let implicit =
                is_interface && matches!(flag, access::PUBLIC | access::STATIC | access::FINAL);
            if field.access & flag != 0 && !implicit {
                writer.push(word);
            }
        }
        let kind = written_type(
            class,
            field.signature.as_deref(),
            &field.descriptor,
            &marks(&field.type_annotations, TypeTarget::Field),
        );
        writer.push(&format!("{kind} "));
        writer.name(
            &field.name,
            path.to_vec(),
            Member::Field(field.name.clone()),
        );
        if let Some(constant) = &field.constant {
            writer.push(&format!(" = {}", value(constant, &field.descriptor)));
        }
        writer.push(";");
    }
}

/// Whether the view shows `method`: the compiler's own are left out.
fn shows_method(class: &ClassFile, method: &Method) -> bool {
    let enum_lookup = is_enum(class)
        && (method.name == "values" && method.descriptor.starts_with("()")
            || method.name == "valueOf" && method.descriptor.starts_with("(Ljava/lang/String;)"));
    let record_object_method = class.record.is_some()
        && method.invokes_dynamic_only
        && matches!(method.name.as_str(), "toString" | "hashCode" | "equals");
    method.access & access::SYNTHETIC == 0
        && method.name != "<clinit>"
        && !enum_lookup
        && !record_object_method
}

/// Whether an enum shows a method or a member class.
fn has_enum_members(classes: &HashMap<String, ClassFile>, class: &ClassFile) -> bool {
    class
        .methods
        .iter()
        .any(|method| shows_method(class, method))
        || member_classes(classes, class).next().is_some()
}

/// The methods and constructors of the class at `path`, in class-file order,
/// with a blank line before each but the first thing of the body.
fn methods(class: &ClassFile, simple: &str, path: &[String], writer: &mut Writer) {
    let indent = writer.indent(path.len() + 1);
    for method in &class.methods {
        if !shows_method(class, method) {
            continue;
        }
        writer.separate();
        writer.push(&format!("\n{indent}"));
        if method.deprecated {
            writer.deprecated(&indent);
        }
        annotation_lines(class, &method.annotations, &indent, writer);
        self::method(class, simple, method, path, writer);
    }
}

/// One method or constructor, from its modifiers to its `;` or body.
fn method(class: &ClassFile, simple: &str, method: &Method, path: &[String], writer: &mut Writer) {
    let is_interface = class.access & access::INTERFACE != 0;
    let is_constructor = method.name == "<init>";
    let is_abstract = method.access & access::ABSTRACT != 0;
    for (flag, word) in [
        (access::PUBLIC, "public "),
        (access::PROTECTED, "protected "),
        (access::PRIVATE, "private "),
        (access::STATIC, "static "),
        (access::ABSTRACT, "abstract "),
        (access::FINAL, "final "),
        (access::NATIVE, "native "),
        (access::SYNCHRONIZED, "synchronized "),
        (STRICT, "strictfp "),
    ] {
        // An interface's methods are `public` and `abstract` unless said.
        let implicit = is_interface && matches!(flag, access::PUBLIC | access::ABSTRACT);
        if method.access & flag != 0 && !implicit {
            writer.push(word);
        }
    }
    if is_interface && method.access & (access::STATIC | access::ABSTRACT) == 0 {
        writer.push("default ");
    }

    // The parameters javac adds are in the descriptor, not in the source
    // and not in the generic signature.
    let added = if is_constructor {
        added_parameters(class, &method.descriptor)
    } else {
        0
    };
    // A place names the types without their annotations.
    let plain = method_types(class, method, added, &[]);
    let types = if method.type_annotations.is_empty() {
        None
    } else {
        Some(method_types(class, method, added, &method.type_annotations))
    };
    let types = types.as_ref().unwrap_or(&plain);

    if !types.type_parameters.is_empty() {
        writer.push(&format!("{} ", types.type_parameters));
    }
    let name = if is_constructor {
        simple
    } else {
        writer.push(&format!("{} ", types.return_type));
        &method.name
    };
    let member = Member::Method {
        name: method.name.clone(),
        parameters: plain.parameters.clone(),
    };
    writer.name(name, path.to_vec(), member);

    // Known names are the last ones of the list; else `p1`, `p2`.
    let known = method
        .parameter_names
        .as_deref()
        .and_then(|names| names.get(names.len().checked_sub(types.parameters.len())?..));
    let parameters: Vec<String> = types
        .parameters
        .iter()
        .enumerate()
        .map(|(index, kind)| {
            // An old compiler also counts the parameters it added.
            let skip = method
                .parameter_annotations
                .len()
                .saturating_sub(types.parameters.len());
            let annotations = method
                .parameter_annotations
                .get(skip + index)
                .map(|annotations| inline_annotations(class, annotations))
                .unwrap_or_default();
            match known {
                Some(names) => format!("{annotations}{kind} {}", names[index]),
                None => format!("{annotations}{kind} p{}", index + 1),
            }
        })
        .collect();
    writer.push(&format!("({})", parameters.join(", ")));
    if !types.throws.is_empty() {
        writer.push(&format!(" throws {}", types.throws.join(", ")));
    }
    if let Some(default) = &method.default {
        writer.push(&format!(" default {}", element_value(class, default)));
    }
    writer.push(if is_abstract || method.access & access::NATIVE != 0 {
        ";"
    } else {
        " { /* compiled code */ }"
    });
}

/// The types of `method` as written, with the type annotations of `notes`.
/// `added` leading parameters of its descriptor are javac's.
fn method_types(
    class: &ClassFile,
    method: &Method,
    added: usize,
    notes: &[TypeAnnotation],
) -> MethodTypes {
    let generic = method
        .signature
        .as_deref()
        .and_then(|signature| Signature::new(class, signature).method(notes, 0));
    let mut types = generic.unwrap_or_else(|| {
        let mut erased = Signature::new(class, &method.descriptor)
            .method(notes, added)
            .unwrap_or_default();
        erased
            .parameters
            .drain(..added.min(erased.parameters.len()));
        erased
    });
    if types.throws.is_empty() {
        types.throws = method
            .exceptions
            .iter()
            .zip(0..)
            .map(|(name, index)| class_type(class, name, &marks(notes, TypeTarget::Throws(index))))
            .collect();
    }
    if method.access & access::VARARGS != 0
        && let Some(last) = types.parameters.last_mut()
        && let Some(element) = last.strip_suffix("[]")
    {
        *last = format!("{element}...");
    }
    types
}

/// How many leading parameters of a constructor javac added: an enum's name
/// and ordinal, or an inner member class's outer instance.
fn added_parameters(class: &ClassFile, descriptor: &str) -> usize {
    let parameters = classfile::descriptor_parameters(descriptor);
    if is_enum(class) {
        let lookup = parameters.starts_with(&["Ljava/lang/String;", "I"]);
        return if lookup { 2 } else { 0 };
    }
    let outer = class.as_inner().and_then(|inner| {
        (inner.access & access::STATIC == 0 && inner.name.is_some())
            .then_some(inner.outer.as_deref()?)
    });
    let takes_outer = outer.is_some_and(|outer| {
        parameters
            .first()
            .is_some_and(|first| *first == format!("L{outer};"))
    });
    usize::from(takes_outer)
}

/// An annotation method's default value (JVMS 4.7.22).
fn element_value(class: &ClassFile, value: &ElementValue) -> String {
    let kind = |descriptor: &str| written_type(class, None, descriptor, &[]);
    match value {
        ElementValue::Const(tag, constant) => {
            let descriptor = match tag {
                b's' => "Ljava/lang/String;".to_owned(),
                other => char::from(*other).to_string(),
            };
            self::value(constant, &descriptor)
        }
        ElementValue::Enum(descriptor, name) => format!("{}.{name}", kind(descriptor)),
        ElementValue::Class(descriptor) => format!("{}.class", kind(descriptor)),
        ElementValue::Annotation(annotation) => annotation_text(class, annotation),
        ElementValue::Array(values) => {
            let values: Vec<String> = values
                .iter()
                .map(|value| element_value(class, value))
                .collect();
            format!("{{{}}}", values.join(", "))
        }
    }
}

/// `@a.B`, `@a.B(v)` or `@a.B(k = v, l = w)`.
fn annotation_text(class: &ClassFile, annotation: &Annotation) -> String {
    let name = written_type(class, None, &annotation.descriptor, &[]);
    let elements: Vec<String> = match annotation.elements.as_slice() {
        [] => return format!("@{name}"),
        [(key, value)] if key == "value" => vec![element_value(class, value)],
        elements => elements
            .iter()
            .map(|(key, value)| format!("{key} = {}", element_value(class, value)))
            .collect(),
    };
    format!("@{name}({})", elements.join(", "))
}

/// A field's value as IntelliJ writes it, which differs from the stubs for
/// some numbers that are not finite.
fn value(constant: &Constant, descriptor: &str) -> String {
    match *constant {
        Constant::Float(number) if number.is_infinite() => {
            format!("{}1.0f / 0.0", if number < 0.0 { "-" } else { "" })
        }
        Constant::Float(number) if number.is_nan() => "0.0f / 0.0".to_owned(),
        Constant::Double(number) if number.is_nan() => "0.0d / 0.0".to_owned(),
        _ => constant_literal(constant, descriptor),
    }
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

/// The parts of [`type_name`] from the top-level class down, each with
/// whether it is an inner class, which has an outer instance (JLS 8.1.3).
fn name_parts(class: &ClassFile, internal: &str) -> Vec<(String, bool)> {
    let member = class
        .inner_classes
        .iter()
        .find(|inner| inner.inner == internal)
        .and_then(|inner| {
            Some((
                inner.outer.as_deref()?,
                inner.name.as_deref()?,
                inner.access,
            ))
        });
    match member {
        Some((outer, name, flags)) => {
            let mut parts = name_parts(class, outer);
            parts.push((name.to_owned(), flags & access::STATIC == 0));
            parts
        }
        None => vec![(internal.replace('/', "."), false)],
    }
}

/// `@a.B @a.C `: the annotations of `marks` on the type itself.
fn prefix(class: &ClassFile, marks: &[Mark]) -> String {
    marks
        .iter()
        .filter(|(path, _)| path.is_empty())
        .map(|(_, annotation)| format!("{} ", annotation_text(class, annotation)))
        .collect()
}

/// What a method signature or descriptor declares.
#[derive(Default)]
struct MethodTypes {
    type_parameters: String,
    parameters: Vec<String>,
    return_type: String,
    throws: Vec<String>,
}

/// A generic signature (JVMS 4.7.9.1), or a descriptor, which is one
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
    fn class(mut self, notes: &[TypeAnnotation]) -> Option<(String, Option<String>, Vec<String>)> {
        let type_parameters = self.type_parameters(notes)?;
        let super_class = self.kind(&marks(notes, TypeTarget::Supertype(u16::MAX)))?;
        let mut interfaces = Vec::new();
        for index in 0.. {
            if self.rest.is_empty() {
                break;
            }
            interfaces.push(self.kind(&marks(notes, TypeTarget::Supertype(index)))?);
        }
        Some((type_parameters, Some(super_class), interfaces))
    }

    /// A `MethodSignature` or a method descriptor. The first `added`
    /// parameters are not in the source, so no annotation counts them.
    fn method(mut self, notes: &[TypeAnnotation], added: usize) -> Option<MethodTypes> {
        let type_parameters = self.type_parameters(notes)?;
        self.eat('(').then_some(())?;
        let mut parameters = Vec::new();
        while !self.eat(')') {
            let index = parameters.len().checked_sub(added);
            let marks = index
                .and_then(|index| u8::try_from(index).ok())
                .map(|index| marks(notes, TypeTarget::FormalParameter(index)))
                .unwrap_or_default();
            parameters.push(self.kind(&marks)?);
        }
        let return_type = self.kind(&marks(notes, TypeTarget::Return))?;
        let mut throws = Vec::new();
        for index in 0.. {
            if !self.eat('^') {
                break;
            }
            throws.push(self.kind(&marks(notes, TypeTarget::Throws(index)))?);
        }
        Some(MethodTypes {
            type_parameters,
            parameters,
            return_type,
            throws,
        })
    }

    /// `<T extends A & B, U>`, empty where there are none.
    fn type_parameters(&mut self, notes: &[TypeAnnotation]) -> Option<String> {
        if !self.eat('<') {
            return Some(String::new());
        }
        let mut parameters = Vec::new();
        while !self.eat('>') {
            let parameter = u8::try_from(parameters.len()).ok()?;
            let declared = marks(notes, TypeTarget::TypeParameter(parameter));
            let annotations = prefix(self.class, &declared);
            let name = self.identifier(&[':'])?;
            let mut bounds = Vec::new();
            // The class bound, which may be empty, then interface bounds.
            for bound in 0.. {
                if !self.eat(':') {
                    break;
                }
                if self.rest.starts_with(['L', 'T', '[']) {
                    let target = TypeTarget::TypeParameterBound { parameter, bound };
                    bounds.push(self.kind(&marks(notes, target))?);
                }
            }
            bounds.retain(|bound| bound != "java.lang.Object");
            parameters.push(if bounds.is_empty() {
                format!("{annotations}{name}")
            } else {
                format!("{annotations}{name} extends {}", bounds.join(" & "))
            });
        }
        Some(format!("<{}>", parameters.join(", ")))
    }

    /// One type, with its type annotations `marks`.
    fn kind(&mut self, marks: &[Mark]) -> Option<String> {
        let first = self.rest.chars().next()?;
        self.rest = &self.rest[first.len_utf8()..];
        match first {
            'L' => self.class_kind(marks),
            'T' => {
                let name = self.identifier(&[';'])?;
                let annotations = prefix(self.class, marks);
                self.eat(';').then(|| format!("{annotations}{name}"))
            }
            '[' => {
                // The annotations of each `[]`, the outermost first.
                let mut levels = vec![prefix(self.class, marks)];
                let mut element = within(marks, &TypePathStep::Array);
                while self.eat('[') {
                    levels.push(prefix(self.class, &element));
                    element = within(&element, &TypePathStep::Array);
                }
                let mut text = self.kind(&element)?;
                for annotations in levels {
                    if !annotations.is_empty() {
                        text.push(' ');
                        text.push_str(&annotations);
                    }
                    text.push_str("[]");
                }
                Some(text)
            }
            other => {
                let name = primitive(u8::try_from(other).ok()?)?;
                Some(format!("{}{name}", prefix(self.class, marks)))
            }
        }
    }

    /// The rest of a class type after its `L`. A path's [`TypePathStep::Nested`]
    /// counts from the innermost class of the name that is not an inner one
    /// (JVMS 4.7.20.2), and a type annotation goes before the simple name.
    fn class_kind(&mut self, marks: &[Mark]) -> Option<String> {
        let internal = self.identifier(&['<', '.', ';'])?;
        let parts = name_parts(self.class, internal);
        let outermost = parts.iter().rposition(|(_, inner)| !inner).unwrap_or(0);
        let mut marks = marks.to_vec();
        let mut text = String::new();
        for (index, (part, _)) in parts.iter().enumerate() {
            if index > outermost {
                marks = within(&marks, &TypePathStep::Nested);
            }
            if index > 0 {
                text.push('.');
            }
            let simple = part.rfind('.').map_or(0, |dot| dot + 1);
            text.push_str(&part[..simple]);
            if index >= outermost {
                text.push_str(&prefix(self.class, &marks));
            }
            text.push_str(&part[simple..]);
        }
        text.push_str(&self.type_arguments(&marks)?);
        // The inner classes of a generic class.
        while self.eat('.') {
            marks = within(&marks, &TypePathStep::Nested);
            text.push('.');
            text.push_str(&prefix(self.class, &marks));
            text.push_str(self.identifier(&['<', '.', ';'])?);
            text.push_str(&self.type_arguments(&marks)?);
        }
        self.eat(';').then_some(text)
    }

    /// `<A,? extends B>`, empty where there are none.
    fn type_arguments(&mut self, marks: &[Mark]) -> Option<String> {
        if !self.eat('<') {
            return Some(String::new());
        }
        let mut arguments = Vec::new();
        while !self.eat('>') {
            let index = u8::try_from(arguments.len()).ok()?;
            let marks = within(marks, &TypePathStep::TypeArgument(index));
            let wildcard = if self.eat('*') {
                Some("?")
            } else if self.eat('+') {
                Some("? extends ")
            } else if self.eat('-') {
                Some("? super ")
            } else {
                None
            };
            arguments.push(match wildcard {
                None => self.kind(&marks)?,
                Some(wildcard) => {
                    let mut text = prefix(self.class, &marks) + wildcard;
                    if wildcard != "?" {
                        text.push_str(&self.kind(&within(&marks, &TypePathStep::WildcardBound))?);
                    }
                    text
                }
            });
        }
        Some(format!("<{}>", arguments.join(",")))
    }
}

#[cfg(test)]
#[path = "class_view_tests.rs"]
mod tests;
