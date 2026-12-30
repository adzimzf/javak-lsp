//! Signature stubs of Kotlin file facades: the top-level functions of a
//! compiled Kotlin file, written as Kotlin source from the class's
//! `@kotlin.Metadata`, so an extension function of a library without
//! sources is indexed like one with them. A Java view of the class would
//! show an extension as a static method and lose its receiver.
//!
//! Only what the metadata holds is written: public top-level functions
//! (type parameters with their bounds, receiver, parameters, return type).
//! Bodies are `TODO()`. The metadata is a protobuf message
//! (`d1`) and a string table (`d2`); names resolve as the Kotlin compiler's
//! `JvmNameResolverBase` does.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

use crate::classfile::{Annotation, ClassFile, Constant, ElementValue};

const KIND_FILE: i32 = 2;
const KIND_SYNTHETIC: i32 = 3;
const KIND_MULTIFILE_FACADE: i32 = 4;
const KIND_MULTIFILE_PART: i32 = 5;

/// What a Kotlin class is as far as stubs go.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// A file's top-level declarations: written as Kotlin.
    Facade,
    /// A lambda class or the delegating facade of a multi-file class: it
    /// declares nothing a caller names.
    Nothing,
    /// A Kotlin class or interface: not written as stubs.
    Declaration,
}

/// The kind of the Kotlin class `class` (`@kotlin.Metadata`).
pub(crate) fn shape(class: &ClassFile) -> Shape {
    match kind(class) {
        Some(KIND_FILE | KIND_MULTIFILE_PART) => Shape::Facade,
        Some(KIND_SYNTHETIC | KIND_MULTIFILE_FACADE) => Shape::Nothing,
        _ => Shape::Declaration,
    }
}

fn metadata(class: &ClassFile) -> Option<&Annotation> {
    class
        .annotations
        .iter()
        .find(|annotation| annotation.descriptor == "Lkotlin/Metadata;")
}

fn element<'a>(annotation: &'a Annotation, name: &str) -> Option<&'a ElementValue> {
    annotation
        .elements
        .iter()
        .find(|(element, _)| element == name)
        .map(|(_, value)| value)
}

fn kind(class: &ClassFile) -> Option<i32> {
    match element(metadata(class)?, "k")? {
        ElementValue::Const(_, Constant::Int(kind)) => Some(*kind),
        _ => None,
    }
}

fn strings(annotation: &Annotation, name: &str) -> Vec<String> {
    match element(annotation, name) {
        Some(ElementValue::Array(values)) => values
            .iter()
            .filter_map(|value| match value {
                ElementValue::Const(_, Constant::String(text)) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// The bytes `d1` holds (`BitEncoding.decodeBytes`).
fn decode_bytes(data: &[String]) -> Option<Vec<u8>> {
    let first = data.first()?;
    if first.starts_with('\0') {
        let mut bytes = Vec::new();
        for (index, text) in data.iter().enumerate() {
            let text = if index == 0 { &text[1..] } else { text };
            bytes.extend(text.chars().map(|character| character as u32 as u8));
        }
        return Some(bytes);
    }
    // Seven bits a byte, each shifted by one.
    let mut joined: Vec<u8> = Vec::new();
    for (index, text) in data.iter().enumerate() {
        let text = if index == 0 && text.starts_with('\u{ffff}') {
            &text[text.char_indices().nth(1).map_or(text.len(), |(at, _)| at)..]
        } else {
            text
        };
        joined.extend(text.chars().map(|character| (character as u32 as u8).wrapping_add(0x7f)));
    }
    let mut bytes = Vec::with_capacity(joined.len() * 7 / 8);
    let (mut buffer, mut held) = (0u32, 0u32);
    for byte in joined {
        buffer |= u32::from(byte & 0x7f) << held;
        held += 7;
        if held >= 8 {
            bytes.push((buffer & 0xff) as u8);
            buffer >>= 8;
            held -= 8;
        }
    }
    Some(bytes)
}

#[derive(Clone, Copy)]
enum Wire<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
    Fixed,
}

fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = *bytes.get(*at)?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
        shift += 7;
        if shift > 63 {
            return None;
        }
    }
}

/// The fields of one protobuf message, in order.
fn fields(bytes: &[u8]) -> Option<Vec<(u32, Wire<'_>)>> {
    let mut at = 0;
    let mut out = Vec::new();
    while at < bytes.len() {
        let tag = varint(bytes, &mut at)?;
        let number = (tag >> 3) as u32;
        match tag & 7 {
            0 => out.push((number, Wire::Varint(varint(bytes, &mut at)?))),
            1 => {
                at += 8;
                out.push((number, Wire::Fixed));
            }
            2 => {
                let length = varint(bytes, &mut at)? as usize;
                let end = at.checked_add(length).filter(|end| *end <= bytes.len())?;
                out.push((number, Wire::Bytes(&bytes[at..end])));
                at = end;
            }
            5 => {
                at += 4;
                out.push((number, Wire::Fixed));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// A message's fields, by number, ready to read.
#[derive(Clone)]
struct Message<'a>(Vec<(u32, Wire<'a>)>);

impl<'a> Message<'a> {
    fn parse(bytes: &'a [u8]) -> Option<Self> {
        fields(bytes).map(Self)
    }

    fn int(&self, number: u32) -> Option<i64> {
        self.0.iter().find_map(|(field, value)| match value {
            Wire::Varint(value) if *field == number => Some(*value as i64),
            _ => None,
        })
    }

    fn flag(&self, number: u32) -> bool {
        self.int(number).is_some_and(|value| value != 0)
    }

    fn message(&self, number: u32) -> Option<Message<'a>> {
        self.0.iter().find_map(|(field, value)| match value {
            Wire::Bytes(bytes) if *field == number => Message::parse(bytes),
            _ => None,
        })
    }

    fn messages(&self, number: u32) -> Vec<Message<'a>> {
        self.0
            .iter()
            .filter_map(|(field, value)| match value {
                Wire::Bytes(bytes) if *field == number => Message::parse(bytes),
                _ => None,
            })
            .collect()
    }

    fn text(&self, number: u32) -> Option<String> {
        self.0.iter().find_map(|(field, value)| match value {
            Wire::Bytes(bytes) if *field == number => {
                Some(String::from_utf8_lossy(bytes).into_owned())
            }
            _ => None,
        })
    }

    /// A repeated integer field, packed or not.
    fn ints(&self, number: u32) -> Vec<i64> {
        let mut out = Vec::new();
        for (field, value) in &self.0 {
            if *field != number {
                continue;
            }
            match value {
                Wire::Varint(value) => out.push(*value as i64),
                Wire::Bytes(bytes) => {
                    let mut at = 0;
                    while let Some(value) = varint(bytes, &mut at) {
                        out.push(value as i64);
                    }
                }
                Wire::Fixed => {}
            }
        }
        out
    }
}

/// The packages every Kotlin file imports.
const DEFAULT_PACKAGES: &[&str] = &[
    "kotlin",
    "kotlin/annotation",
    "kotlin/collections",
    "kotlin/comparisons",
    "kotlin/io",
    "kotlin/ranges",
    "kotlin/sequences",
    "kotlin/text",
    "kotlin/jvm",
];

/// The predefined strings of `JvmNameResolverBase`, as `kotlin/` names.
const PREDEFINED: &[&str] = &[
    "Any", "Nothing", "Unit", "Throwable", "Number", "Byte", "Double", "Float", "Int", "Long",
    "Short", "Boolean", "Char", "CharSequence", "String", "Comparable", "Enum", "Array",
    "ByteArray", "DoubleArray", "FloatArray", "IntArray", "LongArray", "ShortArray",
    "BooleanArray", "CharArray", "Cloneable", "Annotation", "collections/Iterable",
    "collections/MutableIterable", "collections/Collection", "collections/MutableCollection",
    "collections/List", "collections/MutableList", "collections/Set", "collections/MutableSet",
    "collections/Map", "collections/MutableMap", "collections/Map.Entry",
    "collections/MutableMap.MutableEntry", "collections/Iterator", "collections/MutableIterator",
    "collections/ListIterator", "collections/MutableListIterator",
];

/// The metadata's strings: the records of its string table over `d2`.
/// One record of the string table: its own string, predefined index,
/// operation, substring range and character replacement.
type Record = (Option<String>, Option<usize>, i64, Vec<i64>, Vec<i64>);

struct Names {
    records: Vec<Record>,
    d2: Vec<String>,
}

impl Names {
    fn new(table: &Message<'_>, d2: Vec<String>) -> Self {
        let mut records = Vec::new();
        for record in table.messages(1) {
            let range = record.int(1).unwrap_or(1).max(1);
            let entry = (
                record.text(6),
                record.int(2).map(|index| index as usize),
                record.int(3).unwrap_or(0),
                record.ints(4),
                record.ints(5),
            );
            for _ in 0..range {
                records.push(entry.clone());
            }
        }
        Names { records, d2 }
    }

    fn get(&self, index: usize) -> Option<String> {
        let (string, predefined, operation, substring, replace) = self.records.get(index)?;
        let mut text = match (string, predefined) {
            (Some(string), _) => string.clone(),
            (None, Some(predefined)) if *predefined < PREDEFINED.len() => {
                format!("kotlin/{}", PREDEFINED[*predefined])
            }
            _ => self.d2.get(index)?.clone(),
        };
        if let [begin, end, ..] = substring.as_slice() {
            let (begin, end) = (*begin as usize, *end as usize);
            if begin <= end && end <= text.chars().count() {
                text = text.chars().skip(begin).take(end - begin).collect();
            }
        }
        if let [from, to, ..] = replace.as_slice()
            && let (Some(from), Some(to)) =
                (char::from_u32(*from as u32), char::from_u32(*to as u32))
        {
            text = text.replace(from, &to.to_string());
        }
        match operation {
            1 => text = text.replace('$', "."),
            2 => {
                let count = text.chars().count();
                if count >= 2 {
                    text = text.chars().skip(1).take(count - 2).collect();
                }
                text = text.replace('$', ".");
            }
            _ => {}
        }
        Some(text)
    }
}

/// True when a written type is a function type outside any brackets; as a
/// receiver it needs parentheses.
fn has_top_level_arrow(text: &str) -> bool {
    let mut depth = 0i32;
    let mut previous = ' ';
    for c in text.chars() {
        match c {
            '<' | '(' => depth += 1,
            '>' if previous == '-' => {
                if depth == 0 {
                    return true;
                }
            }
            '>' | ')' => depth -= 1,
            _ => {}
        }
        previous = c;
    }
    false
}

struct Writer<'a> {
    names: &'a Names,
    /// The `Package`'s type table.
    table: Vec<Message<'a>>,
    first_nullable: i64,
    /// The type parameters of the function being written, by id.
    parameters: HashMap<i64, String>,
    /// `a.b.Outer` to import, by simple name.
    imports: HashMap<String, String>,
    /// A class a simple name cannot stand for (two classes share it).
    clashes: BTreeSet<String>,
}

impl<'a> Writer<'a> {
    fn class_name(&mut self, index: i64) -> Option<String> {
        let name = self.names.get(usize::try_from(index).ok()?)?;
        let (package, path) = name.rsplit_once('/').unwrap_or(("", &name));
        let outer = path.split('.').next().unwrap_or(path);
        let full = if package.is_empty() {
            outer.to_owned()
        } else {
            format!("{}.{outer}", package.replace('/', "."))
        };
        if DEFAULT_PACKAGES.contains(&package) {
            return Some(path.to_owned());
        }
        match self.imports.get(outer) {
            None if !self.clashes.contains(outer) => {
                self.imports.insert(outer.to_owned(), full);
                Some(path.to_owned())
            }
            Some(known) if *known == full => Some(path.to_owned()),
            _ => {
                self.clashes.insert(outer.to_owned());
                Some(format!("{}{}", full, &path[outer.len()..]))
            }
        }
    }

    fn type_of(&mut self, message: &Message<'a>, id_field: u32, field: u32) -> Option<String> {
        if let Some(inline) = message.message(field) {
            return self.write_type(&inline, false);
        }
        let id = message.int(id_field)?;
        let at = usize::try_from(id).ok()?;
        let held = self.table.get(at)?.clone();
        let extra_nullable = self.first_nullable >= 0 && id >= self.first_nullable;
        self.write_type(&held, extra_nullable)
    }

    fn write_type(&mut self, message: &Message<'a>, extra_nullable: bool) -> Option<String> {
        let mut text = if let Some(index) = message.int(6).or(message.int(12)) {
            let name = self.class_name(index)?;
            let mut arguments = Vec::new();
            for argument in message.messages(2) {
                let written = if argument.int(1) == Some(3) {
                    "*".to_owned()
                } else {
                    let inner = self.type_of(&argument, 3, 2)?;
                    match argument.int(1) {
                        Some(0) => format!("in {inner}"),
                        Some(1) => format!("out {inner}"),
                        _ => inner,
                    }
                };
                arguments.push(written);
            }
            if let Some(last) = name.strip_prefix("Function").filter(|rest| {
                !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit())
            }) {
                let count: usize = last.parse().ok()?;
                if arguments.len() == count + 1 {
                    let result = arguments.pop()?;
                    let plain: Vec<String> = arguments
                        .iter()
                        .map(|argument| {
                            argument
                                .strip_prefix("in ")
                                .or_else(|| argument.strip_prefix("out "))
                                .unwrap_or(argument)
                                .to_owned()
                        })
                        .collect();
                    let result = result
                        .strip_prefix("out ")
                        .or_else(|| result.strip_prefix("in "))
                        .unwrap_or(&result)
                        .to_owned();
                    // `JvmProtoBuf.type_annotation` (100) holds `kotlin/ExtensionFunctionType`:
                    // the first argument is the receiver.
                    let extension = !plain.is_empty()
                        && message.messages(100).iter().any(|annotation| {
                            annotation
                                .int(1)
                                .and_then(|id| usize::try_from(id).ok())
                                .and_then(|id| self.names.get(id))
                                .is_some_and(|name| name == "kotlin/ExtensionFunctionType")
                        });
                    let function = if extension {
                        let receiver = if has_top_level_arrow(&plain[0]) {
                            format!("({})", plain[0])
                        } else {
                            plain[0].clone()
                        };
                        format!("{receiver}.({}) -> {result}", plain[1..].join(", "))
                    } else {
                        format!("({}) -> {result}", plain.join(", "))
                    };
                    return Some(if message.flag(3) || extra_nullable {
                        format!("({function})?")
                    } else {
                        function
                    });
                }
            }
            if arguments.is_empty() {
                name
            } else {
                format!("{name}<{}>", arguments.join(", "))
            }
        } else if let Some(id) = message.int(7) {
            self.parameters.get(&id)?.clone()
        } else {
            let index = message.int(9)?;
            self.names.get(usize::try_from(index).ok()?)?
        };
        if message.flag(3) || extra_nullable {
            text.push('?');
        }
        Some(text)
    }

    fn function(&mut self, function: &Message<'a>) -> Option<String> {
        // Public only: `visibility` is three bits after `has_annotations`.
        let flags = function.int(9).unwrap_or(6);
        if (flags >> 1) & 7 != 3 {
            return None;
        }
        let name = self.names.get(usize::try_from(function.int(2)?).ok()?)?;
        let type_parameters = function.messages(4);
        self.parameters.clear();
        for parameter in &type_parameters {
            let id = parameter.int(1)?;
            let parameter_name = self.names.get(usize::try_from(parameter.int(2)?).ok()?)?;
            self.parameters.insert(id, parameter_name);
        }
        let mut declared = Vec::new();
        let mut wheres = Vec::new();
        for parameter in &type_parameters {
            let own = self.parameters.get(&parameter.int(1)?)?.clone();
            let mut bounds = Vec::new();
            for bound in parameter.messages(5) {
                bounds.push(self.write_type(&bound, false)?);
            }
            if let Some(id) = parameter.int(6) {
                let probe = Message(vec![(1, Wire::Varint(id as u64))]);
                bounds.push(self.type_of(&probe, 1, 99)?);
            }
            bounds.retain(|bound| bound != "Any?");
            let variance = match parameter.int(4) {
                Some(0) => "in ",
                Some(1) => "out ",
                _ => "",
            };
            let reified = if parameter.flag(3) { "reified " } else { "" };
            let mut text = format!("{reified}{variance}{own}");
            if let [only] = bounds.as_slice() {
                text.push_str(" : ");
                text.push_str(only);
            } else {
                for bound in &bounds {
                    wheres.push(format!("{own} : {bound}"));
                }
            }
            declared.push(text);
        }
        let mut modifiers = String::new();
        for (bit, word) in [(8, "operator "), (9, "infix "), (10, "inline "), (13, "suspend ")] {
            if flags >> bit & 1 == 1 {
                modifiers.push_str(word);
            }
        }
        let receiver = self.type_of(function, 8, 5);
        let mut parameters = Vec::new();
        for parameter in function.messages(6) {
            let parameter_name = self.names.get(usize::try_from(parameter.int(2)?).ok()?)?;
            let vararg = parameter.message(4).is_some() || parameter.int(6).is_some();
            let written = if vararg {
                let element = match parameter.message(4) {
                    Some(element) => self.write_type(&element, false)?,
                    None => self.type_of(&parameter, 6, 99)?,
                };
                format!("vararg {parameter_name}: {element}")
            } else {
                format!("{parameter_name}: {}", self.type_of(&parameter, 5, 3)?)
            };
            let default = if parameter.int(1).unwrap_or(0) >> 1 & 1 == 1 { " = TODO()" } else { "" };
            parameters.push(format!("{written}{default}"));
        }
        let result = self.type_of(function, 7, 3)?;
        let mut text = format!("{modifiers}fun ");
        if !declared.is_empty() {
            let _ = write!(text, "<{}> ", declared.join(", "));
        }
        if let Some(receiver) = receiver {
            let receiver = if receiver.starts_with('(') && !receiver.ends_with('?') {
                format!("({receiver})")
            } else {
                receiver
            };
            let _ = write!(text, "{receiver}.");
        }
        let _ = write!(text, "{name}({}): {result}", parameters.join(", "));
        if !wheres.is_empty() {
            let _ = write!(text, " where {}", wheres.join(", "));
        }
        text.push_str(" = TODO()");
        Some(text)
    }
}

/// The Kotlin source of the file `class` stands for, as `(entry, text)`;
/// `None` where its metadata cannot be read or it declares nothing.
pub(crate) fn render(class: &ClassFile) -> Option<(String, String)> {
    let annotation = metadata(class)?;
    let bytes = decode_bytes(&strings(annotation, "d1"))?;
    let mut at = 0;
    let table_length = varint(&bytes, &mut at)? as usize;
    let table = Message::parse(bytes.get(at..at.checked_add(table_length)?)?)?;
    let package = Message::parse(bytes.get(at + table_length..)?)?;
    let names = Names::new(&table, strings(annotation, "d2"));
    let type_table = package.message(30);
    let mut writer = Writer {
        names: &names,
        table: type_table.as_ref().map_or_else(Vec::new, |table| table.messages(1)),
        first_nullable: type_table
            .as_ref()
            .and_then(|table| table.int(2))
            .unwrap_or(-1),
        parameters: HashMap::new(),
        imports: HashMap::new(),
        clashes: BTreeSet::new(),
    };
    let mut functions = Vec::new();
    for function in package.messages(3) {
        if let Some(text) = writer.function(&function) {
            functions.push(text);
        }
    }
    if functions.is_empty() {
        return None;
    }
    let (directory, simple) = class.name.rsplit_once('/').unwrap_or(("", &class.name));
    let mut text = String::new();
    if !directory.is_empty() {
        let _ = writeln!(text, "package {}\n", directory.replace('/', "."));
    }
    let mut imports: Vec<&String> = writer.imports.values().collect();
    imports.sort();
    for import in imports {
        let _ = writeln!(text, "import {import}");
    }
    if !writer.imports.is_empty() {
        text.push('\n');
    }
    for function in functions {
        let _ = writeln!(text, "{function}");
    }
    Some((format!("{directory}/{simple}.kt").trim_start_matches('/').to_owned(), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `IncrementalJvmCacheKt` of `kotlin-compiler-embeddable` 2.4.21, cut
    /// into the harness's committed jar.
    fn facade() -> Option<String> {
        let jar = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/integrationtest/libraries/kotlin-compiler-embeddable")
            .join("kotlin-compiler-embeddable-2.4.21.jar");
        let classes = super::super::stubs::read_classes(&jar, None).ok()??;
        let class = classes.get("org/jetbrains/kotlin/incremental/IncrementalJvmCacheKt")?;
        assert_eq!(shape(class), Shape::Facade);
        render(class).map(|(_, text)| text)
    }

    #[test]
    fn a_file_facade_is_written_with_its_extension_receiver() {
        let Some(text) = facade() else { return };
        assert!(
            text.contains(
                "fun <T : Comparable<T>> Collection<T>.dumpCollection(): String = TODO()"
            ),
            "{text}"
        );
        assert!(text.contains("fun ByteArray.md5(): Long")
                && text.contains("fun <K : Comparable<K>, V> Map<K, V>.dumpMap(dumpValue: (V) -> String): String"), "{text}");
    }

    #[test]
    fn the_facades_of_a_kotlin_library_are_written_from_the_metadata() {
        let jar = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/integrationtest/libraries/kotlin-compiler-embeddable")
            .join("kotlin-compiler-embeddable-2.4.21.jar");
        if !jar.is_file() {
            return;
        }
        let out = tempfile::tempdir().unwrap();
        let missing = super::super::decompile::Missing::Everything;
        super::super::decompile::write_facades(&jar, &missing, out.path()).unwrap();
        let text = std::fs::read_to_string(
            out.path()
                .join("org/jetbrains/kotlin/incremental/IncrementalJvmCacheKt.kt"),
        )
        .unwrap();
        assert!(text.contains("Collection<T>.dumpCollection()"), "{text}");
    }

    #[test]
    fn an_extension_function_type_keeps_its_receiver() {
        assert!(has_top_level_arrow("(A) -> B"));
        assert!(!has_top_level_arrow("List<(A) -> B>"));
        assert!(!has_top_level_arrow("String?"));
        let jar = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/integrationtest/libraries/kotlin-compiler-embeddable")
            .join("kotlin-compiler-embeddable-2.4.21.jar");
        let Ok(Some(classes)) = super::super::stubs::read_classes(&jar, None) else { return };
        let Some(class) = classes.get("org/jetbrains/kotlin/com/intellij/util/UtilKt") else { return };
        let (_, text) = render(class).unwrap();
        assert!(text.contains("body: T.() -> T"), "{text}");
    }

    #[test]
    fn a_facade_imports_the_java_comparator_it_names() {
        let jar = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/integrationtest/libraries/kotlin-compiler-embeddable")
            .join("kotlin-compiler-embeddable-2.4.21.jar");
        let Ok(Some(classes)) = super::super::stubs::read_classes(&jar, None) else { return };
        let Some(class) = classes.get("org/jetbrains/kotlin/com/intellij/util/containers/UtilKt") else { return };
        let (_, text) = render(class).unwrap();
        assert!(text.contains("import java.util.Comparator"), "{text}");
        assert!(text.contains("minimalElements(comparator: Comparator<in T>)"), "{text}");
    }
}
