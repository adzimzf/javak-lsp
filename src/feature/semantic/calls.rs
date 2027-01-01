//! What a call, a creation or a name in scope means: the scopes around it, imports, extension functions and properties.

use super::*;
use super::function_types::is_function_type;
use super::lookup::{passed_arguments, vararg_index};

impl Snapshot {
    /// The type parameters of `method` that `call` binds: by its arguments,
    /// by the type arguments written at the call, and by its trailing lambda.
    pub(super) fn call_bindings(&self, method: &Found<'_>, call: &Syn, from: &FileView) -> Bindings {
        let mut bindings = self.bound_by_arguments(method, call, from).unwrap_or_default();
        // `mutableSetOf<Item>()`: the type arguments written bind the
        // type parameters in order, whatever the arguments tell.
        if let Some(written) = call.first("type_arguments") {
            for (name, projection) in type_parameter_names(method.node)
                .into_iter()
                .zip(written.all("type_projection"))
            {
                if let Some(inner) = projection.children.first() {
                    bindings.insert(name, type_of_node(inner));
                }
            }
        }
        if let Some(trailing) = call.first("annotated_lambda") {
            self.bind_trailing_lambda_result(method, trailing, from, &mut bindings);
        }
        bindings
    }

    /// The type the cursor's own class is, as a declaration.
    pub fn enclosing<'a>(&'a self, file: &'a FileView, at: Position) -> Option<Found<'a>> {
        let path = path_to(&file.tree, at);
        let innermost = path
            .iter()
            .rev()
            .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
        if is_anonymous_class(innermost) {
            return Some(Found {
                file,
                node: innermost,
                name: innermost.child("type")?,
                bindings: Bindings::new(),
            });
        }
        self.declared(file, innermost)
    }

    /// The classes that enclose `at`, innermost first, anonymous ones too.
    /// Unlike [`Self::enclosing`], a class that cannot be read is skipped.
    pub fn enclosing_classes<'a>(&'a self, file: &'a FileView, at: Position) -> Vec<Found<'a>> {
        path_to(&file.tree, at)
            .into_iter()
            .rev()
            .filter_map(|node| {
                if is_anonymous_class(node) {
                    Some(Found {
                        file,
                        node,
                        name: node.child("type")?,
                        bindings: Bindings::new(),
                    })
                } else if is_type_declaration(node) {
                    self.declared(file, node)
                } else {
                    None
                }
            })
            .collect()
    }

    /// What `name` is where the cursor is: the nearest local, parameter or
    /// pattern variable declared before it, else a field of the class or
    /// of a class above it, else a type.
    pub fn name_in_scope<'a>(
        &'a self,
        name: &str,
        file: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        let path = path_to(&file.tree, at);
        for ancestor in path.iter().rev() {
            for (declaration, identifier) in locals_of(ancestor) {
                let before_the_cursor = identifier.start <= at;
                if identifier.text == name
                    && before_the_cursor
                    && !in_own_declaration(file, declaration, identifier, at)
                {
                    return Some(Found {
                        file,
                        node: declaration,
                        name: identifier,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        for ancestor in path.iter().rev() {
            let parameters = ancestor
                .child("type_parameters")
                .map(|parameters| parameters.all("type_parameter").collect::<Vec<_>>())
                .unwrap_or_default();
            for parameter in parameters {
                let named = parameter.first("type_identifier");
                if let Some(named) = named.filter(|named| named.text == name) {
                    return Some(Found {
                        file,
                        node: parameter,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        for ancestor in path.iter().rev() {
            let Some(of) = self.member_scope(file, ancestor) else {
                continue;
            };
            // A constructor is called by `new` or `this(…)`, never named:
            // the class's own name there is the class.
            let member = self
                .member(&of, name, None)
                .filter(|member| !is_constructor(member.node));
            if let Some(member) = member {
                return Some(member);
            }
        }
        if let Some(found) = self.statically_imported(name, file) {
            return Some(found);
        }
        self.type_named(name, file)
            .or_else(|| self.top_level_property_named(name, file))
    }

    /// What declares the members a name inside `node` may mean: a type,
    /// an anonymous class, an enum constant's own body.
    pub(super) fn member_scope<'a>(
        &'a self,
        file: &'a FileView,
        node: &'a Syn,
    ) -> Option<Found<'a>> {
        let declares_members = (node.kind == "enum_constant" && node.child("body").is_some())
            || matches!(
                node.kind.as_str(),
                "class_declaration"
                    | "record_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
            );
        let name = if is_anonymous_class(node) {
            node.child("type")?
        } else if declares_members {
            node.child("name")?
        } else {
            return None;
        };
        Some(Found {
            file,
            node,
            name,
            bindings: Bindings::new(),
        })
    }

    /// The member of a type a Kotlin file imports by name
    /// (`import com.google.protobuf.Internal.getDefaultInstance`).
    pub(super) fn imported_member<'a>(
        &'a self,
        name: &str,
        call: Option<(&Syn, &FileView)>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        imports(from)
            .into_iter()
            .filter(|import| !import.wildcard && !import.is_static && import.visible_name() == name)
            .find_map(|import| {
                let owner = self
                    .type_named(import.qualifier(), from)
                    .filter(|owner| is_type_declaration(owner.node))?;
                self.member(&owner, import.last_segment(), call)
            })
    }

    /// A member a `import static` names, by the type it is imported from.
    pub(super) fn statically_imported<'a>(
        &'a self,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        imports(from)
            .into_iter()
            .filter(|import| import.is_static)
            .find_map(|import| {
                let (owner, member) = if import.wildcard {
                    (import.name.clone(), name.to_owned())
                } else {
                    (
                        import.qualifier().to_owned(),
                        import.last_segment().to_owned(),
                    )
                };
                if member != name {
                    return None;
                }
                let declaration = self.type_named(&owner, from)?;
                self.member(&declaration, name, None)
            })
    }

    /// What a call calls. With a receiver, a member of its type or, where
    /// the language has them, an extension of it (`list.first()`); without
    /// one, a member of the class around it, else a top-level function
    /// (`println(…)`), else — where the language calls a class to create
    /// one — that class's constructor.
    pub fn invoked<'a>(&'a self, call: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let found = self.picked(call, file)?;
        Some(self.by_lambda_result(call, found, file))
    }

    /// The declaration a call picks by its name and arguments, before a
    /// lambda's return type tells same-name overloads apart.
    pub(super) fn picked<'a>(&'a self, call: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let name = call.child("name")?;
        let arguments = call.child("arguments");
        let passed = arguments.map(|at| (at, file));
        // Arguments in the parentheses and trailing lambdas: `count { }`
        // passes one though it has no parentheses.
        let given = super::problems::passed_by_position(call);
        if let Some(object) = call.child("object") {
            let Some(receiver) = self.type_of_expression(object, file) else {
                // `Circle.Companion.unit()`, `Registry.INSTANCE.register()`:
                // Java calls a Kotlin companion's or object's function through
                // the field it is compiled to.
                if interop::reads_singleton_fields(file.language)
                    && let Some(singleton) = self.kotlin_singleton(object, file)
                {
                    return self.member(&singleton, &name.text, passed);
                }
                // `ShapesKt.unitCircle()`: a Kotlin top-level function,
                // through the class its file is compiled to.
                if interop::calls_through_facade_classes(file.language)
                    && let Some(function) =
                        self.facade_function(object, &name.text, arguments, file)
                {
                    return Some(function);
                }
                // `Shape.Edge(3)`: a nested class of a type, written by its name.
                if let Some(outer) = is_identifier(object)
                    .then(|| self.type_named(&object.text, file))
                    .flatten()
                    .filter(|found| is_type_declaration(found.node))
                    && let Some(created) = self.nested_constructor(&outer, name, passed, file)
                {
                    return Some(created);
                }
                // `org.jsoup.parser.Tag.valueOf(…)`: a type named in full.
                let written: String = object.text.split_whitespace().collect();
                let owner = self.dotted_type(object, file).filter(|found| {
                    is_type_declaration(found.node)
                        && self.qualified_type_name(found.file, found.node) == written
                });
                let Some(owner) = owner else {
                    // `java.io.StringWriter()`: a class called through its
                    // package, where the language calls a class to create one.
                    if !features(file.language).has_top_level_functions() {
                        return None;
                    }
                    let class = self
                        .type_named(&format!("{written}.{}", name.text), file)
                        .filter(|found| {
                            is_type_declaration(found.node)
                                && self.qualified_type_name(found.file, found.node)
                                    == format!("{written}.{}", name.text)
                        })?;
                    let constructor = self.member(&class, &class.name.text, passed);
                    return constructor.or(Some(class));
                };
                return self.member(&owner, &name.text, passed);
            };
            let owner = self.members_holder(&receiver, file, object.start);
            let member = owner
                .as_ref()
                .and_then(|owner| self.member(owner, &name.text, passed));
            // What every enum has from `Enum`, every class from `Object`.
            let inherited = || {
                if !features(file.language).finds_object_members_implicitly()
                    || receiver.dimensions > 0
                {
                    return None;
                }
                let owner = owner.as_ref()?;
                let from_enum = (owner.node.kind == "enum_declaration")
                    .then(|| self.type_named("java.lang.Enum", file))
                    .flatten()
                    .and_then(|declaration| self.member(&declaration, &name.text, passed));
                from_enum.or_else(|| {
                    let object = self.type_named("java.lang.Object", file)?;
                    self.member(&object, &name.text, passed)
                })
            };
            // A library member (`Throwable.addSuppressed`) is hidden by an
            // extension of the same name the library marks `@HidesMembers`.
            let member = match member {
                Some(found) if found.file.library && features(file.language).has_top_level_functions() => {
                    let receiver = self.extension_receiver(&receiver, file, object.start);
                    self.extension(&receiver, &name.text, arguments, given, file)
                        .filter(|extension| hides_members(extension.node))
                        .or(Some(found))
                }
                other => other,
            };
            return member
                .or_else(inherited)
                .or_else(|| {
                    let receiver = self.extension_receiver(&receiver, file, object.start);
                    self.scoped_extension(&receiver, &name.text, false, arguments, given, file, object.start)
                        .or_else(|| self.extension(&receiver, &name.text, arguments, given, file))
                })
                .or_else(|| self.nested_constructor(owner.as_ref()?, name, passed, file));
        }
        // The types around the call, innermost first, then what `import
        // static` brings, then `Object`'s.
        let mut member = None;
        let mut implicit: Vec<Type> = Vec::new();
        if !features(file.language).has_implicit_receivers() {
            for ancestor in path_to(&file.tree, name.start).iter().rev() {
                if let Some(scope) = self.member_scope(file, ancestor)
                    && let Some(found) = self
                        .member(&scope, &name.text, passed)
                        .filter(|found| !is_constructor(found.node))
                {
                    member = Some(found);
                    break;
                }
            }
            member = member
                .or_else(|| self.statically_imported(&name.text, file))
                .or_else(|| {
                    let object = self.type_named("java.lang.Object", file)?;
                    self.member(&object, &name.text, passed)
                });
        } else {
            // The receivers around the call, innermost first: a lambda
            // written `Builder.() -> Unit`, the type an extension extends,
            // the class.
            for ancestor in path_to(&file.tree, name.start).iter().rev() {
                let receiver = match ancestor.kind.as_str() {
                    "lambda_literal" => self
                        .lambda_function(ancestor, file)
                        .and_then(|(receiver, _)| receiver),
                    // An extension property's getter is on its receiver too.
                    "method_declaration" | "field_declaration" => {
                        ancestor.child("receiver").map(type_of_node)
                    }
                    _ => None,
                };
                if let Some(receiver) = &receiver {
                    implicit.push(receiver.clone());
                } else if (is_type_declaration(ancestor) || is_anonymous_class(ancestor))
                    && let Some(owner) = self
                        .enclosing(file, ancestor.start)
                        .filter(|owner| std::ptr::eq(owner.node, *ancestor))
                {
                    implicit.push(Type::named(&owner.name.text));
                }
                let found = match receiver {
                    Some(receiver) => self
                        .members_holder(&receiver, file, name.start)
                        .and_then(|owner| self.member(&owner, &name.text, passed)),
                    None if is_type_declaration(ancestor) || is_anonymous_class(ancestor) => self
                        .enclosing(file, ancestor.start)
                        .filter(|owner| std::ptr::eq(owner.node, *ancestor))
                        .and_then(|owner| self.member(&owner, &name.text, passed))
                        // The class's own secondary constructor is answered
                        // with the class, below, as the Kotlin LSP does.
                        .filter(|found| !is_constructor(found.node)),
                    None => None,
                };
                if found.is_some() {
                    member = found;
                    break;
                }
            }
        }
        if member.is_some() || !features(file.language).has_top_level_functions() {
            return member;
        }
        // An extension of a receiver around the call (`isNotNull()` inside
        // `fun Builder<T?>.check()`) comes before a plain function.
        if features(file.language).has_implicit_receivers() {
            for receiver in &implicit {
                // `T` of `<T : File>` is searched through its bound.
                let receiver = self.extension_receiver(receiver, file, name.start);
                if let Some(extension) = self.extension(&receiver, &name.text, arguments, given, file) {
                    return Some(extension);
                }
            }
        }
        let mut candidates = self.functions_named(&name.text, file, None);
        // Kotlin specification, overload resolution: a member of an implicit
        // receiver comes before a top-level function. A receiver with no
        // declaration here has members nothing tells, so a function that
        // cannot take the arguments is not the answer.
        if let Some(given) = given
            && !candidates.is_empty()
            && implicit
                .iter()
                .any(|receiver| self.members_holder(receiver, file, name.start).is_none())
        {
            candidates.retain(|candidate| {
                let parameters = parameters_of(candidate.node);
                given <= parameters.len()
                    || parameters
                        .iter()
                        .any(|parameter| parameter.kind == "spread_parameter")
            });
        }
        if let Some(function) = self.chosen(candidates, arguments, file) {
            return Some(function);
        }
        // `import org.demo.Util.make`: a member of a class or object, named
        // by its import.
        if let Some(imported) = self.imported_member(&name.text, passed, file) {
            return Some(imported);
        }
        let class = self.type_named(&name.text, file)?;
        let constructor = self.member(&class, &class.name.text, passed);
        // A class that calls its own secondary constructor is answered with
        // the class, as the Kotlin LSP does.
        let inside_class = std::ptr::eq(class.file, file)
            && class.node.start <= name.start
            && name.end <= class.node.end;
        // A Kotlin call whose arguments fit the primary constructor, with its
        // default values, is answered with the class too.
        let primary = features(class.file.language).has_default_arguments()
            && passed.is_some_and(|(arguments, _)| self.fits_primary(&class, arguments));
        constructor
            .filter(|found| !((inside_class || primary) && is_constructor(found.node)))
            .or(Some(class))
    }

    /// Whether a call with `arguments` fits the primary constructor of
    /// `class`: as many arguments as it has parameters, or fewer where the
    /// rest have a default value.
    fn fits_primary(&self, class: &Found<'_>, arguments: &Syn) -> bool {
        let Some(list) = class.node.child("parameters") else {
            return false;
        };
        // A class parameter keeps its default as `=` inside the parameter.
        let parameters: Vec<&Syn> = list
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
            .collect();
        let declared = parameters.len();
        let required = parameters
            .iter()
            .filter(|parameter| parameter.children.iter().all(|part| part.text != "="))
            .count();
        let passed = super::checks::arguments_of(arguments).len();
        (required..=declared).contains(&passed)
    }

    /// `Shape.Edge(3)` or `outer.Inner()`, where the language calls a class to
    /// create one: the constructor of the member class `name` of `owner`,
    /// else that class itself.
    fn nested_constructor<'a>(
        &'a self,
        owner: &Found<'a>,
        name: &Syn,
        passed: Option<(&Syn, &FileView)>,
        file: &FileView,
    ) -> Option<Found<'a>> {
        if !features(file.language).has_top_level_functions() {
            return None;
        }
        let class = self
            .type_named(&format!("{}.{}", owner.name.text, name.text), owner.file)
            .filter(|found| is_type_declaration(found.node))?;
        let constructor = self.member(&class, &class.name.text, passed);
        constructor.or(Some(class))
    }

    /// The Kotlin singleton a Java expression reads through the static
    /// field it is compiled to: `Circle.Companion` (or the companion's own
    /// name) is the class's companion object, `Registry.INSTANCE` the
    /// `object Registry` itself.
    pub(crate) fn kotlin_singleton<'a>(
        &'a self,
        access: &Syn,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        // `Registry.INSTANCE` is a field access, or a dotted name where the
        // parser has no expression to read (a receiver left before a dot).
        let (written, field): (String, String) = if access.kind == "field_access" {
            let field = access.child("field")?;
            (
                access.child("object")?.text.split_whitespace().collect(),
                field.text.clone(),
            )
        } else if matches!(access.kind.as_str(), "scoped_type_identifier" | "scoped_identifier") {
            let text: String = access.text.split_whitespace().collect();
            let (qualifier, last) = text.rsplit_once('.')?;
            (qualifier.to_owned(), last.to_owned())
        } else {
            return None;
        };
        let owner = self.type_named(&written, from).filter(|owner| {
            interop::is_singleton_field_owner(from.language, owner.file.language)
                && is_type_declaration(owner.node)
        })?;
        if field == "INSTANCE" && owner.node.first("object").is_some() {
            return Some(owner);
        }
        let body = owner.node.child("body")?;
        body.children
            .iter()
            .filter(|child| child.kind == "companion_object")
            .find_map(|companion| {
                let named = companion
                    .first("identifier")
                    .or_else(|| companion.first("type_identifier"));
                let name = named.map_or("Companion", |named| named.text.as_str());
                (name == field).then(|| Found {
                    file: owner.file,
                    node: companion,
                    name: named
                        .or_else(|| companion.first("companion"))
                        .unwrap_or(companion),
                    bindings: Bindings::new(),
                })
            })
    }

    /// The setter a Kotlin assignment to a Java property means:
    /// `circle.radius = 2.0` calls `setRadius(double)`. It exists only where
    /// the class has the getter too, as Kotlin builds the property from both.
    pub(super) fn java_setter<'a>(
        &'a self,
        owner: &Found<'a>,
        property: &str,
        from: &FileView,
    ) -> Option<Found<'a>> {
        self.java_getter(owner, property, from)?;
        let mut characters = property.chars();
        let first = characters.next()?;
        let setter = format!("set{}{}", first.to_uppercase(), characters.as_str());
        let mut found = Vec::new();
        self.members_named(owner, &setter, &mut found, &mut 0);
        found.into_iter().find(|candidate| {
            interop::reads_getter_as_property(from.language, candidate.file.language)
                && candidate.node.kind == "method_declaration"
                && parameters_of(candidate.node).len() == 1
        })
    }

    /// The getter a Kotlin property read of a Java class means: `radius`
    /// of `getRadius()`. (`isEmpty` reads `isEmpty()` by its own name.)
    pub(super) fn java_getter<'a>(
        &'a self,
        owner: &Found<'a>,
        property: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        // The getter is a Java method: of the owner, or of a supertype of a
        // Kotlin class or of a type variable's bound.
        if !interop::reads_getters_as_properties(from.language) {
            return None;
        }
        let mut characters = property.chars();
        let first = characters.next().filter(|first| first.is_lowercase())?;
        let getter = format!("get{}{}", first.to_uppercase(), characters.as_str());
        let mut found = Vec::new();
        self.members_named(owner, &getter, &mut found, &mut 0);
        // A Kotlin type that stands for a Java class (`kotlin.Throwable`)
        // has that class's getters too.
        if found.is_empty()
            && owner.file.library
            && owner.file.language == from.language
            && let Some(java) = interop::java_class_of_kotlin_type(
                &package_of(self, owner.file).unwrap_or_default(),
                &owner.name.text,
            )
            && let Some(twin) = self.type_named(java, from)
        {
            self.members_named(&twin, &getter, &mut found, &mut 0);
        }
        self.property_getter(found, from)
    }

    /// Of the methods named as a getter, the one the property read calls.
    /// The property is there only where a Java method declares the getter. A
    /// Kotlin `override` of it is that property too, and the override in the
    /// most derived class wins (Kotlin specification, "Inheritance:
    /// overriding").
    fn property_getter<'a>(
        &'a self,
        mut found: Vec<Found<'a>>,
        from: &FileView,
    ) -> Option<Found<'a>> {
        let java = |candidate: &Found<'_>| {
            interop::reads_getter_as_property(from.language, candidate.file.language)
        };
        found.retain(|candidate| {
            candidate.node.kind == "method_declaration"
                && parameters_of(candidate.node).is_empty()
                && (java(candidate)
                    || is_override(candidate.node) && self.receiver_parameter(candidate).is_none())
        });
        if !found.iter().any(java) {
            return None;
        }
        let mut most_derived = 0;
        for (index, candidate) in found.iter().enumerate().skip(1) {
            let best = self.owning_type(&found[most_derived])?;
            let place = (&best.file.uri, best.name.start);
            let owner = self.owning_type(candidate)?;
            if self
                .ancestors(&owner)
                .iter()
                .any(|(uri, at)| (uri, *at) == place)
            {
                most_derived = index;
            }
        }
        Some(found.swap_remove(most_derived))
    }

    /// The member `name` of the Kotlin collection type that a Java collection
    /// supertype of `owner` maps to (`entries` of `MutableMap` for a
    /// `HashMap`), its type arguments those the owner binds.
    pub(super) fn mapped_collection_member<'a>(
        &'a self,
        owner: &Found<'a>,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !interop::reads_java_collections_as_kotlin(from.language) {
            return None;
        }
        self.with_supertypes(owner).iter().find_map(|class| {
            if class.file.language == from.language {
                return None;
            }
            let package = package_of(self, class.file).unwrap_or_default();
            let kotlin = interop::kotlin_type_of_java_class(&package, &class.name.text)?;
            let arguments: Option<Vec<Type>> = type_parameter_names(class.node)
                .iter()
                .map(|parameter| class.bindings.get(parameter).cloned())
                .collect();
            let mapped = Type {
                arguments: arguments?,
                qualifier: Some("kotlin.collections".to_owned()),
                ..Type::named(kotlin)
            };
            let holder = self.of_type(&mapped, from)?;
            self.member(&holder, name, None)
        })
    }

    /// The packages and the class a name written for a file's class means
    /// (`ShapesKt`, or `com.demo.ShapesKt` in full), seen from `from`.
    fn facade_target(&self, written: &str, from: &FileView) -> (Vec<String>, String) {
        match written.rsplit_once('.') {
            Some((package, class)) => (vec![package.to_owned()], class.to_owned()),
            None => (self.packages_seen(from, Some(written)), written.to_owned()),
        }
    }

    /// The files whose top-level declarations compile to `class` in one of
    /// `package`.
    fn facade_files<'a, 'b>(
        &'a self,
        package: &'b [String],
        class: &'b str,
    ) -> impl Iterator<Item = &'a FileView> + use<'a, 'b> {
        self.every_file().filter(move |file| {
            interop::has_facade_class(file.language)
                && package.contains(&self.package(file).unwrap_or_default())
                && facade_class_name(file).as_deref() == Some(class)
        })
    }

    /// The Kotlin file a Java receiver names as its class (`UtilKt`).
    pub(crate) fn facade_file<'a>(
        &'a self,
        receiver: &Syn,
        from: &'a FileView,
    ) -> Option<&'a FileView> {
        if !matches!(
            receiver.kind.as_str(),
            "identifier"
                | "type_identifier"
                | "field_access"
                | "scoped_identifier"
                | "scoped_type_identifier"
        ) {
            return None;
        }
        let written: String = receiver.text.split_whitespace().collect();
        let (package, class) = self.facade_target(&written, from);
        self.facade_files(&package, &class).next()
    }

    /// The Kotlin top-level function `name` a Java call through a file's
    /// class (`ShapesKt`, or `com.demo.ShapesKt` in full) means.
    pub(super) fn facade_function<'a>(
        &'a self,
        object: &Syn,
        name: &str,
        arguments: Option<&Syn>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        let candidates = self.facade_candidates(object, name, from);
        self.chosen(candidates, arguments, from)
    }

    /// Every Kotlin top-level function `name` (an extension too: it takes
    /// its receiver as the first argument), or else the getter of a
    /// top-level `val`, that a Java call through a file's class can mean.
    pub(crate) fn facade_candidates<'a>(
        &'a self,
        object: &Syn,
        name: &str,
        from: &'a FileView,
    ) -> Vec<Found<'a>> {
        if !matches!(
            object.kind.as_str(),
            "identifier" | "field_access" | "scoped_identifier"
        ) {
            return Vec::new();
        }
        let written: String = object.text.split_whitespace().collect();
        let (package, class) = self.facade_target(&written, from);
        let mut candidates = Vec::new();
        for file in self.facade_files(&package, &class) {
            for function in top_level_functions(file) {
                if let Some(named) = function.child("name").filter(|named| named.text == name) {
                    candidates.push(Found {
                        file,
                        node: function,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        if candidates.is_empty() {
            // `LimitsKt.getMaxRetries()`: the getter of a top-level `val`.
            let properties = kotlin_properties_of_accessor(name);
            for file in self.facade_files(&package, &class) {
                for (declaration, named) in top_level_properties(file) {
                    if properties.contains(&named.text) {
                        candidates.push(Found {
                            file,
                            node: declaration,
                            name: named,
                            bindings: Bindings::new(),
                        });
                    }
                }
            }
        }
        candidates
    }

    /// The Kotlin top-level property `name` a Java field access through a
    /// file's class (`LimitsKt.MAX`) means: one that is a field of its own.
    pub(super) fn facade_field<'a>(
        &'a self,
        object: &Syn,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !interop::calls_through_facade_classes(from.language)
            || !matches!(
                object.kind.as_str(),
                "identifier" | "field_access" | "scoped_identifier"
            )
        {
            return None;
        }
        let written: String = object.text.split_whitespace().collect();
        let (package, class) = self.facade_target(&written, from);
        self.facade_files(&package, &class).find_map(|file| {
            top_level_properties(file)
                .find(|(declaration, named)| named.text == name && has_jvm_field(declaration))
                .map(|(declaration, named)| Found {
                    file,
                    node: declaration,
                    name: named,
                    bindings: Bindings::new(),
                })
        })
    }

    /// The top-level property `name` the file at `from` sees, as `name`
    /// alone: its own, then those of its package and of what it imports.
    pub(super) fn top_level_property_named<'a>(
        &'a self,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !features(from.language).has_top_level_functions() {
            return None;
        }
        let packages = self.packages_seen(from, Some(name));
        let found_in = |file: &'a FileView| {
            top_level_properties(file)
                .find(|(_, named)| named.text == name)
                .map(|(declaration, named)| Found {
                    file,
                    node: declaration,
                    name: named,
                    bindings: Bindings::new(),
                })
        };
        found_in(from).or_else(|| {
            self.every_file()
                .filter(|file| file.language == from.language && file.uri != from.uri)
                .filter(|file| packages.contains(&self.package(file).unwrap_or_default()))
                .find_map(found_in)
        })
    }

    /// Whether a field access is `length` of an array.
    pub fn is_array_length(&self, access: &Syn, file: &FileView) -> bool {
        access.kind == "field_access"
            && access
                .child("field")
                .is_some_and(|field| field.text == "length")
            && access
                .child("object")
                .and_then(|object| self.type_of_expression(object, file))
                .is_some_and(|written| written.dimensions > 0)
    }

    /// The cursor on the `length` of an array: the field access.
    pub fn array_length_at(&self, uri: &Url, at: Position) -> bool {
        let Some(file) = self.file(uri) else {
            return false;
        };
        let Some(name) = identifier_at(&file.tree, at).filter(|name| name.text == "length") else {
            return false;
        };
        let path = path_to(&file.tree, name.start);
        path.iter().rev().nth(1).is_some_and(|access| {
            access
                .child("field")
                .is_some_and(|field| field.start == name.start)
                && self.is_array_length(access, file)
        })
    }

    /// Where jdtls finds an array's `length` read: the name of each method,
    /// constructor or field of the workspace that reads one.
    pub fn array_length_readers(&self) -> Vec<(&Url, &Syn)> {
        let mut readers = Vec::new();
        for file in self
            .files
            .iter()
            .filter(|file| !file.library && features(file.language).has_array_length_field())
        {
            if !file.text.contains(".length") {
                continue;
            }
            for access in file.tree.walk() {
                if !self.is_array_length(access, file) {
                    continue;
                }
                let path = path_to(&file.tree, access.start);
                let member = path.iter().rev().find_map(|node| match node.kind.as_str() {
                    "method_declaration"
                    | "constructor_declaration"
                    | "compact_constructor_declaration" => node.child("name"),
                    "variable_declarator"
                        if path.iter().any(|outer| outer.kind == "field_declaration")
                            && !path.iter().any(|inner| is_callable(inner)) =>
                    {
                        node.child("name")
                    }
                    _ => None,
                });
                if let Some(member) = member
                    && !readers.iter().any(|(uri, named): &(&Url, &Syn)| {
                        **uri == file.uri && named.start == member.start
                    })
                {
                    readers.push((&file.uri, member));
                }
            }
        }
        readers
    }

    /// The constructor `new Circle(…)` calls, else — for a class that
    /// declares none — the class itself, standing for its default one.
    pub fn created<'a>(&'a self, creation: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let created = creation.child("type")?;
        // `new Token.Character()` is Token's `Character`, not java.lang's.
        let declaration = self.of_type(&type_of_node(created), file)?;
        let arguments = creation.child("arguments").map(|at| (at, file));
        let constructor = self.member(&declaration, &declaration.name.text, arguments);
        // A record's canonical constructor, which it does not write, is not
        // one of fewer parameters it does.
        if declaration.node.kind == "record_declaration"
            && let Some(written) = &constructor
            && written.node.kind == "constructor_declaration"
        {
            let given = creation.child("arguments").map_or(0, |arguments| {
                arguments
                    .children
                    .iter()
                    .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                    .count()
            });
            if given != parameters_of(written.node).len()
                && given == components_of(declaration.node).len()
            {
                return Some(declaration);
            }
        }
        constructor.or(Some(declaration))
    }

    /// The constructor `super(…)` or `this(…)` calls, else the class it
    /// would be in.
    pub fn chained<'a>(&'a self, invocation: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let enclosing = self.enclosing(file, invocation.start)?;
        let declaration = if invocation.child("constructor")?.kind == "super" {
            self.supertype_of(&enclosing)?
        } else {
            enclosing
        };
        let arguments = invocation.child("arguments").map(|at| (at, file));
        let constructor = self.member(&declaration, &declaration.name.text, arguments);
        constructor.or(Some(declaration))
    }

    /// The one of several declarations a call's arguments pick, else the
    /// first.
    pub(super) fn chosen<'a>(
        &'a self,
        candidates: Vec<Found<'a>>,
        arguments: Option<&Syn>,
        from: &FileView,
    ) -> Option<Found<'a>> {
        let mut candidates = candidates;
        // A Kotlin `expect` declaration stands for the platform's `actual`.
        candidates.sort_by_key(|candidate| is_expected(candidate.node));
        if candidates.len() > 1
            && let Some(chosen) = self.overload(&candidates, arguments, from)
        {
            return Some(chosen);
        }
        // Where the overloads cannot be told apart, one that takes as many
        // arguments as are given, else the first.
        if let Some(arguments) = arguments {
            let given = passed_arguments(arguments, &from.tree).len();
            if let Some(at) = candidates
                .iter()
                .position(|candidate| parameters_of(candidate.node).len() == given)
            {
                return Some(candidates.swap_remove(at));
            }
        }
        candidates.into_iter().next()
    }

    /// The extension called `name` a value of type `receiver` has: one
    /// declared on its type before one declared on a supertype, and that
    /// before one declared on any type (`fun <T> T.also(…)`). Its type
    /// parameters are bound by the receiver: `first` of a `List<String>`
    /// returns a `String`.
    pub(super) fn extension<'a>(
        &'a self,
        receiver: &Type,
        name: &str,
        arguments: Option<&Syn>,
        given: Option<usize>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        self.extension_where(receiver, name, arguments, given, from, &|_| true)
    }

    /// The same, of the declarations that `keep` accepts.
    pub(super) fn extension_where<'a>(
        &'a self,
        receiver: &Type,
        name: &str,
        arguments: Option<&Syn>,
        given: Option<usize>,
        from: &'a FileView,
        keep: &dyn Fn(&Found<'a>) -> bool,
    ) -> Option<Found<'a>> {
        if !features(from.language).has_top_level_functions() {
            return None;
        }
        let (receiver, family) = self.receiver_family(receiver, from);
        let receivers: Vec<String> = family
            .iter()
            .map(|member| member.name.text.clone())
            .chain([receiver.name.clone(), "Any".to_owned(), "*".to_owned()])
            .chain(is_function_type(&receiver.name).then(|| "Function".to_owned()))
            .collect();
        let mut candidates = self.functions_named(name, from, Some(&receivers));
        candidates.retain(keep);
        self.nearest_extension(&receiver, &family, candidates, &[], arguments, given, from)
    }

    /// `receiver` as its extensions write it (by its simple name), and it
    /// with what it extends.
    pub(super) fn receiver_family<'a>(&'a self, receiver: &Type, from: &'a FileView) -> (Type, Vec<Found<'a>>) {
        let receiver = &features(from.language).receiver_type(receiver);
        let family = self.builtin_family(receiver, from);
        let mut simple = receiver.clone();
        if !is_function_type(&receiver.name)
            && let Some((_, last)) = receiver.name.rsplit_once('.')
        {
            simple.name = last.to_owned();
        }
        (simple, family)
    }

    /// The one of `candidates`, extensions by one name, that a value of type
    /// `receiver` has and `arguments` pick. `generics` names the type
    /// parameters of the classes the candidates are members of.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn nearest_extension<'a>(
        &'a self,
        receiver: &Type,
        family: &[Found<'a>],
        candidates: Vec<Found<'a>>,
        generics: &[String],
        arguments: Option<&Syn>,
        given: Option<usize>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        let function = is_function_type(&receiver.name);
        // Behind `Function` for a value of a function type.
        let anywhere = family.len() + if function { 3 } else { 1 };
        let mut ranked: Vec<(usize, Found<'a>)> = Vec::new();
        for candidate in candidates {
            let Some(mut written) = candidate.node.child("receiver").map(type_of_node) else {
                continue;
            };
            let full = written.clone();
            // `Assertion.Builder<T>` is the nested type `Builder`.
            if !is_function_type(&written.name)
                && let Some((_, simple)) = written.name.clone().rsplit_once('.')
            {
                written.name = simple.to_owned();
            }
            // `fun T.check()` of a `class Builder<T>`.
            let bound = candidate.bindings.get(&written.name);
            let substituted = bound.is_some();
            if let Some(bound) = bound {
                written = bound.clone();
            }
            let introduced = type_parameter_names(candidate.node);
            let mut bindings = candidate.bindings.clone();
            let distance = if introduced.contains(&written.name) {
                bindings.insert(written.name.clone(), receiver.clone());
                // `T : Closeable?` is as near as `Closeable` is: the more
                // specific bound wins over `T : AutoCloseable?`.
                bound_distance(candidate.node, &written.name, family).unwrap_or(anywhere)
            } else if written.name == "Any" || generics.contains(&written.name) {
                anywhere
            } else if function {
                let mut named = introduced.clone();
                named.extend(generics.iter().chain(candidate.bindings.keys()).cloned());
                let Some(rank) = self.function_receiver_rank(receiver, &written, &named, from)
                else {
                    continue;
                };
                rank
            } else if let Some(at) = family.iter().position(|member| {
                member.name.text == written.name
                    && (substituted || self.names_class(&full, candidate.file, member))
            }) {
                let declared = type_parameter_names(family[at].node);
                for (index, argument) in written.arguments.iter().enumerate() {
                    let bound = declared
                        .get(index)
                        .and_then(|parameter| family[at].bindings.get(parameter));
                    if let Some(bound) = bound.filter(|_| introduced.contains(&argument.name)) {
                        bindings.insert(argument.name.clone(), bound.clone());
                    }
                }
                at
            } else if family.is_empty() && written.name == receiver.name {
                // The builtin's own type parameters: by position.
                for (argument, actual) in written.arguments.iter().zip(&receiver.arguments) {
                    if introduced.contains(&argument.name) {
                        bindings.insert(argument.name.clone(), actual.clone());
                    }
                }
                0
            } else {
                continue;
            };
            ranked.push((
                distance,
                Found {
                    bindings,
                    ..candidate
                },
            ));
        }
        // An extension on a nearer receiver that takes other arguments is
        // no candidate: `xs.count { }` is `Iterable.count(predicate)`, not
        // `Collection.count()`.
        if let Some(given) = given
            && ranked.iter().any(|(_, found)| takes_arguments(found.node, given))
        {
            ranked.retain(|(_, found)| takes_arguments(found.node, given));
        }
        let nearest = ranked.iter().map(|(distance, _)| *distance).min()?;
        let mut candidates: Vec<Found<'a>> = ranked
            .into_iter()
            .filter(|(distance, _)| *distance == nearest)
            .map(|(_, found)| found)
            .collect();
        // A callable reference writes no arguments: one with exactly as many
        // parameters comes before one that needs a default or a `vararg`.
        if let (None, Some(given)) = (arguments, given)
            && candidates.iter().any(|found| parameters_of(found.node).len() == given)
        {
            candidates.retain(|found| parameters_of(found.node).len() == given);
        }
        self.chosen(candidates, arguments, from)
    }

    /// The Kotlin extension property `name` a value of type `receiver`
    /// has, where the file at `from` sees it (`val Circle.diameter`): one
    /// declared on its type or the nearest of its supertypes.
    pub fn extension_property<'a>(
        &'a self,
        receiver: &Type,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !features(from.language).has_extension_properties() {
            return None;
        }
        let receiver = &features(from.language).receiver_type(receiver);
        let mut receivers: Vec<String> = self
            .of_type(receiver, from)
            .map(|owner| {
                self.with_supertypes(&owner)
                    .iter()
                    .map(|member| member.name.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !receivers.contains(&receiver.name) {
            receivers.insert(0, receiver.name.clone());
        }
        receivers.push("Any".to_owned());
        let packages = self.packages_seen(from, Some(name));
        let mut best: Option<(usize, Found<'a>)> = None;
        // The libraries' files declaring an extension of one of those types
        // by that name, read now.
        let mut library_files: Vec<&'a FileView> = Vec::new();
        if let Some(libraries) = &self.libraries {
            for receiver in receivers.iter().map(String::as_str).chain(["*"]) {
                for candidate in libraries.declaring_function(&extension_key(receiver, name)) {
                    if packages.contains(&candidate.package)
                        && let Some(file) = self.library_file(&candidate)
                    {
                        library_files.push(file);
                    }
                }
            }
        }
        for file in std::iter::once(from)
            .chain(self.every_file())
            .chain(library_files)
        {
            let seen = std::ptr::eq(file, from)
                || (features(file.language).has_extension_properties()
                    && packages.contains(&self.package(file).unwrap_or_default()));
            if !seen || (!std::ptr::eq(file, from) && file.uri == from.uri) {
                continue;
            }
            for declaration in file
                .tree
                .children
                .iter()
                .filter(|node| node.kind == "field_declaration")
            {
                let Some(written) = declaration.child("receiver").map(type_of_node) else {
                    continue;
                };
                let named = declaration
                    .all("variable_declarator")
                    .find_map(|declarator| {
                        declarator
                            .child("name")
                            .filter(|declared| declared.text == name)
                    });
                // `val <T : Any> T.javaClass` extends any type, after the
                // types it names.
                let introduced = type_parameter_names(declaration);
                let generic = introduced.contains(&written.name);
                let rank = if is_function_type(&receiver.name) && !generic && written.name != "Any"
                {
                    self.function_receiver_rank(receiver, &written, &introduced, from)
                } else {
                    receivers
                        .iter()
                        .position(|known| *known == written.name)
                        // Behind `Function` for a value of a function type.
                        .map(|at| at + if is_function_type(&receiver.name) { 3 } else { 0 })
                        .or_else(|| generic.then_some(receivers.len() + 3))
                };
                let (Some(named), Some(rank)) = (named, rank) else {
                    continue;
                };
                if best.as_ref().is_none_or(|(nearest, _)| rank < *nearest) {
                    best = Some((
                        rank,
                        Found {
                            file,
                            node: declaration,
                            name: named,
                            bindings: Bindings::new(),
                        },
                    ));
                }
            }
        }
        best.map(|(_, found)| found)
    }

    /// The top-level function `name` of `package`, where `from` sees it:
    /// one that extends a type of the workspace too.
    pub fn top_level_function_in<'a>(
        &'a self,
        package: &str,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        let own = self
            .every_file()
            .filter(|file| self.package(file).as_deref() == Some(package))
            .find_map(|file| {
                top_level_functions(file).find_map(|function| {
                    let named = function.child("name").filter(|named| named.text == name)?;
                    Some(Found {
                        file,
                        node: function,
                        name: named,
                        bindings: Bindings::new(),
                    })
                })
            });
        let extensions: &[String] = &[];
        own.or_else(|| {
            self.functions_named(name, from, None)
                .into_iter()
                .chain(self.functions_named(name, from, Some(extensions)))
                .find(|function| self.package(function.file).as_deref() == Some(package))
        })
    }

    /// The extension function `name` declared on the type `receiver`, where
    /// the file at `from` sees it (`Char.isWhitespace`).
    pub fn extension_function<'a>(
        &'a self,
        receiver: &str,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        let receivers = [receiver.to_owned()];
        self.functions_named(name, from, Some(&receivers))
            .into_iter()
            .find(|function| {
                function
                    .node
                    .child("receiver")
                    .is_some_and(|written| type_of_node(written).name == receiver)
            })
    }

    /// The top-level functions called `name` the file at `from` sees: its
    /// own, then those of its package, of what it imports and of its
    /// language's default imports, in the workspace and in its libraries.
    /// With `receivers`, the extensions of those types (`*` for one
    /// declared on its own type parameter), else the functions that extend
    /// nothing.
    pub(super) fn functions_named<'a>(
        &'a self,
        name: &str,
        from: &'a FileView,
        receivers: Option<&[String]>,
    ) -> Vec<Found<'a>> {
        let extensions = receivers.is_some();
        let packages = self.packages_seen(from, Some(name));
        let mut found = Vec::new();
        let mut read: Vec<&Url> = Vec::new();
        let mut collect = |file: &'a FileView, found: &mut Vec<Found<'a>>| {
            if read.contains(&&file.uri) {
                return;
            }
            read.push(&file.uri);
            for function in top_level_functions(file) {
                if function.child("receiver").is_some() != extensions {
                    continue;
                }
                if let Some(named) = function.child("name").filter(|named| named.text == name) {
                    found.push(Found {
                        file,
                        node: function,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        };
        collect(from, &mut found);
        for file in self.every_file() {
            let package = self.package(file).unwrap_or_default();
            if file.language == from.language && packages.contains(&package) {
                collect(file, &mut found);
            }
        }
        if let Some(libraries) = &self.libraries {
            let candidates: Vec<LibraryFile> = match receivers {
                Some(receivers) => receivers
                    .iter()
                    .flat_map(|receiver| {
                        libraries.declaring_function(&extension_key(receiver, name))
                    })
                    .collect(),
                None => libraries.declaring_function(name),
            };
            for package in &packages {
                let wanted: Vec<LibraryFile> = candidates
                    .iter()
                    .filter(|candidate| candidate.package == *package)
                    .cloned()
                    .collect();
                for candidate in wanted {
                    if let Some(file) = self.library_file(&candidate) {
                        collect(file, &mut found);
                    }
                }
            }
        }
        found
    }
}

impl Snapshot {
    /// The packages whose top-level declarations the file at `from` sees
    /// without qualifying them: its own, those it imports on demand, its
    /// language's default imports and, for `name`, the package an import
    /// of that name imports it from. Every import counts when no name is
    /// asked for.
    pub(super) fn packages_seen(&self, from: &FileView, name: Option<&str>) -> Vec<String> {
        let mut packages = vec![self.package(from).unwrap_or_default()];
        for import in imports(from) {
            let names_it = name.is_none_or(|name| import.last_segment() == name);
            if import.wildcard {
                packages.push(import.name.clone());
            } else if names_it {
                packages.push(import.qualifier().to_owned());
            }
        }
        packages.extend(
            features(from.language)
                .implicit_packages()
                .iter()
                .map(|package| (*package).to_owned()),
        );
        packages
    }

    /// The names of the top-level functions starting with `prefix` the
    /// file at `from` sees in its libraries: `println` of `prin`. Nothing
    /// is offered before a name is begun. `at` is where the name is written:
    /// an extension of a namesake of an implicit receiver there is left out.
    pub fn function_names(&self, prefix: &str, from: &FileView, at: Position) -> Vec<String> {
        let libraries = self.libraries.as_ref();
        if prefix.is_empty() || !features(from.language).has_top_level_functions() {
            return Vec::new();
        }
        let packages = self.packages_seen(from, None);
        let implicit = self
            .implicit_receiver(from, at)
            .and_then(|receiver| self.of_type(&receiver, from))
            .map(|owner| self.with_supertypes(&owner))
            .unwrap_or_default();
        let mut names: Vec<String> = Vec::new();
        for file in self.every_file().filter(|file| !file.library) {
            if !packages.contains(&self.package(file).unwrap_or_default()) {
                continue;
            }
            // An extension is called with its receiver as the first argument.
            for function in top_level_functions(file) {
                if let Some(named) = function
                    .child("name")
                    .filter(|named| named.text.starts_with(prefix))
                    && !names.contains(&named.text)
                    && function
                        .child("receiver")
                        .is_none_or(|written| self.fits_family(&type_of_node(written), file, &implicit))
                {
                    names.push(named.text.clone());
                }
            }
        }
        for (key, files) in libraries
            .map(|libraries| libraries.functions_starting(prefix))
            .unwrap_or_default()
        {
            let seen = files.iter().any(|file| packages.contains(&file.package));
            if !key.contains('.') && seen && !names.contains(&key) {
                names.push(key);
            }
        }
        names
    }
}

/// Where in `family` the bound of the type parameter `variable` of
/// `declaration` is, when the receiver's type has it.
fn bound_distance(declaration: &Syn, variable: &str, family: &[Found<'_>]) -> Option<usize> {
    let parameter = declaration
        .child("type_parameters")?
        .all("type_parameter")
        .find(|parameter| {
            parameter
                .first("type_identifier")
                .is_some_and(|name| name.text == variable)
        })?;
    let bound = erased_bound_of(parameter)?;
    family
        .iter()
        .position(|member| member.name.text == bound.name)
}

/// Whether a function takes `given` arguments given by position: as many
/// as it has parameters, or fewer where the rest have defaults or are a
/// `vararg`.
pub(super) fn takes_arguments(function: &Syn, given: usize) -> bool {
    let parameters = parameters_of(function);
    let defaulted = defaulted_parameters(function);
    // Kotlin spec, Function declaration: the parameters after a `vararg`
    // take no positional argument, so each needs a default value.
    if let Some(at) = vararg_index(function) {
        return given >= at
            && defaulted
                .get(at + 1..)
                .is_some_and(|rest| rest.iter().all(|defaulted| *defaulted));
    }
    given <= parameters.len()
        && defaulted
            .get(given..)
            .is_some_and(|rest| rest.iter().all(|defaulted| *defaulted))
}

/// Whether a library marks the extension `@HidesMembers`: a call it fits
/// goes to it, not to the member of the same name.
fn hides_members(declaration: &Syn) -> bool {
    declaration
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.text.contains("HidesMembers"))
}

/// Kotlin (spec, "Property declaration scopes"): a local value or a for-loop
/// variable is bound only after its own declaration, so a same-named
/// reference in its initializer, delegate or container expression does not
/// see it. For a for-loop variable the scope is the body. Java keeps the
/// old rule: a Java local is in scope in its own initializer.
fn in_own_declaration(file: &FileView, declaration: &Syn, identifier: &Syn, at: Position) -> bool {
    if file.language != Language::Kotlin || at <= identifier.end {
        return false;
    }
    let scope_starts = match declaration.kind.as_str() {
        "local_variable_declaration" => declaration.end,
        "enhanced_for_statement" => declaration
            .child("body")
            .map_or(declaration.end, |body| body.start),
        _ => return false,
    };
    at < scope_starts
}
