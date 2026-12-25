# javak-lsp architecture

One server, one index, two languages. Java and Kotlin share the project index
so a symbol in one is visible from the other. This file holds the rules that
keep language-specific code from spreading. `just lint` enforces them
(a bash recipe in the `justfile`).

## Layers and their language seams

Each layer keeps what is particular to a language in a `java/` and a `kotlin/`
module behind a trait, and picks the module with `Language` (`src/language.rs`):

| Layer | Trait | Dispatch |
|---|---|---|
| parser | `Syntax` | `parser/mod.rs` |
| feature | `LanguageFeatures` | `feature/mod.rs` |
| backend | `LanguageProtocol` | `backend/mod.rs` |
| indexer | `SourceLayout` | `indexer/` |

## Rules

1. **A language is chosen once, at the dispatch function.** Code outside the
   dispatch and outside a `java/` or `kotlin/` module calls a trait method
   instead of naming `Language::Java` or `Language::Kotlin`. The dispatch
   itself names each once; the linter lets any other file name them at most 5
   times as a ceiling, not as a target.
2. **Ask about a capability, not a language.** If the question is "does this
   language have properties / SAM conversion / implicit `it`", add a
   trait method with a default and answer it in each language module.
3. **Cross-language logic lives in `src/interop/`.** A rule that depends on both
   the file you are in and the file a symbol lives in (Java calling a Kotlin
   property's `getX()`, Kotlin reading a Java class's private field, a rename
   that must write `getX` on one side and `x` on the other) does not fit a trait
   on one language. `interop/` works on a language-neutral JVM model
   (`JvmMember`: owner, name, kind, params, static, visibility). Each language
   module turns its declarations into that model; `interop/` never reads a
   syntax tree. Lookup, rename, references, completion, hover and diagnostics
   all call the same functions, so they cannot disagree. A `match (consumer,
   owner)` is allowed in `interop/` and nowhere else.
4. **Diagnostics are three tiers.** (a) per-language passes through
   `LanguageFeatures`: syntax, language rules, the message wording of the server
   we match (Eclipse for Java, the Kotlin LSP for Kotlin); (b) resolution
   through `interop/`, so an unresolved symbol is reported only when it is
   unresolved across both languages; (c) a language-neutral merge that orders,
   dedupes and converts to LSP. Rules that exist only to match a server
   (Eclipse category numbers, `@SuppressWarnings` weighing) are a per-language
   `finalize` hook, not part of the merge.
5. **No tree-sitter type in a public API.** The parser sits behind `Syntax` so
   a first-party parser can replace it.
6. **No unified AST or IR across the two languages.** It costs memory and parse
   time. Interop shares the small `JvmMember` model, computed on demand for the
   symbol asked about and never built for the whole index.
7. **A file is at most 1500 lines.** Split by responsibility, not by line count.

## The linter

`just lint` (bash in the `justfile`, no baseline) fails when:

- **clippy**: `cargo clippy --all-targets -- -D warnings` reports anything.
- **max-lines**: a `.rs` file is over 1500 lines.
- **language**: a file names `Language::Java` or `Language::Kotlin` more than 5
  times. `language.rs`, `interop/`, a `java/` or `kotlin/` module, test files and
  everything after a file's first `#[cfg(test)]` are not counted.

There is no list of tolerated cases: a failure is fixed, not recorded. Adding an
allowlist entry, an `#[allow]`, or raising the line limit is a Maintainer
decision. An agent whose change needs one returns a summary with `needs: maintainer`
(see `.agents/routing.md`). CI runs the same
command (`.github/workflows/lint.yml`) on every pull request.

## Every change is checked against

Compatibility (JDTLS for Java, the Kotlin LSP for Kotlin), speed, memory
(`AGENT.md`). A refactor toward these rules must not change behaviour: the
recorded comparisons stay green, and the benchmark shows no regression.
