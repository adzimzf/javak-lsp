# How javak-lsp works

This page explains how javak-lsp reads a project, its libraries and the JDK. The [README](../README.md) has the short version.

## The workspace

Like jdtls, the server reads the whole project, not only the files the
editor has open: every `.java` and `.kt` file below the workspace root
(build output, `.git` and other hidden directories aside) is read at
`initialize`, so a name resolves into a file nobody has opened, and its
references and renames reach it. An open file is the editor's text; the
others are read again when the client reports them changed
(`workspace/didChangeWatchedFiles`) or saved.

A workspace holds as many projects as its build files say, as jdtls
imports them (`src/indexer/project.rs`): every Maven and Gradle build up to
five directories down, every module a `pom.xml` lists (`<modules>`, those
of profiles too) and every project a `settings.gradle` includes
(`include`, `includeFlat`, `projectDir`, `includeBuild`). Each module has
its own source roots, `src/main/java` and `src/test/java` unless its build
says otherwise (`<sourceDirectory>`), and its own Java level, a Maven module
inheriting its parent's. Gradle's own answer replaces what its files
suggest once the dependency sync has asked it: the source directories of
each project's Java, Kotlin and Android source sets, and the level it
compiles at. A workspace without a build file is one project at its root.

Beside its syntax errors and a missing `package`, a Java file is told what
jdtls would tell it where the server can be sure: a feature its module's
source level does not have (a text block below 15), a call no method of its
name takes (`parse(test)` of `parse(String, Parser)`), and what the Eclipse
compiler says of the file's own text (task tags, duplicate methods, dead
code, unused private fields and imports, …). Its statements and
declarations are checked as Eclipse checks them (`src/feature/semantic/rules.rs`,
`typerules.rs`): jumps with nowhere to go, unreachable code, missing
returns, variables read before they are assigned or assigned when final,
values, arguments and casts of types that do not fit, members used
statically or from outside their class, impossible hierarchies and
overrides, generics given the wrong arguments, unhandled or never-thrown
checked exceptions, and the null dereferences, unclosed resources and
unused locals and private members Eclipse warns of. A rule speaks only
where the sources settle it: an expression whose type it would have to
infer, or a statement whose flow it does not follow, is left to jdtls. A
file on no source root of any module is read for its syntax and task tags
only.

## Libraries

On startup the server asks the project's own build tool (Gradle or Maven) for
its dependencies and their sources jars (`src/dependency_sync`), and resolves
names into those sources: go to definition opens the library file, extracted
under `~/.cache/javak-lsp/sources`. The sync runs again when a build file
changes.

A library without a sources jar (or classes its sources jar lacks) is read
as jdtls and IntelliJ read it, with `decompileLibraries` (below):

- **`"onDemand"`** (the default) — the declarations are read from its class
  files, in the server, without a JVM (`src/classfile.rs`,
  `src/dependency_sync/stubs.rs`): types, generic signatures, constants,
  parameter names where the class file kept them, annotations. Hover,
  completion, types and checks answer from them at once (guava's 2,000
  classes in 0.2 s). Go to definition decompiles the one class it opens with
  Vineflower, about a second and a half the first time, shown as work in
  progress, then kept. A Kotlin library is decompiled whole, in the
  background, as a Java view of it would mislead Kotlin callers.
- **`"eager"`** — every such library is decompiled once, in the background,
  so the bodies are read too (find references inside them).
- **`"off"`** — neither: such classes are unknown.

The decompiler runs on the user's `java` (one thread, the client compiler,
the serial collector), is fetched through the build tool, and what it writes
is kept under `~/.cache/javak-lsp/decompiled`, once per jar version.

The platform is read the same way, build tool or none
(`src/dependency_sync/platform.rs`):

- **JDK** — `src.zip` of the JDK named by `javaHome`, else `$JAVA_HOME`, the
  `java` on the `PATH`, the login shell's `JAVA_HOME`, then the usual install
  locations (`/usr/lib/jvm`, `/Library/Java/JavaVirtualMachines`, SDKMAN,
  Gradle toolchains, …). A JDK without `src.zip` (a JRE, or Debian's
  `openjdk-*-jdk` without `openjdk-*-source`) is reported in the log.
- **Kotlin standard library** — for a project with Kotlin sources, the
  `kotlin-stdlib` sources jar the build tool resolved, else the one of the
  version the project depends on (or the newest) in the Gradle or Maven cache,
  else the `kotlinc` install's.

Names resolve as each language sees them: `java.lang.*` is imported in every
Java file, Kotlin's default imports (`kotlin.*`, `kotlin.collections.*`,
`kotlin.io.*`, `kotlin.text.*`, …) in every Kotlin file, so a Kotlin `String`
is `kotlin.String`. Kotlin top-level functions (`println`, `listOf`) and
extensions (`list.first()`, `text.uppercase()`) are found by their receiver's
type and its supertypes, the JVM's `actual` declarations before the common
`expect` ones. A library file is parsed when an answer first needs it — the
`PrintStream` of `System.out` — and kept for the rest of the session.

Client settings (`initializationOptions`):

```json
{
  "dependencySync": "auto",
  "javaHome": "/path/to/jdk",
  "indexingOptions": { "decompileLibraries": "onDemand" }
}
```

`decompileLibraries` is `"onDemand"`, `"eager"` or `"off"`; `true` is
`"onDemand"` and `false` is `"off"`.

`"dependencySync": "off"` never runs the build tool; the libraries of the last
sync, and the platform's sources, are still read.

## Formatting

A Java file is formatted (`textDocument/formatting`, `rangeFormatting`) as
jdtls formats it with its default settings, Eclipse's built-in profile
(`src/feature/format.rs`): one statement a line, braces at the end of the
line, the line breaks the source has where a line may wrap, lines wrapped at
120 columns and comments at 80. The indentation is the client's (`tabSize`,
`insertSpaces`). A member that does not parse is left as it is, and so is
anything between `@formatter:off` and `@formatter:on`.

A Kotlin file is formatted only in its whitespace, in the style of kotlin-lsp
(IntelliJ's Kotlin official style): indentation, spacing, blank lines and
one-line bodies. A one-line `{ }` body of a class, a function or an `if` gets
its own lines; a lambda is never broken. A function with an expression body
goes onto the line after its `=` when the line is longer than
`max_line_length` in `.editorconfig` (default 120; `off` means never). The
length is measured after the spacing is fixed. Other long lines stay as they
are. The indentation is the `indent_size` in `.editorconfig` (4 spaces when none is set), even when the client asks for tabs. A
file with a syntax error is not changed. The one exception is a missing
separator between class members before a `}`, which is still formatted. Range
formatting is not done for Kotlin files.

