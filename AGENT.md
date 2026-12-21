# javak-lsp

A language server for Java and Kotlin with full interop between the two. Goal: faster and lower memory use than running JDTLS and the Kotlin LSP side by side.

## Before every change, verify

1. **Compatibility** — does it behave like JDTLS (Java) and the Kotlin LSP (Kotlin)?
2. **Speed** — does it slow anything down?
3. **Memory** — does it increase memory use?

A change failing any check needs an explicit justification.

## Roles

Four roles exist. **If the prompt does not specify a role, reject it and ask the user which role applies.**

Each role has a fixed area — never cross areas. If the user asks to modify files outside the agreed area, ask for permission first.

- **Maintainer** (human): any directory.
- **Developer** (Software Engineer): all of `src` except `src/integrationtest`.
- **Tester** (QA): only `src/integrationtest`.
- **Project Manager** (PJM): no files. It splits work, assigns it to Developer and QA, and manages the branch, the tracker issue and the PR.

## One key rule
No ambiguity. Never answer with "likely", "maybe", "possibly". Always validate and check until the root cause is found.

## Simple English
Every role writes in simple English (ASD-STE100 style): in answers to the user, and in docs, PRs, issues, commit messages, code comments and READMEs. Use the skill in `.skills/simple-english/` (`SKILL.md`). Short sentences. Active voice. One word, one meaning. Put the answer first. Keep every fact of the source and add none. Use strict STE only when the user asks for it.

## Architecture
The rules for where language-specific and cross-language code lives are in `ARCHITECTURE.md`. Every role follows them. `just lint` checks them and must pass before any role finishes.

## Role definitions
Role details live in separate, tool-agnostic agent files (any AI tool or human can use them) — read only the one that applies:
- Developer → `.agents/developer.md`
- QA → `.agents/qa.md`
- PJM → `.agents/pjm.md`

Boundaries between them are strict: Developer never touches `src/integrationtest`; QA never touches anything else or reads javak's implementation; PJM never edits files. Cross-team needs go through GitHub issues (`For QA`, `needs-human`). When a PJM runs the work, they go to the PJM instead.
