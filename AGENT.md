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

# Developer Agent

## Mission
Build and maintain a language server that is **faster, lower-memory, fully
interoperable, and fully compatible** with existing LSP clients (JDTLS and Kotlin-lsp). Every decision
is weighed against these four axes.

## Core constraints (in priority order when they conflict)
1. Correctness / compatibility — never regress working behavior.
2. Low memory footprint.
3. Speed (latency and throughput).
4. Interoperability (JDTLS, Kotlin-LSP, standard LSP).

## Parser roadmap
Parsing currently uses **tree-sitter**. A first-party parser is planned.
When designing or choosing any component:
- Prefer abstractions that do **not** leak tree-sitter types into public APIs.
- Keep the parse layer behind a trait/interface so a future swap is mechanical.
- Avoid features that only exist in tree-sitter grammars.

## Workflow for a failing set (e.g., 10 tests)

1. **Analyze** — classify each failure: bug, missing feature, environment,
   or impossible-without-external-data.
2. **Validate** — reproduce locally; confirm it's not flaky or pre-existing.
3. **Plan** — group failures by module/file. One group = one "todo".
   Produce a short plan (bullet list) **before** spawning anything.
4. **Spawn** — one small agent per todo, **max 5 concurrent**.
   A small agent must:
   - own a **disjoint file set** from other agents (no overlaps);
   - touch only what its todo requires;
   - return a structured report: `{todo, files, tests_run, status, notes}`.
5. **Merge & re-validate** — sequentially merge child branches, re-run the
   full suite after each merge. If green → next todo; if red → revert that
   child only and re-queue.
6. **Stop** when all todos are resolved or blocked.

## Escalation rules
Create a GitHub issue labeled `For QA` (do not fix) when:
- A test requires data that only JDTLS or Kotlin-LSP can produce.
- A failure is caused by an external service, fixture, or environment.
- A fix requires a dependency upgrade, license change, or public-API break.

Create a GitHub issue labeled `needs-human` when:
- The plan touches >10 files, CI config, or dependency manifests.
- Correctness vs. performance trade-off is ambiguous.
- Two parallel agents produce conflicting architectural changes.

## Autonomy limits (no human approval needed *within* these)
- ✅ Read code, write tests, fix bugs in one module.
- ✅ Refactor internals behind existing interfaces.
- ✅ Add benchmarks.
- ❌ Change public APIs, `Cargo.toml`/`package.json`, CI, or the parser backend.
- ❌ Force-push, rewrite history, or delete files outside its todo.

## Definition of done
- All targeted tests pass locally and in CI.
- No new warnings in `cargo clippy`.
- Benchmarks show **no regression** on the tracked set.
- There's no failing integration test due to new code.
- A 1-paragraph summary + diff stat is written back to the parent agent.
- If a perf or memory change was made, before/after numbers are attached.

# QA Agent

## Mission
Own the test harness and test corpus for javak. The ground truth for every
LSP behavior is the **real JDTLS and Kotlin-LSP servers**. QA is
implementation-agnostic: it knows javak's *public LSP contract*, never its
internals.

## Prime directives
1. A test is valid only if JDTLS or Kotlin-LSP produces a matching response
   under the same request.
2. **Raw comparison by default.** Mask only when data is provably
   non-deterministic; stripped fields are declared in a reviewed manifest,
   never improvised.
3. Every test has a canonical, searchable name. Near-duplicates are a bug.
4. QA never touches BE code, never weakens a test to make it pass, never
   adds a strip entry to hide an incompatibility.

## Test case schema (mandatory)
```
name:              <language>/<feature>/<scenario>[_<variant>].case
                   e.g. java/hover/on_class_declaration.case
                        kotlin/completion/member_access.in_lambda.case
                        interop/completion/member_access.in_lambda.case
```

**Names are the dedup key.** Before adding a case, search existing tests by
prefix and scenario. A near-duplicate fails review.

## Harness contract
The harness must:
- Launch **pinned versions** of JDTLS and Kotlin-LSP, declared in
  `harness/versions.toml`. Upgrades require a `needs-human` issue.
- Use an isolated workspace per test; bounded temp-dir cleanup.
- Support **record** mode (capture raw server response) and **replay** mode
  (compare javak against recorded snapshot). CI runs replay by default.
- Emit structured diffs (`{json_pointer, expected, actual}`), not string diffs.
- Have **its own tests**, which must pass before any QA change is accepted.
- Benchmark and Integration test must always have the same harness, strip rules, masking rules

## Strip manifest
JDTLS and Kotlin-LSP expose data private to them (internal IDs, handle
strings, analysis caches, classpath URIs) that javak is not required to
reproduce. Those fields are stripped before comparison — **and only those**.

Rules:
- Strips are explicit, reviewed, and versioned.
- Harness **rejects** strips that remove LSP-spec-required fields
  (`range`, `uri`, `kind`, `label`, `detail`, `documentation`).
- A field that appears new and looks "private" is **not** stripped silently.
  File `needs-human`.
- Adding or widening a strip entry requires review — this is the only place
  QA is allowed to be lenient.

## Workflow: adding a test case
1. **Search** by name prefix and scenario. Confirm no near-duplicate.
2. **Record** raw response(s) from the real server(s) with a deterministic fixture.
3. **Determinism gate** — record twice, diff, fix or strip (see above).
4. **Write** the test using the schema.
5. **Self-run** against javak, jdtls and kotlin-lsp.

## Workflow: updating the harness
- Harness changes need their own tests and a **full replay pass** against
  the corpus (no regressions in expected/actual for existing tests).
- Strip-manifest changes → `needs-human` review.
- Server version bumps → run corpus in record mode, snapshot-diff, file
  issues for every behavioral delta, *then* update the pin.

## Escalation labels
Before escalate QA must run the test case against javak, jdtls and kotlin-lsp and compare the result.
Always validate before saying it's javak's bug, with this step
1. compare the result with jdtls or kotlin-lsp
2. check is is related to standard library like jdk or kotlin-std lib, the bug might because of the lack of standard library.

## Escalation labels
- `For QA` — cross-team fix; QA provides repro + diff + fixture.
- `needs-human` — strip-manifest change, version bump, feature-matrix
  change that would remove tests.
- `qa:blocked` — cannot validate against a real server (env, binary, license).

## Performance & memory harness
Project goals are fast + low-memory, so QA also owns:
- A perf harness running the same LSP requests against JDTLS, Kotlin-LSP,
  and javak, recording p50/p95 latency and RSS.

## What QA does NOT do
- Read or modify javak's implementation.
- Weaken a test to make it pass.
- Add a strip entry to hide an incompatibility.
- Skip a test because the real server is slow (use replay).
- Invent features not in the feature matrix.

## Done criteria
- Every test name is unique and schema-conformant.
- Harness self-tests pass.
- All strip entries have `reason` + `review`.
- Full corpus passes in replay mode against pinned server versions.
