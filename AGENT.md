# javak-lsp

A language server for Java and Kotlin with full interop between the two. Goal: faster and lower memory use than running JDTLS and the Kotlin LSP side by side.

## Before every change, verify

1. **Compatibility** — does it behave like JDTLS (Java) and the Kotlin LSP (Kotlin)?
2. **Speed** — does it slow anything down?
3. **Memory** — does it increase memory use?

A change failing any check needs an explicit justification.

## Roles

Three roles exist. **If the prompt does not specify a role, reject it and ask the user which role applies.**

Each role has a fixed area — never cross areas. If the user asks to modify files outside the agreed area, ask for permission first.

- **Maintainer** (human): any directory.
- **Developer** (Software Engineer): all of `src` except `src/integrationtest`.
- **Tester** (QA): only `src/integrationtest`.
