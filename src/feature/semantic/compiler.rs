//! What the Eclipse compiler (jdtls) says of a Java file that the file's
//! own text settles, said as it says it: task tags, a public type in a
//! file of another name, duplicate methods, `this` where there is no
//! instance, dead branches, and the private fields and imports nothing
//! reads.
//!
//! As in [`super::checks`], a check speaks only where it is sure: a
//! duplicate whose parameter types it would have to resolve, or a field a
//! name of another file could read, is left to jdtls.

use std::collections::{HashMap, HashSet};

use super::{FileView, imports, is_type_declaration};
use crate::language::Language;
use crate::parser::{Finding, Position, Syn};

/// How much a report weighs, in the words of the LSP's severities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
    Information,
}

/// One thing the compiler says of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub finding: Finding,
    pub level: Level,
    /// Code that can go (an unused import, a dead branch), which an editor
    /// greys out rather than underlines.
    pub unnecessary: bool,
}

/// The ids of what [`super::rules`] reports: a message's start (or, after
/// `*`, a part it holds) and the id.
const RULE_PROBLEMS: &[(&str, u32)] = &[
    ("break cannot be used outside of a loop", 536_871_084),
    ("continue cannot be used outside of a loop", 536_871_085),
    ("*may not have been initialized", 33_554_513),
    ("*thrown by automatic close() invocation on ", 16_778_098),
    ("Unhandled exception type ", 16_777_384),
    (
        "*can only set one of public / protected / private",
        67_109_224,
    ),
    ("Return type for the method is missing", 16_777_327),
    ("Recursive constructor invocation ", 134_217_865),
    ("Duplicate parameter ", 536_870_968),
    ("Cannot create a generic array of ", 16_777_751),
    (
        "*is available due to some intermediate constructor invocation",
        536_870_940,
    ),
    ("No enclosing instance of type ", 16_777_237),
    ("No enclosing instance of the type ", 16_777_238),
    (
        "Illegal enclosing instance specification for type ",
        16_777_239,
    ),
    (
        "Cannot define static initializer in inner type ",
        536_870_936,
    ),
    ("The member interface ", 536_870_938),
    ("The member annotation ", 536_870_942),
    ("The member enum ", 536_870_944),
    (
        "This static method cannot hide the instance method from ",
        67_109_271,
    ),
    ("Case constant of type ", 2_099_253),
    ("*must override or implement a supertype method", 67_109_498),
    ("*may already have been assigned", 33_554_514),
    ("Cannot cast from ", 16_777_372),
    (
        "*This exception is never thrown from the try statement body",
        83_886_247,
    ),
    (
        "*It is already handled by the catch block for ",
        553_648_315,
    ),
    ("*cannot subclass the final class ", 16_777_529),
    ("*a superclass must be a class", 16_777_528),
    ("*a superinterface must be an interface", 16_777_531),
    ("The hierarchy of the type ", 16_777_543),
    ("Cycle detected: ", 16_777_533),
    (
        "*is undefined for default constructor. Must define an explicit constructor",
        134_217_868,
    ),
    (
        "*is undefined. Must explicitly invoke another constructor",
        134_217_871,
    ),
    ("Comparing identical expressions", 536_871_123),
    ("Type mismatch: cannot convert from ", 16_777_233),
    ("The constructor ", 0),
    ("Duplicate case", 33_554_602),
    ("Duplicate field ", 33_554_772),
    ("*cannot be resolved or is not a field", 33_554_502),
    ("The final local variable ", 536_870_970),
    ("The final field ", 33_554_512),
    ("Incorrect number of arguments for type ", 16_777_741),
    (
        "The target type of this expression must be a functional interface",
        553_648_781,
    ),
    ("Lambda expression's signature does not match", 553_648_784),
    ("Duplicate local variable ", 536_870_967),
    ("The local variable ", 0),
    ("The value of the local variable ", 536_870_973),
    (
        "*is required to be final or effectively final based on its usage",
        536_871_586,
    ),
    (
        "*defined in an enclosing scope must be final or effectively final",
        536_871_575,
    ),
    ("*that is applicable here", 603_979_903),
    ("Cannot invoke ", 67_108_978),
    ("This method must return a result of type ", 603_979_884),
    (
        "This method requires a body instead of a semicolon",
        603_979_883,
    ),
    ("Null pointer access: ", 536_871_363),
    ("*is a raw type. References to generic type ", 16_777_788),
    ("Type safety: The expression of type ", 16_777_748),
    ("Type safety: Unchecked cast from ", 16_777_761),
    (
        "Instance fields may not be declared in a record class",
        16_778_949,
    ),
    ("Resource leak: ", 536_871_799),
    ("*as it is not a permitted subtype of ", 16_779_068),
    ("Unreachable code", 536_871_073),
    ("*should be accessed in a static way", 603_979_893),
    (
        "A Switch expression should cover all possible values",
        1_073_743_533,
    ),
    ("Bound mismatch: ", 16_777_742),
    ("*is already defined", 16_777_539),
    (
        "Cannot infer type for local variable initialized to 'null'",
        16_778_720,
    ),
    (
        "Cannot use 'var' on variable without initializer",
        1_073_743_327,
    ),
    ("Void methods cannot return a value", 67_108_969),
    ("Cannot instantiate the type ", 16_777_373),
    (
        "*must be an abstract class to define abstract methods",
        16_777_549,
    ),
    ("*can only be defined by an abstract class", 67_109_227),
    ("Abstract methods do not specify a body", 603_979_889),
    ("*is ambiguous for the type ", 67_108_966),
    ("*cannot be resolved", 0),
    ("The assignment to variable ", 536_871_090),
    (
        "Cannot make a static reference to the non-static field ",
        33_554_506,
    ),
    (
        "Cannot make a static reference to the non-static method ",
        603_979_977,
    ),
    ("Incompatible conditional operand types ", 16_777_232),
    ("Incompatible operand types ", 16_777_231),
    ("*is not an annotation type", 16_777_250),
    ("*cannot be referenced using its binary name", 16_777_222),
    ("The operator ", 536_871_072),
    (
        "Cannot reduce the visibility of the inherited method from ",
        67_109_273,
    ),
    ("Cannot override the final method from ", 67_109_265),
    ("*is not compatible with throws clause in ", 67_109_266),
    ("The return type is incompatible with ", 67_109_268),
    ("Cannot use super in a static context", 536_871_112),
    ("The field ", 0),
    ("The method ", 0),
    ("The type ", 0),
];

/// The ids of what [`super::modern`] reports: records, sealed types, local
/// types, patterns and `switch` over them. Read before the other tables:
/// some of these messages end as a general one does.
const MODERN_PROBLEMS: &[(&str, u32)] = &[
    ("A record component ", 16_778_973),
    (
        "Extended dimensions are illegal for a record component",
        1_610_614_499,
    ),
    ("Illegal parameter name ", 16_778_974),
    ("Illegal explicit assignment of a final field ", 16_778_975),
    (
        "A non-canonical constructor must invoke another constructor",
        16_778_976,
    ),
    ("A local class or interface ", 16_778_977),
    ("Illegal modifier for the local record ", 16_778_978),
    ("Illegal modifier for the local interface ", 16_778_981),
    ("Illegal modifier for local enum ", 16_778_982),
    ("*a record is final and cannot be extended", 16_778_983),
    ("Type or arity incompatibility in argument ", 16_778_984),
    ("*may not have a sealed supertype ", 16_779_080),
    ("The non-sealed class ", 16_779_067),
    ("The non-sealed interface ", 16_779_078),
    (
        "*that has a permits clause should have a sealed modifier",
        16_779_070,
    ),
    ("Duplicate permitted type ", 16_779_072),
    ("*as direct super interface", 16_779_079),
    ("*as a direct supertype", 16_779_073),
    ("*with a sealed direct supertype ", 16_779_066),
    ("*with a sealed direct superinterface ", 16_779_071),
    ("Sealed type ", 16_779_076),
    ("*that implements the sealed interface ", 16_779_069),
    (
        "An anonymous class cannot subclass a sealed type ",
        16_779_081,
    ),
    (
        "An anonymous class cannot subclass the final class ",
        16_777_245,
    ),
    (
        "A case label guard cannot have a constant expression",
        2_099_068,
    ),
    (
        "This case label is dominated by one of the preceding case labels",
        2_099_058,
    ),
    ("Named pattern variables are not allowed here", 536_872_854),
    (
        "A 'default' can occur after 'case' only as a second case label expression",
        2_099_073,
    ),
    (
        "A null case label has to be either the only expression",
        2_099_072,
    ),
    (
        "*referenced from a guard must be final or effectively final",
        2_099_052,
    ),
    ("Illegal fall-through from a case label pattern", 2_099_074),
    ("Illegal fall-through to a pattern", 2_099_054),
    (
        "Switch case cannot have both unconditional pattern and default label",
        2_099_059,
    ),
    (
        "A switch expression should have a default case",
        1_073_743_531,
    ),
    (
        "An enhanced switch statement should be exhaustive",
        2_099_060,
    ),
    ("Cannot switch on a value of type ", 16_778_093),
    ("Unexpected type ", 2_099_063),
    ("*is final and cannot be assigned again", 536_872_693),
    (
        "A pattern variable with the same name is already defined",
        536_872_696,
    ),
    ("Illegal modifier for the pattern variable ", 536_872_695),
    ("A record pattern may not specify dimensions", 536_872_697),
    ("Record component with type ", 2_099_066),
    (
        "Only record types are permitted in a record pattern",
        2_099_064,
    ),
    (
        "Record pattern should match the signature of the record declaration",
        2_099_065,
    ),
    ("Cannot infer record pattern types for ", 2_099_092),
    (
        "The Java feature 'Flexible Constructor Bodies' is only available",
        4_195_411,
    ),
    ("*while explicitly invoking a constructor", 134_217_863),
    (
        "Cannot make a static reference to the non-static type ",
        536_871_434,
    ),
    (
        "*is a value-based type which is a discouraged argument",
        536_872_732,
    ),
    ("*is hiding the type ", 16_777_787),
    ("*belongs to the raw type ", 16_777_747),
    (
        "'_' is a keyword from source level 9 onwards",
        1_610_613_181,
    ),
];

/// The id of what [`super::rules`] reports, where the message is one.
fn rule_problem_id(message: &str) -> Option<u32> {
    let modern = MODERN_PROBLEMS.iter().find_map(|(pattern, id)| {
        let matches = match pattern.strip_prefix('*') {
            Some(part) => message.contains(part),
            None => message.starts_with(pattern),
        };
        matches.then_some(*id)
    });
    if modern.is_some() {
        return modern;
    }
    // Messages that start alike and differ further on.
    let specific = if message.starts_with("The constructor ") {
        Some(if message.ends_with(" is not visible") {
            134_217_859
        } else if message.contains(") is deprecated since version ") {
            67_110_271
        } else if message.ends_with(") is deprecated") {
            134_217_861
        } else {
            134_217_858
        })
    } else if message.starts_with("The type ") && message.ends_with(" is not visible") {
        Some(16_777_219)
    } else if message.starts_with("The type ") && message.ends_with(" is ambiguous") {
        Some(16_777_220)
    } else if message.starts_with("The type ") && message.ends_with(" is deprecated") {
        Some(16_777_221)
    } else if message.starts_with("The type ") && message.contains(" is deprecated since version ")
    {
        Some(16_778_621)
    } else if message.starts_with("The type ")
        && message.ends_with(" has been deprecated and marked for removal")
    {
        Some(16_778_616)
    } else if message.starts_with("The local variable ") {
        Some(if message.ends_with(" may not have been initialized") {
            536_870_963
        } else {
            536_870_973
        })
    } else if message.starts_with("The field ") && message.ends_with(" is not visible") {
        Some(33_554_503)
    } else if message.starts_with("The method ") && message.ends_with(" is not visible") {
        Some(67_108_965)
    } else if message.starts_with("The method ") && message.ends_with(" is never used locally") {
        Some(603_979_894)
    } else if message.starts_with("The type ") && message.ends_with(" is never used locally") {
        Some(553_648_135)
    } else if message.starts_with("The import ") && message.ends_with(" cannot be resolved") {
        Some(268_435_846)
    } else if message.ends_with(" cannot be resolved to a type")
        || message.ends_with(" cannot be resolved to a variable")
    {
        None
    } else if message.starts_with("The blank final field ") {
        Some(33_554_513)
    } else {
        None
    };
    if specific.is_some() {
        return specific;
    }
    RULE_PROBLEMS.iter().find_map(|(pattern, id)| {
        let matches = match pattern.strip_prefix('*') {
            Some(part) => message.contains(part),
            None => message.starts_with(pattern),
        };
        (matches && *id != 0).then_some(*id)
    })
}

/// The number Eclipse files a problem under (JDT's `IProblem` id), read
/// from its message: jdtls sends it as the diagnostic's code. `None` for
/// one it sends without (a feature above the source level).
pub fn problem_id(message: &str) -> Option<u32> {
    if let Some(id) = rule_problem_id(message) {
        return Some(id);
    }
    let has = |part: &str| message.contains(part);
    let id = if message.ends_with(" is a non-project file, only syntax errors are reported") {
        16
    } else if message.ends_with("only syntax errors are reported") {
        32
    } else if message.starts_with("Syntax error, insert ") {
        1_610_612_976
    } else if message.starts_with("Syntax error on token ")
        && message.ends_with("delete this token")
    {
        1_610_612_968
    } else if message.starts_with("Syntax error on token ")
        && message.ends_with("expected after this token")
    {
        1_610_612_967
    } else if message.starts_with("Syntax error on token ") && message.ends_with(" expected") {
        1_610_612_940
    } else if message.starts_with("String literal is not properly closed") {
        1_610_612_995
    } else if message == "Dead code" {
        536_871_061
    } else if message.starts_with("At least one of the problems in category ")
        && message.ends_with(" is not analysed due to a compiler option being ignored")
    {
        1102
    } else if message.starts_with("The declared package ") {
        536_871_240
    } else if message.starts_with("The public type ")
        && message.ends_with(" must be defined in its own file")
    {
        16_777_541
    } else if message.starts_with("The import ") && message.ends_with(" is never used") {
        268_435_844
    } else if message == "Cannot use this in a static context" {
        536_871_112
    } else if message.starts_with("Duplicate method ") {
        67_109_219
    } else if message.starts_with("The method ") && has(" is undefined for the type ") {
        67_108_964
    } else if message.starts_with("The method ") && has(" is not applicable for the arguments ") {
        67_108_979
    } else if message.ends_with(" cannot be resolved to a type") {
        16_777_218
    } else if message.ends_with(" cannot be resolved to a variable") {
        33_554_515
    } else if message.starts_with("The value of the field ") && message.ends_with(" is not used") {
        570_425_421
    } else if message.starts_with("Redundant superinterface ") {
        16_777_547
    } else if message.starts_with("The enum constant ") && has(" needs a corresponding case label")
    {
        33_555_193
    } else if has(" has been deprecated since version ")
        && message.ends_with(" and marked for removal")
    {
        16_778_626
    } else if has(" must implement the inherited abstract method ") {
        67_109_264
    } else if message.starts_with("The enclosing type ")
        && message.ends_with(
            " is deprecated, perhaps this member should be marked as deprecated, too?",
        )
    {
        16_778_649
    } else if TASK_TAGS.iter().any(|tag| message.starts_with(tag)) {
        536_871_362
    } else {
        return None;
    };
    Some(id)
}

/// The task tags Eclipse looks for in comments by default.
const TASK_TAGS: &[&str] = &["TODO", "FIXME", "XXX"];

/// The bodies a type declaration holds its members in.
const TYPE_BODIES: &[&str] = &[
    "class_body",
    "interface_body",
    "enum_body",
    "enum_body_declarations",
    "annotation_type_body",
];

/// The comments of a Java file that carry a task tag: `// TODO task`.
/// A tag stands alone (`aTODO` and `TODOx` are not tags), and its message
/// runs to the end of the line, the end of the comment or the next tag.
fn tasks(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for comment in file.tree.walk() {
        if !matches!(comment.kind.as_str(), "line_comment" | "block_comment") {
            continue;
        }
        let text = comment.text.strip_suffix("*/").unwrap_or(&comment.text);
        let tags = task_tags_in(text);
        for (index, &(start, _)) in tags.iter().enumerate() {
            let line_end = text[start..]
                .find('\n')
                .map_or(text.len(), |end| start + end);
            let end = tags
                .get(index + 1)
                .map_or(line_end, |&(next, _)| next.min(line_end));
            let message = text[start..end].trim_end();
            reports.push(Report {
                finding: Finding {
                    end: Some(offset_from(comment.start, text, start + message.len())),
                    at: offset_from(comment.start, text, start),
                    message: message.to_owned(),
                },
                level: Level::Information,
                unnecessary: false,
            });
        }
    }
    reports
}

/// Where each task tag of a comment starts, with the tag.
fn task_tags_in(text: &str) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for tag in TASK_TAGS {
        for (start, _) in text.match_indices(tag) {
            let before = text[..start].chars().next_back();
            let after = text[start + tag.len()..].chars().next();
            if !before.is_some_and(is_identifier_part) && !after.is_some_and(is_identifier_part) {
                found.push((start, *tag));
            }
        }
    }
    found.sort_unstable();
    found
}

fn is_identifier_part(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '$'
}

/// The position `offset` bytes into `text`, which starts at `start`.
fn offset_from(start: Position, text: &str, offset: usize) -> Position {
    let mut at = start;
    for character in text[..offset].chars() {
        if character == '\n' {
            at.line += 1;
            at.column = 0;
        } else {
            at.column += character.len_utf16() as u32;
        }
    }
    at
}

/// What the compiler says of a Java file beyond its syntax.
///
/// Off a source root Eclipse compiles nothing but the syntax: only the
/// task tags are said. On one, the errors its text alone settles (a public
/// type the file is not named after, a method declared twice, `this` in a
/// static context) and the warnings: dead branches, private fields nothing
/// reads, imports nothing uses. Eclipse leaves out the unused fields when
/// the file declares another package than its folder names or a static
/// field's initializer or a static block has an error, and every unused
/// import when the file has an error, though it still says a repeated
/// import is never used.
pub fn reports(
    file: &FileView,
    on_source_root: bool,
    elsewhere: Errors,
    package_types: &dyn Fn(&str) -> Option<HashSet<String>>,
) -> Vec<Report> {
    if file.language != Language::Java {
        return Vec::new();
    }
    let mut reports = tasks(file);
    if !on_source_root {
        return reports;
    }
    let mut errors = types_in_another_file(file);
    errors.extend(duplicate_methods(file));
    let (in_methods, in_initializers) = this_without_instance(file);
    let initializer_fails = !in_initializers.is_empty();
    errors.extend(in_methods);
    errors.extend(in_initializers);
    let has_errors = elsewhere.any || !errors.is_empty();
    reports.extend(errors.into_iter().map(|finding| Report {
        finding,
        level: Level::Error,
        unnecessary: false,
    }));
    reports.extend(dead_branches(file));
    if !initializer_fails && !elsewhere.wrong_package {
        reports.extend(unread_fields(file));
    }
    reports.extend(unused_imports(file, has_errors, package_types));
    reports.sort_by_key(|report| report.finding.at);
    reports
}

/// The errors other checks found in the file.
#[derive(Clone, Copy, Debug, Default)]
pub struct Errors {
    /// Any error at all.
    pub any: bool,
    /// The file declares another package than its folder names.
    pub wrong_package: bool,
}

fn unnecessary(at: Position, end: Position, message: String) -> Report {
    Report {
        finding: Finding {
            end: Some(end),
            at,
            message,
        },
        level: Level::Warning,
        unnecessary: true,
    }
}

/// Calls `visit` with every node of `node` and the nodes around it,
/// outermost first.
fn each_with_ancestors<'a>(
    node: &'a Syn,
    ancestors: &mut Vec<&'a Syn>,
    visit: &mut impl FnMut(&'a Syn, &[&'a Syn]),
) {
    visit(node, ancestors);
    ancestors.push(node);
    for child in node.children.iter().filter(|child| !child.is_generated()) {
        each_with_ancestors(child, ancestors, visit);
    }
    ancestors.pop();
}

/// The name Eclipse gives the type whose body a member sits in, as
/// `Outer.Inner`: `None` inside an anonymous or a local class.
fn owner_of(ancestors: &[&Syn], body: &Syn) -> Option<String> {
    if !TYPE_BODIES.contains(&body.kind.as_str()) {
        return None;
    }
    let mut names = Vec::new();
    for node in ancestors {
        if is_type_declaration(node) {
            names.push(node.child("name")?.text.as_str());
        } else if node.kind != "program" && !TYPE_BODIES.contains(&node.kind.as_str()) {
            return None;
        }
    }
    (!names.is_empty()).then(|| names.join("."))
}

fn has_modifier(declaration: &Syn, modifier: &str) -> bool {
    declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .children
            .iter()
            .any(|child| child.kind == modifier)
    })
}

/// `public class Foo` written in `Other.java`.
fn types_in_another_file(file: &FileView) -> Vec<Finding> {
    let Some(stem) = file_stem(file) else {
        return Vec::new();
    };
    file.tree
        .children
        .iter()
        .filter(|node| is_type_declaration(node) && has_modifier(node, "public"))
        .filter_map(|node| node.child("name"))
        .filter(|name| name.text != stem)
        .map(|name| Finding {
            end: Some(name.end),
            at: name.start,
            message: format!(
                "The public type {} must be defined in its own file",
                name.text
            ),
        })
        .collect()
}

fn file_stem(file: &FileView) -> Option<String> {
    let path = file.uri.to_file_path().ok()?;
    Some(path.file_stem()?.to_str()?.to_owned())
}

/// Two methods, or two constructors, of one type with the same name and
/// the same parameter types: each is reported. Types are compared as
/// written, so only a type with no `.` and no second type argument takes
/// part: `java.util.List` and `List` may be one type, and Eclipse words
/// `Map<K,V>` in a way not checked here.
fn duplicate_methods(file: &FileView) -> Vec<Finding> {
    let mut findings = Vec::new();
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |body, ancestors| {
        let Some(owner) = owner_of(ancestors, body) else {
            return;
        };
        // By name and parameter types, varargs read as arrays: each
        // declaration's name, with its parameter types as written.
        let mut seen: HashMap<(String, Vec<String>), Vec<Declared<'_>>> = HashMap::new();
        for member in &body.children {
            if !matches!(
                member.kind.as_str(),
                "method_declaration" | "constructor_declaration"
            ) {
                continue;
            }
            let Some(name) = member.child("name") else {
                continue;
            };
            let Some(written) = parameter_types(member) else {
                continue;
            };
            let key = written
                .iter()
                .map(|written| written.replace("...", "[]"))
                .collect();
            seen.entry((name.text.clone(), key)).or_default().push((
                name,
                written,
                member
                    .child("parameters")
                    .map_or(name.end, |parameters| parameters.end),
            ));
        }
        for declarations in seen
            .into_values()
            .filter(|declarations| declarations.len() > 1)
        {
            // From the name to the end of the parameters, as Eclipse marks it.
            for (name, written, end) in declarations {
                findings.push(Finding {
                    end: Some(end),
                    at: name.start,
                    message: format!(
                        "Duplicate method {}({}) in type {owner}",
                        name.text,
                        written.join(", ")
                    ),
                });
            }
        }
    });
    findings
}

/// A method's name, and its parameter types as written.
type Declared<'a> = (&'a Syn, Vec<String>, Position);

/// The parameter types of a method as written, `String...` for varargs:
/// `None` where one is not simple enough to compare as text.
pub(super) fn parameter_types(method: &Syn) -> Option<Vec<String>> {
    let parameters = method.child("parameters")?;
    let mut types = Vec::new();
    for parameter in &parameters.children {
        let written = match parameter.kind.as_str() {
            "formal_parameter" => {
                if parameter.child("dimensions").is_some() {
                    return None;
                }
                parameter.child("type")?.text.clone()
            }
            "spread_parameter" => {
                let declared = parameter.children.iter().find(|child| {
                    !matches!(
                        child.kind.as_str(),
                        "modifiers" | "..." | "variable_declarator"
                    )
                })?;
                format!("{}...", declared.text)
            }
            "receiver_parameter" => return None,
            _ => continue,
        };
        let written: String = written.chars().filter(|c| !c.is_whitespace()).collect();
        if written.contains(',')
            || written.trim_end_matches("...").contains('.')
            || written.contains('@')
        {
            return None;
        }
        types.push(written);
    }
    Some(types)
}

/// `this` in a static method, a static field's initializer or a static
/// block, lambdas inside them included; a class declared in between has
/// instances of its own. Those in methods, then those in initializers.
fn this_without_instance(file: &FileView) -> (Vec<Finding>, Vec<Finding>) {
    let mut in_methods = Vec::new();
    let mut in_initializers = Vec::new();
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        if node.kind != "this" {
            return;
        }
        let parent = ancestors.last();
        let qualified = parent.is_some_and(|parent| {
            parent.kind == "field_access" && node.field.as_deref() == Some("field")
        });
        let explicit_call =
            parent.is_some_and(|parent| parent.kind == "explicit_constructor_invocation");
        if qualified || explicit_call {
            return;
        }
        let finding = || Finding {
            end: Some(node.end),
            at: node.start,
            message: "Cannot use this in a static context".to_owned(),
        };
        match static_member(ancestors) {
            Some(StaticMember::Method) => in_methods.push(finding()),
            Some(StaticMember::Initializer) => in_initializers.push(finding()),
            None => {}
        }
    });
    (in_methods, in_initializers)
}

enum StaticMember {
    Method,
    /// A static field's initializer, or a static block.
    Initializer,
}

/// The static member the innermost class around a node runs it in.
fn static_member(ancestors: &[&Syn]) -> Option<StaticMember> {
    for node in ancestors.iter().rev() {
        match node.kind.as_str() {
            "method_declaration" => {
                return has_modifier(node, "static").then_some(StaticMember::Method);
            }
            "field_declaration" => {
                return has_modifier(node, "static").then_some(StaticMember::Initializer);
            }
            "static_initializer" => return Some(StaticMember::Initializer),
            kind if TYPE_BODIES.contains(&kind) => return None,
            "constructor_declaration" | "compact_constructor_declaration" => return None,
            _ => {}
        }
    }
    None
}

/// `if (false) { … }`: the branch a constant condition never takes.
fn dead_branches(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for statement in file.tree.walk() {
        if statement.kind != "if_statement" {
            continue;
        }
        let Some(condition) = statement.child("condition").and_then(constant) else {
            continue;
        };
        let dead = if condition {
            statement.child("alternative")
        } else {
            statement.child("consequence")
        };
        if let Some(dead) = dead {
            // jdtls turns the length of a branch that spans lines into a
            // column of its first line.
            let end = if dead.end.line > dead.start.line {
                let lines: Vec<&str> = file.text.split('\n').collect();
                let width = |line: u32| {
                    lines
                        .get(line as usize)
                        .map_or(0, |text| text.encode_utf16().count() as u32)
                };
                let mut length =
                    width(dead.start.line) - dead.start.column.min(width(dead.start.line)) + 1;
                for line in dead.start.line + 1..dead.end.line {
                    length += width(line) + 1;
                }
                length += dead.end.column;
                Position {
                    line: dead.start.line,
                    column: dead.start.column + length,
                }
            } else {
                dead.end
            };
            reports.push(unnecessary(dead.start, end, "Dead code".to_owned()));
        }
    }
    reports
}

/// The value of a condition written with `true`, `false`, `!` and
/// parentheses alone.
fn constant(condition: &Syn) -> Option<bool> {
    match condition.kind.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        "parenthesized_expression" => {
            let inner = condition
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")"));
            let mut inner = inner.collect::<Vec<_>>();
            (inner.len() == 1)
                .then(|| constant(inner.remove(0)))
                .flatten()
        }
        "unary_expression" => {
            let operator = condition.child("operator")?;
            if operator.kind != "!" {
                return None;
            }
            constant(condition.child("operand")?).map(|value| !value)
        }
        _ => None,
    }
}

/// The private fields of a file nothing reads: their name is written
/// nowhere else, or only as the target of `name = …` or `this.name = …`
/// statements. A file that names Lombok, or a field or type that
/// suppresses warnings, is left alone: either may read them unseen.
fn unread_fields(file: &FileView) -> Vec<Report> {
    // What Lombok generates reads fields too (a getter, `toString`, the
    // null check of a `@NonNull` one): those reads are known only for the
    // annotations the tree has the members of.
    if file.text.contains("lombok") && !crate::parser::java::lombok::understood(&file.tree) {
        return Vec::new();
    }
    let read_by_lombok: Vec<Position> = crate::parser::java::lombok::uses(&file.tree)
        .into_iter()
        .filter(|used| used.access == crate::parser::java::lombok::Access::Read)
        .map(|used| used.field)
        .collect();
    // A private field is read only in the top-level type that declares it:
    // a name of another reads another variable, or one it cannot see.
    let mut read: HashSet<((u32, u32), &str)> = HashSet::new();
    let mut declared: Vec<(&Syn, String, (u32, u32))> = Vec::new();
    let top_level_of = |ancestors: &[&Syn]| {
        ancestors
            .get(1)
            .map_or((0, 0), |top| (top.start.line, top.start.column))
    };
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        if node.kind != "identifier" {
            return;
        }
        let parent = ancestors.last();
        let declares_field = parent.is_some_and(|declarator| {
            declarator.kind == "variable_declarator" && node.field.as_deref() == Some("name")
        }) && ancestors
            .iter()
            .rev()
            .nth(1)
            .is_some_and(|field| field.kind == "field_declaration");
        if declares_field {
            let field = ancestors[ancestors.len() - 2];
            let owner = ancestors[..ancestors.len() - 2]
                .split_last()
                .and_then(|(body, outer)| owner_of(outer, body));
            let suppressed = ancestors.iter().any(|around| {
                around
                    .first("modifiers")
                    .is_some_and(|modifiers| modifiers.text.contains("SuppressWarnings"))
            });
            if let Some(owner) = owner.filter(|_| has_modifier(field, "private") && !suppressed) {
                declared.push((node, owner, top_level_of(ancestors)));
            }
            return;
        }
        if !only_written(node, ancestors) {
            read.insert((top_level_of(ancestors), node.text.as_str()));
        }
    });
    declared
        .into_iter()
        .filter(|(name, _, top)| {
            !read.contains(&(*top, name.text.as_str())) && !read_by_lombok.contains(&name.start)
        })
        .map(|(name, owner, _)| {
            unnecessary(
                name.start,
                name.end,
                format!("The value of the field {owner}.{} is not used", name.text),
            )
        })
        .collect()
}

/// `name = …;` or `this.name = …;`: the name is written, not read.
fn only_written(name: &Syn, ancestors: &[&Syn]) -> bool {
    let mut target = name;
    let mut above = ancestors.iter().rev();
    let mut parent = above.next();
    if let Some(access) = parent.filter(|access| access.kind == "field_access") {
        let on_this = access
            .child("object")
            .is_some_and(|object| object.kind == "this");
        if !on_this || name.field.as_deref() != Some("field") {
            return false;
        }
        target = access;
        parent = above.next();
    }
    let Some(assignment) = parent.filter(|assignment| assignment.kind == "assignment_expression")
    else {
        return false;
    };
    let assigned = assignment
        .child("left")
        .is_some_and(|left| std::ptr::eq(left, target));
    let plain = assignment
        .child("operator")
        .is_some_and(|operator| operator.kind == "=");
    let statement = above
        .next()
        .is_some_and(|statement| statement.kind == "expression_statement");
    assigned && plain && statement
}

/// The imports nothing in the file names, and every repeat of an import.
/// A name mentioned in a comment counts as used: a Javadoc `{@link}` is.
/// An on-demand import (`java.util.*`) is not checked, nor an import of
/// the file's own package.
fn unused_imports(
    file: &FileView,
    has_errors: bool,
    package_types: &dyn Fn(&str) -> Option<HashSet<String>>,
) -> Vec<Report> {
    let declarations: Vec<&Syn> = file.tree.all("import_declaration").collect();
    let written = imports(file);
    let package = file
        .tree
        .first("package_declaration")
        .and_then(|package| {
            package
                .children
                .iter()
                .find(|child| matches!(child.kind.as_str(), "scoped_identifier" | "identifier"))
        })
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let mentioned = mentioned_names(file);
    let mut seen = HashSet::new();
    let mut reports = Vec::new();
    for (declaration, import) in declarations.into_iter().zip(written) {
        let Some(name) = declaration
            .children
            .iter()
            .find(|child| matches!(child.kind.as_str(), "scoped_identifier" | "identifier"))
        else {
            continue;
        };
        if import.wildcard {
            // An import of a package's types is used when the file names one
            // of them. Static ones, and packages whose types are not all
            // known, are left alone.
            let unused = !has_errors
                && !import.is_static
                && package_types(&import.name).is_some_and(|types| {
                    !types.iter().any(|name| mentioned.contains(name.as_str()))
                });
            if unused {
                reports.push(unnecessary(
                    name.start,
                    name.end,
                    format!("The import {} is never used", import.name),
                ));
            }
            continue;
        }
        let repeated = !seen.insert((import.name.clone(), import.is_static));
        let unused = !has_errors
            && !mentioned.contains(import.last_segment())
            && (import.is_static || import.qualifier() != package);
        if repeated || unused {
            // On the whole imported name, as Eclipse marks it.
            reports.push(unnecessary(
                name.start,
                name.end,
                format!("The import {} is never used", import.name),
            ));
        }
    }
    reports
}

/// Every name the file writes outside its package and import
/// declarations, and every word of its comments.
fn mentioned_names(file: &FileView) -> HashSet<&str> {
    let mut names = HashSet::new();
    for node in &file.tree.children {
        if matches!(
            node.kind.as_str(),
            "package_declaration" | "import_declaration"
        ) {
            continue;
        }
        for inner in node.walk() {
            match inner.kind.as_str() {
                "identifier" | "type_identifier" => {
                    names.insert(inner.text.as_str());
                }
                "line_comment" | "block_comment" => {
                    names.extend(inner.text.split(|c: char| !is_identifier_part(c)));
                }
                _ => {}
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn member_of_deprecated_type_has_code() {
        let message = "The enclosing type Old is deprecated, perhaps this member should be marked as deprecated, too?";
        assert_eq!(problem_id(message), Some(16_778_649));
    }
}
