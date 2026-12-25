# Where each rule is

The tables map a language area to the sections that control it. The titles come from the tables of contents of the two specifications.

## Java (JLS, Java SE 25)

Base URL: https://docs.oracle.com/javase/specs/jls/se25/html/. Chapter N is `jls-N.html`. Section N.M is `jls-N.html#jls-N.M`. For example, 6.3 is https://docs.oracle.com/javase/specs/jls/se25/html/jls-6.html#jls-6.3.

| Area | Sections |
|---|---|
| Tokens, identifiers, keywords, literals, comments | 3.5 to 3.10 |
| Types, generics, raw types, subtyping | 4.1 to 4.10 |
| Kinds of variables (field, parameter, local, exception parameter) | 4.12 |
| Conversions (assignment, invocation, cast) | 5.1 to 5.5 |
| Kinds of declarations | 6.1 |
| Scope of a declaration | 6.3 |
| Shadowing and obscuring | 6.4 |
| Meaning of a name (package, type, expression or method name) | 6.5 |
| Access control (`public`, `protected`, `private`, package access) | 6.6 |
| Fully qualified and canonical names | 6.7 |
| Compilation units, package declarations | 7.3, 7.4 |
| Imports (single-type, on-demand, static, module) | 7.5 |
| Modules | 7.7 |
| Class declarations and members | 8.1, 8.2 |
| Fields | 8.3 |
| Methods, overloading, overriding, hiding | 8.4 |
| Member classes, initializers, constructors | 8.5 to 8.8 |
| Enum classes | 8.9 |
| Record classes | 8.10 |
| Interfaces and their members, default methods | 9.1 to 9.5 |
| Annotation interfaces and annotations | 9.6, 9.7 |
| Functional interfaces and function types | 9.8, 9.9 |
| Arrays | 10.1 to 10.7 |
| Checked exceptions, `throws` | 11.2 |
| Blocks, local classes, local variables, `var` | 14.2 to 14.4 |
| `if`, `switch`, loops, `break`, `continue`, `return` | 14.9, 14.11 to 14.17 |
| `try`, `catch`, `finally`, resources | 14.20 |
| `yield` | 14.21 |
| Patterns | 14.30 |
| Type of an expression | 15.3 |
| Primary expressions, `this`, qualified `this` | 15.8 |
| Class instance creation, anonymous classes | 15.9 |
| Field access, `super.f` | 15.11 |
| Method invocation and overload resolution | 15.12 |
| Method references | 15.13 |
| Cast expressions | 15.16 |
| Conditional expression `? :` | 15.25 |
| Lambda expressions | 15.27 |
| `switch` expressions | 15.28 |
| Constant expressions | 15.29 |
| Definite assignment | 16 |
| Type inference | 18.1 to 18.5 |
| Full grammar | 19 |

## Kotlin (specification 1.9-rfc+0.1)

Base URL: https://kotlinlang.org/spec/. Each chapter is one page. A section is an anchor on that page.

| Area | Page and anchors |
|---|---|
| Grammar, tokens, KDoc | `syntax-and-grammar.html` (#lexical-grammar, #syntax-grammar, #documentation-comments) |
| Types, nullability, subtyping | `type-system.html` (#type-kinds, #type-contexts-and-scopes, #subtyping) |
| `Any`, `Nothing`, `Unit`, built-in types | `built-in-types-and-their-semantics.html` |
| Classes, objects, interfaces, enums, data classes | `declarations.html#classifier-declaration` |
| Functions, extension functions | `declarations.html#function-declaration` |
| Properties, getters, setters, delegates | `declarations.html#property-declaration` |
| Type aliases | `declarations.html#type-alias` |
| Type parameters, variance | `declarations.html#declarations-with-type-parameters` |
| Visibility (`public`, `internal`, `protected`, `private`) | `declarations.html#declaration-visibility` |
| Inheritance and overriding | `inheritance.html` (#inheriting, #overriding) |
| Scopes and name lookup | `scopes-and-identifiers.html` (#linked-scopes, #identifiers-and-paths) |
| Labels | `scopes-and-identifiers.html#labels` |
| Assignments, loops, blocks | `statements.html` |
| String templates | `expressions.html#string-interpolation-expressions` |
| `try` expressions | `expressions.html#try-expressions` |
| `if` and `when` | `expressions.html` (#conditional-expressions, #when-expressions) |
| `is`, `in`, `as`, `?:`, `!!` | `expressions.html` (#type-checking-and-containment-checking-expressions, #cast-expressions, #elvis-operator-expressions, #not-null-assertion-expressions) |
| Calls and property access, safe calls | `expressions.html#call-and-property-access-expressions` |
| Lambdas and anonymous functions | `expressions.html#function-literals` |
| Object expressions | `expressions.html#object-literals` |
| `this` and `super` | `expressions.html` (#this-expressions, #super-forms) |
| `return`, `break`, `continue` | `expressions.html#jump-expressions` |
| Operator functions, destructuring | `operator-overloading.html` |
| Packages, imports, default imports | `packages-and-imports.html` (#importing, #modules) |
| Overload resolution, implicit receivers | `overload-resolution.html` (#building-the-overload-candidate-set, #choosing-the-most-specific-candidate-from-the-overload-candidate-set, #resolving-property-access, #resolving-callable-references) |
| Smart casts | `type-inference.html#smart-casts` |
| Local type inference | `type-inference.html#local-type-inference` |
| Inferred return and property types | `type-inference.html#function-signature-type-inference` |
| Exceptions | `exceptions.html` |
| Annotations and use-site targets | `annotations.html` |
| `suspend` functions, coroutines | `asynchronous-programming-with-coroutines.html` |

## Java and Kotlin together

The two specifications do not define interop. Use these sources, and the compile check with `javac` and `kotlinc` together:

- Calling Java from Kotlin (platform types, getters and setters as properties, SAM conversion): https://kotlinlang.org/docs/java-interop.html
- Calling Kotlin from Java (`@JvmName`, `@JvmStatic`, `@JvmOverloads`, `@JvmField`, file facades `FileKt`, companion objects): https://kotlinlang.org/docs/java-to-kotlin-interop.html
