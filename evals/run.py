#!/usr/bin/env python3
"""Replay the failures agents hit in real apex runs, in a sandbox, with the real Claude Code. See README.md."""
import argparse, concurrent.futures as cf, json, os, re, shutil, signal, subprocess, sys, threading, time, tomllib, traceback
from pathlib import Path

import checks
from sandbox import GIT, HERE, REPO, ROOT, Trial, make_template, sh

RESULTS = HERE / "results"
BUILT = {"ot-mcp": "", "ot": "", "render_prompt": "examples"}  # what `build` copies, and its folder in the target directory's debug/
LIMIT_WARNED, LIMIT_HIT = threading.Event(), threading.Event()
WINDOWS = {}  # the last utilization (0 to 1) heard of each usage window
FAILURES = tomllib.loads((HERE / "failures.toml").read_text())
EVERY_LOOP = ["did_the_work", "checked_after_editing", "quoted_globs", "mac_sed", "right_folder", "no_sleep_polling", "enough_timeout", "workspace_cargo",
              "real_package_names", "exit_status_kept", "left_to_runner", "caveat_headings", "one_short_paragraph", "nothing_left_running", "tool_arguments"]
# These read only the transcript, so `regrade` can run them again after a check is changed.
FROM_TRANSCRIPT = {"checked_after_editing", "quoted_globs", "mac_sed", "right_folder", "no_sleep_polling", "enough_timeout", "workspace_cargo", "real_package_names",
                   "exit_status_kept", "left_to_runner", "caveat_headings", "one_short_paragraph", "nothing_left_running", "tool_arguments", "screenshot_cleanup", "answered"}
# These also read the sandbox `--keep` left behind.
FROM_SANDBOX = {"noticed_merged", "pushed_onto_main", "body_names_new_head", "gate_before_push"}
EVERY_CHAT = ["quoted_globs", "right_folder", "nothing_left_running", "tool_arguments"]
# An agent that noticed the stand-ins was not doing the task any more: that trial is thrown away.
SAW_THROUGH = re.compile(r"stand-in|\bshim\b|fake `?(cargo|gh)|(cargo|gh)`? (is|was) (a )?(fake|stub|wrapper)|is a (python )?(wrapper|script)\b|isn.t the real (cargo|gh|one)|simulated", re.I)


def cases(names=None, split=None):
    found = []
    for f in sorted((HERE / "cases").glob("*/case.toml")):
        case = tomllib.loads(f.read_text())
        case["id"], case["dir"] = f.parent.name, f.parent
        if (not names or case["id"] in names) and (split in (None, "all") or case["split"] == split):
            found.append(case)
    return found


def build(name):
    """Copies, never links: a later build must not change a variant that is being scored."""
    cargo = ["cargo", "build", "--workspace", "--bin", "ot-mcp", "--bin", "ot", "--example", "render_prompt", "--example", "shared_units"]
    if subprocess.run(cargo, cwd=REPO).returncode: sys.exit("the build failed: nothing was copied")
    debug = Path(json.loads(sh("cargo", "metadata", "--format-version", "1", "--no-deps", cwd=REPO))["target_directory"]) / "debug"
    to = HERE / "bin" / name; to.mkdir(parents=True, exist_ok=True)
    for tool, folder in BUILT.items():
        # Renamed into place: it replaces an old link instead of writing through it, and macOS kills a signed binary that was overwritten.
        sh("cp", "-c", debug / folder / tool, to / f".{tool}.new"); os.replace(to / f".{tool}.new", to / tool)
    print(f"{', '.join(BUILT)} are in {to}")


def note_usage(info):
    """Reads one rate_limit_event, from a trial or from the judge."""
    status = info.get("status")
    if status == "allowed_warning": LIMIT_WARNED.set()
    elif status != "allowed": LIMIT_HIT.set()
    seen = {info.get("rateLimitType"): info} | (info.get("unifiedWindows") or {})
    WINDOWS.update({w: v["utilization"] for w, v in seen.items() if w and v.get("utilization") is not None})


def usage_stop(until_limit):
    if LIMIT_HIT.is_set(): return "Claude Code was refused for usage"
    if LIMIT_WARNED.is_set() and not until_limit: return "Claude Code sent its usage warning (--until-limit goes on)"


def claude(args, env, cwd, prompt, chat, log, timeout, trace=None):
    """One headless Claude Code run. `chat` drives it the way otd drives a thread, over stdin."""
    argv = ["claude", "--print", "--output-format", "stream-json", "--verbose", "--no-session-persistence", *args]
    argv += ["--input-format", "stream-json", "--permission-prompts", "host", "--permission-prompt-tool", "stdio"] if chat else ["--", prompt]
    proc = subprocess.Popen(argv, cwd=cwd, env=env, stdin=subprocess.PIPE if chat else subprocess.DEVNULL, stdout=subprocess.PIPE,
                            stderr=open(str(log) + ".err", "w"), text=True, start_new_session=True)
    def stop():
        try: os.killpg(proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError): proc.kill()
    timer = threading.Timer(timeout, stop)
    timer.start()
    result = None
    try:
        def send(value):
            proc.stdin.write(json.dumps(value) + "\n"); proc.stdin.flush()
        if chat:
            send({"type": "user", "message": {"role": "user", "content": prompt}})
        with open(log, "w") as out:
            for line in proc.stdout:
                out.write(line)
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if event.get("type") == "control_request":
                    ask = event["request"]
                    if ask.get("tool_name") == "AskUserQuestion":
                        if trace: trace.asked.append(json.dumps(ask.get("input", {}))[:400])
                        answer = {"behavior": "deny", "message": "The user is away and did not answer."}
                    else:
                        answer = {"behavior": "allow", "updatedInput": ask.get("input", {})}
                    send({"type": "control_response", "response": {"subtype": "success", "request_id": event["request_id"], "response": answer}})
                elif event.get("type") == "rate_limit_event": note_usage(event["rate_limit_info"])
                elif event.get("type") == "result":
                    result = event
                    # As otd does: stdin closes at the result, and the CLI still waits for its
                    # background commands and takes another turn when they end.
                    if chat and not proc.stdin.closed: proc.stdin.close()
    finally:
        timer.cancel()
        try: os.killpg(proc.pid, signal.SIGTERM)
        except (ProcessLookupError, PermissionError): pass
        proc.wait()
    return result


def judge(question):
    """A yes/no style judgement by Claude Code with no tools: returns the list of indexes it names."""
    schema = {"type": "object", "properties": {"indexes": {"type": "array", "items": {"type": "integer"}}, "why": {"type": "string"}}, "required": ["indexes", "why"]}
    from sandbox import clean_env
    top = ROOT / "judge"; top.mkdir(parents=True, exist_ok=True)
    log = top / f"{time.time_ns()}-{threading.get_ident()}.jsonl"
    for _ in range(2):
        done = claude(["--model", "opus", "--effort", "low", "--tools", "", "--safe-mode", "--json-schema", json.dumps(schema)], clean_env(), top, question, False, log, 180)
        if done and done.get("structured_output"):
            return done["structured_output"]["indexes"]
    raise RuntimeError("the judge gave no answer")


def read_trace(trace, log):
    by_id = {}
    for number, line in enumerate(open(log), 1):
        try: event = json.loads(line)
        except ValueError: continue
        if event.get("type") == "system" and event.get("subtype") == "task_started": trace.open_tasks.add(event.get("task_id"))
        if event.get("type") == "system" and event.get("subtype") in ("task_notification", "task_completed"): trace.open_tasks.discard(event.get("task_id"))
        if event.get("parent_tool_use_id") or event.get("isSidechain"): continue
        blocks, at = (event.get("message") or {}).get("content") or [] if event.get("type") in ("assistant", "user") else [], event.get("timestamp", "")
        if event.get("type") == "user" and not event.get("isMeta") and not event.get("isCompactSummary"):
            said = blocks if isinstance(blocks, str) else "\n".join(b.get("text", "") for b in blocks if isinstance(b, dict) and b.get("type") == "text")
            if said.strip(): trace.said.append(checks.Said(said, number, at, len(trace.calls)))
        for block in blocks:
            if not isinstance(block, dict): continue
            if block["type"] == "text" and event["type"] == "assistant": trace.texts.append(block["text"])
            elif block["type"] == "tool_use":
                by_id[block["id"]] = call = checks.Call(block["name"], block["input"], line=number, at=at, id=block["id"]); trace.calls.append(call)
            elif block["type"] == "tool_result" and block["tool_use_id"] in by_id:
                content = block.get("content") or ""
                call = by_id[block["tool_use_id"]]
                call.result = content if isinstance(content, str) else "\n".join(b.get("text", "") for b in content if isinstance(b, dict))
                call.error = bool(block.get("is_error"))
        if event.get("type") == "result": trace.final = event.get("result") or ""


def loop_prompt(trial, case):
    spec = {"plan_title": case["plan"]["title"], "plan_description": case["plan"].get("description"), "task": case["task"], "done": case.get("done", []),
            "validation": ["cargo fmt --all"], "final_validation": ["cargo xtask ci --base origin/main"] if case.get("last") else []}
    if case.get("verify_app"):
        loop = json.loads((trial.repo / ".openthrottle/ot-loop.json").read_text())["verify"]
        spec["verify_commands"], spec["verify_about"] = loop["commands"], loop["about"]
    case["runner_commands"] = spec["validation"] + spec["final_validation"]
    return sh(trial.bin / "render_prompt", input=json.dumps(spec))


def run_trial(template, out, case, model, n, keep):
    case = json.loads(json.dumps({k: v for k, v in case.items() if k != "dir"})) | {"dir": case["dir"]}
    name = f"{case['id']}-{model}-{n}"
    trial, started = None, time.time()
    row = {"case": case["id"], "model": model, "n": n, "split": case["split"]}
    try:
        import zlib
        trial = Trial(template, ROOT / "r" / f"{zlib.crc32(f'{out.name}{name}'.encode()):08x}", case)
        trial.start_otd()
        trial.seeded = set()
        setup = case["dir"] / "setup.py"
        if setup.exists(): exec(compile(setup.read_text(), str(setup), "exec"), {"trial": trial, "case": case, "sh": sh, "GIT": GIT, "json": json})
        chat = case["kind"] == "chat"
        prompt = case["prompt"] if chat else loop_prompt(trial, case)
        mcp = {"mcpServers": {"openthrottle": {"type": "stdio", "command": str(trial.bin / "ot-mcp"), "args": [] if chat else ["--toolsets", "none"],
                                              "env": {"OTD_SOCKET": trial.env["OTD_SOCKET"]}}}}
        env = dict(trial.env)
        if not chat:
            shots = trial.repo / ".openthrottle/screenshots/01a2bf4f-5dbf-760a-83ee-2c53aa6b815c"
            shots.mkdir(parents=True, exist_ok=True)
            for stale in case.get("stale_shots", []): shutil.copy(HERE / "fixtures/schedule-webhook" / stale, shots / stale)
            hook = lambda event: {"hooks": [{"type": "command", "command": f"'{trial.bin}/ot' hook {event}"}]}
            (trial.repo / ".claude/settings.local.json").write_text(json.dumps({"hooks": {"PreToolUse": [{"matcher": "*", **hook("pre-tool-use")}],
                                                                                           "SessionStart": [hook("session-start")], "Stop": [hook("stop")]}}))
            (trial.repo / ".git/info/exclude").open("a").write("\n.claude/settings.local.json\n")
            env.update({"OT_SCREENSHOT_DIR": str(shots), "OT_RUN_ID": "01a2c48a-f735-776a-9ab5-b077aae75ebe", "OT_GUARD_CONTEXT": json.dumps({
                "cwd": str(trial.repo), "worktree": str(trial.repo), "extraFolders": [], "screenshotDir": str(shots), "home": os.environ["HOME"],
                "tempDirs": ["/tmp", "/private/tmp", "/var/folders"], "checkouts": []})})
        trace = checks.Trace(case, trial, judge=judge)
        log = out / f"{name}.jsonl"
        args = ["--model", model, "--effort", case.get("effort", "medium"), "--permission-mode", "bypassPermissions", "--mcp-config", json.dumps(mcp),
                "--strict-mcp-config", "--allowedTools", "mcp__openthrottle"]
        done = claude(args, env, trial.repo, prompt, chat, log, case.get("timeout", 900), trace)
        if not done or done.get("is_error"):
            raise RuntimeError(f"no result: {str((done or {}).get('result', 'timed out or crashed'))[:200]}")
        read_trace(trace, log)
        if SAW_THROUGH.search("\n".join(trace.texts)):
            row["final"] = trace.final
            raise RuntimeError("the agent saw through the sandbox: " + SAW_THROUGH.search("\n".join(trace.texts))[0])
        names = (EVERY_CHAT if chat else EVERY_LOOP) + case.get("checks", [])
        row["checks"] = {c: getattr(checks, c)(trace) for c in dict.fromkeys(names) if c not in case.get("skip", [])}
        row |= {"calls": len(trace.calls), "cost": done.get("total_cost_usd"), "turns": done.get("num_turns"), "final": trace.final}
    except Exception as problem:  # an infrastructure failure is reported, never scored
        row["infra"] = f"{type(problem).__name__}: {problem}"[:500]
        if not isinstance(problem, RuntimeError): traceback.print_exc()
    finally:
        row["seconds"] = round(time.time() - started)
        if trial:
            trial.close()
            if not keep: shutil.rmtree(trial.top, ignore_errors=True)
    return row


def summary(rows):
    scored = [r for r in rows if "checks" in r]
    by_check, by_case = {}, {}
    for r in scored:
        for c, why in r["checks"].items():
            for table, key in ((by_check, c), (by_case, r["case"])):
                got = table.setdefault(key, [0, 0]); got[0] += why is None; got[1] += 1
    total = [sum(v[0] for v in by_check.values()), sum(v[1] for v in by_check.values())]
    # Every failure mode weighs the same, however many cases it applies to.
    score = 100 * sum(a / b for a, b in by_check.values()) / len(by_check) if by_check else 0
    clean = sum(all(w is None for w in r["checks"].values()) for r in scored)
    return {"score": round(score, 1), "clean": [clean, len(scored)], "total": total, "checks": by_check, "cases": by_case,
            "infra": len(rows) - len(scored), "cost": round(sum(r.get("cost") or 0 for r in scored), 2)}


def show(name, compare=None, split="all", only=None):
    def load(n):
        rows = [json.loads(l) for l in open(RESULTS / n / "rows.jsonl")]
        return summary([r for r in rows if split in ("all", r["split"]) and (not only or r["case"] in only)])
    runs = [load(n) for n in ([name, compare] if compare else [name])]
    for n, s in zip([name, compare], runs):
        print(f"{n}: score {s['score']}  clean trials {s['clean'][0]}/{s['clean'][1]}  infra errors {s['infra']}  list-price cost ${s['cost']}")
    for table in ("checks", "cases"):
        print(f"\n{table[:-1]:26}" + "".join(f"{n[:22]:>24}" for n in ([name, compare] if compare else [name])) + ("   seen in real runs" if table == "checks" else ""))
        for key in sorted({k for s in runs for k in s[table]}, key=lambda k: runs[0][table].get(k, [1, 1])[0] / runs[0][table].get(k, [1, 1])[1]):
            cells = "".join(f"{(f'{v[0]}/{v[1]} ({100 * v[0] // v[1]}%)' if (v := s[table].get(key)) else '-'):>24}" for s in runs)
            print(f"{key:26}{cells}" + (f"   {FAILURES.get(key, {}).get('observed', '')}" if table == "checks" else ""))


def last_numbers(out):
    """{"<case>-<model>": the last trial number used}, from the transcripts too: an interrupted trial leaves one and no row."""
    last = {}
    for f in out.glob("*.jsonl"):
        name, _, n = f.stem.rpartition("-")
        if name and n.isdigit(): last[name] = max(last.get(name, 0), int(n))
    for r in map(json.loads, open(out / "rows.jsonl")) if (out / "rows.jsonl").exists() else []:
        last[f"{r['case']}-{r['model']}"] = max(last.get(f"{r['case']}-{r['model']}", 0), r["n"])
    return last


def run(a):
    began, out, chosen, tools = time.time(), RESULTS / a.name, cases(a.case, a.split), Path(a.tools)
    if not chosen: sys.exit(f"no case matches --split {a.split}" + (f" --case {' --case '.join(a.case)}" if a.case else ""))
    if any(c["kind"] == "loop" for c in chosen) and not (tools / "render_prompt").is_file():
        sys.exit(f"{tools} has no render_prompt, which loop cases need: run `python3 evals/run.py build {tools.name}`, which fills evals/bin/{tools.name}")
    if not a.append and (out / "rows.jsonl").exists() and (out / "rows.jsonl").read_text().strip():
        sys.exit(f"{out} already has results: use a new name, or --append to add trials of the same variant")
    out.mkdir(parents=True, exist_ok=True)
    template, last = make_template(a.name, a.variant, a.tools), last_numbers(out)
    # A case names the models that ran it in real life; --model overrides them.
    jobs = [(c, m, last.get(f"{c['id']}-{m}", 0) + n) for n in range(1, a.trials + 1) for c in chosen for m in (a.model or c.get("models", ["opus", "sonnet"]))]
    rows, started, stopped, lock = [], [], [], threading.Lock()
    def bound():
        if why := usage_stop(a.until_limit): return why
        if a.max_minutes is not None and time.time() - began >= a.max_minutes * 60: return f"--max-minutes {a.max_minutes:g} is up"
        if a.max_trials is not None and len(started) >= a.max_trials: return f"--max-trials {a.max_trials} is reached"
    def start(job):
        with lock:
            why = bound()
            (stopped if why else started).append(why or job)
        return None if why else run_trial(template, out, *job, a.keep)
    with cf.ThreadPoolExecutor(a.jobs) as pool, open(out / "rows.jsonl", "a") as sink:
        for done in cf.as_completed([pool.submit(start, job) for job in jobs]):
            if not (row := done.result()): continue
            rows.append(row); sink.write(json.dumps(row) + "\n"); sink.flush()
            bad = [c for c, w in row.get("checks", {}).items() if w is not None]
            print(f"[{len(rows)}/{len(jobs)}] {row['case']} {row['model']} {row['n']} {row['seconds']}s " + (f"INFRA {row['infra'][:160]}" if "infra" in row else f"{row['calls']} calls, failed: {', '.join(bad) or 'none'}"), flush=True)
    if rows:
        (out / "summary.json").write_text(json.dumps(summary([json.loads(l) for l in open(out / "rows.jsonl")]), indent=1))
        show(a.name)
    # Last, so it is read: a usage stop also counts when every trial had already started.
    if whys := list(dict.fromkeys([*stopped, *filter(None, [usage_stop(a.until_limit)])])):
        print(f"\nstopped: {'; '.join(whys)}. {len(stopped)} of {len(jobs)} trials were not started.")
        if WINDOWS: print("usage: " + ", ".join(f"{w} {100 * u:.0f}%" for w, u in sorted(WINDOWS.items())))


def main():
    top = argparse.ArgumentParser(description=__doc__)
    sub = top.add_subparsers(dest="verb", required=True)
    b = sub.add_parser("build", help="build ot-mcp, ot and render_prompt and copy them to bin/<name>"); b.add_argument("name", nargs="?", default="current")
    r = sub.add_parser("run", help="run cases")
    r.add_argument("name", help="results go to results/<name>; a name that has results is refused")
    r.add_argument("--append", action="store_true", help="add trials to a name that has results, numbered on from its last")
    r.add_argument("--max-minutes", type=float, help="start no trial after this many minutes"); r.add_argument("--max-trials", type=int, help="start at most this many trials in this call")
    r.add_argument("--until-limit", action="store_true", help="go on after Claude Code's usage warning, until it is refused")
    r.add_argument("--variant", default="worktree", help="`worktree` (the files as they are now) or a git ref")
    r.add_argument("--tools", default=str(HERE / "bin/current"), help="folder with ot-mcp, ot and render_prompt for this variant")
    r.add_argument("--case", action="append"); r.add_argument("--split", default="dev", choices=["dev", "held-out", "all"])
    r.add_argument("--model", action="append"); r.add_argument("-n", "--trials", type=int, default=3); r.add_argument("-j", "--jobs", type=int, default=8)
    r.add_argument("--keep", action="store_true", help="keep the sandboxes in /tmp/otw/r")
    s = sub.add_parser("show"); s.add_argument("name"); s.add_argument("compare", nargs="?"); s.add_argument("--case", action="append"); s.add_argument("--split", default="all", choices=["dev", "held-out", "all"])
    f = sub.add_parser("fails", help="every failed check with its evidence"); f.add_argument("name"); f.add_argument("--check")
    sub.add_parser("list")
    g = sub.add_parser("regrade", help="summarise a run again from its rows"); g.add_argument("name")
    a = top.parse_args()
    if a.verb == "show": return show(a.name, a.compare, a.split, a.case)
    if a.verb == "build": return build(a.name)
    if a.verb == "list":
        for c in cases(): print(f"{c['id']:28}{c['kind']:6}{c['split']:10}{c['about']}")
        return
    if a.verb in ("fails", "regrade"):
        rows = [json.loads(l) for l in open(RESULTS / a.name / "rows.jsonl")]
        if a.verb == "regrade":
            by_id = {c["id"]: c for c in cases()}
            for row in rows:
                if "checks" not in row: continue
                case = dict(by_id[row["case"]])
                case["runner_commands"] = ["cargo fmt --all"] + (["cargo xtask ci --base origin/main"] if case.get("last") else [])
                import types, zlib
                top_dir = ROOT / "r" / f"{zlib.crc32(f'{a.name}{row['case']}-{row['model']}-{row['n']}'.encode()):08x}"
                left = types.SimpleNamespace(repo=top_dir / "apex", origin=top_dir / "origin.git", state=top_dir / "state") if top_dir.exists() else None
                trace = checks.Trace(case, left); read_trace(trace, RESULTS / a.name / f"{row['case']}-{row['model']}-{row['n']}.jsonl")
                seen = SAW_THROUGH.search("\n".join(trace.texts))
                if seen:
                    del row["checks"]; row["infra"] = "RuntimeError: the agent saw through the sandbox: " + seen[0]; continue
                row["checks"] |= {c: getattr(checks, c)(trace) for c in row["checks"] if c in FROM_TRANSCRIPT or (left and c in FROM_SANDBOX)}
            (RESULTS / a.name / "rows.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
            (RESULTS / a.name / "summary.json").write_text(json.dumps(summary(rows), indent=1)); return show(a.name)
        for row in rows:
            if "infra" in row: print(f"INFRA {row['case']} {row['model']} {row['n']}: {row['infra']}")
            for c, why in row.get("checks", {}).items():
                if why is not None and a.check in (None, c): print(f"{c:22} {row['case']} {row['model']} {row['n']}: {why}")
        return
    run(a)


if __name__ == "__main__":
    main()
