//! Calls the compiler rejects for what they name or pass: a name nothing
//! declares, a parameter nothing is passed for. Each is reported only
//! where every declaration the call could mean is known and none fits, so
//! a gap in what is read is a missing report, never a false one.

use super::*;

/// What is wrong with a call.
pub enum CallProblem {
    /// `receiver.name(…)` where `name` is declared nowhere. `receiver` is
    /// the header of what the call is on, `val children: List<Node>`.
    UnresolvedOn { receiver: String },
    /// An implicit `it` in the lambda of a call that is unresolved.
    UnresolvedIt,
    /// A parameter the call passes nothing for.
    MissingParameter { name: String },
}

pub struct ReportedCall {
    pub at: Position,
    pub end: Position,
    pub name: String,
    pub problem: CallProblem,
}

impl Snapshot {
    /// The problems of the calls in `file`.
    pub fn call_problems(&self, file: &FileView) -> Vec<ReportedCall> {
        let mut reported = Vec::new();
        for call in file.tree.walk() {
            if call.kind != "method_invocation" {
                continue;
            }
            let Some(name) = call.child("name") else {
                continue;
            };
            match self.invoked(call, file) {
                Some(callee) => {
                    for missing in self.unpassed_parameters(call, &callee, file) {
                        reported.push(ReportedCall {
                            at: name.start,
                            end: name.end,
                            name: name.text.clone(),
                            problem: CallProblem::MissingParameter { name: missing },
                        });
                    }
                }
                None => {
                    if let Some(receiver) = self.unresolved_on(call, name, file) {
                        reported.push(ReportedCall {
                            at: name.start,
                            end: name.end,
                            name: name.text.clone(),
                            problem: CallProblem::UnresolvedOn { receiver },
                        });
                        for lambda in call.all("annotated_lambda") {
                            for node in lambda.walk() {
                                if node.kind == "lambda_literal"
                                    && node.first("lambda_parameters").is_none()
                                {
                                    reported.extend(implicit_parameter_uses(node));
                                }
                            }
                        }
                    }
                }
            }
        }
        reported
    }

    /// The header of the receiver of `call` when `name` is nowhere: not a
    /// member of the receiver or of anything it extends, not an extension,
    /// not a function, property or type of the workspace or the libraries.
    fn unresolved_on(&self, call: &Syn, name: &Syn, file: &FileView) -> Option<String> {
        let object = call.child("object")?;
        let at = match object.kind.as_str() {
            "identifier" => object,
            "field_access" => object.child("field")?,
            _ => return None,
        };
        let receiver = self.type_of_expression(object, file)?;
        if receiver.dimensions > 0 || receiver.wildcard.is_some() {
            return None;
        }
        let owner = self.members_holder(&receiver, file, object.start)?;
        if !is_type_declaration(owner.node) || !self.family_is_known(&owner) {
            return None;
        }
        if self.declared_anywhere(&name.text, file) {
            return None;
        }
        let declaration = self.declaration_at(&file.uri, at.start)?;
        let header = self.hover_at(&file.uri, at.start)?.signature;
        let declared = header
            .lines()
            .next()?
            .split_once(&format!("{}: ", at.text))?
            .1
            .trim();
        let base = declared.split('<').next()?.rsplit('.').next()?;
        let named = receiver.name.rsplit('.').next()?;
        // Only a type the declaration writes is the one the receiver has: a
        // type it is inferred as may be another of the same name.
        let written = format!("{}: {declared}", at.text);
        let squeezed = |text: &str| text.split_whitespace().collect::<String>();
        let plain = !declared.contains(['?', '!', '(', '&'])
            && !declared.contains(" = ")
            && squeezed(&declaration.node.text).contains(&squeezed(&written));
        (plain && base == named).then(|| header.lines().next().unwrap_or_default().to_owned())
    }

    /// Whether every supertype a type of the family names is read.
    fn family_is_known(&self, owner: &Found<'_>) -> bool {
        let family = self.with_supertypes(owner);
        family.iter().all(|member| {
            let mut written = Vec::new();
            for list in member.node.children.iter().filter(|child| {
                matches!(
                    child.kind.as_str(),
                    "superclass" | "super_interfaces" | "extends_interfaces"
                )
            }) {
                supertype_names(list, &mut written);
            }
            written
                .iter()
                .all(|name| family.iter().any(|known| &known.name.text == name))
        })
    }

    /// Whether a function, a property, a parameter or a type called `name`
    /// is declared in the workspace or by a library's functions.
    fn declared_anywhere(&self, name: &str, from: &FileView) -> bool {
        let named = |node: &Syn| {
            node.child("name")
                .is_some_and(|declared| declared.text == name)
                || node
                    .first("identifier")
                    .is_some_and(|declared| declared.text == name)
        };
        let in_files = self.every_file().any(|file| {
            file.language == from.language
                && file.text.contains(name)
                && file.tree.walk().into_iter().any(|node| {
                    matches!(
                        node.kind.as_str(),
                        "method_declaration"
                            | "variable_declarator"
                            | "formal_parameter"
                            | "spread_parameter"
                            | "class_declaration"
                            | "interface_declaration"
                            | "enum_declaration"
                            | "record_declaration"
                            | "annotation_type_declaration"
                            | "enum_constant"
                            | "type_alias"
                    ) && named(node)
                })
        });
        if in_files {
            return true;
        }
        let Some(libraries) = &self.libraries else {
            return false;
        };
        let dotted = format!(".{name}");
        !libraries.declaring_function(name).is_empty()
            || !libraries.declaring(name).is_empty()
            || libraries
                .functions_starting("")
                .iter()
                .any(|(key, _)| key == name || key.ends_with(&dotted))
    }

    /// The names of the parameters `call` passes nothing for, where `callee`
    /// is the one declaration the call could mean.
    fn unpassed_parameters(&self, call: &Syn, callee: &Found<'_>, file: &FileView) -> Vec<String> {
        if callee.file.language != file.language {
            return Vec::new();
        }
        let constructor = is_type_declaration(callee.node);
        if callee.node.kind != "method_declaration" && !constructor {
            return Vec::new();
        }
        if !self.only_declaration_named(callee, file) {
            return Vec::new();
        }
        let Some(arguments) = call.child("arguments") else {
            return Vec::new();
        };
        let mut passed = 0;
        for argument in arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
        {
            if argument.kind == "named_argument" || argument.text.trim_start().starts_with('*') {
                return Vec::new();
            }
            passed += 1;
        }
        passed += call.all("annotated_lambda").count();
        let Some(parameters) = callee.node.child("parameters") else {
            return Vec::new();
        };
        let mut wanted: Vec<(String, bool)> = Vec::new();
        let children = &parameters.children;
        for (index, parameter) in children.iter().enumerate() {
            if !matches!(
                parameter.kind.as_str(),
                "formal_parameter" | "spread_parameter"
            ) {
                continue;
            }
            let Some(name) = parameter.child("name") else {
                return Vec::new();
            };
            let optional = parameter.kind == "spread_parameter"
                || parameter.text.contains("vararg")
                || parameter.first("=").is_some()
                || children.get(index + 1).is_some_and(|next| next.kind == "=");
            wanted.push((name.text.clone(), optional));
        }
        if passed >= wanted.len() {
            return Vec::new();
        }
        // Positional arguments fill the parameters from the first.
        wanted
            .into_iter()
            .skip(passed)
            .filter(|(_, optional)| !optional)
            .map(|(name, _)| name)
            .collect()
    }

    /// Whether `callee` is the only function or constructor of its name in
    /// the workspace and the libraries: any other could be the one the call
    /// means, where what picks between them is not read.
    fn only_declaration_named(&self, callee: &Found<'_>, from: &FileView) -> bool {
        let name = callee.name.text.as_str();
        let constructor = is_type_declaration(callee.node);
        if constructor
            && (callee.node.text.contains("constructor") || self.type_named(name, from).is_none())
        {
            return false;
        }
        let mut declarations = 0;
        for file in self.every_file() {
            if file.language != from.language || !file.text.contains(name) {
                continue;
            }
            declarations += file
                .tree
                .walk()
                .into_iter()
                .filter(|node| {
                    (node.kind == "method_declaration" || is_type_declaration(node))
                        && node.child("name").is_some_and(|named| named.text == name)
                })
                .count();
        }
        if declarations != 1 {
            return false;
        }
        let Some(libraries) = &self.libraries else {
            return true;
        };
        let dotted = format!(".{name}");
        libraries.declaring_function(name).is_empty()
            && libraries.declaring(name).is_empty()
            && !libraries
                .functions_starting("")
                .iter()
                .any(|(key, _)| key == name || key.ends_with(&dotted))
    }
}

/// The names of the types a list of supertypes writes: `Comparable` of
/// `Comparable<T>`, `Entry` of `Map.Entry<K, V>`.
fn supertype_names(list: &Syn, names: &mut Vec<String>) {
    for child in &list.children {
        match child.kind.as_str() {
            "type_identifier" => names.push(child.text.clone()),
            "generic_type" => {
                if let Some(named) = child.first("type_identifier") {
                    names.push(named.text.clone());
                } else if let Some(scoped) = child.first("scoped_type_identifier") {
                    names.extend(scoped.text.rsplit('.').next().map(str::to_owned));
                }
            }
            "scoped_type_identifier" => {
                names.extend(child.text.rsplit('.').next().map(str::to_owned));
            }
            "interface_type_list" | "type_list" | "superclass" => supertype_names(child, names),
            _ => {}
        }
    }
}

/// Every `it` the lambda reads, outside the lambdas inside it.
fn implicit_parameter_uses(lambda: &Syn) -> Vec<ReportedCall> {
    let mut found = Vec::new();
    let mut pending: Vec<&Syn> = lambda.children.iter().collect();
    while let Some(node) = pending.pop() {
        if node.kind == "lambda_literal" {
            continue;
        }
        if node.kind == "identifier" && node.text == "it" {
            found.push(ReportedCall {
                at: node.start,
                end: node.end,
                name: "it".to_owned(),
                problem: CallProblem::UnresolvedIt,
            });
        }
        pending.extend(node.children.iter());
    }
    found.sort_by_key(|reported| reported.at);
    found
}
