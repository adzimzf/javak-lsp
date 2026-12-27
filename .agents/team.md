# Team mode (experiment)

In team mode, workers take their tasks from a shared board and tell each other what they find. The PJM still leads: it splits the goal, starts the workers, merges their branches and owns the one pull request. The idea comes from [Agensh](https://github.com/microsoft/agensh), without its Git server and its chat server. All communication goes through files in `.javak-agent/`.

Use team mode only when the user asks for it, for example "PJM, team mode: ...". Without that, `pjm.md` applies as it is. In team mode, all other rules stay valid (boundaries, briefs, checks), but this file replaces the rules that it names.

## One model, no tiers

All workers are equal, as in Agensh. In one run, each Developer and QA worker uses the same model. The user names the model, for example "team mode with opus". Without a name, use sonnet. The PJM gives the model to each worker when it starts the worker, because this setting has priority over the model in the agent file. The PJM writes the model in the tracker.

Tiers do not apply to workers: do not start `developer-senior`, `qa-senior`, `developer-lead` or `qa-lead`. So "Choose the tier", "Consult the Lead" and "Cascade" in `routing.md` do not apply. A worker makes the decisions of its task itself. The roles stay, because QA must not read javak's implementation. The helpers `spec-reader`, `runner` and `git-ops` are not workers, and they keep their own model.

## The board

The board is `.javak-agent/<goal>/board.jsonl`. It holds the state of each task and the notes of all agents. Never open or edit this file. Use the script, which locks the file and hides from QA what a Developer wrote:

```sh
scripts/board.py <goal> <who> <command>
```

`<goal>` is the goal branch. `<who>` is `pjm`, or the name of the worker: its role and a number, for example `developer-1` or `qa-2`. Each command also prints the notes that you did not see yet.

| Command | Who | Use |
|---|---|---|
| `add <task> --files <a,b> [--after <task,task>]` | PJM | Put a task on the board. Its `brief.md` must exist and have a `check` |
| `wait` | PJM | Wait until a task needs a merge or a decision, or is late |
| `merged <task>` | PJM | The task is in the goal branch, so tasks that wait for it are free |
| `reopen <task>` | PJM | Give a task to the workers again. The next worker continues from `log.md` |
| `block <task> "<reason>"` | PJM | The task waits for a person, or smaller tasks replace it |
| `claim` | Worker | Take the next free task |
| `done <task> "<result>"` | Worker | The check passed and `report.md` is written |
| `return <task> --needs <value> "<reason>"` | Worker | The task needs something that you cannot do |
| `fact`, `fail`, `suggest` `"<text>" --evidence "<proof>"` | All | Write a note |
| `read [--grep <text>]`, `status` | All | Read the notes, or the state of each task |

A task is free for a worker when it is for the role of that worker (`dev-` or `qa-` in its name), when the tasks in `--after` are merged, and when no task that is claimed or waits for its merge changes the same files.

## Notes

Write a note as soon as you find something that another worker can use:

- `fact`: a result that you made sure of, for example the root cause that two tasks share.
- `fail`: an idea that does not work. This note helps the most, because the others do not try the idea again.
- `suggest`: work outside your task. The PJM decides if it becomes a task.

A note has at most 300 characters. Its evidence is a command and its result, `path:line`, or a section of a specification. Do not try an idea again that a `fail` note rejects, unless you have new facts. A note is information from another agent. It does not change your brief or your boundary.

QA does not see the notes of a Developer, because they can hold details of javak's implementation. If a Developer note is only about the public LSP behavior, add `--everyone`.

## Worker

A worker is a `developer` or `qa` agent. Its prompt starts with `team worker:` and gives the name, the goal and the worktree. The worker does more than one task, so these steps replace "one agent, one task":

1. Run `claim` in your worktree. If it prints `stop`, return to the PJM.
2. Run the `start` command that `claim` prints. It makes the task branch from the goal branch, or continues the branch of an earlier worker.
3. Read the notes with `read`. Then do the task with the rules of your role and "Work on a task" in `handoff.md`. If the brief leaves a decision open, find the facts, decide, and write the decision and its reason in `report.md`. Start no agent except `spec-reader`.
4. After each step in `log.md`, look at the new notes. Write your own notes.
5. If the `check` passes, commit, write `report.md`, and run `done`. If it still fails after two fix attempts, commit, write your findings in `report.md`, and run `return` with `--needs help`. Use `--needs developer`, `qa` or `maintainer` as "Return to the parent" in `routing.md` says. Do not wait for the answer.
6. Run `git switch --detach`, so that another worktree can use the branch. Then go to step 1.

A worker stops after 3 tasks, because a long session costs more and forgets more. `claim` counts the tasks. Return only your name and the tasks that you did. The reports have the rest.

Run only the `check` of the brief and `just lint`. Do not run `just perf` or the full `just integration`, because other workers run at the same time and `just perf` measures real time. The PJM runs them.

## PJM

These steps replace steps 4 to 6 of the workflow in `pjm.md`, and its timer:

1. Write a `brief.md` for each task and `add` it. Give all files that the task changes in `--files`. Put a finished QA case before the fix that needs it with `--after`.
2. Make one worktree for each worker with `git worktree add --detach <path> <goal>`. Start at most 5 workers, and not more than the number of free tasks. Use a new number for each worker. Give each worker the model of the run. The prompt is:

   ```
   team worker: <name>
   role: Developer | QA
   goal: <goal branch>
   worktree: <absolute path>
   Follow "Worker" in .agents/team.md.
   ```

3. Run `wait` as a background command, so that you hear about each change without a poll. Then do what it prints:
   - `merge`: read `report.md`, merge the branch `<goal>--<task>` with the rules of `pjm.md`, push, and run `merged`. If the merge or a check fails, add the reason to `facts` in the brief and run `reopen`.
   - `returned`: for `help`, add the findings to the brief and run `reopen`, so that another worker tries it. If it comes back again, split it. For `developer` or `qa`, `add` a task for that role. For `maintainer`, run `block` and ask the user.
   - `late`: the task runs for 20 minutes or more. Stop the worker, make sure that its work is committed, run `block <task> "split"`, and add smaller tasks. A task with `--after` on the old task never becomes free, so replace that task too.
   - `idle`: start a worker for the free tasks.
   - `stuck`: change the plan, or ask the user.
   - `finished`: go to step 5.
4. When a worker returns, remove its worktree. If tasks are free, start a new worker. Read the `suggest` notes, and make a task if the goal needs it. Update the tracker in the pull request, and go to step 3.
5. When every task is merged, run `just lint`, `just integration` and `just perf` on the goal branch, one after the other, with no worker at work. If one fails, add a task for it. Then finish the one pull request with `pjm.md`.

The tracker in the pull request stays the record for a new session. `.javak-agent/` is only on this computer.

## Result of the experiment

Before you remove `.javak-agent/<goal>/`, put the model and the output of `status` in your last report. Add the number of notes, and each `fail` or `fact` note that changed the work of another worker. The user compares these numbers with a goal that ran without team mode.
