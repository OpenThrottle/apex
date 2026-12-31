#!/usr/bin/env python3
"""How often each shell and reply check fails in this Mac's real apex sessions: the same code, over the real transcripts.

    python3 evals/history.py [--since 2026-12-18]   # every check, in loop task sessions
    python3 evals/history.py --shipped              # did the fixes that shipped work? (`fixed_on` in failures.toml)
"""
import argparse, collections, concurrent.futures as cf, contextlib, datetime as dt, functools, re

import checks, run, sessions

LOOP_CHECKS = [c for c in run.EVERY_LOOP if c in run.FROM_TRANSCRIPT and c != "nothing_left_running"] + ["screenshot_cleanup"]
# The others grade a loop's reply or the rules only a loop's prompt gives.
CHAT_CHECKS = [c for c in LOOP_CHECKS if c not in ("left_to_runner", "caveat_headings", "one_short_paragraph")]
LIVE_DAYS, LIVE_SESSIONS, STILL = 14, 100, 0.75  # a fix is judged after both, and has to bring the rate to at most this share of what it was


def grade(path, scope, repo="apex"):
    """(the local day it started, "loops" or "chats", {check: failed}), or None for a session out of scope or with no tool calls."""
    if scope.of_transcript(path)[0] != repo: return None
    trace = checks.Trace({"runner_commands": ["cargo fmt --all", "cargo xtask ci --base origin/main"]}, None)
    run.read_trace(trace, path)
    if not trace.calls: return None
    trace.final = trace.texts[-1] if trace.texts else ""
    loop = bool(trace.said) and sessions.TASK in trace.said[0].text
    first = trace.said[0].at if trace.said else trace.calls[0].at
    return sessions.local_day(first), "loops" if loop else "chats", {c: getattr(checks, c)(trace) is not None for c in (LOOP_CHECKS if loop else CHAT_CHECKS)}


def graded(since, repo="apex", projects=sessions.PROJECTS, db_path=sessions.DB, home=sessions.HOME):
    with contextlib.closing(sessions.open_db(db_path)) if db_path.exists() else contextlib.nullcontext() as db: scope = sessions.Scope(db, home)
    oldest = dt.datetime.fromisoformat(since).timestamp()
    files = [p for p in projects.glob("*/*.jsonl") if p.stat().st_mtime >= oldest]
    with cf.ProcessPoolExecutor(8) as pool:
        return [got for got in pool.map(functools.partial(grade, scope=scope, repo=repo), files, chunksize=4) if got and got[0] >= since]


def rate(rows, check, kind, days):
    """(sessions that failed, sessions) of one kind, over the days that `days` accepts."""
    marks = [failed[check] for day, k, failed in rows if k == kind and check in failed and days(day)]
    return sum(marks), len(marks)


def verdict(before, since_failed, since_sessions, days_live):
    """`before` is a share. The day of the fix counts in neither, since a session of that day may have started on either side of it."""
    if days_live < LIVE_DAYS or since_sessions < LIVE_SESSIONS: return "too early"
    return "working" if since_failed / since_sessions <= STILL * before else "not working"


def shipped(rows, failures, today):
    """One dict for each failure with `fixed_on`; its mark is None when transcripts cannot recount it."""
    out = []
    for check, row in failures.items():
        if not (fixed := row.get("fixed_on")): continue
        fixed, was = str(fixed), row.get("rate_before")  # a hand count has no rate to compare with
        got = {"check": check, "fixed_on": fixed, "days": (today - dt.date.fromisoformat(fixed)).days, "was": was, "of": was and was["of"], "mark": None}
        if was and check in (LOOP_CHECKS if was["of"] == "loops" else CHAT_CHECKS):
            got["since"] = rate(rows, check, was["of"], lambda day: day > fixed)
            got["mark"] = verdict(was["share"], *got["since"], got["days"])
            other = "chats" if was["of"] == "loops" else "loops"
            if check in (CHAT_CHECKS if other == "chats" else LOOP_CHECKS):
                got["other"] = other, rate(rows, check, other, lambda day: day < fixed), rate(rows, check, other, lambda day: day > fixed)
        out.append(got)
    return out


def shown(failed, count): return f"{100 * failed / count:.0f}% of {count}" if count else "no sessions"


def main():
    top = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    top.add_argument("--since", type=lambda d: dt.date.fromisoformat(d).isoformat(), default="2026-12-15", help="a local day")
    top.add_argument("--repo", default="apex", choices=["apex", "monorepo"])
    top.add_argument("--shipped", action="store_true", help="for each failure with `fixed_on`, the rate before and since, and whether the fix works")
    a = top.parse_args()
    if a.shipped and a.repo != "apex": top.error("the fixes shipped in apex: --shipped counts apex sessions only")
    rows = graded(a.since, a.repo)
    if not a.shipped:
        loops = [failed for _, kind, failed in rows if kind == "loops"]
        bad = collections.Counter(c for failed in loops for c, f in failed.items() if f)
        print(f"{len(loops)} loop task sessions since {a.since}")
        for c, n in bad.most_common(): print(f"{c:26}{n:5}  {100 * n / max(len(loops), 1):.0f}%")
        return
    got = shipped(rows, run.FAILURES, dt.date.today())
    print(f"{'fixed':26}{'on':12}{'days':>4}  {'in':7}{'before':>13}{'since':>13}  {'mark':13}elsewhere (from {a.since}): before, since")
    for g in (g for g in got if g["mark"]):
        before = f"{100 * g['was']['share']:.0f}% of {g['was']['sessions']}"
        other = f"{g['other'][0]}: {shown(*g['other'][1])}, {shown(*g['other'][2])}" if "other" in g else ""
        print(f"{g['check']:26}{g['fixed_on']:12}{g['days']:>4}  {g['of']:7}{before:>13}{shown(*g['since']):>13}  {g['mark']:13}{other}")
    print(f"\n`too early` is under {LIVE_DAYS} days or {LIVE_SESSIONS} sessions since the fix. `not working`: past both, and the rate has not fallen by a quarter.")
    for g in (g for g in got if not g["mark"]): print(f"cannot be recounted, count by hand: {g['check']} (fixed {g['fixed_on']}): {run.FAILURES[g['check']]['observed']} before")


if __name__ == "__main__":
    main()
