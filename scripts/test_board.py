"""Run with: python3 scripts/test_board.py"""

import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import board as module
from board import Board, BoardError


class BoardTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.dir = Path(temp.name) / "goal"
        self.dir.mkdir()
        self.time = 0

    def do(self, who, command, *args, **kwargs):
        board = Board(self.dir, who, now=lambda: self.time)
        with board.locked():
            return getattr(board, command)(*args, **kwargs)

    def add(self, name, files=None, after=(), agent=None):
        (self.dir / name).mkdir()
        (self.dir / name / "brief.md").write_text("role: x\ntask: x\ncheck: true\n")
        agent = agent or ("qa" if name.startswith("qa") else "developer")
        self.do("pjm", "add", name, agent, files or [name], list(after))

    def finish(self, who, name):
        (self.dir / name / "report.md").write_text("status: done\n")
        self.do(who, "done", name, "it works")

    def test_two_workers_never_claim_the_same_task(self):
        for n in range(10, 30):
            self.add(f"dev-{n}-x")
        with ThreadPoolExecutor(20) as pool:
            claims = list(pool.map(lambda n: self.do(f"developer-{n}", "claim").splitlines()[0], range(20)))
        self.assertEqual(len(set(claims)), 20)

    def test_a_worker_gets_only_tasks_of_its_agent(self):
        self.add("qa-01-x")
        self.add("dev-02-x", agent="developer-senior")
        self.assertTrue(self.do("developer-1", "claim").startswith("stop"))
        self.assertIn("claimed dev-02-x", self.do("developer-senior-1", "claim"))
        self.assertIn("claimed qa-01-x", self.do("qa-1", "claim"))

    def test_a_task_waits_until_the_task_before_it_is_merged(self):
        self.add("dev-01-x")
        self.add("dev-02-x", after=["dev-01-x"])
        self.do("developer-1", "claim")
        self.finish("developer-1", "dev-01-x")
        self.assertTrue(self.do("developer-2", "claim").startswith("stop"))
        self.do("pjm", "merged", "dev-01-x")
        self.assertIn("claimed dev-02-x", self.do("developer-2", "claim"))

    def test_tasks_with_the_same_files_do_not_run_together(self):
        self.add("dev-01-x", ["src/java"])
        self.add("dev-02-x", ["src/java/hover.rs"])
        self.add("dev-03-x", ["src/java_kotlin.rs"])
        self.do("developer-1", "claim")
        self.assertIn("claimed dev-03-x", self.do("developer-2", "claim"))
        self.assertTrue(self.do("developer-3", "claim").startswith("stop"))

    def test_a_worker_holds_one_task_and_stops_after_the_limit(self):
        for n in range(1, 5):
            self.add(f"dev-0{n}-x")
        for n in range(1, module.MAX_TASKS + 1):
            self.assertIn(f"claimed dev-0{n}-x", self.do("developer-1", "claim"))
            self.assertIn("hold this task", self.do("developer-1", "claim"))
            self.finish("developer-1", f"dev-0{n}-x")
        self.assertTrue(self.do("developer-1", "claim").startswith("stop"))

    def test_done_needs_a_report_and_the_owner(self):
        self.add("dev-01-x")
        self.do("developer-1", "claim")
        with self.assertRaisesRegex(BoardError, "report.md"):
            self.do("developer-1", "done", "dev-01-x", "ok")
        with self.assertRaisesRegex(BoardError, "belongs to"):
            self.finish("developer-2", "dev-01-x")

    def test_a_returned_task_goes_to_a_higher_tier(self):
        self.add("dev-01-x")
        self.do("developer-1", "claim")
        (self.dir / "dev-01-x" / "report.md").write_text("status: returned\n")
        self.do("developer-1", "give_back", "dev-01-x", "higher-tier", "the check fails")
        self.assertIn("needs higher-tier", self.do("pjm", "attention")[0])
        self.do("pjm", "reopen", "dev-01-x", "developer-senior")
        self.assertEqual(self.do("pjm", "attention"), [])
        self.assertIn("claimed dev-01-x", self.do("developer-senior-1", "claim"))

    def test_qa_does_not_see_the_work_of_a_developer(self):
        self.add("dev-01-x")
        self.do("developer-1", "claim")
        self.finish("developer-1", "dev-01-x")
        self.do("developer-1", "note", "fact", "secret", "a.rs:1", False)
        self.do("developer-1", "note", "fact", "public", "LSP 3.17", True)
        self.assertNotIn("secret", self.do("qa-1", "read"))
        self.assertIn("public", self.do("qa-1", "read"))
        self.assertNotIn("it works", self.do("qa-1", "status"))
        self.assertIn("secret", self.do("developer-2", "read"))

    def test_a_note_is_new_one_time_and_not_for_its_author(self):
        self.do("developer-1", "note", "fail", "text", "a.rs:1", False)
        self.assertEqual(self.do("developer-1", "read", new_only=True), "")
        self.assertIn("text", self.do("developer-2", "read", new_only=True))
        self.assertEqual(self.do("developer-2", "read", new_only=True), "")

    def test_a_vague_note_is_rejected(self):
        with self.assertRaisesRegex(BoardError, "not a fact"):
            self.do("developer-1", "note", "fact", "this is likely the cause", "a.rs:1", False)

    def test_the_pjm_sees_a_late_task(self):
        self.add("dev-01-x")
        self.do("developer-1", "claim")
        self.assertEqual(self.do("pjm", "attention"), [])
        self.time = module.LATE_SECONDS
        self.assertTrue(self.do("pjm", "attention")[0].startswith("late: dev-01-x"))

    def test_a_task_needs_a_brief_with_a_check(self):
        (self.dir / "dev-01-x").mkdir()
        (self.dir / "dev-01-x" / "brief.md").write_text("role: x\ntask: x\ncheck:\nfacts: y\n")
        with self.assertRaisesRegex(BoardError, "check"):
            self.do("pjm", "add", "dev-01-x", "developer", ["a"], [])


if __name__ == "__main__":
    unittest.main()
