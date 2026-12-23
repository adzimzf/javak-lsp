//! Calls and constructors no overload takes, and deprecated constructors.

use super::*;

impl Snapshot {
    /// The type a method's parameter wants, with what the receiver binds.
    fn parameter_type(&self, method: &Found<'_>, parameter: &Syn) -> Option<Type> {
        let written = parameter.child("type").or_else(|| {
            parameter.children.iter().find(|child| {
                child.kind.ends_with("_type")
                    || child.kind == "type_identifier"
                    || child.kind == "generic_type"
            })
        })?;
        Some(substituted(type_of_node(written), &method.bindings))
    }

    /// How an argument is given.
    fn given(&self, argument: &Syn, file: &FileView) -> Option<Given> {
        match argument.kind.as_str() {
            "lambda_expression" => {
                let parameters = argument.child("parameters")?;
                let names: Vec<String> = match parameters.kind.as_str() {
                    "identifier" => vec![parameters.text.clone()],
                    "inferred_parameters" | "formal_parameters" => parameters
                        .children
                        .iter()
                        .filter(|child| {
                            matches!(child.kind.as_str(), "identifier" | "formal_parameter")
                        })
                        .map(|child| {
                            child
                                .child("name")
                                .map_or_else(|| child.text.clone(), |name| name.text.clone())
                        })
                        .collect(),
                    _ => return None,
                };
                if parameters.kind == "formal_parameters" {
                    return None;
                }
                let shown = names
                    .iter()
                    .map(|name| format!("<no type> {name}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(Given::Lambda(names.len(), format!("({shown}) -> {{}}")))
            }
            "method_reference" => {
                Some(Given::Reference(argument.text.split_whitespace().collect()))
            }
            _ => Some(Given::Typed(self.certain(argument, file)?)),
        }
    }

    /// The functional interface a type is and its one abstract method.
    fn functional<'a>(
        &'a self,
        written: &Type,
        file: &'a FileView,
    ) -> Option<(Found<'a>, Found<'a>)> {
        let interface = self.of_type(written, file)?;
        if interface.node.kind != "interface_declaration" {
            return None;
        }
        let abstract_methods: Vec<(&Syn, &Syn)> = members_of(interface.node)
            .into_iter()
            .filter(|(member, _)| {
                member.kind == "method_declaration"
                    && member.child("body").is_none()
                    && !member.first("modifiers").is_some_and(|modifiers| {
                        modifiers
                            .text
                            .split_whitespace()
                            .any(|word| matches!(word, "static" | "default" | "private"))
                    })
            })
            .collect();
        let [(method, name)] = abstract_methods[..] else {
            return None;
        };
        let bindings = interface.bindings.clone();
        Some((
            interface.clone(),
            Found {
                file: interface.file,
                node: method,
                name,
                bindings,
            },
        ))
    }

    /// Whether a method takes the arguments given: `strict` without
    /// boxing (the first phase), else with it; varargs where `spread`.
    fn applicable(
        &self,
        method: &Found<'_>,
        given: &[Given],
        file: &FileView,
        boxing: bool,
        spread: bool,
    ) -> Fit {
        let declared = parameters_of(method.node);
        let variable_arity = declared
            .last()
            .is_some_and(|last| last.kind == "spread_parameter");
        if spread && !variable_arity {
            return Some(false);
        }
        let fixed = if spread {
            declared.len() - 1
        } else {
            declared.len()
        };
        if spread && given.len() < fixed || !spread && given.len() != declared.len() {
            return Some(false);
        }
        let type_parameters = type_parameter_bounds(method.node);
        let mut unsure = false;
        for (index, argument) in given.iter().enumerate() {
            let parameter = declared[index.min(declared.len() - 1)];
            let mut wanted = self.parameter_type(method, parameter)?;
            if spread && index >= fixed {
                wanted.dimensions = wanted.dimensions.saturating_sub(1);
            } else if parameter.kind == "spread_parameter" {
                wanted.dimensions += 1;
            }
            let fit = match argument {
                Given::Typed(given) => {
                    // A type variable of the method takes what fits its bound.
                    let wanted = match type_parameters
                        .iter()
                        .find(|(name, _)| *name == wanted.name && wanted.dimensions == 0)
                    {
                        Some((_, bound)) => bound.clone().unwrap_or_else(|| named("Object")),
                        None => wanted,
                    };
                    if !boxing
                        && is_primitive(given) != is_primitive(&wanted)
                        && given.name != "null"
                    {
                        Some(false)
                    } else {
                        self.fits_between(given, &wanted, file, method.file)
                    }
                }
                Given::Lambda(count, _) => match self.functional(&wanted, file) {
                    Some((_, method)) => Some(parameters_of(method.node).len() == *count),
                    None => self
                        .of_type(&wanted, file)
                        .is_some_and(|found| found.node.kind == "class_declaration")
                        .then_some(false),
                },
                Given::Reference(_) => None,
            };
            match fit {
                Some(true) => {}
                Some(false) => return Some(false),
                None => unsure = true,
            }
        }
        if unsure { None } else { Some(true) }
    }

    /// Whether some of the candidates take the arguments, phase by phase as
    /// JLS 15.12.2 picks: `Ok` with the applicable ones of the first
    /// phase any are, `Err(())` where it cannot tell.
    fn applicable_ones<'a>(
        &self,
        candidates: &[Found<'a>],
        given: &[Given],
        file: &FileView,
    ) -> Result<Vec<Found<'a>>, ()> {
        for (boxing, spread) in [(false, false), (true, false), (true, true)] {
            let mut found = Vec::new();
            for candidate in candidates {
                match self.applicable(candidate, given, file, boxing, spread) {
                    Some(true) => found.push(candidate.clone()),
                    Some(false) => {}
                    None => return Err(()),
                }
            }
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    /// Whether `left` is more specific than `right` (JLS 15.12.2.5): each
    /// of its parameter types fits the other's.
    fn more_specific(&self, left: &Found<'_>, right: &Found<'_>, file: &FileView) -> Option<bool> {
        let (left_parameters, right_parameters) =
            (parameters_of(left.node), parameters_of(right.node));
        if left_parameters.len() != right_parameters.len() {
            return None;
        }
        for (mine, theirs) in left_parameters.iter().zip(&right_parameters) {
            let (mine, theirs) = (
                self.parameter_type(left, mine)?,
                self.parameter_type(right, theirs)?,
            );
            if !self.fits(&mine, &theirs, file)? {
                return Some(false);
            }
        }
        Some(true)
    }

    /// What a method's parameters are as a message writes them.
    pub(super) fn declared_parameters(method: &Found<'_>) -> String {
        parameters(method.node, &Bindings::new())
            .into_iter()
            .map(|parameter| {
                let written = crate::feature::signature::jdt_written(&parameter.written);
                if parameter.spread {
                    format!("{written}...")
                } else {
                    written
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn given_shown(given: &[Given]) -> String {
        given
            .iter()
            .map(|argument| match argument {
                Given::Typed(written) => shown(written),
                Given::Lambda(_, shown) | Given::Reference(shown) => shown.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The methods a call may mean, the type the message names and whether
    /// the receiver is a value (not a type): where the candidates are all
    /// there are.
    fn call_candidates<'a>(
        &'a self,
        file: &'a FileView,
        call: &'a Syn,
    ) -> Option<(Vec<Found<'a>>, Found<'a>, bool)> {
        let name = call.child("name")?;
        let (owner, through_value) = match call.child("object") {
            None => {
                let static_import = imports(file).iter().any(|import| {
                    import.is_static && (import.wildcard || import.last_segment() == name.text)
                });
                if static_import {
                    return None;
                }
                // The innermost class declaring a method of the name.
                let path = path_to(&file.tree, call.start);
                let mut owner = None;
                for node in path.iter().rev() {
                    if is_anonymous_class(node) {
                        return None;
                    }
                    if is_type_declaration(node) {
                        let found = self.declared_type_of(file, node)?;
                        if !self.members_called(&found, &name.text).is_empty() {
                            owner = Some(found);
                            break;
                        }
                    }
                }
                (owner?, false)
            }
            Some(object) if object.kind == "this" => (
                self.enclosing(file, call.start)
                    .filter(|found| is_type_declaration(found.node))?,
                false,
            ),
            Some(object) if object.kind == "super" => return None,
            Some(object) => {
                let names_a_type = object.kind == "identifier"
                    && self
                        .name_in_scope(&object.text, file, object.start)
                        .is_none_or(|found| is_type_declaration(found.node))
                    || matches!(object.kind.as_str(), "field_access" | "scoped_identifier")
                        && self
                            .type_named(&collapse(&object.text), file)
                            .is_some_and(|found| is_type_declaration(found.node));
                if names_a_type {
                    (
                        self.type_named(&collapse(&object.text), file)
                            .filter(|found| is_type_declaration(found.node))?,
                        false,
                    )
                } else {
                    let receiver = self.certain(object, file)?;
                    if is_primitive(&receiver) || receiver.dimensions > 0 {
                        return None;
                    }
                    (self.of_type(&receiver, file)?, true)
                }
            }
        };
        // A Kotlin class's functions are Java's methods as they compile:
        // [`super::checks`] reads those.
        if owner.file.language != crate::language::Language::Java
            || !matches!(
                owner.node.kind.as_str(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            )
        {
            return None;
        }
        let lineage = self.lineage(owner.clone());
        if !lineage.complete && !owner.file.library {
            return None;
        }
        let candidates: Vec<Found<'a>> = self
            .members_called(&owner, &name.text)
            .into_iter()
            .filter(|candidate| candidate.node.kind == "method_declaration")
            .collect();
        Some((candidates, owner, through_value))
    }

    pub(super) fn declared_type_of<'a>(
        &'a self,
        file: &'a FileView,
        node: &'a Syn,
    ) -> Option<Found<'a>> {
        Some(Found {
            file,
            node,
            name: node.child("name")?,
            bindings: Bindings::new(),
        })
    }

    /// A Java call of a Kotlin `private` function: Java cannot see it.
    fn private_kotlin_call(&self, file: &FileView, call: &Syn, name: &Syn) -> Option<Report> {
        if file.language != crate::language::Language::Java {
            return None;
        }
        let chosen = self.invoked(call, file)?;
        if chosen.file.language != crate::language::Language::Kotlin
            || chosen.file.library
            || chosen.node.kind != "method_declaration"
            || !modifiers_say(chosen.node, "private")
        {
            return None;
        }
        let owner = self.owning_type(&chosen)?;
        let mut shown_parameters = Vec::new();
        for parameter in parameters(chosen.node, &Bindings::new()) {
            let written = super::super::checks::java_type_of_kotlin(&parameter.written);
            if written.is_empty() {
                return None;
            }
            shown_parameters.push(written);
        }
        Some(error(
            name.start,
            name.end,
            format!(
                "The method {}({}) from the type {} is not visible",
                name.text,
                shown_parameters.join(", "),
                owner.name.text
            ),
        ))
    }

    /// A call: no overload takes its arguments, or two do alike; a method
    /// called on a primitive; one used where it cannot be.
    pub(super) fn call_rules(
        &self,
        file: &FileView,
        call: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(name) = call.child("name") else {
            return reports;
        };
        let Some(arguments) = call.child("arguments") else {
            return reports;
        };
        // `n.toString()` of an `int n`.
        if let Some(object) = call.child("object")
            && let Some(receiver) = self.certain(object, file)
            && is_primitive(&receiver)
        {
            let given: Option<Vec<String>> = arguments_of(arguments)
                .into_iter()
                .map(|argument| self.certain(argument, file).map(|written| shown(&written)))
                .collect();
            if let Some(given) = given {
                reports.push(error(
                    call.start,
                    call.end,
                    format!(
                        "Cannot invoke {}({}) on the primitive type {}",
                        name.text,
                        given.join(", "),
                        receiver.name
                    ),
                ));
            }
            return reports;
        }
        if super::super::checks::OBJECT_METHOD_NAMES.contains(&name.text.as_str()) {
            return reports;
        }
        if let Some(hidden) = self.private_kotlin_call(file, call, name) {
            reports.push(hidden);
            return reports;
        }
        let Some((candidates, owner, through_value)) = self.call_candidates(file, call) else {
            return reports;
        };
        let Some(first) = candidates.first() else {
            return reports;
        };
        // Visibility, and the static rules, of the method called.
        let chosen = self.invoked(call, file);
        if let Some(chosen) = &chosen
            && chosen.node.kind == "method_declaration"
        {
            let private_elsewhere = modifiers_say(chosen.node, "private")
                && (chosen.file.uri != file.uri
                    || top_level(chosen.file, chosen.node.start).map(|node| node.start)
                        != top_level(file, call.start).map(|node| node.start));
            if private_elsewhere {
                let owner_name = self
                    .owning_type(chosen)
                    .map_or_else(|| owner.name.text.clone(), |owner| owner.name.text.clone());
                reports.push(error(
                    name.start,
                    name.end,
                    format!(
                        "The method {}({}) from the type {owner_name} is not visible",
                        name.text,
                        Self::declared_parameters(chosen)
                    ),
                ));
                return reports;
            }
            let is_static = modifiers_say(chosen.node, "static");
            if is_static && through_value {
                let owner_name = self
                    .owning_type(chosen)
                    .map_or_else(|| owner.name.text.clone(), |owner| owner.name.text.clone());
                reports.push(warning(
                    call.start,
                    call.end,
                    format!("The static method {}({}) from the type {owner_name} should be accessed in a static way", name.text, Self::declared_parameters(chosen)),
                ));
            }
            if !is_static
                && call.child("object").is_none()
                && in_static_method(ancestors)
                && self.owning_type(chosen).is_some_and(|owner| {
                    path_to(&file.tree, call.start)
                        .iter()
                        .any(|node| std::ptr::eq(*node, owner.node))
                })
            {
                let owner_name = owner.name.text.clone();
                reports.push(error(
                    name.start,
                    name.end,
                    format!("Cannot make a static reference to the non-static method {}({}) from the type {owner_name}", name.text, Self::declared_parameters(chosen)),
                ));
                return reports;
            }
        }
        let Some(given) = arguments_of(arguments)
            .into_iter()
            .map(|argument| self.given(argument, file))
            .collect::<Option<Vec<Given>>>()
        else {
            return reports;
        };
        // A method reference fits where its method takes the interface's
        // parameters.
        if let Some(reports_of_references) =
            self.reference_arguments(file, call, &candidates, &given)
        {
            reports.extend(reports_of_references);
            return reports;
        }
        let Ok(applicable) = self.applicable_ones(&candidates, &given, file) else {
            return reports;
        };
        let owner_name = self
            .owning_type(first)
            .map_or_else(|| owner.name.text.clone(), |owner| owner.name.text.clone());
        if applicable.is_empty() {
            // The overload of as many parameters, else the first.
            let shown_method = candidates
                .iter()
                .find(|candidate| parameters_of(candidate.node).len() == given.len())
                .unwrap_or(first);
            reports.push(error(
                name.start,
                name.end,
                format!(
                    "The method {}({}) in the type {owner_name} is not applicable for the arguments ({})",
                    name.text,
                    Self::declared_parameters(shown_method),
                    Self::given_shown(&given)
                ),
            ));
            // A lambda of the wrong shape says so where it is written.
            for (argument, given) in arguments_of(arguments).into_iter().zip(&given) {
                if let Given::Lambda(count, _) = given
                    && let [method] = &candidates[..]
                    && let Some(parameter) = parameters_of(method.node).get(
                        arguments_of(arguments)
                            .iter()
                            .position(|other| std::ptr::eq(*other, argument))
                            .unwrap_or(0),
                    )
                    && let Some(wanted) = self.parameter_type(method, parameter)
                    && let Some((_, functional)) = self.functional(&wanted, file)
                    && parameters_of(functional.node).len() != *count
                {
                    let bound = self
                        .of_type(&wanted, file)
                        .map(|found| found.bindings)
                        .unwrap_or_default();
                    let shown_parameters: Vec<String> = parameters(functional.node, &bound)
                        .into_iter()
                        .map(|parameter| crate::feature::signature::jdt_written(&parameter.written))
                        .collect();
                    reports.push(error(
                        argument.start,
                        argument.end,
                        format!("Lambda expression's signature does not match the signature of the functional interface method {}({})", functional.name.text, shown_parameters.join(", ")),
                    ));
                }
            }
        } else if applicable.len() > 1 {
            let mut most: Vec<&Found<'_>> = Vec::new();
            for candidate in &applicable {
                let beats_all = applicable
                    .iter()
                    .filter(|other| !std::ptr::eq(other.node, candidate.node))
                    .all(|other| self.more_specific(candidate, other, file) == Some(true));
                if beats_all {
                    most.push(candidate);
                }
            }
            let all_known = applicable.iter().all(|left| {
                applicable.iter().all(|right| {
                    std::ptr::eq(left.node, right.node)
                        || self.more_specific(left, right, file).is_some()
                })
            });
            // Overrides of one method are one method.
            let distinct = applicable.iter().all(|left| {
                applicable
                    .iter()
                    .filter(|right| self.parameter_types(left) == self.parameter_types(right))
                    .count()
                    == 1
            });
            if most.is_empty() && all_known && distinct {
                reports.push(error(
                    name.start,
                    name.end,
                    format!(
                        "The method {}({}) is ambiguous for the type {owner_name}",
                        name.text,
                        Self::declared_parameters(&applicable[0])
                    ),
                ));
            }
        }
        reports
    }

    /// `apply(Main::length)` where the method a reference names takes
    /// none of the interface's parameters: `None` where the call has no
    /// method reference to read.
    fn reference_arguments(
        &self,
        file: &FileView,
        call: &Syn,
        candidates: &[Found<'_>],
        given: &[Given],
    ) -> Option<Vec<Report>> {
        let arguments = arguments_of(call.child("arguments")?);
        let (index, Given::Reference(written)) = given
            .iter()
            .enumerate()
            .find(|(_, argument)| matches!(argument, Given::Reference(_)))?
        else {
            return None;
        };
        let [method] = candidates else {
            return Some(Vec::new());
        };
        let parameter = *parameters_of(method.node).get(index)?;
        let wanted = self.parameter_type(method, parameter)?;
        let interface = self.of_type(&wanted, file)?;
        let (_, functional) = self.functional(&wanted, file)?;
        let bound = Found {
            bindings: interface.bindings.clone(),
            ..functional.clone()
        };
        let wants: Vec<Type> = parameters_of(functional.node)
            .into_iter()
            .map(|parameter| self.parameter_type(&bound, parameter))
            .collect::<Option<Vec<Type>>>()?;
        let reference = arguments[index];
        let (Some(owner_name), Some(member)) =
            (reference.children.first(), reference.children.last())
        else {
            return Some(Vec::new());
        };
        let owner = self.type_named(&owner_name.text, file)?;
        let named_methods: Vec<Found<'_>> = self
            .members_called(&owner, &member.text)
            .into_iter()
            .filter(|found| found.node.kind == "method_declaration")
            .collect();
        if named_methods.is_empty() {
            return Some(Vec::new());
        }
        if wants
            .iter()
            .any(|wanted| is_variable(wanted) || wanted.wildcard.is_some())
        {
            return Some(Vec::new());
        }
        let wanted_given: Vec<Given> = wants.iter().cloned().map(Given::Typed).collect();
        let Ok(fitting) = self.applicable_ones(&named_methods, &wanted_given, file) else {
            return Some(Vec::new());
        };
        if !fitting.is_empty() {
            return Some(Vec::new());
        }
        // `String::trim`: an instance method takes the first parameter as
        // its receiver.
        if !wants.is_empty() {
            let rest: Vec<Given> = wants[1..].iter().cloned().map(Given::Typed).collect();
            let instance: Vec<Found<'_>> = named_methods
                .iter()
                .filter(|method| !modifiers_say(method.node, "static"))
                .cloned()
                .collect();
            match self.applicable_ones(&instance, &rest, file) {
                Ok(fitting) if fitting.is_empty() => {}
                _ => return Some(Vec::new()),
            }
        }
        let name = call.child("name")?;
        let owner_shown = self
            .owning_type(method)
            .map_or_else(String::new, |owner| owner.name.text.clone());
        let wanted_shown: Vec<String> = wants.iter().map(shown).collect();
        Some(vec![
            error(
                name.start,
                name.end,
                format!(
                    "The method {}({}) in the type {owner_shown} is not applicable for the arguments ({written})",
                    name.text,
                    Self::declared_parameters(method)
                ),
            ),
            error(
                reference.start,
                reference.end,
                format!(
                    "The type {} does not define {}({}) that is applicable here",
                    owner.name.text,
                    member.text,
                    wanted_shown.join(", ")
                ),
            ),
        ])
    }

    /// `new X(…)`: a type that cannot be created, a constructor no
    /// overload is, one not visible here.
    pub(super) fn creation_rules(&self, file: &FileView, creation: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(created) = creation.child("type") else {
            return reports;
        };
        let anonymous = creation
            .children
            .iter()
            .any(|child| child.kind == "class_body");
        let Some(declaration) = self
            .of_type(&type_of_node(created), file)
        else {
            return reports;
        };
        if declaration.file.language == crate::language::Language::Kotlin {
            reports.extend(self.kotlin_constructor_call(file, &declaration, creation));
            return reports;
        }
        let type_node = if created.kind == "generic_type" {
            created.children.first().unwrap_or(created)
        } else {
            created
        };
        let cannot = match declaration.node.kind.as_str() {
            "interface_declaration" | "annotation_type_declaration" => !anonymous,
            "enum_declaration" => true,
            "class_declaration" => modifiers_say(declaration.node, "abstract") && !anonymous,
            _ => false,
        };
        if cannot {
            reports.push(error(
                type_node.start,
                type_node.end,
                format!("Cannot instantiate the type {}", declaration.name.text),
            ));
            return reports;
        }
        if declaration.node.kind != "class_declaration" || anonymous {
            return reports;
        }
        let Some(arguments) = creation.child("arguments") else {
            return reports;
        };
        reports.extend(self.constructor_call(
            file,
            &declaration,
            arguments,
            creation.start,
            creation.end,
        ));
        reports.extend(self.deprecated_constructor(file, creation));
        reports
    }

    /// `new X(…)` of a Kotlin class whose one constructor is the primary
    /// one: Java has that constructor only, with one parameter for each of
    /// the primary parameters. A class with a secondary constructor, a
    /// default value, `@JvmOverloads`, a modifier on the constructor or a
    /// shape Java cannot `new` is left to the other checks.
    fn kotlin_constructor_call(
        &self,
        file: &FileView,
        class: &Found<'_>,
        creation: &Syn,
    ) -> Vec<Report> {
        let node = class.node;
        let plain = !class.file.library
            && node.kind == "class_declaration"
            && node.first("object").is_none()
            && node.child("type_parameters").is_none()
            && !node.text.contains("@JvmOverloads")
            && !modifiers_say(node, "abstract")
            && !modifiers_say(node, "sealed")
            && !modifiers_say(node, "inline")
            && !modifiers_say(node, "value")
            && !creation
                .children
                .iter()
                .any(|child| child.kind == "class_body");
        if !plain
            || node.walk().iter().any(|inner| {
                inner.kind.contains("constructor") && inner.kind != "formal_parameters"
            })
        {
            return Vec::new();
        }
        let declared = node
            .first("formal_parameters")
            .map(|parameters| parameters.all("formal_parameter").collect::<Vec<_>>())
            .unwrap_or_default();
        if declared.iter().any(|parameter| {
            parameter.text.contains('=') || parameter.text.contains("vararg")
        }) {
            return Vec::new();
        }
        let Some(arguments) = creation.child("arguments") else {
            return Vec::new();
        };
        let Some(given) = arguments_of(arguments)
            .into_iter()
            .map(|argument| self.given(argument, file))
            .collect::<Option<Vec<Given>>>()
        else {
            return Vec::new();
        };
        if given.len() == declared.len() {
            return Vec::new();
        }
        vec![error(
            creation.start,
            creation.end,
            format!(
                "The constructor {}({}) is undefined",
                class.name.text,
                Self::given_shown(&given)
            ),
        )]
    }

    /// A call of a library constructor that says `@Deprecated(since = ..)`.
    fn deprecated_constructor(&self, file: &FileView, creation: &Syn) -> Vec<Report> {
        let Some(created) = creation.child("type") else {
            return Vec::new();
        };
        if creation
            .children
            .iter()
            .any(|child| child.kind == "class_body")
        {
            return Vec::new();
        }
        let type_node = if created.kind == "generic_type" {
            created.children.first().unwrap_or(created)
        } else {
            created
        };
        let Some(constructor) = self
            .created(creation, file)
            .filter(|found| found.node.kind == "constructor_declaration")
        else {
            return Vec::new();
        };
        let since = if constructor.file.library {
            let Some(since) = deprecated_since(constructor.node) else {
                return Vec::new();
            };
            Some(since)
        } else {
            // A constructor of the project: warned of from another file and
            // outside anything deprecated itself (no version: Eclipse names
            // one only for a library's).
            if constructor.file.uri == file.uri
                || !super::super::tokens::is_deprecated(constructor.file, constructor.node)
                || deprecated_since(constructor.node).is_some()
                || modifiers_text_has_removal(constructor.node)
                || path_to(&file.tree, creation.start).iter().any(|around| {
                    matches!(
                        around.kind.as_str(),
                        "class_declaration"
                            | "interface_declaration"
                            | "enum_declaration"
                            | "record_declaration"
                            | "method_declaration"
                            | "constructor_declaration"
                            | "field_declaration"
                    ) && super::super::tokens::is_deprecated(file, around)
                })
            {
                return Vec::new();
            }
            None
        };
        // A call in the arguments that does not resolve (an undefined method)
        // leaves the constructor unresolved too: Eclipse then says no more.
        if creation.child("arguments").is_some_and(|arguments| {
            arguments
                .walk()
                .into_iter()
                .any(|node| node.kind == "method_invocation" && self.invoked(node, file).is_none())
        }) {
            return Vec::new();
        }
        if self.overloads_throw_differently(&constructor, creation) {
            return Vec::new();
        }
        let parameters = constructor
            .node
            .child("parameters")
            .map(|list| {
                list.children
                    .iter()
                    .filter(|child| child.kind.ends_with("parameter"))
                    .filter_map(|parameter| {
                        parameter.child("type").map(|kind| collapse(&kind.text))
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let version = since
            .map(|since| format!(" since version {since}"))
            .unwrap_or_default();
        vec![warning(
            type_node.start,
            type_node.end,
            format!(
                "The constructor {}({parameters}) is deprecated{version}",
                constructor.name.text
            ),
        )]
    }

    /// What Eclipse still says of a file the parser had to recover in:
    /// the deprecations, which hold wherever the error is.
    pub fn deprecation_reports(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
            if ancestors.iter().any(|around| around.kind == "ERROR") || node.kind == "ERROR" {
                return;
            }
            match node.kind.as_str() {
                "object_creation_expression" => {
                    reports.extend(self.deprecated_constructor(file, node));
                    reports.extend(self.wrapper_argument_leaks(file, node));
                }
                "type_identifier" => {
                    reports.extend(self.deprecated_type_rules(file, node, ancestors));
                    // A raw type is warned of wherever the parser recovered.
                    reports.extend(
                        self.type_name_rules(file, node, ancestors)
                            .into_iter()
                            .filter(|report| report.finding.message.contains(" is a raw type.")),
                    );
                }
                "import_declaration" => reports.extend(self.deprecated_import_rules(file, node)),
                _ => {}
            }
        });
        reports
    }

    /// The constructors of a class a call with `arguments` may mean: none
    /// takes them, or the one that does is not visible.
    fn constructor_call(
        &self,
        file: &FileView,
        class: &Found<'_>,
        arguments: &Syn,
        start: Position,
        end: Position,
    ) -> Vec<Report> {
        let mut reports = Vec::new();
        let declared: Vec<Found<'_>> = members_of(class.node)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .map(|(member, named)| Found {
                file: class.file,
                node: member,
                name: named,
                bindings: class.bindings.clone(),
            })
            .collect();
        let Some(given) = arguments_of(arguments)
            .into_iter()
            .map(|argument| self.given(argument, file))
            .collect::<Option<Vec<Given>>>()
        else {
            return reports;
        };
        let undefined = || {
            error(
                start,
                end,
                format!(
                    "The constructor {}({}) is undefined",
                    class.name.text,
                    Self::given_shown(&given)
                ),
            )
        };
        if declared.is_empty() {
            if !given.is_empty() {
                reports.push(undefined());
            }
            return reports;
        }
        let Ok(applicable) = self.applicable_ones(&declared, &given, file) else {
            return reports;
        };
        let Some(chosen) = applicable.first() else {
            reports.push(undefined());
            return reports;
        };
        let elsewhere = top_level(chosen.file, chosen.node.start).map(|node| node.start)
            != top_level(file, start).map(|node| node.start)
            || chosen.file.uri != file.uri;
        if applicable.len() == 1 && modifiers_say(chosen.node, "private") && elsewhere {
            reports.push(error(
                start,
                end,
                format!(
                    "The constructor {}({}) is not visible",
                    class.name.text,
                    Self::declared_parameters(chosen)
                ),
            ));
        }
        reports
    }

    /// `super(…)` and `this(…)` no constructor of theirs takes.
    pub(super) fn chained_rules(&self, file: &FileView, invocation: &Syn) -> Vec<Report> {
        let Some(enclosing) = self.enclosing(file, invocation.start) else {
            return Vec::new();
        };
        let Some(constructor) = invocation.child("constructor") else {
            return Vec::new();
        };
        let class = if constructor.kind == "super" {
            let Some(superclass) = self
                .supertypes(&enclosing)
                .into_iter()
                .find(|found| found.node.kind == "class_declaration")
            else {
                return Vec::new();
            };
            superclass
        } else {
            enclosing
        };
        if class.file.library || class.file.language != crate::language::Language::Java {
            return Vec::new();
        }
        let Some(arguments) = invocation.child("arguments") else {
            return Vec::new();
        };
        self.constructor_call(file, &class, arguments, invocation.start, invocation.end)
    }
}
