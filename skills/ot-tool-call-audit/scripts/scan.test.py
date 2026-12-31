#!/usr/bin/env python3
"""Tests for scan.py over made-up transcripts and a made-up database in a throwaway home folder.

    python3 skills/ot-tool-call-audit/scripts/scan.test.py
"""
import importlib.util, json, os, re, sqlite3, subprocess, sys, tempfile, time, unittest
from datetime import datetime, timezone
from pathlib import Path

sys.dont_write_bytecode = True
SCRIPT = Path(__file__).with_name("scan.py")
SCHEMA = """
CREATE TABLE repositories (id, name, remote_url);
CREATE TABLE repository_checkouts (id, repository_id, path);
CREATE TABLE chats (id, driver, targets, automation_id, parent_chat_id);
CREATE TABLE chat_turns (id, chat_id, started_at, finished_at, created_at);
CREATE TABLE chat_events (id INTEGER PRIMARY KEY, chat_id, turn_id, kind, payload, at);
CREATE TABLE chat_sessions (chat_id, session_id, started_at);
CREATE TABLE chat_permission_requests (turn_id, tool, requested_at, decided_at);
CREATE TABLE run_agent_sessions (run_id, session_id);
CREATE TABLE plan_runs (driver, checkout, checkout_id, created_at);
INSERT INTO repositories VALUES ('r1', 'OpenThrottle/apex', 'https://github.com/OpenThrottle/apex'), ('r2', 'acme/secret', NULL);
"""


def load():
    spec = importlib.util.spec_from_file_location("scan", SCRIPT)
    module = importlib.util.module_from_spec(spec); spec.loader.exec_module(module)
    return module


class Scan(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(); self.addCleanup(temp.cleanup)
        self.home = Path(temp.name, "Users", "pat"); self.home.mkdir(parents=True)
        self.apex, self.acme = f"{self.home}/code/apex", f"{self.home}/code/acme"
        self.now = time.time(); self.t0 = self.now - 5 * 86400; self.message = 0
        self.dbfile = self.home / ".openthrottle/apex/otd.db"; self.dbfile.parent.mkdir(parents=True)
        self.db = sqlite3.connect(self.dbfile); self.addCleanup(self.db.close); self.db.executescript(SCHEMA)
        self.db.executemany("INSERT INTO repository_checkouts VALUES (?, ?, ?)", [("k1", "r1", self.apex), ("k2", "r2", self.acme)])

    # Rows of a transcript, at seconds after t0.
    def row(self, kind, at, **more):
        when = datetime.fromtimestamp(self.t0 + at, timezone.utc).isoformat().replace("+00:00", "Z")
        return {"parentUuid": None, "type": kind, "timestamp": when, "cwd": self.apex, **more}

    def send(self, *calls):
        """One message: each call is (at, id, command or (tool, input))."""
        self.message += 1; rows = []
        for at, i, what in calls:
            tool, given = what if isinstance(what, tuple) else ("Bash", {"command": what})
            rows.append(self.row("assistant", at, message={"id": f"m{self.message}-{calls[0][1]}", "content": [{"type": "tool_use", "id": i, "name": tool, "input": given}]}))
        return rows

    def done(self, at, i, output="", error=False, **more):
        return [self.row("user", at, message={"content": [{"type": "tool_result", "tool_use_id": i, "content": output, "is_error": error}]}, **more)]

    def write(self, session, rows, folder=None, cwd=None):
        path = self.home / ".claude/projects" / re.sub(r"[^A-Za-z0-9]", "-", folder or self.apex) / f"{session}.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        if cwd is not None: rows = [{**r, "cwd": cwd} for r in rows]
        path.write_text("".join(json.dumps({k: v for k, v in r.items() if v != ""}) + "\n" for r in rows))
        return path

    def run_scan(self, *args):
        self.db.commit()
        out = subprocess.run([sys.executable, str(SCRIPT), *args, "--json", str(self.home / "out.json")], capture_output=True, text=True,
                             env={**os.environ, "HOME": str(self.home)})
        self.assertEqual(out.returncode, 0, out.stderr)
        return json.loads((self.home / "out.json").read_text()), out.stdout

    def group(self, result, name, kind="groups"):
        return next((g for g in result[kind] if g["group"] == name), None)

    def seconds(self, hours):
        return round(hours * 3600, 1)

    def test_overlapping_calls_count_once(self):
        started = [self.row("call-started", 0, toolUseId=i) for i in ("a", "b")]
        self.write("s", [*self.send((0, "a", "cargo check"), (0, "b", "cargo clippy")), *started, *self.done(100, "a"), *self.done(120, "b")])
        result, _ = self.run_scan()
        self.assertEqual(self.seconds(result["total"]["waiting_hours"]), 120)
        self.assertEqual(self.seconds(self.group(result, "cargo check")["all"]["hours"]), 100)
        self.assertEqual(self.seconds(self.group(result, "cargo clippy")["all"]["hours"]), 120)

    def test_a_subagent_beside_its_session_counts_once(self):
        self.write("s", [*self.send((0, "a", "cargo check")), *self.done(100, "a")])
        self.write("s/subagents/agent-1", [*self.send((50, "b", "cargo clippy")), *self.done(130, "b")])
        result, _ = self.run_scan()
        self.assertEqual(self.seconds(result["total"]["waiting_hours"]), 130)
        self.assertEqual(result["sources"]["Claude Code"], {"calls": 2, "sessions": 1})

    def test_a_queued_sibling_starts_when_the_one_before_it_ended(self):
        self.write("s", [*self.send((0, "a", "cargo check"), (2, "b", ("ToolSearch", {}))), *self.done(62, "a"), *self.done(63, "b")])
        result, _ = self.run_scan()
        self.assertEqual(self.seconds(self.group(result, "ToolSearch")["all"]["hours"]), 1)
        # The two seconds in which the model was still writing its message are not waiting.
        self.assertEqual(self.seconds(self.group(result, "cargo check")["all"]["hours"]), 60)
        self.assertEqual(self.seconds(result["total"]["waiting_hours"]), 61)

    def test_a_repeated_call_id_counts_once(self):
        rows = [*self.send((0, "a", "cargo check")), *self.done(50, "a")]
        os.utime(self.write("s", rows), (self.now - 100, self.now - 100))
        self.write("fork", [*rows, *self.send((60, "b", "cargo check")), *self.done(70, "b")])
        result, _ = self.run_scan()
        self.assertEqual(self.group(result, "cargo check")["all"]["calls"], 2)
        self.assertEqual(self.seconds(result["total"]["waiting_hours"]), 60)
        self.assertEqual(result["counts"]["repeated"], 1)
        self.assertEqual(self.seconds(result["total"]["session_hours"]), 70)

    def test_a_background_command_runs_until_its_notification(self):
        told = "<task-notification>\n<tool-use-id>a</tool-use-id>\n<status>completed</status>\n</task-notification>"
        self.write("s", [*self.send((0, "a", ("Bash", {"command": "cargo xtask ci", "run_in_background": True}))),
                         *self.done(1, "a", toolUseResult={"backgroundTaskId": "x"}), self.row("user", 301, message={"content": told})])
        result, _ = self.run_scan()
        self.assertEqual(result["total"]["waiting_hours"], 0)
        self.assertIsNone(self.group(result, "cargo xtask ci"))
        self.assertEqual(self.seconds(self.group(result, "cargo xtask ci", "background")["all"]["hours"]), 301)

    def test_waits_for_the_user_and_for_permission_stay_apart(self):
        self.db.execute("INSERT INTO chats VALUES ('c', 'claude', '[\"k1\"]', 'nightly', NULL)")
        self.db.execute("INSERT INTO chat_turns VALUES ('t', 'c', 0, 0, 0)")
        self.db.execute("INSERT INTO chat_sessions VALUES ('c', 's', 0)")
        self.db.execute("INSERT INTO chat_permission_requests VALUES ('t', 'Bash', ?, ?)", ((self.t0 + 300) * 1000, (self.t0 + 340) * 1000))
        self.write("s", [*self.send((0, "q", ("AskUserQuestion", {}))), *self.done(200, "q"),
                         *self.send((300, "a", "cargo check")), *self.done(350, "a")])
        total = self.run_scan()[0]["kinds"]["automation"]
        self.assertEqual([self.seconds(total[k]) for k in ("waiting_hours", "question_hours", "permission_hours")], [10, 200, 40])

    def test_a_call_over_20_minutes_is_left_out_and_counted(self):
        self.write("s", [*self.send((0, "a", "cargo check")), *self.done(1300, "a"), *self.send((1301, "b", "cargo check")), *self.done(1311, "b")])
        result, _ = self.run_scan()
        self.assertEqual((result["total"]["long_calls"], self.seconds(result["total"]["waiting_hours"])), (1, 10))
        self.assertEqual(self.group(result, "cargo check")["all"]["calls"], 1)

    def test_a_chained_command_is_marked_in_each_group(self):
        self.write("s", [*self.send((0, "a", "cd x && cargo fmt --all && cargo clippy --workspace; tail -5 log")), *self.done(30, "a"),
                         *self.send((31, "b", "cd x && cargo clippy 2>&1 | tail -5")), *self.done(41, "b")])
        result, _ = self.run_scan()
        clippy = self.group(result, "cargo clippy")
        self.assertEqual((clippy["all"]["calls"], clippy["alone"]["calls"], self.seconds(clippy["alone"]["hours"])), (2, 1, 10))
        self.assertEqual(self.group(result, "cargo fmt")["alone"]["calls"], 0)
        self.assertIsNone(self.group(result, "tail"))

    def test_kinds_nextest_lock_sleeps_and_failures(self):
        self.db.execute("INSERT INTO run_agent_sessions VALUES ('run', 's')")
        out = "Blocking waiting for file lock on build directory\n     Summary [  20.500s] 9 tests run: 9 passed"
        self.write("s", [*self.send((0, "a", "cargo nextest run --workspace")), *self.done(60, "a", out, True),
                         *self.send((61, "b", "until gh pr checks 1; do sleep 5; done")), *self.done(91, "b")])
        result, _ = self.run_scan()
        self.assertEqual(self.seconds(result["kinds"]["loop"]["waiting_hours"]), 90)
        self.assertEqual([self.seconds(result["nextest"]["alone"][k]) for k in ("test_hours", "compile_and_rest_hours")], [20.5, 39.5])
        self.assertEqual((result["file_lock"]["calls"], self.group(result, "cargo nextest")["all"]["failed"]), (1, 1))
        self.assertEqual(result["sleeps"]["GitHub"]["calls"], 1)

    def test_other_agents_come_from_the_database(self):
        ms = lambda s: int((self.t0 + s) * 1000)
        for chat, driver, target in [("cur", "cursor", '["k1"]'), ("cl", "claude", '["k1"]'), ("old", "grok", '["k1"]'),
                                     ("acme", "cursor", '["k2"]'), ("lost", "cursor", "[]")]:
            self.db.execute("INSERT INTO chats VALUES (?, ?, ?, NULL, NULL)", (chat, driver, target))
            self.db.execute("INSERT INTO chat_turns VALUES (?, ?, ?, ?, ?)", (f"t-{chat}", chat, ms(0), ms(50), ms(0)))
            for kind, at in [("toolCall", 0), ("toolResult", 0 if chat == "old" else 40)]:
                payload = {"id": "1", "name": "`x`", "input": {"command": "cargo check"}, "isError": False, "output": ""}
                self.db.execute("INSERT INTO chat_events (chat_id, kind, payload, at) VALUES (?, ?, ?, ?)", (chat, kind, json.dumps(payload), ms(at)))
        self.db.execute("INSERT INTO plan_runs VALUES ('cursor', ?, NULL, ?)", (self.apex, ms(0)))
        result, text = self.run_scan()
        self.assertEqual(result["sources"], {"cursor": {"calls": 1, "sessions": 1}})
        self.assertEqual(self.seconds(result["total"]["waiting_hours"]), 40)
        self.assertEqual(result["without_timings"], {"grok chats": 1, "cursor loop runs": 1})
        self.assertEqual(result["skipped"]["chats"], {"other": 1, "unplaced": 1})
        self.assertIn("cursor loop runs (1)", text)

    def test_other_repositories_and_unplaceable_sessions(self):
        rows = [*self.send((0, "a", "cargo acme-only")), *self.done(100, "a")]
        self.write("other", rows, folder=self.acme, cwd=self.acme)
        # Its folder looks like one of apex's; its working folder says it is not.
        self.write("alike", rows, folder=f"{self.apex}-acme", cwd=f"{self.apex}-acme")
        self.write("lost", rows, cwd="")
        result, text = self.run_scan()
        self.assertEqual((result["groups"], result["sources"], result["total"]["calls"]), ([], {}, 0))
        self.assertEqual(result["skipped"]["transcripts"], {"other": 2, "unplaced": 1})
        self.assertNotIn("acme", text)

    def test_examples_are_masked(self):
        secret = "ghp_" + "a1B2" * 6
        command = (f"cargo check --dir {self.apex}/x --as pat.doe@example.com {secret} && API_TOKEN=hunter2 curl -H 'Authorization: Bearer abc.def-123' "
                   f"https://u:pw99@host/ {self.acme}/plans.md --password swordfish 9f8e7d6c5b4a39281706f5e4d3c2b1a0")
        self.write("s", [*self.send((0, "a", command)), *self.done(9, "a")])
        _, text = self.run_scan("--group", "cargo check", "--examples", "3")
        for leak in [str(self.home), "pat", "example.com", secret, "hunter2", "abc.def", "pw99", "swordfish", "9f8e7d", "acme", "plans.md"]:
            self.assertNotIn(leak, text)
        self.assertIn("--dir ~/code/apex/x", text)
        self.assertIn("~/.claude/projects/*/s.jsonl:1", text)
        self.assertNotIn("cargo check --dir", (self.home / "out.json").read_text())

    def test_examples_show_the_group_and_put_waiting_first(self):
        long = "python3 - <<'E'\nprivate = 1\nE\n" + "grep -c x notes.md; " * 60 + "cargo check --marked"
        told = "<task-notification>\n<tool-use-id>b</tool-use-id>\n<status>completed</status>\n</task-notification>"
        self.write("s", [*self.send((0, "a", long)), *self.done(9, "a"),
                         *self.send((20, "b", ("Bash", {"command": "cargo check --behind", "run_in_background": True}))), *self.done(21, "b"),
                         self.row("user", 900, message={"content": told})])
        _, text = self.run_scan("--group", "cargo check", "--examples", "2")
        self.assertNotIn("private", text)
        self.assertLess(text.index("--marked"), text.index("--behind"))

    def split(self, before, after, days_after, calls=20):
        day = (self.now - days_after * 86400) // 60 * 60; rows = []
        for side, seconds, start in [("b", before, day - 5 * 86400), ("a", after, day + 60)]:
            for n in range(20 if side == "b" else calls):
                self.t0 = start + n * 1000
                rows += [*self.send((0, f"{side}{n}", "cargo xtask codegen")), *self.done(seconds, f"{side}{n}")]
        self.write("s", rows)
        date = datetime.fromtimestamp(day).isoformat()
        result, text = self.run_scan("--group", "cargo xtask codegen", "--split", date)
        self.assertIn(result["split"]["verdict"], text)
        return result["split"]["verdict"]

    def test_split_held_up(self):
        self.assertEqual(self.split(100, 20, 15), "held up")

    def test_split_no_improvement(self):
        self.assertEqual(self.split(100, 90, 15), "no improvement")

    def test_split_too_early(self):
        self.assertEqual(self.split(100, 20, 13), "too early")
        self.assertEqual(self.split(100, 20, 15, calls=19), "too early")

    def test_the_database_is_opened_read_only(self):
        self.db.commit()
        db = load().open_db(self.dbfile); self.addCleanup(db.close)
        with self.assertRaisesRegex(sqlite3.OperationalError, "readonly"): db.execute("DELETE FROM repositories")

    def test_shell_parsing(self):
        groups = load().groups
        for command, want in [
            ("n=$(git log | wc -l); cargo check", (["cargo check"], False)),
            ("for i in $(seq 1 3); do if cargo nextest run > /tmp/x.log 2>&1; then echo ok; fi; done", (["cargo nextest"], False)),
            ("python3 - <<'E'\nimport os; os.system('cargo check')\nE\ngit -C x fetch -q origin", (["git fetch"], True)),
            ("/bin/zsh -lc \"cargo +nightly fmt --all\"", (["cargo fmt"], False)),
            ("RUSTFLAGS='-D x' timeout 60 cargo xtask verify-app list && gh pr view 3", (["cargo xtask verify-app", "gh pr view"], True)),
            ("git commit -m 'a; cargo check && b'", (["git commit"], False)),
            ("for i in $(seq 9); do [ -f /tmp/x.done ] && break; sleep 5; done", (["sleep loop"], False)),
            ("sleep 300; tail -3 run.log", (["sleep"], True)),
            ("env -u OTD_SOCKET -u BROWSER timeout 60 cargo nextest run", (["cargo nextest"], False)),
            ("(time cargo xtask sqlx-prepare) 2>&1", (["cargo xtask sqlx-prepare"], False)),
            ("n=0; out=$(cargo nextest run --workspace 2>&1); echo $out", (["cargo nextest"], False)),
            ("run() { cargo nextest run -E \"$1\"; }\nrun a; run b", (["cargo nextest"], False)),
        ]:
            with self.subTest(command): self.assertEqual(groups(command)[:2], want)


if __name__ == "__main__":
    unittest.main()
