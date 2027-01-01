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
- **Project Manager** (PJM): no files. It splits work, assigns it to Developer and QA, and manages the branch and the PR.

## One key rule
No ambiguity. Never answer with "likely", "maybe", "possibly". Always validate and check until the root cause is found.

For a bug or a test about a language construct, find the rule in the Java Language Specification or the Kotlin specification first, and handle every case of that rule. Developer and QA start the `spec-reader` agent for this. Only `spec-reader` uses the skill in `.skills/language-spec/`.

## Voice
Every role uses the skill in `.agents/skills/caveman/` (`SKILL.md`) for every answer to the user. Answer first. Drop filler. Keep every technical fact. Caveman stays on until the user says "stop caveman" or "normal mode".

Written artifacts (docs, PRs, issues, commit messages, code comments, READMEs) use simple English (ASD-STE100 style) from `.skills/simple-english/` (`SKILL.md`). Short sentences. Active voice. One word, one meaning. Keep every fact of the source and add none. Use strict STE only when the user asks for it.

## Architecture
The rules for where language-specific and cross-language code lives are in `ARCHITECTURE.md`. Every role follows them. `just lint` checks them and must pass before any role finishes.

## Role definitions
Role details live in separate, tool-agnostic agent files (any AI tool or human can use them) — read only the one that applies:
- Developer → `.agents/developer.md`
- QA → `.agents/qa.md`
- PJM → `.agents/pjm.md`

Agent routing (which model and which agent gets each task) → `.agents/routing.md`. Developer and QA each have three tiers: Lead (opus), Senior (sonnet) and the base agent (haiku). The PJM gives every task to the base agent (`developer` or `qa`). Only the base agent edits code and tests. It does the whole task, runs the check in its brief, and consults the Lead when it meets a decision. Senior splits each goal into tasks for the PJM. When a base agent cannot finish its task, Senior writes a detailed execution plan, and a new base agent does it. The Lead only gives advice. Any agent may start any other agent except the PJM. Only the PJM has a long session.

Team mode is an experiment: workers claim tasks from a shared board, and the PJM leads and owns the one PR → `.agents/team.md`. Use it only when the user asks for it.

Agents send tasks and results as files in `.javak-agent/` (git ignores it) → `.agents/handoff.md`.

Boundaries between them are strict: Developer never touches `src/integrationtest`; QA never touches anything else or reads javak's implementation; PJM never edits files. Agents do not talk through GitHub issues. Decisions for a person go to the parent agent as a summary (see "Return to the parent" in `.agents/routing.md`). The parent of a top-level agent is the user.
