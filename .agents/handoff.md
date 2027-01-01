# Agent handoff through `.javak-agent/`

Agents send tasks and results to each other as files in `.javak-agent/`. Git ignores this directory. A file keeps a prompt short, and the parent reads a short report instead of the full output of its child. This keeps each session short and cheap.

## Location

All agents use the `.javak-agent/` directory of the main checkout, also when they work in a worktree. Find it with this command:

```sh
echo "$(dirname "$(git rev-parse --path-format=absolute --git-common-dir)")/.javak-agent"
```

Always write absolute paths in briefs and reports.

## Layout

```
.javak-agent/
  <goal>/                     the goal branch; without a PJM, the current branch
    board.jsonl               the shared board, only in team mode. See `team.md`
    spec/<construct>.md       spec-reader reports, shared by all tasks of the goal
    <role>-<nn>-<topic>/      one directory for each task, for example dev-03-hover-loop-var
      brief.md                the task. The parent writes it before it starts the agent
      log.md                  the progress. The agent adds one line after each step
      report.md               the result. The agent writes it before it returns
      out/                    long command output, for example from runner
      <role>-<nn>-<topic>/    the same layout for each child of this agent
```

`<role>` is `dev` or `qa`. `<nn>` is the task number in the tracker, or the next free number in the parent directory.

## Who writes which file

| File | Writer | Readers |
|---|---|---|
| `brief.md` | The parent | The agent of the task |
| `log.md` | The agent of the task | The agent itself after a restart, and the agent that continues the task |
| `report.md` | The agent of the task | The parent |
| `out/*` | `runner`, with a shell redirect | The agent that started `runner` |
| `board*` | `scripts/board.py` | No agent opens these files. Use the script (see `team.md`) |
| `spec/*.md` | The agent that started `spec-reader` | Every Developer and QA agent of the goal |

An agent writes only in its own task directory and in the directories of its children. The PJM writes only `brief.md` files and the goal directory. `scout`, `spec-reader` and `git-ops` write no files.

## Read boundary

The role boundaries in `AGENT.md` apply to these files too.

- A QA agent reads only `qa-*` directories and `spec/`. It does not read `dev-*` directories, because they hold details of javak's implementation.
- When a Developer agent or the PJM writes a brief for QA, it puts no details of javak's implementation in it.

## Start a child

1. Make the task directory of the child.
2. Write `brief.md` in this format. Leave out a line that has no content.

   ```
   role: Developer | QA
   agent: <agent name>
   task: <one result, in one sentence>
   worktree: <absolute path>
   branch: <task branch>
   files: <files to change>
   root cause: <file:line and the cause>            (Developer)
   rule: <section, quoted sentences, rule class>    (or: spec/<construct>.md)
   procedure: <numbered steps that need no decision>
   example: <one finished change of the same type: a commit hash, or a short before and after>
   edits: <each exact edit: file, place, old text, new text>   (exact edits only)
   expected: <the expected result and the variants> (QA)
   check: <the command that proves the task is done. Every brief has one>
   decisions: <the plan of the Lead for each consult. The parent adds it after the consult>
   facts: <facts from earlier work, so that the child does not find them again>
   out of scope: <what the child must not do>
   ```

3. Start the child with a short prompt: the role, and the absolute path of `brief.md`. Do not copy the brief into the prompt.

## Work on a task

1. Read `brief.md`. If `log.md` exists, read it and continue after its last step. Do not do a finished step again.
2. After each step, add one line to `log.md`: what you did, and the result. Example: `3. cargo test hover::loop_var: pass`.
3. If you need a consult, follow "Consult the Lead" in `routing.md`. When you continue after it, read the `decisions` line in `brief.md` first.
4. Before you start `spec-reader`, look in `spec/`. If a report for the same construct exists, use it. After `spec-reader` returns, save its report in `spec/<construct>.md`.
5. Tell `runner` to save the full output in `out/` and to return only the failures.

## Return to the parent

1. Commit your work on the task branch.
2. Write `report.md` with the summary format of "Return to the parent" in `routing.md`, and add these lines:

   ```
   status: done | returned
   branch: <task branch>
   commits: <hashes>
   checks: <each command and its result>
   ```

3. Return only two lines: `status: <value>` with the `needs` value if there is one, and the absolute path of `report.md`. The parent reads the report.

## Clean up

The PJM removes `.javak-agent/<goal>/` after the pull request is ready, in the same step as the worktrees. Without a PJM, the top-level agent keeps the directory, and the user removes it.
