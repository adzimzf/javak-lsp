//! jdtls's code templates, offered beside the names: the statements it
//! writes for a key (`sysout`, `foreach`, `ifnull`), the members of a
//! type's body (`main`, `ctor`) and the types a file or a body declares
//! (`class`, `interface`, `enum`, `record`), and the postfix templates of
//! an expression (`a.var`, `a.not`).
//!
//! Each is a snippet item with jdtls's description as its label's
//! description and its detail, written as jdtls writes it. They rank after
//! every other offer.

use super::java::{Context, starts_with};
use super::naming::{camel_case_of_constant, suggested_name};
use super::{ItemKind, Offer, OfferKind, Shown};
use crate::feature::semantic::{Type, is_type_declaration, types_of};
use crate::parser::{Position, Syn};

/// Where templates rank: before keywords, as jdtls lists them.
const TEMPLATE: &str = "8";

/// A statement template: its key, its description and its body. In a
/// body, `{condition}` is the condition a boolean template asks for, and
/// `{value}` the value a null check or a `switch` reads.
struct Statement {
    key: &'static str,
    description: &'static str,
    body: &'static str,
}

const SELECTED: &str = "$TM_SELECTED_TEXT";

/// The statement templates in the order jdtls lists them, `soutm`,
/// `systrace`, `foreach`, `iter` and `fori` (which read the code around
/// them) aside.
const STATEMENTS: &[Statement] = &[
    Statement {
        key: "sysout",
        description: "print to standard out",
        body: "System.out.println(${0});",
    },
    Statement {
        key: "syserr",
        description: "print to standard err",
        body: "System.err.println(${0});",
    },
    Statement {
        key: "systrace",
        description: "",
        body: "",
    },
    Statement {
        key: "foreach",
        description: "",
        body: "",
    },
    Statement {
        key: "fori",
        description: "",
        body: "",
    },
    Statement {
        key: "while",
        description: "while statement",
        body: "while (${1:{condition}}) {\n\t$TM_SELECTED_TEXT${0}\n}",
    },
    Statement {
        key: "dowhile",
        description: "do-while statement",
        body: "do {\n\t$TM_SELECTED_TEXT${0}\n} while (${1:{condition}});",
    },
    Statement {
        key: "if",
        description: "if statement",
        body: "if (${1:{condition}}) {\n\t$TM_SELECTED_TEXT${0}\n}",
    },
    Statement {
        key: "ifelse",
        description: "if-else statement",
        body: "if (${1:{condition}}) {\n\t${2}\n} else {\n\t${0}\n}",
    },
    Statement {
        key: "ifnull",
        description: "if statement checking for null",
        body: "if (${1:{value}} == null) {\n\t$TM_SELECTED_TEXT${0}\n}",
    },
    Statement {
        key: "ifnotnull",
        description: "if statement checking for not null",
        body: "if (${1:{value}} != null) {\n\t$TM_SELECTED_TEXT${0}\n}",
    },
    Statement {
        key: "switch",
        description: "switch statement",
        body: "switch (${1:{value}}) {\n\tcase ${2:value}:\n\t\t${0}\n\t\tbreak;\n\n\tdefault:\n\t\tbreak;\n}",
    },
    Statement {
        key: "try_catch",
        description: "try/catch block",
        body: "try {\n\t$TM_SELECTED_TEXT${1}\n} catch (${2:Exception} ${3:e}) {\n\t${0}// TODO: handle exception\n}",
    },
    Statement {
        key: "try_resources",
        description: "try/catch block with resources",
        body: "try (${1}) {\n\t$TM_SELECTED_TEXT${2}\n} catch (${3:Exception} ${4:e}) {\n\t${0}// TODO: handle exception\n}",
    },
    Statement {
        key: "sout",
        description: "print to standard out",
        body: "System.out.println(${0});",
    },
    Statement {
        key: "serr",
        description: "print to standard err",
        body: "System.err.println(${0});",
    },
    Statement {
        key: "soutm",
        description: "",
        body: "",
    },
    Statement {
        key: "iter",
        description: "",
        body: "",
    },
    Statement {
        key: "System.out.println()",
        description: "print to standard out",
        body: "System.out.println(${0});",
    },
    Statement {
        key: "System.err.println()",
        description: "print to standard err",
        body: "System.err.println(${0});",
    },
    Statement {
        key: "new",
        description: "create new object",
        body: "${1:Object} ${2:foo} = new ${1}(${3});\n${0}",
    },
];

/// The templates a statement may start with, in jdtls's order, whether a
/// key is begun or not.
pub(super) fn statements(context: &Context<'_>) -> Vec<Offer> {
    // Only a method's or a constructor's body takes them: an initializer's
    // is no method for jdtls's snippet context.
    if in_an_initializer(&context.path) {
        return Vec::new();
    }
    // A key typed whole has jdtls write its own short placeholders (`con`,
    // and `obj` for the null check typed); otherwise it writes the
    // template's, the value read being the nearest variable.
    let exact = STATEMENTS
        .iter()
        .any(|template| template.key == context.prefix);
    let condition = if exact {
        "con".to_owned()
    } else {
        super::java::boolean_in_scope(context).unwrap_or_else(|| "condition".to_owned())
    };
    // A `switch` reads any variable, a null check one of a reference type.
    let nearest = nearest_variable(context, true);
    let nearest_reference = nearest_variable(context, true);
    let value = |key: &str| -> String {
        if exact && key == context.prefix && matches!(key, "ifnull" | "ifnotnull") {
            return "obj".to_owned();
        }
        if key == "switch" {
            return nearest.clone().unwrap_or_else(|| "key".to_owned());
        }
        nearest_reference
            .clone()
            .unwrap_or_else(|| "name".to_owned())
    };
    // In a static initializer jdtls offers no `System.out.println()` form.
    let in_initializer = context
        .path
        .iter()
        .any(|node| node.kind == "static_initializer");
    let method = enclosing_method(context);
    // `foreach`, `iter` and `fori` go over the nearest array or Iterable.
    let iterated = iterable_in_scope(context);
    let (element, name, iterable) = iterated.as_ref().map_or(
        (
            "iterable_type".to_owned(),
            "iterable_element".to_owned(),
            "iterable".to_owned(),
        ),
        |(element, name)| (element.clone(), decapitalized(element), name.clone()),
    );
    let foreach = format!(
        "for (${{1:{element}}} ${{2:{name}}} : ${{3:{iterable}}}) {{\n\t{SELECTED}${{0}}\n}}"
    );
    let array = iterated.map_or("array".to_owned(), |(_, name)| name);
    let fori = format!(
        "for (${{1:int}} ${{2:i}} = ${{3:0}}; ${{2:i}} < ${{4:{array}.length}}; ${{2:i}}++) {{\n\t{SELECTED}${{0}}\n}}"
    );
    let mut offers = Vec::new();
    for template in STATEMENTS {
        if in_initializer && template.key.starts_with("System.") {
            continue;
        }
        let (description, body) = match template.key {
            // `soutm` and `systrace`: the method being written, by name.
            "soutm" | "systrace" => match &method {
                Some(method) => (
                    "print current method to standard out",
                    format!("System.out.println(\"{method}\");"),
                ),
                None => continue,
            },
            "foreach" | "iter" => ("iterate over an array or Iterable", foreach.clone()),
            "fori" => ("iterate over array", fori.clone()),
            key => (
                template.description,
                template
                    .body
                    .replace("{condition}", &condition)
                    .replace("{value}", &value(key)),
            ),
        };
        offers.push(template_offer(template.key, Some(description), body, None));
    }
    offers.retain(|offer| contains(&offer.name, context.prefix));
    // Where what is typed begins `if`, `while`, `switch`, `new` or `class`, JDT ranks
    // every template as it ranks that keyword, in their order; otherwise
    // it leaves them unranked, after the rest.
    let keyword = ["if", "while", "switch", "new", "class"]
        .into_iter()
        .find(|keyword| !context.prefix.is_empty() && keyword.starts_with(context.prefix));
    if let Some(keyword) = keyword {
        for offer in &mut offers {
            offer.relevance =
                Some(super::relevance::BASE + super::relevance::case(keyword, context.prefix));
            // Where offers are ordered by rank: before the keywords.
            offer.rank = format!("{}!{}", super::java::KEYWORD_BEFORE_TYPES, offer.name);
        }
    }
    offers
}

/// The variable a template reads where it asks for a value: the nearest
/// local or parameter, else a field, as JDT's `var` resolves it. None
/// where a declaration follows the cursor, which jdtls reads as a type
/// being written.
fn nearest_variable(context: &Context<'_>, references_only: bool) -> Option<String> {
    let line = context
        .written
        .text
        .lines()
        .nth(context.name.start.line as usize)
        .unwrap_or_default();
    let after: String = line
        .chars()
        .skip(context.name.start.column as usize + context.prefix.chars().count())
        .collect();
    if super::starts_a_declaration(&after) {
        return None;
    }
    super::java::variables_in_scope(context, references_only)
        .into_iter()
        .next()
}

/// Whether a template's key holds what is typed, whatever the case: jdtls
/// finds a code template by any part of its key (`serr` finds `syserr`,
/// `while` finds `dowhile`), a type's template only by its start.
pub(super) fn contains(key: &str, typed: &str) -> bool {
    if matches!(key, "class" | "interface" | "enum" | "record") {
        // The first letter's case is as typed (`C` finds no `class`).
        return starts_with(key, typed) && key.chars().next() == typed.chars().next()
            || typed.is_empty();
    }
    key.to_lowercase().contains(&typed.to_lowercase())
}

/// The templates of a type's body: `main` (by its key and by what it
/// writes), `ctor` in a class, `method` in an interface, and the types a
/// body may declare.
pub(super) fn members(context: &Context<'_>) -> Vec<Offer> {
    let main = "public static void main(String[] args) {\n\t${0}\n}";
    // jdtls ranks these before the modifiers, but after one begun.
    let after_keywords = !context.prefix.is_empty();
    let declaration = context
        .path
        .iter()
        .rev()
        .find(|node| is_type_declaration(node))
        .copied();
    // A body left open is read with the parser's recovery, which may not
    // keep the declaration around the cursor: the text says what it is.
    let text = context.written.text.as_str();
    let unclosed = text.matches('{').count() > text.matches('}').count();
    let before = text
        .lines()
        .take(context.name.start.line as usize + 1)
        .collect::<Vec<_>>()
        .join("\n");
    let written_kind = before
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .rfind(|word| matches!(*word, "class" | "interface" | "enum" | "record"));
    let kind = match declaration {
        Some(declaration) if !unclosed => match declaration.kind.as_str() {
            "interface_declaration" => "interface",
            "record_declaration" => "record",
            "enum_declaration" => "enum",
            _ => "class",
        },
        _ => written_kind.unwrap_or("class"),
    };
    let class_name = declaration
        .and_then(|declaration| declaration.child("name"))
        .map(|name| name.text.clone())
        .or_else(|| {
            // The name written after the kind, where the body is open.
            let at = before.rfind(kind)?;
            before[at + kind.len()..]
                .split(|character: char| !character.is_alphanumeric() && character != '_')
                .find(|word| !word.is_empty())
                .map(str::to_owned)
        });
    // jdtls's code templates of a body, in its order.
    let mut code: Vec<Offer> = Vec::new();
    if kind == "interface" {
        code.push(template_offer(
            "method",
            Some("method"),
            "${1|public,private|} ${2:void} ${3:name}(${4});".to_owned(),
            None,
        ));
        code.push(template_offer(
            "static_method",
            Some("static method"),
            "${1|public,private|} static ${2:void} ${3:name}(${4}) {\n\t${0}\n}".to_owned(),
            None,
        ));
    } else {
        if let Some(class_name) = class_name.as_deref().filter(|_| kind != "enum") {
            code.push(template_offer(
                "ctor",
                Some("constructor"),
                format!("${{1|public,protected,private|}} {class_name}(${{2}}) {{\n\t${{3:super();}}${{0}}\n}}"),
                None,
            ));
        }
        code.push(template_offer(
            "method",
            Some("method"),
            "${1|public,protected,private|}${2| , static |}${3:void} ${4:name}(${5}) {\n\t${0}\n}"
                .to_owned(),
            None,
        ));
    }
    code.push(template_offer(
        "field",
        Some("field"),
        "${1|public,protected,private|} ${2:String} ${3:name};".to_owned(),
        None,
    ));
    code.push(template_offer(
        "main",
        Some("public static main method"),
        main.to_owned(),
        None,
    ));
    code.push(template_offer(
        "psvm",
        Some("public static main method"),
        main.to_owned(),
        None,
    ));
    code.push(Offer {
        alias: Some("main".to_owned()),
        ..template_offer(
            "public static void main(String[] args)",
            Some("public static main method"),
            main.to_owned(),
            None,
        )
    });
    code.push(template_offer(
        "new",
        Some("create new object"),
        "${1:Object} ${2:foo} = new ${1}(${3});\n${0}".to_owned(),
        None,
    ));
    code.retain(|offer| {
        contains(&offer.name, context.prefix)
            || offer
                .alias
                .as_deref()
                .is_some_and(|alias| starts_with(alias, context.prefix))
    });
    // With nothing typed, jdtls documents each by its place in a list that
    // lacks one of them (`field` in a class's body, `method` in an
    // interface's): from there on each has the next one's code, and the
    // last none.
    let missing = if !context.prefix.is_empty() {
        ""
    } else if kind == "interface" {
        "method"
    } else {
        "field"
    };
    let documented: Vec<Option<String>> = code
        .iter()
        .filter(|offer| offer.name != missing)
        .map(|offer| offer.shown.documentation.clone())
        .collect();
    for (index, offer) in code.iter_mut().enumerate() {
        offer.shown.documentation = documented.get(index).cloned().flatten();
    }
    let mut offers = code;
    offers.extend(types(
        context,
        &["class", "interface", "record", "enum"],
        true,
        false,
    ));
    if after_keywords {
        for offer in &mut offers {
            offer.rank = format!("9~{}", offer.name);
        }
    }
    // With nothing typed jdtls ranks them as a type would be; once a name is
    // begun, last of all.
    if !after_keywords {
        for offer in &mut offers {
            offer.relevance = Some(super::relevance::BASE + super::relevance::CASE);
        }
    }
    offers
}

/// The types a file may declare: each with its Javadoc, public.
pub(super) fn unit(context: &Context<'_>) -> Vec<Offer> {
    types(
        context,
        &["class", "interface", "enum", "record"],
        true,
        true,
    )
}

/// A class declared in a block: no Javadoc, no modifier; jdtls offers it
/// only where nothing but a comment or the block's end follows the cursor
/// on its line.
pub(super) fn local_class(context: &Context<'_>) -> Vec<Offer> {
    let line = context
        .written
        .text
        .lines()
        .nth(context.name.start.line as usize)
        .unwrap_or_default();
    let rest: String = line
        .chars()
        .skip(context.name.start.column as usize + context.prefix.chars().count())
        .collect();
    let code = rest.split("//").next().unwrap_or_default();
    if !code.trim().trim_start_matches(['}', ';']).trim().is_empty() {
        return Vec::new();
    }
    // Not inside parentheses left open (`if (c|`): a class is no condition.
    let before: String = line
        .chars()
        .take(context.name.start.column as usize)
        .collect();
    if before.matches('(').count() > before.matches(')').count() {
        return Vec::new();
    }
    let mut offers = plain_class(context);
    // Where what is typed begins `class`, JDT ranks the template as it ranks
    // that keyword.
    if !context.prefix.is_empty() && "class".starts_with(context.prefix) {
        for offer in &mut offers {
            offer.relevance = Some(
                super::relevance::BASE + super::relevance::case("class", context.prefix),
            );
        }
    }
    offers
}

/// The class template without Javadoc or modifier, wherever it is asked
/// for (jdtls offers it in an annotation's value too).
pub(super) fn plain_class(context: &Context<'_>) -> Vec<Offer> {
    types(context, &["class"], false, false)
}

/// The type templates `kinds`, named `Inner` and the file's name (`_1`
/// after it where a type is called that already).
fn types(context: &Context<'_>, kinds: &[&str], documented: bool, at_the_top: bool) -> Vec<Offer> {
    let stem = context
        .written
        .uri
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .and_then(|file| file.strip_suffix(".java"))
        .unwrap_or("Type")
        .to_owned();
    let declared: Vec<&str> = types_of(context.written)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    // The file's first type is named after the file, and not asked for.
    let name = if declared.is_empty() {
        stem
    } else {
        let mut name = format!("Inner{stem}");
        if declared.contains(&name.as_str()) {
            name.push_str("_1");
        }
        format!("${{1:{name}}}")
    };
    // After a modifier the declaration goes on: no comment, no `public`.
    let documented = documented && !(at_the_top && super::java::after_a_type_modifier(context));
    kinds
        .iter()
        .map(|kind| {
            let body = if *kind == "record" {
                format!("{kind} {name}(${{0}}) {{\n}}")
            } else {
                format!("{kind} {name} {{\n\n\t${{0}}\n}}")
            };
            let text = if documented {
                format!("/**\n * {name}\n */\npublic {body}")
            } else {
                body
            };
            let mut offer = template_offer(kind, None, text, None);
            offer.shown.listed_whole = documented;
            offer
        })
        .collect()
}

/// A postfix template: its key, its description, what it writes of the
/// expression `{e}` and what the expression must be.
struct Postfix {
    key: &'static str,
    description: &'static str,
    body: &'static str,
    wants: Wants,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wants {
    Anything,
    Boolean,
    Reference,
    Text,
    Array,
    Iterable,
    Throwable,
}

const POSTFIX: &[Postfix] = &[
    Postfix {
        key: "assert",
        description: "Creates an assert statement",
        body: "assert {e};",
        wants: Wants::Boolean,
    },
    Postfix {
        key: "cast",
        description: "Casts the expression to a new type",
        body: "((${1}){e})${0}",
        wants: Wants::Anything,
    },
    Postfix {
        key: "else",
        description: "Creates a negated if statement",
        body: "if (!{e}) {\n\t${0}\n}",
        wants: Wants::Boolean,
    },
    Postfix {
        key: "if",
        description: "Creates a if statement",
        body: "if ({e}) {\n\t${0}\n}",
        wants: Wants::Boolean,
    },
    Postfix {
        key: "not",
        description: "Negates the expression",
        body: "!{e}",
        wants: Wants::Boolean,
    },
    Postfix {
        key: "while",
        description: "Creates a while loop",
        body: "while ({e}) {\n\t${0}\n}",
        wants: Wants::Boolean,
    },
    Postfix {
        key: "nnull",
        description: "Creates an if statement and checks if the expression does not resolve to null",
        body: "if ({e} != null) {\n\t${0}\n}",
        wants: Wants::Reference,
    },
    Postfix {
        key: "null",
        description: "Creates an if statement which checks if expression resolves to null",
        body: "if ({e} == null) {\n\t${0}\n}",
        wants: Wants::Reference,
    },
    Postfix {
        key: "opt",
        description: "Creates an Optional.ofNullable(..) call",
        body: "Optional.ofNullable({e})",
        wants: Wants::Reference,
    },
    Postfix {
        key: "par",
        description: "Places the expression in parentheses",
        body: "({e})",
        wants: Wants::Anything,
    },
    Postfix {
        key: "format",
        description: "Sends the affected object to the String.format(..) method",
        body: "String.format({e}, ${0});",
        wants: Wants::Text,
    },
    Postfix {
        key: "sysout",
        description: "Sends the affected object to a System.out.println(..) call",
        body: "System.out.println({e});${0}",
        wants: Wants::Anything,
    },
    Postfix {
        key: "sysoutv",
        description: "Sends the affected object to a System.out.println(..) call",
        body: "System.out.println(\"{e} = \" + {e});${0}",
        wants: Wants::Anything,
    },
    Postfix {
        key: "sysouf",
        description: "Sends the affected object to a System.out.printf(..) call",
        body: "System.out.printf(\"\", {e});${0}",
        wants: Wants::Anything,
    },
    Postfix {
        key: "syserr",
        description: "Sends the affected object to a System.err.println(..) call",
        body: "System.err.println({e});${0}",
        wants: Wants::Anything,
    },
    Postfix {
        key: "throw",
        description: "Throws the given Exception",
        body: "throw {e};",
        wants: Wants::Throwable,
    },
    Postfix {
        key: "fori",
        description: "Creates a for statement which iterates over an array",
        body: "for (int ${1:{n}} = 0; ${1:{n}} < {e}.length; ${1:{n}}++) {\n\t${0}\n}",
        wants: Wants::Array,
    },
    Postfix {
        key: "forr",
        description: "Creates a for statement which iterates over an array in reverse order",
        body: "for (int ${1:{n}} = {e}.length - 1; ${1:{n}} >= 0; ${1:{n}}--) {\n\t${0}\n}",
        wants: Wants::Array,
    },
    Postfix {
        key: "for",
        description: "Creates a for statement",
        body: "for ({t} ${1:{n}} : {e}) {\n\t${0}\n}",
        wants: Wants::Iterable,
    },
    Postfix {
        key: "var",
        description: "Creates a new variable",
        body: "{v} ${1:{n}} = {e};${0}",
        wants: Wants::Anything,
    },
];

/// The call whose argument list holds `receiver.|(`, which jdtls reads as
/// the start of the expression a postfix template is written around:
/// `take(c.|(1))` is `take(c` over `take(c.`, not `c` over `c.`.
pub(super) struct EnclosingCall {
    /// Where the call's chain (`System.out.println`, `a.b().c`) starts.
    pub start: Position,
    /// The text from there up to the receiver's end.
    pub text: String,
    /// Whether a local of the receiver's name makes the variable `c2`:
    /// jdtls looks the name up for a call that starts a statement or a
    /// declaration's initializer in a plain body, and not in a body it
    /// recovers its parse of or for an assignment's value.
    pub names_taken: bool,
    /// Whether a value's fields are left out, where jdtls reads `name(` as
    /// a call of the receiver's: in a plain body that holds for an argument
    /// after the first and for an assignment's value.
    pub methods_only: bool,
}

/// The enclosing call of the receiver that starts at `receiver_start` when
/// `(` follows the member's name on the same line (`take(c.|(1))`), one call
/// deep: a call inside another one's arguments, a `new` expression, a
/// parenthesis that is no call's and a keyword's (`if (c.|(1))`) are none.
pub(super) fn enclosing_call(
    context: &Context<'_>,
    receiver_start: Position,
    recovered: bool,
) -> Option<EnclosingCall> {
    let text = &context.written.text;
    let end = super::java::offset_of(text, receiver_start)?;
    let line_start = text[..end].rfind('\n').map_or(0, |at| at + 1);
    let before = &text[line_start..end];
    // The unmatched `(` before the receiver.
    let mut depth = 0usize;
    let mut open = None;
    for (index, character) in before.char_indices().rev() {
        match character {
            ')' => depth += 1,
            '(' if depth == 0 => {
                open = Some(index);
                break;
            }
            '(' => depth -= 1,
            ';' | '{' | '}' => return None,
            _ => {}
        }
    }
    let open = open?;
    // The call's chain before it: names joined by dots, a call's own
    // arguments skipped (`a.b(x).c(`).
    let is_name = |character: char| character.is_alphanumeric() || matches!(character, '_' | '$');
    let mut start = open;
    let mut first = true;
    loop {
        let name_end = start;
        let mut at = name_end;
        while let Some(character) = before[..at].chars().next_back()
            && is_name(character)
        {
            at -= character.len_utf8();
        }
        if at == name_end {
            return None;
        }
        if first {
            let name = &before[at..name_end];
            if matches!(
                name,
                "if" | "while" | "for" | "switch" | "synchronized" | "catch" | "this" | "super"
            ) {
                return None;
            }
            first = false;
        }
        start = at;
        if before[..start].ends_with('.') {
            let mut dot = start - 1;
            if before[..dot].ends_with(')') {
                let mut nested = 0usize;
                let mut found = None;
                for (index, character) in before[..dot].char_indices().rev() {
                    match character {
                        ')' => nested += 1,
                        '(' => {
                            nested -= 1;
                            if nested == 0 {
                                found = Some(index);
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                dot = found?;
            }
            start = dot;
            // The name before the dot (or before the call's arguments).
            let before_dot = &before[..start];
            if before_dot.chars().next_back().is_some_and(is_name) {
                continue;
            }
            return None;
        }
        break;
    }
    // A call inside another one's arguments is no start of an expression,
    // and `new Type(c.|(1))` is no call.
    let ahead = before[..start].trim_end();
    if ahead.ends_with("new") && !ahead[..ahead.len() - 3].ends_with(is_name) {
        return None;
    }
    if ahead.ends_with('(') || ahead.ends_with(',') {
        return None;
    }
    let names_taken = !recovered && {
        match ahead.strip_suffix('=') {
            // `int z = id(c.|(1))` declares, `x = id(c.|(1))` assigns.
            Some(declared) => {
                let declared = declared.trim_end();
                let name_start = declared
                    .rfind(|character: char| !is_name(character))
                    .map_or(0, |at| at + 1);
                let type_end = declared[..name_start].trim_end();
                type_end.ends_with(|character: char| {
                    is_name(character) || matches!(character, '>' | ']')
                })
            }
            None => ahead.is_empty() || ahead.ends_with([';', '{', '}']),
        }
    };
    let later_argument = {
        let mut nested = 0usize;
        before[open + 1..].chars().any(|character| {
            match character {
                '(' => nested += 1,
                ')' => nested = nested.saturating_sub(1),
                ',' if nested == 0 => return true,
                _ => {}
            }
            false
        })
    };
    let assigns = ahead.strip_suffix('=').is_some() && !names_taken && !recovered;
    Some(EnclosingCall {
        methods_only: !recovered && (later_argument || assigns),
        start: Position {
            line: receiver_start.line,
            column: before[..start].encode_utf16().count() as u32,
        },
        text: before[start..].to_owned(),
        names_taken,
    })
}

/// What `postfix` writes its templates around: the expression's type, where
/// it begins, and how the surrounding code reads it.
pub(super) struct Around<'a> {
    pub written_type: Option<&'a Type>,
    pub from: Position,
    pub as_a_type: bool,
    pub initializes: Option<&'a str>,
    pub call: Option<&'a EnclosingCall>,
    pub untyped: bool,
    pub around: Option<(&'a str, &'a str)>,
}

/// The postfix templates of `receiver.key|`, the key begun or not: what
/// fits the expression's type, written over the expression and the key.
pub(super) fn postfix(context: &Context<'_>, receiver: &Syn, around_it: Around<'_>) -> Vec<Offer> {
    let Around {
        written_type,
        from,
        as_a_type,
        initializes,
        call,
        untyped,
        around,
    } = around_it;
    // `this.` and `super.` are no values a template is written around,
    // except `super.` written as a statement of its own, where jdtls
    // writes them around `super`.
    let statement_of_super = receiver.kind == "super"
        && context
            .path
            .iter()
            .rev()
            .nth(2)
            .is_some_and(|parent| parent.kind == "expression_statement");
    if context
        .path
        .iter()
        .any(|node| node.kind == "import_declaration")
        || (matches!(receiver.kind.as_str(), "this" | "super") && !statement_of_super)
    {
        return Vec::new();
    }
    // jdtls offers templates on a type's own name only while no key is
    // begun (`Pattern.|`, not `Pattern.c|`).
    if as_a_type && !context.prefix.is_empty() {
        return Vec::new();
    }
    // An unterminated field initializer (`valid = Pattern.|`) is the
    // assignment jdtls writes the template around.
    let assignment = initializes.map(|field| format!("{field} = {}", receiver.text.trim()));
    let written_expression = call.map(|call| format!("{}{}", call.text, receiver.text.trim()));
    let expression = around
        .map(|(expression, _)| expression)
        .or(assignment.as_deref())
        .or(written_expression.as_deref())
        .unwrap_or(receiver.text.trim());
    // Without any of those, parentheses around the value may be left out.
    let (from, expression) = (from == receiver.start && expression == receiver.text.trim())
        .then(|| super::parentheses::inside_parentheses(receiver))
        .flatten()
        .unwrap_or((from, expression));
    // A type's own name (`Suit.|`) is offered only what holds for any
    // expression, and is named as a variable of it would be.
    let name = if let Some((_, name)) = around {
        name.to_owned()
    } else if let Some(field) = initializes {
        // jdtls names the variable by the field's name, all lower case
        // (`xmlKeyValid` is `xmlkeyvalid`).
        // An annotation's pair has no variable to name: JDT's placeholder.
        if context
            .path
            .iter()
            .any(|node| node.kind == "element_value_pair")
        {
            "$missing$".to_owned()
        } else {
            variable_name_of_field(field)
        }
    } else if as_a_type {
        decapitalized(expression)
    } else {
        suggested_name(
            context,
            receiver,
            written_type,
            (in_call_argument(&context.path) && !call.is_some_and(|call| call.names_taken))
                || in_logical_parenthesis(&context.path)
                || in_condition(&context.path),
        )
    };
    let fits = |wants: Wants| -> bool {
        let Some(written) = written_type else {
            return wants == Wants::Anything || wants == Wants::Reference;
        };
        let simple = written.name.rsplit('.').next().unwrap_or(&written.name);
        match wants {
            Wants::Anything => true,
            Wants::Boolean => written.dimensions == 0 && matches!(simple, "boolean" | "Boolean"),
            Wants::Reference => written.dimensions > 0 || !simple.starts_with(char::is_lowercase),
            Wants::Text => names_a_string(context, written),
            Wants::Array => written.dimensions > 0,
            Wants::Iterable => {
                written.dimensions > 0
                    || matches!(
                        simple,
                        "Iterable"
                            | "Collection"
                            | "List"
                            | "Set"
                            | "ArrayList"
                            | "LinkedList"
                            | "HashSet"
                            | "TreeSet"
                            | "Queue"
                            | "Deque"
                    )
            }
            Wants::Throwable => {
                written.dimensions == 0
                    && (simple.ends_with("Exception")
                        || simple.ends_with("Error")
                        || simple == "Throwable")
            }
        }
    };
    let element = written_type
        .map(|written| {
            if written.dimensions > 0 {
                Type {
                    dimensions: written.dimensions - 1,
                    ..written.clone()
                }
                .written()
            } else {
                written
                    .arguments
                    .first()
                    .map_or("Object".to_owned(), Type::written)
            }
        })
        .unwrap_or_else(|| "Object".to_owned());
    // JDT writes the variable's type from its signature: no space after the
    // comma of its type arguments, nested ones too. The expression stays as written.
    let variable_type = written_type.map_or("Object".to_owned(), |written| {
        super::text::tight_type_arguments(&raw_variables_as_object(written).written())
    });
    POSTFIX
        .iter()
        .filter(|template| {
            (!(as_a_type || untyped) || matches!(template.key, "cast" | "par" | "var"))
                && fits(template.wants)
                && starts_with(template.key, context.prefix)
        })
        .map(|template| {
            let text = template
                .body
                .replace("{e}", expression)
                .replace("{n}", &name)
                .replace("{t}", &element)
                .replace("{v}", &variable_type);
            let mut offer = template_offer(template.key, Some(template.description), text, None);
            offer.shown.replaces = Some(from);
            offer.postfix = true;
            // `var` declares the variable with its type, which it imports.
            if template.body.contains("{v}")
                && let Some(written) = written_type
            {
                offer.shown.import = imports_of(context, &raw_variables_as_object(written));
                // jdtls's postfix templates add their import twice.
                offer.shown.import_twice = true;
            }
            offer
        })
        .collect()
}

/// Whether jdtls offers `format` on a value of `written`: the qualified
/// name of its type (of its element type, for an array) begins
/// `java.lang.String`, as `StringBuilder`'s and `StringBuffer`'s do.
fn names_a_string(context: &Context<'_>, written: &Type) -> bool {
    match context.snapshot.of_type(written, context.file) {
        Some(found) if is_type_declaration(found.node) => is_string_name(
            &context.snapshot.qualified_type_name(found.file, found.node),
        ),
        // No JDK to resolve against.
        _ => written.name == "String",
    }
}

fn is_string_name(qualified: &str) -> bool {
    qualified.starts_with("java.lang.String")
}

/// The imports writing `written` in the file needs: of the type and of
/// its type arguments, one a line.
fn imports_of(context: &Context<'_>, written: &Type) -> Option<String> {
    fn collect(context: &Context<'_>, written: &Type, imports: &mut Vec<String>) {
        if let Some(found) = context.snapshot.of_type(written, context.file)
            && is_type_declaration(found.node)
        {
            let qualified = context.snapshot.qualified_type_name(found.file, found.node);
            let described = super::shown::describe_type(
                context.snapshot,
                context.file,
                &qualified,
                context.name.start,
            )
            .and_then(|shown| shown.import);
            // jdtls-compat: a member type of the project, of this file or of
            // another file of its package, is imported too, as `import
            // com.demo.Connection.Request;`.
            let import = described.or_else(|| {
                let own = !found.file.library
                    && context
                        .snapshot
                        .package(found.file)
                        .and_then(|package| {
                            qualified
                                .strip_prefix(&format!("{package}."))
                                .map(str::to_owned)
                        })
                        .is_some_and(|within| within.contains('.'));
                let imported = crate::feature::semantic::imports(context.file)
                    .into_iter()
                    .any(|import| !import.is_static && import.name == qualified);
                (own && !imported).then(|| format!("import {qualified};\n"))
            });
            if let Some(import) = import
                && !imports.contains(&import)
            {
                imports.push(import);
            }
        }
        for argument in &written.arguments {
            collect(context, argument, imports);
        }
    }
    let mut imports = Vec::new();
    collect(context, written, &mut imports);
    (!imports.is_empty()).then(|| imports.concat())
}

/// Whether the completed expression is the argument of a call itself, not
/// an operand inside it (`take(o.|)` yes, `take(p == o.|)` no), with no
/// statement or declaration between it and the call. jdtls keeps the
/// receiver's name for the argument itself.
fn in_call_argument(path: &[&Syn]) -> bool {
    for (index, node) in path.iter().enumerate().rev() {
        match node.kind.as_str() {
            "argument_list" => {
                return path
                    .get(index + 1)
                    .is_some_and(|argument| !is_operation(argument));
            }
            "variable_declarator" | "block" | "class_body" => return false,
            kind if kind.ends_with("_statement") || kind.ends_with("_declaration") => {
                return false;
            }
            _ => {}
        }
    }
    false
}

/// An expression whose value is computed from its operands.
fn is_operation(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "binary_expression"
            | "unary_expression"
            | "parenthesized_expression"
            | "ternary_expression"
            | "instanceof_expression"
            | "cast_expression"
            | "assignment_expression"
            | "update_expression"
    )
}

/// Whether the completed expression stands in the condition of an `if`,
/// `while` or `do`, and jdtls keeps the receiver's name there: nested in
/// another body (`super::in_recovered_body`), and the value is first in the
/// condition (`if (o.| == null)`, `if (!(o.| == null && x))`) or the right
/// operand in an inner parenthesis (`if (!(p == o.|))`). Elsewhere in a
/// condition it is numbered (`if (p == o.|)`, `if (o.| == null)` not nested).
fn in_condition(path: &[&Syn]) -> bool {
    let mut condition = None;
    for (index, node) in path.iter().enumerate().rev() {
        match node.kind.as_str() {
            "parenthesized_expression"
                if index > 0
                    && matches!(
                        path[index - 1].kind.as_str(),
                        "if_statement" | "while_statement" | "do_statement"
                    ) =>
            {
                condition = Some(index);
                break;
            }
            "block" | "class_body" | "variable_declarator" => return false,
            _ => {}
        }
    }
    let Some(index) = condition else {
        return false;
    };
    let below = &path[index + 1..];
    super::in_recovered_body(&path[..index - 1])
        && (first_in_expression(below) || right_in_inner_parenthesis(below))
}

/// Whether the completed expression is in a parenthesis that is the right
/// operand of `&&` or `||`, in any statement (`boolean b = x && (p == o.|);`
/// keeps the name).
fn in_logical_parenthesis(path: &[&Syn]) -> bool {
    path.windows(2).any(|pair| {
        pair[0].kind == "binary_expression"
            && pair[0]
                .child("operator")
                .is_some_and(|operator| matches!(operator.kind.as_str(), "&&" | "||"))
            && pair[1].kind == "parenthesized_expression"
            && pair[1].field.as_deref() == Some("right")
    })
}

/// Whether the path's last node is the first thing of the expression: it
/// is reached only through left operands, the operand of `!` and parentheses.
fn first_in_expression(path: &[&Syn]) -> bool {
    for (index, node) in path.iter().enumerate() {
        let next = path.get(index + 1);
        match node.kind.as_str() {
            "binary_expression" => {
                if !next.is_some_and(|next| next.field.as_deref() == Some("left")) {
                    return false;
                }
            }
            "unary_expression" => {
                if !next.is_some_and(|next| next.field.as_deref() == Some("operand")) {
                    return false;
                }
            }
            "parenthesized_expression" => {}
            _ => return true,
        }
    }
    false
}

/// Whether the path goes through a parenthesis and then the right operand
/// of a binary operation inside it.
fn right_in_inner_parenthesis(path: &[&Syn]) -> bool {
    path.windows(3).any(|triple| {
        triple[0].kind == "parenthesized_expression"
            && triple[1].kind == "binary_expression"
            && triple[2].field.as_deref() == Some("right")
    })
}

/// `List<T>` with its unbound type variable as `Object`, as JDT infers
/// what nothing binds.
fn raw_variables_as_object(written: &Type) -> Type {
    let arguments = written
        .arguments
        .iter()
        .map(|argument| {
            if argument.name.len() == 1
                && argument.name.starts_with(char::is_uppercase)
                && argument.arguments.is_empty()
            {
                Type {
                    name: "Object".to_owned(),
                    ..argument.clone()
                }
            } else {
                raw_variables_as_object(argument)
            }
        })
        .collect();
    Type {
        arguments,
        ..written.clone()
    }
}

/// A template as an offer: a snippet, ranked after the other offers.
fn template_offer(
    key: &str,
    description: Option<&str>,
    text: String,
    documentation: Option<String>,
) -> Offer {
    Offer {
        name: key.to_owned(),
        rank: format!("{TEMPLATE}{key}"),
        kind: OfferKind::Keyword,
        shown: Shown {
            kind: Some(ItemKind::Snippet),
            description: description.map(str::to_owned),
            detail: description.map(str::to_owned),
            // jdtls documents a template with the code it writes.
            documentation: Some(format!(
                "```java\n{}\n```",
                documentation.unwrap_or_else(|| expanded(&text))
            )),
            insert: Some(text),
            snippet: true,
            no_import: true,
            ..Shown::default()
        },
        ..Offer::default()
    }
}

/// What a snippet writes once its placeholders keep their defaults.
fn expanded(snippet: &str) -> String {
    let mut out = String::new();
    let mut rest = snippet.replace(SELECTED, "");
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            break;
        };
        let inside = &after[..end];
        if let Some((_, default)) = inside.split_once(':') {
            out.push_str(default);
        } else if let Some((_, choices)) = inside.split_once('|') {
            out.push_str(choices.split([',', '|']).next().unwrap_or_default());
        }
        rest = after[end + 1..].to_owned();
    }
    out.push_str(&rest);
    out
}

/// `Type.method()` of the method the cursor is in.
fn enclosing_method(context: &Context<'_>) -> Option<String> {
    let method = context
        .path
        .iter()
        .rev()
        .find(|node| node.kind == "method_declaration")?;
    let owner = context
        .path
        .iter()
        .rev()
        .find(|node| is_type_declaration(node) && node.start <= method.start)?;
    Some(format!(
        "{}.{}()",
        owner.child("name")?.text,
        method.child("name")?.text
    ))
}

/// The nearest variable in scope that is an array or an `Iterable`, with
/// the type of its elements.
fn iterable_in_scope(context: &Context<'_>) -> Option<(String, String)> {
    let at = context.name.start;
    for name in context.snapshot.names_in_scope(context.file, at) {
        let Some(found) = context.snapshot.name_in_scope(&name, context.file, at) else {
            continue;
        };
        let Some(written) = context.snapshot.type_of_declaration(&found) else {
            continue;
        };
        if written.dimensions > 0 {
            return Some((
                Type {
                    dimensions: written.dimensions - 1,
                    ..written
                }
                .written(),
                name,
            ));
        }
        let iterable = matches!(
            written.name.as_str(),
            "Iterable" | "Collection" | "List" | "Set" | "ArrayList"
        );
        // A `List` the file does not import is no type jdtls can iterate.
        let iterable = iterable
            && context
                .snapshot
                .type_is_in_scope(&written.name, context.file);
        if iterable && let Some(element) = written.arguments.first() {
            return Some((element.written(), name));
        }
    }
    None
}

/// The variable named after a field: all lower case (`xmlKeyValid` is
/// `xmlkeyvalid`), but a constant (`NTH_AB`) is camel case without its
/// underscores (`nthAb`), as jdtls writes it.
fn variable_name_of_field(field: &str) -> String {
    if field.contains(char::is_lowercase) {
        return field.to_lowercase();
    }
    camel_case_of_constant(field)
}

pub(super) fn decapitalized(name: &str) -> String {
    let simple: String = name
        .chars()
        .take_while(|character| character.is_alphanumeric() || *character == '_')
        .collect();
    let mut characters = simple.chars();
    characters
        .next()
        .map(|first| first.to_lowercase().collect::<String>() + characters.as_str())
        .unwrap_or_default()
}

/// Whether the block the cursor is in is a class's initializer
/// (`static { | }`, `{ | }`), not a body of code a method owns.
fn in_an_initializer(path: &[&Syn]) -> bool {
    for (index, node) in path.iter().enumerate().rev() {
        match node.kind.as_str() {
            "static_initializer" => return true,
            "block" if index > 0 && path[index - 1].kind == "class_body" => return true,
            "method_declaration"
            | "constructor_declaration"
            | "lambda_expression"
            | "class_body" => return false,
            _ => {}
        }
    }
    false
}

/// Whether the cursor is in a block, where a statement may start.
pub(super) fn in_a_block(path: &[&Syn]) -> bool {
    path.iter()
        .any(|node| matches!(node.kind.as_str(), "block" | "constructor_body"))
}

#[cfg(test)]
mod tests {
    use super::{in_call_argument, in_condition, in_logical_parenthesis, is_string_name};
    use crate::language::Language;
    use crate::parser::{Syn, syntax};

    /// The path from the root to the last `o` in the tree: the receiver
    /// of `o.x()` in the method body.
    fn path_to_receiver<'a>(
        node: &'a Syn,
        path: &mut Vec<&'a Syn>,
        found: &mut Option<Vec<&'a Syn>>,
    ) {
        path.push(node);
        if node.kind == "identifier" && node.text == "o" {
            *found = Some(path.clone());
        }
        for child in &node.children {
            path_to_receiver(child, path, found);
        }
        path.pop();
    }

    /// Whether the receiver of `o.x()` in the statement keeps its name.
    fn kept(statement: &str) -> bool {
        let text = format!(
            "class A {{\n void a(Object o, Object p, boolean x, int d) {{\n {statement}\n }}\n}}\n"
        );
        let tree = syntax(Language::Java).tree(&text);
        let mut found = None;
        path_to_receiver(&tree, &mut Vec::new(), &mut found);
        let path = found.expect("the receiver");
        in_call_argument(&path) || in_logical_parenthesis(&path) || in_condition(&path)
    }

    #[test]
    fn a_name_is_kept_for_the_argument_of_a_call_itself() {
        assert!(kept("take(o.x());"));
        assert!(kept("Objects.equals(p, o.x());"));
        assert!(!kept("take(p == o.x());"));
    }

    #[test]
    fn a_name_is_kept_in_a_parenthesis_right_of_and_or_or_in_a_condition() {
        assert!(kept("if (d > 0 && (p == o.x())) { d--; }"));
        assert!(kept("if (d > 0 || (o.x() == p)) { d--; }"));
        assert!(!kept("if (d > 0 && p == o.x()) { d--; }"));
        assert!(kept("boolean b = d > 0 && (p == o.x());"));
        assert!(!kept("boolean b = (p == o.x());"));
    }

    #[test]
    fn a_name_is_kept_nested_when_the_value_is_first_in_the_condition() {
        assert!(kept("if (d > 1) { if (o.x() == null) { d--; } }"));
        assert!(kept("if (d > 1) { if (!(o.x() == null && x)) { d--; } }"));
        assert!(!kept("if (o.x() == null) { d--; }"));
        assert!(!kept("if (!(o.x() == null && x)) { d--; }"));
    }

    #[test]
    fn a_name_is_kept_nested_when_the_value_is_the_right_operand_of_an_inner_parenthesis() {
        assert!(kept("if (d > 1) { if (!(p == o.x())) { d--; } }"));
        assert!(!kept("if (!(p == o.x())) { d--; }"));
    }

    #[test]
    fn a_name_is_numbered_everywhere_else() {
        assert!(!kept("if (p == o.x()) { d--; }"));
        assert!(!kept("if (d > 1) { if (p == o.x()) { d--; } }"));
        assert!(!kept("if ((p == o.x())) { d--; }"));
        assert!(!kept("if (d > 0 && o.x() == null) { d--; }"));
        assert!(!kept("if (!o.x()) { d--; }"));
        assert!(!kept("while (p != o.x()) { d--; }"));
        assert!(!kept("do { d--; } while (p != o.x());"));
        assert!(!kept("boolean b = p == o.x();"));
    }

    #[test]
    fn format_is_offered_on_a_type_named_after_string() {
        assert!(is_string_name("java.lang.String"));
        assert!(is_string_name("java.lang.StringBuilder"));
        assert!(is_string_name("java.lang.StringBuffer"));
        assert!(is_string_name("java.lang.StringIndexOutOfBoundsException"));
        assert!(!is_string_name("java.lang.CharSequence"));
        assert!(!is_string_name("java.util.StringTokenizer"));
        assert!(!is_string_name("com.demo.String"));
    }
}
