//! Where the two languages meet: rules that depend on both the file a name
//! is written in (the consumer) and the file its declaration lives in (the
//! owner). They answer from the two languages alone, so lookup, references,
//! rename and hover cannot disagree about them; each caller keeps reading
//! its own trees.

use crate::language::Language;

/// Whether a file of `consumer` reaches a Kotlin `object` or companion
/// through the static field it is compiled to (`Registry.INSTANCE`,
/// `Circle.Companion`).
pub fn reads_singleton_fields(consumer: Language) -> bool {
    matches!(consumer, Language::Java)
}

/// Whether a type of `owner` read from `consumer` is a Kotlin singleton
/// reached through its compiled static field.
pub fn is_singleton_field_owner(consumer: Language, owner: Language) -> bool {
    matches!((consumer, owner), (Language::Java, Language::Kotlin))
}

/// Whether a file of `consumer` calls a Kotlin top-level function through
/// the facade class its file is compiled to (`ShapesKt.unitCircle()`).
pub fn calls_through_facade_classes(consumer: Language) -> bool {
    matches!(consumer, Language::Java)
}

/// Whether the top-level declarations of a file written in `language` are
/// compiled to a facade class of that file.
pub fn has_facade_class(language: Language) -> bool {
    matches!(language, Language::Kotlin)
}

/// Whether `consumer` calls the declaration of `owner` through the
/// accessors the property is compiled to (`getRadius()` of `val radius`).
pub fn calls_property_accessors(consumer: Language, owner: Language) -> bool {
    matches!((consumer, owner), (Language::Java, Language::Kotlin))
}

/// Whether `consumer` must handle the checked exceptions that `@Throws` on a
/// declaration of `owner` adds to the method it compiles to.
pub fn sees_kotlin_throws(consumer: Language, owner: Language) -> bool {
    matches!((consumer, owner), (Language::Java, Language::Kotlin))
}

/// The class names written in a `@Throws(…)` annotation, as written
/// (`@Throws(IOException::class, exceptionClasses = [A::class])` gives
/// `IOException` and `A`). Empty where the text is not a `@Throws`.
pub fn throws_class_names(annotation: &str) -> Vec<String> {
    let text = annotation.trim();
    let Some(rest) = text.strip_prefix('@') else {
        return Vec::new();
    };
    let rest = rest.strip_prefix("file:").unwrap_or(rest);
    let Some((name, arguments)) = rest.split_once('(') else {
        return Vec::new();
    };
    let name = name.trim();
    if name != "Throws" && name != "kotlin.jvm.Throws" {
        return Vec::new();
    }
    let arguments = arguments.trim_end().trim_end_matches(')');
    arguments
        .split(',')
        .filter_map(|part| {
            let part = part.rsplit('=').next().unwrap_or(part);
            let part = part.trim().trim_start_matches('[').trim_end_matches(']');
            let class = part.trim().strip_suffix("::class")?.trim();
            (!class.is_empty()).then(|| class.split_whitespace().collect())
        })
        .collect()
}

/// Whether the Kotlin LSP answers nothing for a Kotlin call of the
/// accessor a Java record makes for a component (`pair.left()`): the
/// accessor is not written in the Java file.
pub fn finds_no_record_accessor(consumer: Language, owner: Language) -> bool {
    matches!((consumer, owner), (Language::Kotlin, Language::Java))
}

/// Whether `consumer` reads a Java collection class as the Kotlin collection
/// type it maps to ([`kotlin_type_of_java_class`]), with that type's members
/// (`entries` of a `HashMap`).
pub fn reads_java_collections_as_kotlin(consumer: Language) -> bool {
    matches!(consumer, Language::Kotlin)
}

/// Whether a file of `consumer` can read a property of a Java class that
/// is a getter there.
pub fn reads_getters_as_properties(consumer: Language) -> bool {
    matches!(consumer, Language::Kotlin)
}

/// Whether `consumer` reads a member of `owner` as a property by way of
/// the Java getter: `radius` of `getRadius()`, and the getter instead of a
/// private field of that name.
pub fn reads_getter_as_property(consumer: Language, owner: Language) -> bool {
    matches!((consumer, owner), (Language::Kotlin, Language::Java))
}

/// The language that reaches a declaration of `owner` by another name, and
/// the names it writes: a Kotlin property through its Java `getRadius()`
/// and `setRadius()`, a Java getter read from Kotlin as the property
/// `radius`. `property` says the declaration is a Kotlin property;
/// `getter` that it is a Java method without parameters. `jvm_name` is the
/// `@JvmName` of a Kotlin function: Java calls it by that name.
pub fn accessor_names(
    owner: Language,
    name: &str,
    property: bool,
    getter: bool,
    jvm_name: Option<String>,
) -> Option<(Language, Vec<String>)> {
    let capitalized = |rest: &str| {
        let mut characters = rest.chars();
        characters
            .next()
            .map(|first| format!("{}{}", first.to_uppercase(), characters.as_str()))
    };
    match owner {
        Language::Kotlin if property => {
            let names = match name
                .strip_prefix("is")
                .filter(|rest| rest.starts_with(char::is_uppercase))
            {
                Some(rest) => vec![name.to_owned(), format!("set{rest}")],
                None => capitalized(name)
                    .map(|rest| vec![format!("get{rest}"), format!("set{rest}")])
                    .unwrap_or_default(),
            };
            Some((Language::Java, names))
        }
        // A Kotlin override of a Java getter is read as the property too,
        // by Kotlin.
        _ if getter && jvm_name.is_none() => {
            let property = name.strip_prefix("get").and_then(|rest| {
                let mut characters = rest.chars();
                characters
                    .next()
                    .filter(|first| first.is_uppercase())
                    .map(|first| format!("{}{}", first.to_lowercase(), characters.as_str()))
            });
            Some((Language::Kotlin, property.into_iter().collect()))
        }
        Language::Kotlin => jvm_name.map(|written| (Language::Java, vec![written])),
        _ => None,
    }
}

/// How a Kotlin property is compiled, as Java sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PropertyOnJvm {
    /// Java cannot name it (a companion's property read through `Companion`).
    Hidden,
    /// A field of the class.
    Field { is_static: bool },
    /// A getter, and a setter when the property is `var`.
    Accessors { is_static: bool },
}

/// How the Kotlin property is compiled. `singleton` says it is declared in
/// an `object`, `in_companion` in a class's companion object. `const val`,
/// `@JvmField` and `lateinit` make a field; in a singleton that field is
/// static, and only `@JvmStatic` makes the accessors static. A companion's
/// other properties are reached through `Companion`.
pub fn kotlin_property_on_jvm(
    constant: bool,
    jvm_field: bool,
    lateinit: bool,
    jvm_static: bool,
    singleton: bool,
    in_companion: bool,
) -> PropertyOnJvm {
    if singleton || in_companion {
        if constant || jvm_field || lateinit {
            return PropertyOnJvm::Field { is_static: true };
        }
        if jvm_static {
            return PropertyOnJvm::Accessors { is_static: true };
        }
        if in_companion {
            return PropertyOnJvm::Hidden;
        }
        return PropertyOnJvm::Accessors { is_static: false };
    }
    if jvm_field || lateinit {
        PropertyOnJvm::Field { is_static: false }
    } else {
        PropertyOnJvm::Accessors { is_static: false }
    }
}

/// What a declaration is on the JVM, whichever language wrote it.
pub enum JvmKind {
    /// A type, shown by its qualified name.
    Class,
    Field,
    Method,
    /// A constructor, shown as `Owner.Name(parameters)`.
    Constructor,
}

/// A member of a class as the class file has it: where a Java file sees a
/// Kotlin declaration. Built on demand for the one symbol asked about.
pub struct JvmMember {
    pub kind: JvmKind,
    /// The qualified name of the class that holds it (the type itself for
    /// [`JvmKind::Class`]).
    pub owner: String,
    pub name: String,
    /// The type of a field, the return type of a method.
    pub returns: String,
    /// `(type, name)` of each parameter of a method.
    pub parameters: Vec<(String, String)>,
    /// Modifier words a field shows (`static final`).
    pub modifiers: Vec<&'static str>,
    /// The value of a constant field.
    pub constant: Option<String>,
}

/// The `N` of `componentN`, the function a Kotlin `data class` makes for its
/// N-th primary constructor property. `None` for any other name.
pub fn component_number(written: &str) -> Option<usize> {
    written
        .strip_prefix("component")
        .filter(|digits| !digits.starts_with('0'))
        .and_then(|digits| digits.parse().ok())
}

/// What a Java file's name for a Kotlin property stands for.
pub enum AccessorUse {
    /// The property's own field (`@JvmField`, `const`).
    Field,
    Getter,
    Setter,
}

/// How a Java file reads the property `property` by the name `written`:
/// `getRadius` and `isEmpty` are the getter, `setRadius` the setter, the
/// property's own name its field.
pub fn accessor_use(property: &str, written: &str) -> AccessorUse {
    if written == property {
        return AccessorUse::Field;
    }
    if written.starts_with("set") {
        AccessorUse::Setter
    } else {
        AccessorUse::Getter
    }
}

/// The accessor names a Kotlin property `name` is compiled to: the getter,
/// and the setter written as Java does.
pub fn accessor_method_names(name: &str) -> (String, String) {
    let mut characters = name.chars();
    let capitalized = characters
        .next()
        .map(|first| format!("{}{}", first.to_uppercase(), characters.as_str()))
        .unwrap_or_default();
    match name
        .strip_prefix("is")
        .filter(|rest| rest.starts_with(char::is_uppercase))
    {
        Some(rest) => (name.to_owned(), format!("set{rest}")),
        None => (format!("get{capitalized}"), format!("set{capitalized}")),
    }
}

/// What Java's `written` name of the Kotlin property `property` becomes when
/// the property is renamed to `new_name`: the getter, the setter or the field
/// keeps its own prefix.
pub fn renamed_accessor(property: &str, written: &str, new_name: &str) -> String {
    let (getter, setter) = accessor_method_names(new_name);
    match accessor_use(property, written) {
        AccessorUse::Field => new_name.to_owned(),
        AccessorUse::Getter => getter,
        AccessorUse::Setter => setter,
    }
}

/// What hover of a Java file shows of a member, as JDT writes a class file
/// member: `double com.demo.Circle.getRadius()`,
/// `static final int com.demo.Limits.MAX = 3`.
pub fn java_hover_signature(member: &JvmMember) -> String {
    match member.kind {
        JvmKind::Class => member.owner.clone(),
        JvmKind::Field => {
            let modifiers: String = member
                .modifiers
                .iter()
                .map(|word| format!("{word} "))
                .collect();
            let value = member
                .constant
                .as_ref()
                .map(|value| format!(" = {value}"))
                .unwrap_or_default();
            format!(
                "{modifiers}{} {}.{}{value}",
                member.returns, member.owner, member.name
            )
        }
        JvmKind::Constructor => {
            let parameters: Vec<String> = member
                .parameters
                .iter()
                .map(|(written, name)| format!("{written} {name}"))
                .collect();
            format!(
                "{}.{}({})",
                member.owner,
                member.name,
                parameters.join(", ")
            )
        }
        JvmKind::Method => {
            let parameters: Vec<String> = member
                .parameters
                .iter()
                .map(|(written, name)| format!("{written} {name}"))
                .collect();
            format!(
                "{} {}.{}({})",
                member.returns,
                member.owner,
                member.name,
                parameters.join(", ")
            )
        }
    }
}

/// The JVM type of a Kotlin type written by its simple name: `Int` is
/// `int` (`Integer` when it can be null), `Unit` is `void`, `Any` is
/// `Object`. A name that is the same in both is `None`.
pub fn jvm_type_of_kotlin(name: &str, nullable: bool) -> Option<&'static str> {
    let (primitive, boxed) = match name {
        "Int" => ("int", "Integer"),
        "Long" => ("long", "Long"),
        "Short" => ("short", "Short"),
        "Byte" => ("byte", "Byte"),
        "Double" => ("double", "Double"),
        "Float" => ("float", "Float"),
        "Boolean" => ("boolean", "Boolean"),
        "Char" => ("char", "Character"),
        "Unit" => return Some("void"),
        "Any" => return Some("Object"),
        _ => return None,
    };
    Some(if nullable { boxed } else { primitive })
}

/// The Java class a Kotlin collection interface stands for on the JVM,
/// whose members a Kotlin value of it has beside its own
/// (`spliterator()` of a `Collection<String>`), and whether the Kotlin
/// type is the mutable one, which also has the Java members that change it.
pub fn mapped_java_collection(package: &str, name: &str) -> Option<(&'static str, bool)> {
    // `kotlin.CharSequence` stands for `java.lang.CharSequence`, of which
    // Kotlin lists only the JDK members it knows ([`shows_mapped_java_member`]).
    // `kotlin.String` stands for `java.lang.String` the same way.
    match (package, name) {
        ("kotlin", "CharSequence") => return Some(("java.lang.CharSequence", false)),
        ("kotlin", "String") => return Some(("java.lang.String", false)),
        _ => {}
    }
    if package != "kotlin.collections" {
        return None;
    }
    let (java, mutable) = match name {
        "Iterable" => ("java.lang.Iterable", false),
        "MutableIterable" => ("java.lang.Iterable", true),
        "Collection" => ("java.util.Collection", false),
        "MutableCollection" => ("java.util.Collection", true),
        "List" => ("java.util.List", false),
        "MutableList" => ("java.util.List", true),
        "Set" => ("java.util.Set", false),
        "MutableSet" => ("java.util.Set", true),
        "Map" => ("java.util.Map", false),
        "MutableMap" => ("java.util.Map", true),
        "Iterator" => ("java.util.Iterator", false),
        "MutableIterator" => ("java.util.Iterator", true),
        "ListIterator" => ("java.util.ListIterator", false),
        "MutableListIterator" => ("java.util.ListIterator", true),
        _ => return None,
    };
    Some((java, mutable))
}

/// The Java class that a Kotlin type stands for and whose getters Kotlin
/// reads as properties of it (`getStackTrace()` of `kotlin.Throwable`).
pub fn java_class_of_kotlin_type(package: &str, name: &str) -> Option<&'static str> {
    match (package, name) {
        ("kotlin", "Throwable") => Some("java.lang.Throwable"),
        _ => None,
    }
}

/// The Kotlin collection type a Java collection class written in a Kotlin
/// file is: the mutable one, as Kotlin reads `java.util.Iterator<String>`
/// as `MutableIterator<String>` (the inverse of [`mapped_java_collection`]).
/// The type is in `kotlin.collections`.
pub fn kotlin_type_of_java_class(package: &str, name: &str) -> Option<&'static str> {
    match (package, name) {
        ("java.lang", "Iterable") => Some("MutableIterable"),
        ("java.util", "Collection") => Some("MutableCollection"),
        ("java.util", "List") => Some("MutableList"),
        ("java.util", "Set") => Some("MutableSet"),
        ("java.util", "Map") => Some("MutableMap"),
        ("java.util", "Iterator") => Some("MutableIterator"),
        ("java.util", "ListIterator") => Some("MutableListIterator"),
        _ => None,
    }
}

/// Whether the Java class `package.name` is one Kotlin reads as a read-only
/// collection, declared `out` in Kotlin (`java.lang.Iterable` is
/// `Iterable<out T>`). A star projection of such a class reads its
/// parameter as the upper bound.
pub fn is_read_only_java_collection(package: &str, name: &str) -> bool {
    matches!(
        (package, name),
        ("java.lang", "Iterable")
            | ("java.util", "Collection" | "List" | "Set" | "Iterator" | "ListIterator")
    )
}

/// Whether Kotlin lists the member `name` that the JDK adds to the Java
/// class `package.name`, which it maps to a type of its own. The Kotlin
/// compiler lists the JDK members it knows (`chars()` and `codePoints()`
/// of `CharSequence`) and none a later JDK adds (`getChars` of JDK 25).
pub fn lists_mapped_java_member(package: &str, class: &str, name: &str) -> bool {
    matches!(
        (package, class, name),
        ("java.lang", "CharSequence", "chars" | "codePoints")
            | ("java.lang", "Iterable", "forEach" | "spliterator")
            | ("java.util", "Iterator", "forEachRemaining")
    ) || is_listed_throwable_member(package, class, name)
}

/// Kotlin's `Throwable` declares `message` and `cause` itself, so the Java
/// getters of them are not listed; every other public member of the JDK
/// class is (`localizedMessage`, `initCause`, `printStackTrace`).
fn is_listed_throwable_member(package: &str, class: &str, name: &str) -> bool {
    (package, class) == ("java.lang", "Throwable") && !matches!(name, "getMessage" | "getCause")
}

/// The property a Java getter reads as in Kotlin (`getAbsolutePath()` is
/// `absolutePath`, `isArray()` returning `boolean` is `isArray`), none for
/// a method that is not one. `returns_boolean` says what it returns.
pub fn synthetic_property(method: &str, returns_boolean: bool) -> Option<String> {
    if let Some(rest) = method.strip_prefix("get")
        && rest.starts_with(char::is_uppercase)
    {
        // `getURLString` is `urlString`, `getId` is `id`: the capitals
        // at the start go lower, but the last one when a lower case
        // letter follows it.
        let letters: Vec<char> = rest.chars().collect();
        let capitals = letters
            .iter()
            .take_while(|letter| letter.is_uppercase())
            .count();
        let lowered = if capitals == letters.len() || capitals == 1 {
            capitals
        } else {
            capitals - 1
        };
        return Some(
            letters
                .iter()
                .enumerate()
                .map(|(at, letter)| {
                    if at < lowered {
                        letter.to_lowercase().to_string()
                    } else {
                        letter.to_string()
                    }
                })
                .collect(),
        );
    }
    (returns_boolean
        && method
            .strip_prefix("is")
            // The char after `is` must not be a lower case letter, so a digit
            // qualifies (`is5xxServerError`).
            .is_some_and(|rest| rest.chars().next().is_some_and(|first| !first.is_lowercase())))
    .then(|| method.to_owned())
}

/// The JVM getter of a Kotlin property: `getElements` of `elements`. A
/// property named `isX` is its own getter, so there is none to add.
pub fn kotlin_getter(property: &str) -> Option<String> {
    let mut letters = property.chars();
    let first = letters.next()?;
    if property.strip_prefix("is").is_some_and(|rest| rest.starts_with(char::is_uppercase)) {
        return None;
    }
    Some(format!("get{}{}", first.to_uppercase(), letters.as_str()))
}

/// The setter that makes the property of a Java getter (see
/// [`synthetic_property`]) one Kotlin can also write: `setSize` of
/// `getSize`, `setEmpty` of `isEmpty`. Kotlin pairs the two only when the
/// setter takes one value of the type the getter returns and returns
/// nothing; the caller checks that.
pub fn setter_of_getter(getter: &str) -> Option<String> {
    let rest = getter
        .strip_prefix("get")
        .or_else(|| getter.strip_prefix("is"))?;
    rest.starts_with(char::is_uppercase)
        .then(|| format!("set{rest}"))
}

/// Whether Kotlin maps the Java class `package.name` to a type of its own,
/// whose members are not the Java class's: a Kotlin value of it has what
/// the Kotlin type declares (`String.plus`, `Number.toInt`, `Iterator.next`),
/// which the Java sources do not show.
pub fn is_mapped_java_class(package: &str, name: &str) -> bool {
    match package {
        "java.lang" => matches!(
            name,
            "String"
                | "CharSequence"
                | "Number"
                | "Byte"
                | "Short"
                | "Integer"
                | "Long"
                | "Float"
                | "Double"
                | "Boolean"
                | "Character"
                | "Enum"
                | "Throwable"
                | "Iterable"
        ),
        "java.util" => matches!(
            name,
            "Collection" | "List" | "Set" | "Map" | "Iterator" | "ListIterator" | "Entry"
        ),
        _ => false,
    }
}

/// Whether the Java members of the mapped class are listed after the
/// extensions: all but those of `Throwable`, which Kotlin lists with the
/// members of the class.
pub fn adds_after_extensions(package: &str, name: &str) -> bool {
    is_mapped_java_class(package, name) && name != "Throwable"
}

/// Whether Kotlin's own type for the mapped Java class `package.name`, or the
/// JDK members Kotlin lists on it ([`lists_mapped_java_member`]), has a
/// member called `member` (the whole list: `length`, `get` and
/// `subSequence` of `CharSequence`, `iterator` of `Iterable`). The Java
/// sources show a different set (`charAt`), so a name Java declares is
/// found there. `None` where the list of the class is not known here: a
/// name is then taken to be declared.
pub fn kotlin_declares_mapped_member(package: &str, name: &str, member: &str) -> Option<bool> {
    match (package, name) {
        ("java.lang", "CharSequence") => Some(
            matches!(member, "length" | "get" | "subSequence")
                || lists_mapped_java_member(package, name, member),
        ),
        ("java.lang", "Iterable") => {
            Some(member == "iterator" || lists_mapped_java_member(package, name, member))
        }
        // The Kotlin collections declare the members of their Java classes
        // and these names only they have.
        ("java.util", "Collection" | "List" | "Set" | "Map" | "Iterator" | "ListIterator") => {
            Some(matches!(member, "keys" | "entries" | "removeAt"))
        }
        ("java.util", "Entry") => Some(matches!(member, "key" | "value")),
        _ => None,
    }
}

/// Whether `name` is a member Kotlin gives its collections itself
/// (`stream()`, `parallelStream()`), typed without platform types.
pub fn is_kotlin_stream_member(name: &str) -> bool {
    matches!(name, "stream" | "parallelStream")
}

/// Whether Kotlin shows the member `name` of the Java class `java` that
/// [`mapped_java_collection`] gives: for `java.lang.CharSequence` only what
/// [`lists_mapped_java_member`] names (its `length()` is the property
/// `length`), for a collection all but what [`hides_mapped_java_member`] hides.
pub fn shows_mapped_java_member(java: &str, name: &str, mutable: bool) -> bool {
    if matches!(java, "java.lang.CharSequence" | "java.lang.String") {
        return lists_mapped_java_member("java.lang", "CharSequence", name);
    }
    !hides_mapped_java_member(name, mutable)
}

/// Whether a member of a mapped Java collection class
/// ([`mapped_java_collection`]) is hidden from Kotlin: `toArray`, one
/// Kotlin reads as a property of the collection (`size()` is `size`,
/// `entrySet()` is `entries`), a member that changes the collection on a
/// read-only Kotlin type.
pub fn hides_mapped_java_member(name: &str, mutable: bool) -> bool {
    const PROPERTIES: &[&str] = &["size", "keySet", "values", "entrySet"];
    // Added by JDK 21; Kotlin has `first()` and `last()` for them, and
    // `reversed()` of `Iterable` stands for `List.reversed()`.
    const HIDDEN: &[&str] = &["getFirst", "getLast", "reversed"];
    const CHANGING: &[&str] = &[
        "add",
        "addAll",
        "addFirst",
        "addLast",
        "clear",
        "compute",
        "computeIfAbsent",
        "computeIfPresent",
        "merge",
        "put",
        "putAll",
        "putIfAbsent",
        "remove",
        "removeAll",
        "removeFirst",
        "removeIf",
        "removeLast",
        "replace",
        "replaceAll",
        "retainAll",
        "set",
        "sort",
    ];
    name == "toArray"
        || HIDDEN.contains(&name)
        || PROPERTIES.contains(&name)
        || (!mutable && CHANGING.contains(&name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kotlin_string_stands_for_java_lang_string_with_the_listed_members() {
        assert_eq!(
            mapped_java_collection("kotlin", "String"),
            Some(("java.lang.String", false))
        );
        assert_eq!(
            mapped_java_collection("kotlin", "CharSequence"),
            Some(("java.lang.CharSequence", false))
        );
        assert_eq!(mapped_java_collection("kotlin", "Map"), None);
        // Only the names listed for the char sequence show, on the String too.
        assert!(shows_mapped_java_member("java.lang.String", "codePoints", false));
        assert!(shows_mapped_java_member("java.lang.String", "chars", false));
        assert!(!shows_mapped_java_member("java.lang.String", "length", false));
        assert!(!shows_mapped_java_member("java.lang.String", "getBytes", false));
    }

    #[test]
    fn kotlin_lists_the_functional_members_of_the_java_iteration_classes() {
        assert_eq!(
            mapped_java_collection("kotlin", "CharSequence"),
            Some(("java.lang.CharSequence", false))
        );
        assert!(shows_mapped_java_member(
            "java.lang.CharSequence",
            "chars",
            false
        ));
        assert!(shows_mapped_java_member(
            "java.lang.CharSequence",
            "codePoints",
            false
        ));
        assert!(!shows_mapped_java_member(
            "java.lang.CharSequence",
            "length",
            false
        ));
        assert!(!shows_mapped_java_member("java.util.List", "toArray", true));
        assert!(lists_mapped_java_member("java.lang", "Iterable", "forEach"));
        assert!(lists_mapped_java_member(
            "java.util",
            "Iterator",
            "forEachRemaining"
        ));
        assert!(lists_mapped_java_member(
            "java.lang",
            "Iterable",
            "spliterator"
        ));
    }

    #[test]
    fn kotlin_declares_the_whole_member_list_of_the_classes_it_knows() {
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "CharSequence", "length"),
            Some(true)
        );
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "CharSequence", "get"),
            Some(true)
        );
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "CharSequence", "chars"),
            Some(true)
        );
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "CharSequence", "allMissing"),
            Some(false)
        );
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "Iterable", "iterator"),
            Some(true)
        );
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "Iterable", "hasMissing"),
            Some(false)
        );
        assert_eq!(
            kotlin_declares_mapped_member("java.lang", "String", "size"),
            None
        );
    }

    #[test]
    fn a_kotlin_property_is_compiled_to_what_java_names() {
        use PropertyOnJvm::*;
        assert_eq!(
            kotlin_property_on_jvm(true, false, false, false, true, false),
            Field { is_static: true }
        );
        assert_eq!(
            kotlin_property_on_jvm(false, false, false, false, true, false),
            Accessors { is_static: false }
        );
        assert_eq!(
            kotlin_property_on_jvm(false, false, false, true, false, true),
            Accessors { is_static: true }
        );
        assert_eq!(
            kotlin_property_on_jvm(false, false, false, false, false, true),
            Hidden
        );
        assert_eq!(
            kotlin_property_on_jvm(false, false, false, false, false, false),
            Accessors { is_static: false }
        );
        assert_eq!(
            accessor_method_names("radius"),
            ("getRadius".to_owned(), "setRadius".to_owned())
        );
        assert_eq!(
            accessor_method_names("isOpen"),
            ("isOpen".to_owned(), "setOpen".to_owned())
        );
        assert_eq!(jvm_type_of_kotlin("Int", false), Some("int"));
        assert_eq!(jvm_type_of_kotlin("Int", true), Some("Integer"));
        assert_eq!(jvm_type_of_kotlin("String", false), None);
    }

    #[test]
    fn a_getter_reads_as_the_property_kotlin_names() {
        assert_eq!(
            synthetic_property("getAbsolutePath", false).as_deref(),
            Some("absolutePath")
        );
        assert_eq!(synthetic_property("getId", false).as_deref(), Some("id"));
        assert_eq!(synthetic_property("getURL", false).as_deref(), Some("url"));
        assert_eq!(
            synthetic_property("getURLString", false).as_deref(),
            Some("urlString")
        );
        assert_eq!(
            synthetic_property("isArray", true).as_deref(),
            Some("isArray")
        );
        assert_eq!(synthetic_property("isArray", false), None);
        assert_eq!(
            synthetic_property("is5xxServerError", true).as_deref(),
            Some("is5xxServerError")
        );
        assert_eq!(synthetic_property("issue", true), None);
        assert_eq!(synthetic_property("is", true), None);
        assert_eq!(synthetic_property("get", false), None);
        assert_eq!(synthetic_property("getaway", false), None);
    }

    #[test]
    fn a_setter_pairs_with_the_getter_of_its_name() {
        assert_eq!(setter_of_getter("getSize").as_deref(), Some("setSize"));
        assert_eq!(setter_of_getter("isEmpty").as_deref(), Some("setEmpty"));
        assert_eq!(setter_of_getter("getaway"), None);
        assert_eq!(setter_of_getter("size"), None);
    }

    #[test]
    fn every_kotlin_primitive_is_the_java_one_or_its_box() {
        for (kotlin, primitive, boxed) in [
            ("Int", "int", "Integer"),
            ("Long", "long", "Long"),
            ("Short", "short", "Short"),
            ("Byte", "byte", "Byte"),
            ("Double", "double", "Double"),
            ("Float", "float", "Float"),
            ("Boolean", "boolean", "Boolean"),
            ("Char", "char", "Character"),
        ] {
            assert_eq!(jvm_type_of_kotlin(kotlin, false), Some(primitive));
            assert_eq!(jvm_type_of_kotlin(kotlin, true), Some(boxed));
            // Hover reads the same type the same way.
            assert_eq!(crate::feature::semantic::java_type_of_kotlin(kotlin), primitive);
            assert_eq!(
                crate::feature::semantic::java_type_of_kotlin(&format!("{kotlin}?")),
                boxed
            );
        }
        assert_eq!(jvm_type_of_kotlin("Unit", false), Some("void"));
        assert_eq!(jvm_type_of_kotlin("Any", false), Some("Object"));
        assert_eq!(jvm_type_of_kotlin("String", false), None);
    }

    #[test]
    fn throws_annotation_names_its_classes() {
        assert_eq!(
            throws_class_names("@Throws(java.io.IOException::class, A::class)"),
            ["java.io.IOException", "A"]
        );
        assert_eq!(
            throws_class_names("@Throws(exceptionClasses = [IOException::class])"),
            ["IOException"]
        );
        assert!(throws_class_names("@Deprecated(\"x\")").is_empty());
    }
}
