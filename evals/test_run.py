#!/usr/bin/env python3
"""The runner's bounds and trial numbers, with a made-up `claude` and no sandbox: python3 evals/test_run.py"""
import contextlib, io, json, os, sys, tempfile, unittest
from pathlib import Path
from unittest import mock

import run


def event(status, used): return {"type": "rate_limit_event", "rate_limit_info": {"status": status, "rateLimitType": "five_hour", "unifiedWindows": {
    "five_hour": {"utilization": used, "status": status}, "seven_day": {"utilization": 0.2, "status": "allowed"}}}}


class Runner(unittest.TestCase):
    def setUp(self):
        self.top = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (self.top / "render_prompt").touch()
        for name, value in {"RESULTS": self.top / "results", "ROOT": self.top, "make_template": lambda *_: None, "run_trial": self.trial}.items():
            self.enterContext(mock.patch.object(run, name, value))
        self.says("allowed", 0.1)

    def says(self, status, used):
        """From now on every call of Claude Code sends this event, then its result."""
        run.LIMIT_WARNED.clear(); run.LIMIT_HIT.clear(); run.WINDOWS.clear()
        lines = [event(status, used), {"type": "result", "result": "done", "structured_output": {"indexes": [], "why": ""}}]
        (self.top / "claude").write_text("#!/bin/sh\ncat <<'END'\n" + "\n".join(map(json.dumps, lines)) + "\nEND\n")
        (self.top / "claude").chmod(0o755)
        self.enterContext(mock.patch.dict(os.environ, {"PATH": f"{self.top}:/usr/bin:/bin"}))

    def trial(self, template, out, case, model, n, keep):
        log = out / f"{case['id']}-{model}-{n}.jsonl"
        self.assertFalse(log.exists(), f"{log.name} is overwritten")
        run.claude([], dict(os.environ), self.top, "hello", False, log, 30)
        return {"case": case["id"], "model": model, "n": n, "split": case["split"], "seconds": 0, "calls": 0, "checks": {"did_the_work": None}}

    def main(self, *args):
        with mock.patch.object(sys, "argv", ["run.py", *args]), contextlib.redirect_stdout(io.StringIO()) as out: run.main()
        return out.getvalue()

    def run_four(self, name, *args):
        """Four trials, one at a time: what was printed, and the rows."""
        said = self.main("run", name, "--case", "loop-cli-column", "--model", "opus", "-n", "4", "-j", "1", "--tools", str(self.top), *args)
        return said, [json.loads(l) for l in open(self.top / "results" / name / "rows.jsonl")]

    def test_the_usage_warning_stops_new_trials(self):
        self.says("allowed_warning", 0.91)
        said, rows = self.run_four("a")
        self.assertEqual(len(rows), 1)
        self.assertIn("usage warning", said); self.assertIn("3 of 4 trials were not started", said); self.assertIn("five_hour 91%, seven_day 20%", said)
        self.assertEqual(run.summary(rows)["infra"], 0)

    def test_until_limit_goes_on_after_the_warning(self):
        self.says("allowed_warning", 0.91)
        said, rows = self.run_four("a", "--until-limit")
        self.assertEqual(len(rows), 4); self.assertNotIn("stopped:", said)

    def test_a_refusal_stops_both(self):
        for name, args in {"a": [], "b": ["--until-limit"]}.items():
            self.says("rejected", 1)
            said, rows = self.run_four(name, *args)
            self.assertEqual(len(rows), 1); self.assertIn("refused for usage. 3 of 4", said)

    def test_the_judges_calls_count(self):
        self.says("allowed_warning", 0.91)
        self.assertEqual(run.judge("which?"), [])
        self.assertEqual(self.run_four("a")[1], [])

    def test_no_minutes_and_no_trials_start_nothing(self):
        for name, flag in {"a": "--max-minutes", "b": "--max-trials"}.items():
            said, rows = self.run_four(name, flag, "0")
            self.assertEqual(rows, []); self.assertIn(f"{flag} 0", said); self.assertIn("4 of 4 trials were not started", said)

    def test_max_trials_counts_this_call_only(self):
        self.assertEqual(len(self.run_four("a", "--max-trials", "3")[1]), 3)
        self.assertEqual(len(self.run_four("a", "--max-trials", "3", "--append")[1]), 6)

    def test_a_name_is_refused_unless_appended_to(self):
        self.run_four("a")
        with self.assertRaisesRegex(SystemExit, "already has results"): self.run_four("a")
        # An interrupted trial leaves a transcript and no row; `trial` fails if any file is written twice.
        (self.top / "results/a/loop-cli-column-opus-5.jsonl").touch()
        self.assertEqual(sorted(r["n"] for r in self.run_four("a", "--append")[1]), [1, 2, 3, 4, 6, 7, 8, 9])

    def test_a_loop_case_needs_render_prompt(self):
        (self.top / "render_prompt").unlink()
        with self.assertRaisesRegex(SystemExit, "run.py build"): self.run_four("a")
        self.assertFalse((self.top / "results").exists())

    def test_show_combines_case_and_split(self):
        self.main("run", "a", "--split", "all", "--model", "opus", "-n", "1", "--tools", str(self.top))
        dev, held = (next(c["id"] for c in run.cases(split=s)) for s in ("dev", "held-out"))
        both = self.main("show", "a", "--case", dev, "--case", held)
        self.assertIn("clean trials 2/2", both)
        one = self.main("show", "a", "--case", dev, "--case", held, "--split", "held-out")
        self.assertIn("clean trials 1/1", one); self.assertIn(held, one); self.assertNotIn(dev, one)


if __name__ == "__main__":
    unittest.main(warnings="ignore")
