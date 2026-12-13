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

/// What a function takes: each parameter, and whether a call may leave it out.
type Takes = Vec<(String, bool)>;

/// Where each word is written in the workspace's files of a language: read
/// once for all the calls of a file, so that a call is looked at closely
/// only where its name leaves something to report.
struct Words<'a> {
    files: Vec<&'a FileView>,
    /// The files a word is in and how often.
    at: HashMap<&'a str, Vec<(usize, u32)>>,
    library: std::cell::OnceCell<std::collections::HashSet<String>>,
    libraries: Option<Arc<Libraries>>,
    declarations: std::cell::RefCell<HashMap<String, Vec<Takes>>>,
}

impl<'a> Words<'a> {
    fn of(snapshot: &'a Snapshot, language: crate::language::Language) -> Self {
        let files: Vec<&FileView> = snapshot
            .every_file()
            .filter(|file| !file.library && file.language == language)
            .collect();
        let mut at: HashMap<&str, Vec<(usize, u32)>> = HashMap::new();
        for (index, file) in files.iter().enumerate() {
            let mut here: HashMap<&str, u32> = HashMap::new();
            for word in file
                .text
                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                .filter(|word| !word.is_empty())
            {
                *here.entry(word).or_default() += 1;
            }
            for (word, count) in here {
                at.entry(word).or_default().push((index, count));
            }
        }
        Self {
            files,
            at,
            library: std::cell::OnceCell::new(),
            libraries: snapshot.libraries.clone(),
            declarations: std::cell::RefCell::default(),
        }
    }

    /// How often the workspace writes `word`, and in how many files.
    fn written(&self, word: &str) -> (u32, usize) {
        self.at.get(word).map_or((0, 0), |places| {
            (places.iter().map(|(_, count)| count).sum(), places.len())
        })
    }

    /// The declarations of a function or a type called `name`, with what
    /// each takes.
    fn takes(&self, name: &str, here: &FileView) -> Vec<Takes> {
        if let Some(known) = self.declarations.borrow().get(name) {
            return known.clone();
        }
        let mut found = Vec::new();
        for (index, _) in self.at.get(name).into_iter().flatten() {
            let file = self.files[*index];
            // What a file declares at its top and in its types is seen from
            // every file; what a body declares only from the file itself.
            declared_named(&file.tree, name, file.uri == here.uri, &mut found);
        }
        self.declarations
            .borrow_mut()
            .insert(name.to_owned(), found.clone());
        found
    }

    /// Whether a library declares a function or a type called `name`.
    fn in_libraries(&self, name: &str) -> bool {
        let Some(libraries) = &self.libraries else {
            return false;
        };
        !libraries.declaring(name).is_empty()
            || !libraries.declaring_function(name).is_empty()
            || self
                .library
                .get_or_init(|| {
                    libraries
                        .functions_starting("")
                        .into_iter()
                        .filter_map(|(key, _)| key.rsplit('.').next().map(str::to_owned))
                        .collect()
                })
                .contains(name)
    }
}

/// The functions and types called `name` below `node`, those inside bodies
/// only where `bodies`.
fn declared_named(node: &Syn, name: &str, bodies: bool, found: &mut Vec<Takes>) {
    for child in &node.children {
        if !bodies && matches!(child.kind.as_str(), "block" | "lambda_literal") {
            continue;
        }
        if (child.kind == "method_declaration" || is_type_declaration(child))
            && child.child("name").is_some_and(|named| named.text == name)
        {
            found.push(wanted_parameters(child).unwrap_or_default());
        }
        declared_named(child, name, bodies, found);
    }
}

/// The parameters of a function or of a class's constructor, each with
/// whether a call may leave it out.
fn wanted_parameters(declaration: &Syn) -> Option<Takes> {
    let parameters = declaration.child("parameters")?;
    let children = &parameters.children;
    let mut wanted = Vec::new();
    for (index, parameter) in children.iter().enumerate() {
        if !matches!(
            parameter.kind.as_str(),
            "formal_parameter" | "spread_parameter"
        ) {
            continue;
        }
        let name = parameter.child("name")?;
        let optional = parameter.kind == "spread_parameter"
            || parameter.text.contains("vararg")
            || parameter.first("=").is_some()
            || children.get(index + 1).is_some_and(|next| next.kind == "=");
        wanted.push((name.text.clone(), optional));
    }
    Some(wanted)
}

/// How many arguments `call` passes by position, or `None` where one is
/// named or spread.
fn passed_by_position(call: &Syn) -> Option<usize> {
    let mut passed = call.all("annotated_lambda").count();
    if let Some(arguments) = call.child("arguments") {
        for argument in arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
        {
            if argument.kind == "named_argument" || argument.text.trim_start().starts_with('*') {
                return None;
            }
            passed += 1;
        }
    }
    Some(passed)
}

impl Snapshot {
    /// The problems of the calls in `file`.
    pub fn call_problems(&self, file: &FileView) -> Vec<ReportedCall> {
        let mut reported = Vec::new();
        let calls: Vec<&Syn> = file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "method_invocation")
            .collect();
        if calls.is_empty() {
            return reported;
        }
        let words = Words::of(self, file.language);
        for call in calls.iter().copied() {
            let Some(name) = call.child("name") else {
                continue;
            };
            let (written, _) = words.written(&name.text);
            // A name the workspace declares once, taking more than the call
            // passes: the one function the call could mean.
            let underfed = passed_by_position(call).is_some_and(|passed| {
                let takes = words.takes(&name.text, file);
                takes.len() == 1
                    && takes[0].len() > passed
                    && takes[0].iter().skip(passed).any(|(_, optional)| !optional)
            });
            if underfed {
                if !words.in_libraries(&name.text)
                    && let Some(callee) = self.invoked(call, file)
                {
                    for missing in self.unpassed_parameters(call, &callee, file) {
                        reported.push(ReportedCall {
                            at: name.start,
                            end: name.end,
                            name: name.text.clone(),
                            problem: CallProblem::MissingParameter { name: missing },
                        });
                    }
                }
                continue;
            }
            // A name written only by the calls of this file declares nothing.
            let here = calls
                .iter()
                .filter(|other| {
                    other
                        .child("name")
                        .is_some_and(|named| named.text == name.text)
                })
                .count() as u32;
            if call.child("object").is_none()
                || written != here
                || words.in_libraries(&name.text)
                || self.invoked(call, file).is_some()
            {
                continue;
            }
            if let Some(receiver) = self.unresolved_on(call, file) {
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
        reported
    }

    /// The header of the receiver of `call` when `name` is nowhere: not a
    /// member of the receiver or of anything it extends, not an extension,
    /// not a function, property or type of the workspace or the libraries.
    fn unresolved_on(&self, call: &Syn, file: &FileView) -> Option<String> {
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

    /// The names of the parameters `call` passes nothing for, where `callee`
    /// is the one declaration the call could mean.
    fn unpassed_parameters(&self, call: &Syn, callee: &Found<'_>, file: &FileView) -> Vec<String> {
        if callee.file.language != file.language || callee.file.library {
            return Vec::new();
        }
        let constructor = is_type_declaration(callee.node);
        if callee.node.kind != "method_declaration" && !constructor {
            return Vec::new();
        }
        if constructor
            && (callee.node.text.contains("constructor")
                || self.type_named(&callee.name.text, file).is_none())
        {
            return Vec::new();
        }
        let (Some(passed), Some(wanted)) =
            (passed_by_position(call), wanted_parameters(callee.node))
        else {
            return Vec::new();
        };
        // Positional arguments fill the parameters from the first.
        wanted
            .into_iter()
            .skip(passed)
            .filter(|(_, optional)| !optional)
            .map(|(name, _)| name)
            .collect()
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
