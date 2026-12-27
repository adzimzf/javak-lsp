#!/usr/bin/env python3
"""The shared board of a goal in team mode. The rules are in .agents/team.md.

    scripts/board.py <goal> <who> <command> [arguments]

<who> is `pjm`, or the name of a worker: its agent and a number, for example
`developer-1` or `qa-senior-2`. The board is the append-only file
.javak-agent/<goal>/board.jsonl of the main checkout. A lock protects each
command, so two workers cannot claim the same task.
"""

import argparse
import fcntl
import json
import re
import subprocess
import sys
import time
from contextlib import contextmanager
from pathlib import Path

AGENTS = ("developer", "developer-senior", "qa", "qa-senior")
NEEDS = ("consult", "higher-tier", "developer", "qa", "maintainer")
MAX_TASKS = 3  # A worker stops after this number of claims. This keeps its session short.
LATE_SECONDS = 20 * 60
IDLE_SECONDS = 2 * 60
MAX_TEXT = 300
VAGUE = re.compile(r"\b(likely|maybe|possibly|probably|perhaps|tbd|unverified|should work)\b", re.I)


class BoardError(Exception):
    pass


def role_of(who):
    return "pjm" if who == "pjm" else "qa" if who.startswith("qa") else "dev"


def agent_of(who):
    """`developer-senior-2` is a worker of the agent `developer-senior`."""
    return who.rsplit("-", 1)[0]


def paths_overlap(left, right):
    def inside(a, b):
        return a == b or a.startswith(b.rstrip("/") + "/")

    return any(inside(a, b) or inside(b, a) for a in left for b in right)


def one_line(text, what):
    text = " ".join(text.split())
    if not text:
        raise BoardError(f"{what} is empty")
    if len(text) > MAX_TEXT:
        raise BoardError(f"{what} has {len(text)} characters, the limit is {MAX_TEXT}. "
                         "Put the long text in report.md or out/, and give the path")
    return text


class Board:
    def __init__(self, directory, who, now=time.time):
        self.dir = Path(directory)
        self.who = who
        self.now = now
        self.file = self.dir / "board.jsonl"
        if who != "pjm" and not (re.fullmatch(r".+-\d+", who) and agent_of(who) in AGENTS):
            raise BoardError(f"unknown name {who!r}: use pjm, or an agent and a number, for example developer-1")
        if not self.dir.is_dir():
            raise BoardError(f"no goal directory {self.dir}")

    @contextmanager
    def locked(self):
        with open(self.dir / "board.lock", "w") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            self.entries = []
            if self.file.exists():
                self.entries = [json.loads(line) for line in self.file.read_text().splitlines()]
            yield

    def append(self, kind, **fields):
        entry = {"id": len(self.entries) + 1, "at": self.now(), "who": self.who, "kind": kind, **fields}
        with open(self.file, "a") as out:
            out.write(json.dumps(entry) + "\n")
        self.entries.append(entry)
        return entry

    def tasks(self):
        """The state of each task, from the log."""
        tasks = {}
        for e in self.entries:
            kind = e["kind"]
            if kind == "add":
                tasks[e["task"]] = {"state": "open", "agent": e["agent"], "files": e["files"], "after": e["after"],
                                    "worker": None, "at": e["at"], "worked": 0, "returns": 0, "text": ""}
                continue
            if "task" not in e or kind in ("fact", "fail", "suggest"):
                continue
            task = tasks[e["task"]]
            if task["state"] == "claimed":
                task["worked"] += e["at"] - task["at"]
            task["at"] = e["at"]
            task["text"] = e.get("text", "")
            if kind == "claim":
                task.update(state="claimed", worker=e["who"])
            elif kind == "return":
                task.update(state="returned", needs=e["needs"], returns=task["returns"] + 1)
            elif kind == "reopen":
                task.update(state="open", agent=e["agent"], worker=None)
            else:  # done, merged, blocked
                task["state"] = kind
        return tasks

    def get(self, name, *states):
        task = self.tasks().get(name)
        if task is None:
            raise BoardError(f"no task {name!r} on the board")
        if task["state"] not in states:
            raise BoardError(f"{name} is {task['state']}, not {' or '.join(states)}")
        return task

    def own(self, name):
        task = self.get(name, "claimed")
        if task["worker"] != self.who:
            raise BoardError(f"{name} belongs to {task['worker']}, not to {self.who}")

    def only(self, pjm):
        if (self.who == "pjm") != pjm:
            raise BoardError("only the PJM can use this command" if pjm else "only a worker can use this command")

    def check_agent(self, name, agent):
        if agent not in AGENTS or name.split("-")[0] != role_of(agent):
            raise BoardError(f"the agent {agent!r} cannot do {name}")

    # Commands of the PJM

    def add(self, name, agent, files, after):
        self.only(pjm=True)
        tasks = self.tasks()
        if not re.fullmatch(r"(dev|qa)-\d+-[a-z0-9-]+", name):
            raise BoardError(f"{name!r} is not <dev|qa>-<nn>-<topic>")
        if name in tasks:
            raise BoardError(f"{name} is on the board already")
        self.check_agent(name, agent)
        for other in after:
            if other not in tasks:
                raise BoardError(f"--after names {other}, which is not on the board")
        brief = self.dir / name / "brief.md"
        if not brief.is_file():
            raise BoardError(f"write {brief} first")
        for field in ("role", "task", "check"):
            if not re.search(rf"^{field}:[ \t]*\S", brief.read_text(), re.M):
                raise BoardError(f"{brief} has no `{field}:` line")
        self.append("add", task=name, agent=agent, files=files, after=after)
        return f"added {name} for {agent}"

    def merged(self, name):
        self.only(pjm=True)
        self.get(name, "done")
        self.append("merged", task=name)
        return f"{name} is merged"

    def blocked(self, name, reason):
        self.only(pjm=True)
        self.get(name, "open", "claimed", "done", "returned")
        self.append("blocked", task=name, text=one_line(reason, "the reason"))
        return f"{name} is blocked"

    def reopen(self, name, agent):
        """Give a task back to the workers. Its next worker continues from log.md."""
        self.only(pjm=True)
        task = self.get(name, "claimed", "done", "returned", "blocked")
        agent = agent or task["agent"]
        self.check_agent(name, agent)
        self.append("reopen", task=name, agent=agent)
        return f"{name} is open for {agent}"

    # Commands of a worker

    def claimable(self, tasks, agent):
        busy = [t["files"] for t in tasks.values() if t["state"] in ("claimed", "done")]
        return [name for name, t in tasks.items()
                if t["state"] == "open" and t["agent"] == agent
                and all(tasks[other]["state"] == "merged" for other in t["after"])
                and not any(paths_overlap(t["files"], files) for files in busy)]

    def claim(self):
        self.only(pjm=False)
        tasks = self.tasks()
        held = [name for name, t in tasks.items() if t["state"] == "claimed" and t["worker"] == self.who]
        if held:
            return "you hold this task already\n" + self.describe(held[0])
        if sum(e["kind"] == "claim" and e["who"] == self.who for e in self.entries) >= MAX_TASKS:
            return f"stop: you did {MAX_TASKS} tasks. Return to the PJM, which starts a new worker"
        free = self.claimable(tasks, agent_of(self.who))
        if not free:
            return "stop: no task is free for you. Return to the PJM"
        self.append("claim", task=free[0])
        return f"claimed {free[0]}\n" + self.describe(free[0])

    def describe(self, name):
        branch = f"{self.dir.name}--{name}"
        return (f"brief:  {self.dir / name / 'brief.md'}\n"
                f"branch: {branch}\n"
                f"start:  git switch {branch} 2>/dev/null || git switch -c {branch} {self.dir.name}")

    def report(self, name):
        report = self.dir / name / "report.md"
        if not report.is_file():
            raise BoardError(f"write {report} first")

    def done(self, name, text):
        self.own(name)
        self.report(name)
        self.append("done", task=name, text=one_line(text, "the result"))
        return f"{name} is done. The PJM merges it. Run `git switch --detach`, then `claim`"

    def give_back(self, name, needs, text):
        self.own(name)
        self.report(name)
        self.append("return", task=name, needs=needs, text=one_line(text, "the reason"))
        return f"{name} went back to the PJM. Run `git switch --detach`, then `claim`"

    # Commands of all

    def note(self, kind, text, evidence, everyone):
        text, evidence = one_line(text, "the note"), one_line(evidence, "the evidence")
        for part in (text, evidence):
            vague = VAGUE.search(part)
            if vague:
                raise BoardError(f"{vague.group()!r} is not a fact. Make sure that it is true, then write the note")
        entry = self.append(kind, text=text, evidence=evidence, everyone=everyone)
        return f"note {entry['id']} is on the board"

    def visible(self, entry):
        """QA must not learn javak's implementation, so it does not see the notes of a Developer."""
        if entry["kind"] not in ("fact", "fail", "suggest"):
            return False
        return role_of(self.who) != "qa" or role_of(entry["who"]) != "dev" or entry["everyone"]

    def read(self, new_only=False, grep=None):
        cursor = self.dir / f"board.{self.who}.cursor"
        seen = int(cursor.read_text()) if cursor.exists() else 0
        notes = [e for e in self.entries if self.visible(e)]
        if new_only:
            notes = [e for e in notes if e["id"] > seen and e["who"] != self.who]
        if grep:
            notes = [e for e in notes if grep.lower() in f"{e['text']} {e['evidence']}".lower()]
        else:
            cursor.write_text(str(len(self.entries)))
        return "\n".join(f"[{e['id']}] {e['kind'].upper()} {e['who']}: {e['text']} | evidence: {e['evidence']}"
                         for e in notes)

    def status(self):
        tasks, now = self.tasks(), self.now()
        ready = {name for agent in AGENTS for name in self.claimable(tasks, agent)}
        lines = []
        for name, t in tasks.items():
            hidden = role_of(self.who) == "qa" and name.startswith("dev")
            worked = t["worked"] + (now - t["at"] if t["state"] == "claimed" else 0)
            state = "waits" if t["state"] == "open" and name not in ready else t["state"]
            lines.append(f"{name}  {state}  {t['worker'] or t['agent']}  {worked / 60:.0f} min"
                         + (f"  returns: {t['returns']}" if t["returns"] else "")
                         + (f"  {t['text']}" if t["text"] and not hidden else ""))
        merged = sum(t["state"] == "merged" for t in tasks.values())
        lines.append(f"{merged}/{len(tasks)} merged")
        if self.entries:
            minutes = (now - self.entries[0]["at"]) / 60
            lines[-1] += f", {minutes:.0f} min since the first task"
        return "\n".join(lines)

    def attention(self):
        """What the PJM must do now."""
        lines = []
        for name, t in self.tasks().items():
            if t["state"] == "done":
                lines.append(f"merge: {name} ({t['worker']}): {t['text']}")
            elif t["state"] == "returned":
                lines.append(f"returned: {name} needs {t['needs']}: {t['text']}")
            elif t["state"] == "claimed" and self.now() - t["at"] >= LATE_SECONDS:
                lines.append(f"late: {name} ({t['worker']}) runs for {(self.now() - t['at']) / 60:.0f} min")
        return lines


def wait(board, timeout, poll=5):
    """Return when the PJM has something to do. It reads the state, so it cannot miss an event."""
    board.only(pjm=True)
    start = idle = time.monotonic()
    while True:
        with board.locked():
            lines = board.attention()
            states = board.tasks()
            tasks = states.values()
            ready = any(board.claimable(states, agent) for agent in AGENTS)
        now = time.monotonic()
        if any(t["state"] == "claimed" for t in tasks):
            idle = now
        if lines:
            return "\n".join(lines)
        if not any(t["state"] in ("open", "claimed") for t in tasks):
            return "finished: every task is merged or blocked"
        if not ready and not any(t["state"] == "claimed" for t in tasks):
            return "stuck: each open task waits for a blocked task. Change the plan or ask the user"
        if now - idle >= IDLE_SECONDS:
            return "idle: tasks are open, but no worker holds one. Start a worker"
        if now - start >= timeout:
            return "nothing changed. Run `wait` again"
        time.sleep(poll)


def goal_directory(goal):
    git = subprocess.run(["git", "rev-parse", "--path-format=absolute", "--git-common-dir"],
                         capture_output=True, text=True, check=True)
    return Path(git.stdout.strip()).parent / ".javak-agent" / goal


def parse(argv):
    parser = argparse.ArgumentParser(prog="board.py", description="The shared board. Rules: .agents/team.md")
    parser.add_argument("goal", help="the goal branch")
    parser.add_argument("who", help="pjm, or a worker, for example developer-1")
    sub = parser.add_subparsers(dest="command", required=True)

    def paths(text):
        return [part.strip() for part in text.split(",") if part.strip()]

    p = sub.add_parser("add", help="PJM: put a task on the board")
    p.add_argument("task")
    p.add_argument("--agent", required=True, choices=AGENTS)
    p.add_argument("--files", required=True, type=paths, help="files or directories to change, with commas between")
    p.add_argument("--after", default=[], type=paths, help="tasks that must be merged first, with commas between")
    p = sub.add_parser("merged", help="PJM: the branch of the task is in the goal branch")
    p.add_argument("task")
    p = sub.add_parser("block", help="PJM: the task waits for a person")
    p.add_argument("task")
    p.add_argument("reason")
    p = sub.add_parser("reopen", help="PJM: give the task to the workers again")
    p.add_argument("task")
    p.add_argument("--agent", choices=AGENTS, help="another tier")
    p = sub.add_parser("wait", help="PJM: wait until there is something to do")
    p.add_argument("--timeout", type=float, default=1500, help="seconds")
    sub.add_parser("claim", help="worker: take the next free task")
    p = sub.add_parser("done", help="worker: the check passed and report.md is written")
    p.add_argument("task")
    p.add_argument("result")
    p = sub.add_parser("return", help="worker: the task needs something that you cannot do")
    p.add_argument("task")
    p.add_argument("--needs", required=True, choices=NEEDS)
    p.add_argument("reason")
    for kind, text in (("fact", "a result that you made sure of"), ("fail", "an idea that does not work"),
                       ("suggest", "work outside your task")):
        p = sub.add_parser(kind, help=f"all: {text}")
        p.add_argument("text")
        p.add_argument("--evidence", required=True, help="a command and its result, path:line, or a section")
        p.add_argument("--everyone", action="store_true",
                       help="Developer: QA sees the note too. It must hold no detail of the implementation")
    p = sub.add_parser("read", help="all: the notes")
    p.add_argument("--grep", help="only the notes with this text")
    sub.add_parser("status", help="all: the state of each task")
    return parser.parse_args(argv)


def main(argv):
    args = parse(argv)
    board = Board(goal_directory(args.goal), args.who)
    if args.command == "wait":
        print(wait(board, args.timeout))
        return
    with board.locked():
        c = args.command
        if c == "add":
            print(board.add(args.task, args.agent, args.files, args.after))
        elif c == "merged":
            print(board.merged(args.task))
        elif c == "block":
            print(board.blocked(args.task, args.reason))
        elif c == "reopen":
            print(board.reopen(args.task, args.agent))
        elif c == "claim":
            print(board.claim())
        elif c == "done":
            print(board.done(args.task, args.result))
        elif c == "return":
            print(board.give_back(args.task, args.needs, args.reason))
        elif c in ("fact", "fail", "suggest"):
            print(board.note(c, args.text, args.evidence, args.everyone))
        elif c == "read":
            print(board.read(grep=args.grep) or "no notes")
        elif c == "status":
            print(board.status())
        # A worker learns what the others found each time it uses the board.
        if c != "read":
            new = board.read(new_only=True)
            if new:
                print("== new notes\n" + new)


if __name__ == "__main__":
    try:
        main(sys.argv[1:])
    except (BoardError, subprocess.CalledProcessError) as error:
        sys.exit(f"board.py: {error}")
