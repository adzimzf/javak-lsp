# Agent routing

Most of the work runs on the cheapest model. Four rules make this safe:

1. **Base agents do the work.** The base agent (`developer` or `qa`) does every edit. Senior and Lead edit no code and no test.
2. **Senior plans.** Senior splits a goal into tasks, and Senior writes a detailed execution plan when a base agent cannot finish its task. A new base agent then does the plan.
3. **Lead advises.** When an agent meets a decision that it cannot make, it returns the question to its parent. The parent asks the Lead for a short plan. The Lead does no other work.
4. **Cascade.** Every task starts at the base tier. A check (the verifier) tests the result. When the check fails and the base agent cannot fix it, Senior writes an execution plan, and a new base agent does it.

The goal is short sessions with the same quality. Only the PJM has a long session. Every other agent does one task and returns.

## Tiers

Three tiers exist. The tier names do not depend on the AI tool. The table gives the model for each tier in Claude. Developer and QA have one agent at each tier.

| Tier | Developer | QA | Claude model | Work |
|---|---|---|---|---|
| Lead | `developer-lead` | `qa-lead` | opus | Advise only: answer a consult with a short plan. Writes no code, no test, no brief and no execution plan |
| Senior | `developer-senior` | `qa-senior` | sonnet | Plan only: split a goal into checkable tasks, and write a detailed execution plan for a task that failed at the base tier. Writes no code and no test |
| Base | `developer` | `qa` | haiku | The default for every task, and the only tier that edits code and tests. Does the whole task, runs the check, and consults the Lead for a decision |

`developer-lead`, `developer-senior` and `developer` all follow `developer.md`. `qa-lead`, `qa-senior` and `qa` all follow `qa.md`.

## Helpers

| Agent | Model | Use it for |
|---|---|---|
| `spec-reader` | sonnet | Find the language rule of a construct and its rule class in the Java or Kotlin specification |
| `scout` | haiku | Find files, symbols, test cases or usages, and return the paths with line numbers |
| `runner` | haiku | Run `just lint`, `just integration`, `just perf`, `just test` or `cargo test`, and return the result |
| `git-ops` | haiku | Merge, revert, push, update the pull request text, remove a worktree, all with the rules of `pjm.md` |

A helper has the role and the read boundary of the agent that started it. For example, a `scout` that QA starts does not read javak's implementation.

## Choose the tier

Every task that changes a file goes to the base tier (`developer` or `qa`). Senior and Lead get only these jobs:

| Job | Examples | Tier |
|---|---|---|
| Do a task | every edit: rename, a bug fix, a new case, a new algorithm, an edit across several modules | Base. Use effort `low` when the brief gives each edit exactly |
| Split a goal | turn a goal into small checkable tasks, each with `procedure`, `example` and `check` | Senior (see "Split a goal") |
| Write an execution plan | a base agent returned its task with `needs: higher-tier` | Senior (see "Execution plan") |
| Answer a consult | two possible root causes, a public API, a speed or memory trade-off, a harness design | Lead (see "Consult the Lead") |

Hard rule: never give a task that changes a file to Senior or Lead. "The task looks difficult" is not a reason to skip the base tier. If you cannot write the `procedure` of a task, ask Senior to write it (see "Execution plan"), and then give the task to a base agent.

Every brief has a `check`: the command that proves the task is done. A task without a check is not ready. Write the check first.

## Split a goal

The PJM does not split a goal into small tasks itself. It asks Senior.

1. The PJM writes the goal in `.javak-agent/<goal>/goal.md`: the goal, the issue link if there is one, and the facts that it knows.
2. If the goal has a Developer part, the PJM starts `developer-senior`. If it has a QA part, the PJM starts `qa-senior`. The prompt has the role, the path of `goal.md`, and the words `split the goal`. Start them one after the other: QA first when the Developer tasks need the QA cases.
3. Senior reads only what the split needs. It may start `scout`, `runner` and `spec-reader`, and it may consult the Lead.
4. Senior writes one `brief.md` for each task in `.javak-agent/<goal>/<role>-<nn>-<topic>/` with the format in `handoff.md`. Each brief has `procedure`, `check`, and if possible `example` or `edits`. Senior leaves out `worktree` and `branch`.
5. Senior writes `.javak-agent/<goal>/split-<role>.md`: one line for each task with its directory, its result, and the tasks that it waits for. Then it returns `status: done` and the path of that file.
6. The PJM adds `worktree` and `branch` to each brief, puts the tasks in the tracker, and gives each task to the base agent of its role.

Senior follows the split rules in "Split and assign" of `pjm.md`. A `qa-senior` brief has no details of javak's implementation.

## Execution plan

When a base agent returns `needs: higher-tier`, Senior writes a detailed execution plan. Senior does not do the task.

1. The parent starts Senior of the same role with the role and the path of the same `brief.md`, and the words `write the execution plan`.
2. Senior reads `brief.md`, `log.md`, `report.md` and the commits of the base agent. It finds the root cause. It may start `scout`, `runner` and `spec-reader`, and it may consult the Lead.
3. Senior rewrites `brief.md` so that a base agent can do the task with no decision: the `root cause` (Developer), a `procedure` with exact steps, an `example`, the exact `edits` when it can give them, and the `check`. It adds what it found to `facts`, and it adds `plan: senior <n>` to `facts`, where `n` is 1 for the first plan.
4. Senior writes `report.md` and returns `status: done` with `plan: ready`.
5. The parent starts a new base agent with the same `brief.md`. The new agent continues after the last step in `log.md`.

If the task has more than one topic, Senior writes one brief for each topic and lists them in `report.md`. The parent adds each one to the tracker.

## Consult the Lead (advisor)

The Lead only advises. It answers a consult and does no other work: no task, no split, no brief and no execution plan.

A base or Senior agent consults the Lead of its own role when it meets a decision that the brief does not make. Examples: two possible root causes, a choice between two places for a fix, an expected result that the rule does not make clear, a check that fails for a reason that the agent does not understand.

The agent does not start the Lead itself, because an agent that another agent started can have no tool to start agents. The consult goes through the parent, which is usually the PJM.

1. The agent commits what is finished, writes its last step in `log.md`, and writes the question in `report.md` in this format. It gives paths and does not copy files. Then it returns `status: returned` with `needs: consult`.

   ```
   consult: <role>
   task: <path of your brief.md>
   question: <the one decision that you need>
   facts: <what you found, with paths and line numbers>
   options: <the options that you see>
   ```

2. The parent starts the Lead of that role (`developer-lead` or `qa-lead`) with this text as the prompt. The parent does not answer the question itself.
3. The Lead reads only what it needs, and it returns a plan of at most 15 lines: the decision, the reason, the steps, and the check. It does not do the task, it does not edit files, and it starts no agent except `spec-reader` or `scout`.
4. The parent adds the plan to the `decisions` line of the same `brief.md`. Then it continues the same agent, or it starts a new agent of the same tier with the same brief. The new agent continues after the last step in `log.md`. A consult does not move the task to a higher tier.

If the parent is an agent that cannot start the Lead, it returns the question to its own parent. If you have no parent, start the Lead yourself.

Consult again only with a new question or new facts. After two consults on the same task (the `decisions` line shows them), a base agent returns the task to its parent with `needs: higher-tier`. A Senior agent returns `needs: maintainer`.

## Cascade

1. Start each task at the base tier.
2. The agent does the task and runs the `check`.
3. If the check fails, the agent tries to fix it. It may consult the Lead.
4. If the check still fails after two fix attempts, the agent stops, commits what is finished, and returns `needs: higher-tier` with its findings.
5. The parent starts Senior of the same role to write an execution plan (see "Execution plan").
6. The parent starts a new base agent with the plan.
7. If the check fails again, repeat steps 5 and 6 one time, with the new findings. After two Senior plans (`plan: senior 2` in `facts`), the parent marks the task as blocked and returns `needs: maintainer`.

Do not give the same task to a base agent again without a new plan. The Lead never takes over a task.

## Checks of a child

The agent that the PJM or the user starts owns the Definition of done of its role (`just lint`, `just integration`, `just perf`). A child runs only the check in its brief. Its parent runs the full checks once, after the last child. This runs each slow check one time and not one time for each child.

## Write the brief

A smaller agent knows only what its brief tells it. So the agent that writes the brief does the thinking first. Use the format in `handoff.md`.

1. Give the role, the task, the files, the check and the branch.
2. Make the task checkable. Give `procedure`: numbered steps that the agent can follow without a decision. Give `example`: one finished edit of the same type, for example a commit hash or a short before and after.
3. For a Developer task, give the root cause and the file and line where the fix goes, if you know them. If the change follows a language rule, also give the section, the quoted sentences and the items of the rule class to handle, or the path of the report in `spec/`.
4. For a QA task, give the confirmed rule with its section in the language specification, the evidence from a finished Reference check, the expected result, and the variants to write.
5. For an exact edit, give each edit in the `edits` line: file, place, old text, new text.
6. For `scout`, give the exact question, for example "list every caller of `resolve_type` in `src/kotlin/`".
7. For `runner`, give the exact command, the arguments and the path in `out/` for the full output.
8. For `spec-reader`, give the role, the construct and a small code sample or the fixture. Do not give javak's code. First look in `spec/` for a report on the same construct.
9. For `git-ops`, give the branch names, the suites to run after a merge, and the full pull request text if it must change.

`scout`, `runner`, `spec-reader`, `git-ops` and a consult get their task in the prompt and need no brief file, because their task fits in a few lines.

## Who may start which agent

Every agent may start any other agent, except `pjm`. No agent starts `pjm`. These limits apply:

- Start one child at a time, and wait while it runs.
- Do not start an agent with the same name as yourself for the same task.
- A Lead starts only `spec-reader` or `scout`.
- Senior starts only `scout`, `runner` and `spec-reader`. It does not start a base agent: the PJM or the parent does.
- A child of the same role works in the worktree and on the task branch of its parent.
- A child of the other role (Developer starts QA, or QA starts Developer) gets its own worktree and its own task branch from the same base. The parent writes that branch in its `report.md`, so that the PJM merges it.
- A QA agent gives a Developer agent only the case, the rule and the evidence. It reads only the status line and the branch of that child, not its `report.md`, because the report holds details of javak's implementation.
- A Developer agent puts no details of javak's implementation in a brief for QA.
- Consult the Lead of your own role. A QA agent does not consult `developer-lead`.

The limit of 5 agents at the same time counts only the agents that the PJM starts. Because each agent runs at most one child at a time and waits for it, each agent that the PJM starts has at most one agent that works at a time.

## Return to the parent

Agents do not talk through GitHub issues. An agent sends every need that it cannot solve inside its task to its parent (the agent that started it). If the agent has no parent, it gives the summary to the user. The parent of a top-level agent is the user.

An agent returns a summary when the check still fails after the cascade steps, when the task needs a decision that only a person can make, or when the work is in the other role and the agent does not start an agent for it. The agent commits what is finished, writes this summary in `report.md` (see `handoff.md`), and returns:

```
needs: consult | higher-tier | developer | qa | maintainer
done: <what is finished and committed>
left: <what is not finished>
findings: <facts that it found, with paths and line numbers>
reason: <the check that fails, or the decision that is needed>
```

Use the `needs` value like this:

- `consult`: the task needs a decision from the Lead. The task stays at the same tier (see "Consult the Lead").
- `higher-tier`: the check fails after two fix attempts and two consults, or the brief cannot be done without a plan. Only a base agent returns it. Senior then writes an execution plan.
- `developer`: javak is wrong, or the work is in the Developer area. QA uses this for a javak bug and gives the case, the rule and the evidence.
- `qa`: a test is wrong or missing, or the work is in the QA area. The Developer uses this and does not fix the test.
- `maintainer`: only a person can decide. Examples: a new allowlist entry, an `#[allow]`, a higher line limit, a strip entry, a version pin, a dependency change, a trade-off that the rules do not decide.

For `higher-tier`, the parent starts Senior to write an execution plan (see "Cascade"). Senior puts the findings in the brief, so that the next base agent does not repeat the work.

For `developer` and `qa`, the parent starts an agent of that role (see "Who may start which agent"), or it returns the summary to its own parent. The PJM makes a task for it in the tracker. For `maintainer`, each parent returns the summary up until it reaches the user. The PJM asks the user in its next report.

## Keep sessions short

- Read `report.md` of a child, not its full output. Open a file of the child only to review a change.
- Do not read long command output. `runner` saves it in `out/` and returns only the failures.
- Write each step in `log.md`. If an agent stops before the end, the next agent continues from `log.md` and does not repeat the steps.
- If your task has more than one topic, finish one topic and return the others to your parent.
