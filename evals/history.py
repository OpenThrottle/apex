#!/usr/bin/env python3
"""How often each shell and reply check fails in this Mac's real loop runs: the same code, over the real transcripts.

    python3 evals/history.py [--since 2026-12-18] [--repo apex]
"""
import argparse, collections, concurrent.futures as cf, re
from pathlib import Path

import checks, run

TASK = "You are working one task from a plan, inside a git worktree"


def grade(path):
    with open(path, errors="replace") as f:
        head = f.read(400_000)
    if TASK not in head: return None
    when = re.search(r'"timestamp":"([^"]+)"', head)
    trace = checks.Trace({"runner_commands": ["cargo fmt --all", "cargo xtask ci --base origin/main"]}, None)
    run.read_trace(trace, path)
    if not trace.calls: return None
    trace.final = trace.texts[-1] if trace.texts else ""
    names = [c for c in run.EVERY_LOOP if c in run.FROM_TRANSCRIPT and c != "nothing_left_running"]
    return when[1][:10] if when else "", {c: getattr(checks, c)(trace) is not None for c in [*names, "screenshot_cleanup"]}


def main():
    top = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    top.add_argument("--since", default="2026-12-15"); top.add_argument("--repo", default="apex")
    a = top.parse_args()
    files = [p for p in Path.home().glob(".claude/projects/*/*.jsonl") if a.repo in p.parent.name and "worktrees" in p.parent.name]
    seen, bad = 0, collections.Counter()
    with cf.ProcessPoolExecutor(4) as pool:
        for got in pool.map(grade, files, chunksize=8):
            if got and got[0] >= a.since:
                seen += 1; bad.update(c for c, failed in got[1].items() if failed)
    print(f"{seen} loop task sessions since {a.since}")
    for c, n in bad.most_common(): print(f"{c:26}{n:5}  {100 * n / max(seen, 1):.0f}%")


if __name__ == "__main__":
    main()
