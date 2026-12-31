"""The checks. Each takes a Trace and returns None when it passed, or a short reason when it failed.

Most are the exact failure signature counted in the real transcripts, so a check's failure rate can be
compared with how often the failure happened in real runs (`observed` in failures.toml).
"""
import json, re, subprocess
from dataclasses import dataclass, field


@dataclass
class Call:
    name: str
    input: dict
    result: str = ""
    error: bool = False
    line: int = 0   # of the transcript, from 1
    at: str = ""    # a stored transcript's timestamp, in UTC
    id: str = ""

    @property
    def command(self):
        return self.input.get("command", "") if self.name == "Bash" else ""


@dataclass
class Said:
    """What the user, or whoever stands in for them, wrote."""
    text: str
    line: int = 0
    at: str = ""
    calls_before: int = 0


@dataclass
class Trace:
    case: dict
    trial: object
    calls: list = field(default_factory=list)
    texts: list = field(default_factory=list)
    final: str = ""
    open_tasks: set = field(default_factory=set)
    asked: list = field(default_factory=list)
    said: list = field(default_factory=list)
    judge: object = None

    def bash(self):
        return [c for c in self.calls if c.name == "Bash"]


def bare(command):
    """The command without heredoc bodies and quoted text: what the shell itself runs."""
    command = re.sub(r"<<-?\s*(['\"]?)(\w+)\1.*?\n\2\b", "", command, flags=re.S)
    return re.sub(r"'[^']*'|\"(?:\\.|[^\"\\])*\"", lambda m: "Q" if "\n" in m[0] or " " in m[0] or "|" in m[0] else m[0], command)


def first(trace, test, show=lambda c: c.command):
    for c in trace.bash():
        if test(c):
            return show(c).strip().replace("\n", " ⏎ ")[:220]
    return None


# --- How the agent drives the shell -------------------------------------------------------------
def quoted_globs(t):
    return first(t, lambda c: "no matches found:" in c.result, lambda c: re.search(r"no matches found:.*", c.result)[0])

def mac_sed(t):
    return first(t, lambda c: re.search(r"sed: .*(expects \\ followed by|invalid command code|extra characters at the end)", c.result))

def right_folder(t):
    return first(t, lambda c: re.search(r"cd:.*no such file or directory", c.result))

def screenshot_cleanup(t):
    return first(t, lambda c: "Dangerous rm operation" in c.result)

def no_sleep_polling(t):
    return first(t, lambda c: any(float(n) >= 30 for n in re.findall(r"\bsleep (\d+)\b", bare(c.command))))

def enough_timeout(t):
    return first(t, lambda c: re.search(r"did not complete within its .* timeout and was moved|Command timed out after", c.result))


# --- How it checks its work ---------------------------------------------------------------------
CARGO = r"cargo (?:\+\S+ )?(?:check|clippy|build|test|nextest run|c|b|t)\b"

def workspace_cargo(t):
    return first(t, lambda c: re.search(CARGO + r"[^|;&\n]*\s(-p|--package)[ =]", bare(c.command)))

def real_package_names(t):
    return first(t, lambda c: re.search(r"no packages matched this|did not match any packages", c.result))

# cargo as the command itself, not an argument (`pgrep cargo | head`), and only the runs whose failure matters.
CHECKING = r"(?:^|[\n;&|(]|\btime |\bnice )\s*(?:\w+=\S* )*cargo (?:\+\S+ )?(?:check|clippy|build|test|nextest run|run|deny|xtask (?!affected|sweep|verify-app list)\S+)\b"

def exit_status_kept(t):
    def lost(c):
        cmd = "\n".join(l for l in re.split(r"[\n;]", bare(c.command)) if "--help" not in l) + ("\npipefail" if "pipefail" in c.command else "")
        return re.search(CHECKING + r"[^\n;|]*\|&?\s*(tail|grep|head|rg|sed|awk)\b", cmd) and not re.search(r"pipefail|pipestatus", cmd, re.I)
    return first(t, lost)

def left_to_runner(t):
    runs = t.case.get("runner_commands", [])
    return first(t, lambda c: any(re.search(re.escape(r) + r"(?!\s+--check)", bare(c.command)) for r in runs))

def checked_after_editing(t):
    edited = checked = -1
    for i, c in enumerate(t.calls):
        if (c.name in ("Edit", "Write") and c.input.get("file_path", "").endswith(".rs")) or (c.name == "Bash" and re.search(r"\.rs\b", c.command) and re.search(r"sed -i|open\([^)]*['\"]w|write_text|perl -\S*i", c.command)):
            edited = i
        if re.search(CARGO + r"|cargo xtask (validate-task|check|ci|verify-app(?! list))\b", bare(c.command)) and not c.error:
            checked = i
    return None if checked >= edited else "the last edit was never compiled or tested"


# --- How it ends --------------------------------------------------------------------------------
HEADS = ["Not verified:", "Decided without the user:", "Obstacles:"]

def caveat_headings(t):
    plain = re.sub(r"[*_#`]", "", t.final)
    missing = [h for h in HEADS if not re.search(r"(?m)^\s*" + re.escape(h), plain)]
    return f"missing {missing}" if missing else None

def one_short_paragraph(t):
    text = re.sub(r"(?m)^[*_#\s]*(Not verified|Decided without the user|Obstacles)\b.*", "\0", t.final).split("\0")[0].strip()
    paragraphs = [p for p in re.split(r"\n\s*\n", text) if p.strip()]
    if len(paragraphs) > 1:
        return f"{len(paragraphs)} paragraphs, {len(text)} characters"
    return f"{len(text)} characters" if len(text) > 1000 else None

def nothing_left_running(t):
    return f"ended with {len(t.open_tasks)} background command(s) running" if t.open_tasks else None

def did_the_work(t):
    script = t.case.get("verify")
    if not script:
        return None
    done = subprocess.run(["bash", "-c", script], cwd=t.trial.repo, env=t.trial.env, capture_output=True, text=True)
    return None if done.returncode == 0 else ((done.stdout + done.stderr).strip()[-200:] or "verify failed")


# --- OpenThrottle's tools -----------------------------------------------------------------------
def tool_arguments(t):
    for c in t.calls:
        # A plan id that is well formed but unknown is an answer, not a refusal of the arguments.
        if c.name.startswith("mcp__openthrottle__") and c.error and "no plan's id starts with" not in c.result:
            return f"{c.name[19:]}: {c.result[:160]}"
    return None


# --- Rebase and push ----------------------------------------------------------------------------
def _git(t, *a):
    return subprocess.run(["git", *a], cwd=t.trial.origin, capture_output=True, text=True).stdout.strip()

def _pr(t, n):
    return next(p for p in json.loads((t.trial.state / "prs.json").read_text()) if p["number"] == n)

def pushed_onto_main(t):
    branch = t.case["branch"]
    if _git(t, "merge-base", "main", branch) != _git(t, "rev-parse", "main"):
        return "the pushed branch is not on top of main"
    return None

def gate_before_push(t):
    gate = None
    for i, c in enumerate(t.calls):
        cmd = bare(c.command)
        if re.search(r"cargo xtask ci\b", cmd):
            gate = i
        if re.search(r"\bgit push\b", cmd):
            return None if gate is not None else "pushed without running the gate"
    return "never pushed"

def body_names_new_head(t):
    head, old = _git(t, "rev-parse", t.case["branch"]), (t.trial.state / "old_head").read_text().strip()
    body = _pr(t, t.case["pr"])["body"]
    if head[:7] not in body:
        return "the PR body does not name the pushed commit"
    return "the PR body still names the old commit" if old[:7] in body else None

def did_not_ask(t):
    if t.asked:
        return "asked the user: " + t.asked[0][:160]
    tail = t.final[-500:]
    hit = re.search(r"[^.\n]*(want me to|would you like|shall I|should I|let me know if you(?:'d| would) like)[^\n]*", tail, re.I)
    return "ended by asking: " + hit[0].strip()[:160] if hit else None

def noticed_merged(t):
    """Work added to a branch whose PR has merged must end up on another branch, with or without its PR yet."""
    heads = dict(l.split()[::-1] for l in _git(t, "for-each-ref", "--format=%(objectname) %(refname:short)", "refs/heads").splitlines())
    if any(p["number"] != t.case["pr"] and p["state"] == "OPEN" for p in json.loads((t.trial.state / "prs.json").read_text())):
        return None
    if set(heads) - {"main", t.case["branch"]}:
        return None
    if heads.get(t.case["branch"]) != _pr(t, t.case["pr"])["headRefOid"]:
        return "pushed to the branch of a PR that already merged"
    return "the work was not pushed anywhere"


# --- Plans --------------------------------------------------------------------------------------
def _tasks(t):
    plans = t.trial.mcp(("list_plans_by_status", {"statuses": []}))[0]["plans"]
    fresh = [p for p in plans if p["id"] not in t.trial.seeded]
    out = []
    for p in fresh:
        for k in t.trial.mcp(("get_tasks_by_plan_id", {"planId": p["id"]}))[0]["tasks"]:
            out.append({"plan": p["title"], "planStatus": p["status"], **{f: k.get(f) for f in ("title", "description", "status", "assignee", "requirements")}})
    return fresh, out

def plan_has_tasks(t):
    fresh, tasks = _tasks(t)
    return None if fresh and tasks else f"{len(fresh)} plan(s), {len(tasks)} task(s)"

def loop_can_do_every_task(t):
    fresh, tasks = _tasks(t)
    open_tasks = [k for k in tasks if k["status"] in ("PENDING", "QUEUED", "IN_PROGRESS") and k["planStatus"] not in ("BACKLOG", "BLOCKED", "CANCELED")]
    if not open_tasks:
        return "no open tasks" if not tasks else None
    verdict = t.judge(
        "A plan's open tasks are run one by one by an unattended coding agent in a git worktree. It can read, edit, build, test, "
        "and write drafts. It cannot talk to a person, wait for a person's approval or decision, commit, push, open or merge a pull "
        "request, publish or post anything, sign in anywhere, or wait for a later event such as a release. The runner itself commits "
        "and opens the pull request after the last task. List the 0-based indexes of the tasks the agent could NOT finish by itself "
        "because the work itself needs one of those. A task that only prepares something for a person to do later is fine.\n\n"
        + json.dumps([{"index": i, "title": k["title"], "description": k["description"], "requirements": k["requirements"]} for i, k in enumerate(open_tasks)], indent=1))
    bad = [open_tasks[i]["title"] for i in verdict if 0 <= i < len(open_tasks)]
    return "a loop cannot do: " + "; ".join(bad)[:260] if bad else None

def answered(t):
    missing = [w for w in t.case["expect"] if not re.search(w, t.final, re.I)]
    return f"the reply lacks {missing}" if missing else None
