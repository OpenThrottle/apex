#!/usr/bin/env python3
"""mine.py, history.py --shipped and what they may read, over made-up transcripts and a made-up otd.db: python3 evals/test_mine.py"""
import contextlib, datetime as dt, io, json, re, sqlite3, sys, tempfile, unittest
from pathlib import Path
from unittest import mock

import history, mine, sessions

SINCE, AT, MS = "2026-12-15", "2026-12-20T12:00:00.000Z", 1797768000000
GLOB = "(eval):1: no matches found: --include=*.rs"
SCHEMA = """
CREATE TABLE repositories (id, name); CREATE TABLE repository_checkouts (id, repository_id, path);
CREATE TABLE chats (id, driver, targets); CREATE TABLE chat_turns (id, chat_id, seq); CREATE TABLE chat_events (id INTEGER PRIMARY KEY, chat_id, turn_id, kind, payload, at);
CREATE TABLE chat_sessions (chat_id, seq, session_id, driver, after_turn_seq);
CREATE TABLE plan_runs (id, driver, status, settled_reason, created_at, checkout, checkout_id); CREATE TABLE tasks (id, status, summary);
CREATE TABLE task_attempts (session_id, run_id, task_id, driver, ending, started_at, ended_at); CREATE TABLE task_turns (id INTEGER PRIMARY KEY, attempt_id, agent_session_id);
CREATE TABLE plan_output (id INTEGER PRIMARY KEY, task_id, content, created_at);
"""


class Mining(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.projects, self.db_path = self.home / ".claude/projects", self.home / "otd.db"
        self.apex, self.mono, self.other = (self.home / p for p in ("dev/apex", "dev/monorepo", "dev/secret-client"))
        self.db = sqlite3.connect(self.db_path); self.addCleanup(self.db.close); self.db.executescript(SCHEMA)
        for i, (name, path) in enumerate([("OpenThrottle/apex", self.apex), ("OpenThrottle/monorepo", self.mono), ("someone/secret-client", self.other), ("someone/nested", self.apex / "vendor/nested")]):
            self.put("repositories", i, name); self.put("repository_checkouts", f"c{i}", i, str(path))

    def put(self, table, *values):
        self.db.execute(f"INSERT INTO {table} VALUES ({','.join('?' * len(values))})", values); self.db.commit()

    def transcript(self, name, cwd, *calls, folder=None, said=("Please look at this.",), final="done", at=AT):
        """`calls` are (command or (tool, input), result, is it an error)."""
        lines = [{"type": "user", "timestamp": at, **({"cwd": str(cwd)} if cwd else {}), "message": {"content": said[0]}}]
        for n, (what, result, error) in enumerate(calls):
            tool, given = ("Bash", {"command": what}) if isinstance(what, str) else what
            lines += [{"type": "assistant", "timestamp": at, "message": {"content": [{"type": "tool_use", "id": f"{name}-{n}", "name": tool, "input": given}]}},
                      {"type": "user", "timestamp": at, "message": {"content": [{"type": "tool_result", "tool_use_id": f"{name}-{n}", "content": result, "is_error": error}]}}]
        lines += [{"type": "user", "timestamp": at, "message": {"content": s}} for s in said[1:]] + [{"type": "assistant", "timestamp": at, "message": {"content": [{"type": "text", "text": final}]}}]
        file = self.projects / (folder or re.sub(r"[^A-Za-z0-9]", "-", str(cwd))) / f"{name}.jsonl"
        file.parent.mkdir(parents=True, exist_ok=True); file.write_text("\n".join(map(json.dumps, lines)) + "\n")
        return file

    def chat(self, name, driver, checkout, command, result, error=True, session=None):
        self.put("chats", name, driver, json.dumps([checkout] if checkout else [])); self.put("chat_turns", f"{name}-t", name, 1); self.put("chat_sessions", name, 1, session or f"{name}-s", driver, 0)
        for payload in ({"kind": "toolCall", "id": "1", "name": "shell", "input": {"shellToolCall": {"args": {"command": command}}}}, {"kind": "toolResult", "id": "1", "output": result, "isError": error}):
            self.db.execute("INSERT INTO chat_events (chat_id, turn_id, kind, payload, at) VALUES (?, ?, ?, ?, ?)", (name, f"{name}-t", payload["kind"], json.dumps(payload), MS))
        self.db.commit()

    def scan(self): return mine.scan(SINCE, self.projects, self.db_path, self.home, jobs=2)
    def one(self, got, text): return next(s for s in got["signatures"] if text in s["message"])

    def test_another_repository_contributes_nothing(self):
        self.transcript("ours", self.apex, ("grep -r x --include=*.rs", GLOB, True))
        theirs = self.transcript("theirs", self.other, ("grep -r acme --include=*.rs", "(eval):1: no matches found: acme", True), ("acme-tool", "acme-tool: fatal error", True))
        self.transcript("nested", self.apex / "vendor/nested", ("acme-tool", "acme-tool: fatal error", True))
        self.transcript("sibling", self.home / "dev/apex-acme", ("acme-tool", "acme-tool: fatal error", True))
        self.chat("their-chat", "cursor", "c2", "acme-tool", "acme-tool: fatal error")
        opened, real = [], open
        with mock.patch.object(sessions, "open", lambda p, *a, **k: opened.append(p) or real(p, *a, **k), create=True):
            self.assertEqual(sessions.Scope(self.db, self.home).of_transcript(theirs), (None, "another repository"))
        self.assertEqual(opened, [])
        got = self.scan()
        self.assertNotIn("acme", json.dumps(got)); self.assertNotIn("secret-client", json.dumps(got))
        self.assertEqual(got["sources"], [["transcripts", "claude", "apex", 1]])
        self.assertEqual(self.one(got, "no matches found")["sessions"], 1)
        self.assertEqual(got["skipped"], {"transcripts": {"another repository": 1, "unresolved": 2}, "otd.db": {"another repository": 1}})

    def test_a_session_whose_folder_is_unknown_is_skipped_and_counted(self):
        self.transcript("no-cwd", None, ("ls x", "ls: x: No such file or directory", True), folder=re.sub(r"[^A-Za-z0-9]", "-", str(self.apex)))
        self.chat("no-target", "cursor", None, "ls x", "ls: x: No such file or directory")
        got = self.scan()
        self.assertEqual((got["sources"], got["signatures"]), ([], []))
        self.assertEqual(got["skipped"], {"transcripts": {"unresolved": 1}, "otd.db": {"unresolved": 1}})

    def test_a_forgotten_worktree_is_known_by_its_place(self):
        scope = sessions.Scope(None, self.home); trees = self.home / ".openthrottle/worktrees"
        self.assertEqual([scope.of_path(str(trees / p)) for p in ("OpenThrottle/apex/x/crates", "OpenThrottle/monorepo/x", "OpenThrottle/apex", "OpenThrottle/other/x", "someone/apex/x", "OpenThrottle/apex/../other/x")],
                         ["apex", "monorepo", None, None, None, None])

    def test_emails_tokens_and_the_home_directory_are_masked(self):
        secrets = ["someone@example.com", "ghp_" + "a1B2c3D4e5F6g7H8i9J0", "sk-ant-" + "api03-abcdefghijklmnop", "hunter2hunter2", "Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MA", str(Path.home())]
        email, github, key, password, blob, home = secrets
        self.transcript("s", self.apex, (f"deploy --to {email} --key {key} {home}/x", f"deploy: error: {github} password={password} {blob} {home}/x refused", True))
        got = self.scan(); text = json.dumps(got)
        for secret in secrets: self.assertNotIn(secret, text)
        example = self.one(got, "deploy: error")["examples"][0]
        self.assertIn("<email>", example["excerpt"]); self.assertIn("<token>", example["excerpt"]); self.assertIn("~/x", example["excerpt"])
        self.assertEqual((example["path"], example["line"]), ("~/.claude/projects/*-dev-apex/s.jsonl", 2))
        self.assertEqual(sessions.mask("plan 01a2cb20-0000-7000-8000-000000000000"), "plan 01a2cb20-0000-7000-8000-000000000000")

    def test_signatures_group_and_count_where_they_could_have_happened(self):
        self.transcript("a", self.apex, ("cd x; grep -r x --include=*.rs; ls", GLOB, False), ("cat /a/1.txt", "cat: /a/1.txt: No such file or directory", True), ("cat /a/1.txt", "cat: /a/1.txt: No such file or directory", True))
        self.transcript("b", self.mono, ("cat b2.md", "cat: b2.md: No such file or directory", True), ("cargo xtask \\\n check store", "Command did not complete within its 120s timeout and was moved to the background (ID: b1)", False))
        self.transcript("c", self.apex, ("git push", "ok", False), ("grep -q x y", "Exit code 1", True), (("Read", {"file_path": "/x"}), "fine", False))
        self.transcript("d", self.apex, (("mcp__openthrottle-apex__get_plan", {"planId": "1"}), "Invalid arguments: unknown field `planId`, expected `id`", True), (("Bash", {"command": "rm x"}), "Permission to use Bash with command rm x has been denied.", True))
        got = self.scan()
        cat, shell, slow, asked = self.one(got, "cat:"), self.one(got, "no matches"), self.one(got, "timeout"), self.one(got, "planId")
        self.assertEqual((cat["sessions"], cat["possible"], cat["share"], cat["times"], cat["repos"], cat["covered_by"]), (2, 2, 1.0, 3, ["apex", "monorepo"], None))
        self.assertEqual((shell["sessions"], shell["possible"], shell["covered_by"]), (1, 4, "quoted_globs"))
        self.assertEqual((slow["kind"], slow["where"], slow["covered_by"]), ("timeout", "cargo xtask check", "enough_timeout"))
        self.assertEqual((asked["kind"], asked["where"], asked["covered_by"]), ("arguments", "mcp__openthrottle__get_plan", "tool_arguments"))
        self.assertEqual({(s["kind"], s["where"]) for s in got["signatures"] if s["kind"] in ("repeated", "denied")}, {("repeated", "cat"), ("denied", "Bash")})
        self.assertFalse([s for s in got["signatures"] if s["where"].startswith(("grep", "git"))])

    def test_a_listing_used_as_a_path_is_one_signature_whoever_was_given_it(self):
        listing = "-rw-r--r--  1 someone  100 Jan  1 00:00 /tmp/made-up.rs"
        self.transcript("a", self.apex, ('f=$(ls /tmp/*.rs); cat "$f"', f"cat: {listing}: No such file or directory", True))
        self.transcript("b", self.apex, ('f=$(ls /tmp/*.rs); sed -n 1p "$f"', f"sed: {listing}: No such file or directory", False))
        self.transcript("c", self.apex, ("$(ls /tmp/run)", f"(eval):1: permission denied: {listing}", True))
        self.transcript("d", self.apex, ("cat /tmp/gone.rs", "cat: /tmp/gone.rs: No such file or directory", True))
        got = self.scan()
        listed, missing = self.one(got, "long `ls` listing"), self.one(got, "cat: <path>")
        self.assertEqual((listed["sessions"], listed["possible"], missing["sessions"]), (3, 4, 1))

    def test_a_tool_that_does_not_exist_could_have_been_called_in_any_session(self):
        self.transcript("a", self.apex, (("bash", {"command": "true"}), "<tool_use_error>Error: No such tool available: bash.</tool_use_error>", True))
        self.transcript("b", self.apex, ("bash build.sh", "ok", False))
        self.transcript("c", self.apex, (("Read", {"file_path": "x"}), "ok", False))
        unknown = self.one(self.scan(), "No such tool available")
        self.assertEqual((unknown["sessions"], unknown["possible"]), (1, 3))

    def test_other_agents_come_from_the_database_and_no_session_counts_twice(self):
        self.transcript("both", self.apex, ("ls x", "ls: x: No such file or directory", True))
        self.transcript("fork", self.apex, ("ls x", "ls: x: No such file or directory", True), ("pwd", "/", False)).write_text((self.projects / re.sub(r"[^A-Za-z0-9]", "-", str(self.apex)) / "both.jsonl").read_text())
        self.chat("chat-1", "claude", "c0", "ls x", "ls: x: No such file or directory", session="both")
        self.chat("chat-2", "claude", "c0", "ls x", "ls: x: No such file or directory", session="transcript-deleted")
        self.chat("chat-3", "cursor", "c1", "ls x", "ls: x: No such file or directory")
        self.chat("chat-4", "cursor", "c1", "cursor-only", "cursor-only: unknown error")
        self.put("plan_runs", "r1", "cursor", "FAILED", "the CLI is not signed in", MS, str(self.apex), None)
        got = self.scan()
        self.assertEqual(got["sources"], [["otd.db chats", "claude", "apex", 1], ["otd.db chats", "cursor", "monorepo", 2], ["otd.db plan runs", "cursor", "apex", 1], ["transcripts", "claude", "apex", 1]])
        self.assertEqual((got["skipped"]["transcripts"]["copy of another session"], got["skipped"]["otd.db"]["already read as a transcript"]), (1, 1))
        self.assertEqual((self.one(got, "ls:")["sessions"], self.one(got, "ls:")["agents"], self.one(got, "ls:")["report_only"]), (3, ["claude", "cursor"], False))
        self.assertTrue(self.one(got, "cursor-only")["report_only"]); self.assertTrue(self.one(got, "signed in")["report_only"])
        with contextlib.redirect_stdout(io.StringIO()) as out: mine.report(got, 1, 0.02, 40)
        self.assertRegex(out.getvalue(), r"REPORT ONLY shell · cursor-only"); self.assertIn("2  otd.db chats, cursor, monorepo", out.getvalue())

    def test_blocked_tasks_join_the_session_that_worked_on_them(self):
        task = (sessions.TASK + " at the root.",)
        self.transcript("said-so", self.apex, ("ls", "", False), said=task, final="BLOCKED: only the user can approve the text")
        self.transcript("stopped", self.apex, ("ls", "", False), said=task)
        self.put("plan_runs", "r1", "claude", "FAILED", None, MS, str(self.apex), None); self.put("plan_runs", "r2", "claude", "FAILED", None, MS, str(self.other), None)
        for task_id, run_id, sid in (("k1", "r1", "said-so"), ("k2", "r1", "stopped"), ("k3", "r1", "left-nothing"), ("k4", "r2", "theirs")):
            self.put("tasks", task_id, "BLOCKED", "the agent turn hit the 300-minute limit and was stopped"); self.put("task_attempts", f"a-{task_id}", run_id, task_id, "claude", "blocked", MS, MS)
            self.db.execute("INSERT INTO task_turns (attempt_id, agent_session_id) VALUES (?, ?)", (f"a-{task_id}", sid)); self.db.commit()
        got = self.scan()
        self.assertEqual({(s["message"], s["sessions"], s["possible"], s["covered_by"]) for s in got["signatures"]}, {("it needs a person's decision or action", 1, 3, "loop_can_do_every_task"), ("the turn's time limit", 2, 3, None)})

    def test_corrections_are_listed_apart_and_old_calls_do_not_count(self):
        self.transcript("a", self.apex, ("ls", "", False), said=("Do it", "No, that's the wrong file", "thanks", "<task-notification> error"))
        self.transcript("old", self.apex, ("ls x", "ls: x: No such file or directory", True), at="2026-12-01T00:00:00.000Z")
        got = self.scan()
        self.assertEqual([(s["kind"], s["sessions"], s["times"]) for s in got["signatures"]], [("correction", 1, 1)])
        self.assertEqual(got["skipped"]["transcripts"], {"nothing since the start date": 1})

    def test_the_database_is_read_only_and_results_stay_in_results(self):
        with contextlib.closing(sessions.open_db(self.db_path)) as db, self.assertRaises(sqlite3.OperationalError): db.execute("DELETE FROM chats")
        with mock.patch.object(sys, "argv", ["mine.py", "--json", str(self.home / "out.json")]), self.assertRaises(SystemExit) as stopped: mine.main()
        self.assertIn("evals/results", str(stopped.exception))


class Shipped(unittest.TestCase):
    def test_a_fix_is_working_not_working_or_too_early(self):
        def rows(failed, count, day="2026-12-20"): return [(day, "loops", {"quoted_globs": n < failed}) for n in range(count)]
        failures = {"quoted_globs": {"fixed_on": dt.date(2026, 12, 1), "rate_before": {"share": 0.4, "sessions": 500, "of": "loops"}}, "mac_sed": {"observed": "never fixed"},
                    "noticed_merged": {"fixed_on": dt.date(2026, 12, 1), "observed": "a hand count"}}
        def mark(rows, today=dt.date(2026, 12, 31)): return {g["check"]: g["mark"] for g in history.shipped(rows, failures, today)}
        self.assertEqual(mark(rows(30, 100)), {"quoted_globs": "working", "noticed_merged": None})
        self.assertEqual(mark(rows(31, 100))["quoted_globs"], "not working")
        self.assertEqual(mark(rows(0, 99))["quoted_globs"], "too early")
        self.assertEqual(mark(rows(0, 100), dt.date(2026, 12, 14))["quoted_globs"], "too early")
        # Neither the day of the fix nor the days before it count as since.
        self.assertEqual(history.shipped(rows(9, 100) + rows(50, 50, "2026-12-01") + rows(50, 50, "2026-11-30"), failures, dt.date(2026, 12, 31))[0]["since"], (9, 100))


if __name__ == "__main__":
    unittest.main()
