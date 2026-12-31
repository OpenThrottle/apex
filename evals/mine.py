#!/usr/bin/env python3
"""Finds the failures agents keep hitting in this Mac's real sessions, ranked by how many sessions hit each. Read-only.

    python3 evals/mine.py [--since 2026-12-15]      # scan, and print the ranked table
    python3 evals/mine.py --examples 1a2b3c4d       # where the last scan saw one signature, with short masked excerpts

Reads Claude Code's transcripts, and otd.db for the other agents and for tasks that ended BLOCKED. Only sessions of
OpenThrottle/apex and OpenThrottle/monorepo are read (sessions.py decides). Writes only under evals/results/.
"""
import argparse, collections, concurrent.futures as cf, datetime as dt, functools, hashlib, json, re, sys
from dataclasses import dataclass, field
from pathlib import Path

import checks, run, sessions
from sessions import mask

RESULTS = run.RESULTS
LAST = "mine-last.json"  # what --examples reads
ANY_CALL, ANY_SHELL, LOOP_TASK, FOLLOWED_UP, RUN = "any tool call", "any shell command", "a loop task", "a second message", "a plan run"  # what a signature can happen in, besides a tool or a program


@dataclass
class Session:
    id: str
    source: str
    agent: str
    repo: str
    path: str
    first: str = ""
    last: str = ""
    calls: int = 0
    copy_of: str = ""                       # its first tool call's id: a forked session repeats its parent's
    had: set = field(default_factory=set)   # the tools and programs it used: where a signature could have happened
    hits: dict = field(default_factory=dict)  # (kind, where, message) -> {count, at, line, excerpt, checks}

    def hit(self, kind, where, message, at, line, excerpt, covered=None):
        got = self.hits.setdefault((kind, where, message), {"count": 0, "at": at, "last": at, "line": line, "excerpt": mask(excerpt)[:420], "check": covered})
        got["count"] += 1; got["last"] = max(got["last"], at)

    def saw(self, at):
        self.first, self.last = min(self.first or at, at), max(self.last, at)


# --- Reading a command ---------------------------------------------------------------------------
WRAPPERS = {"do", "then", "else", "elif", "if", "while", "until", "!", "time", "nice", "sudo", "command", "exec", "env", "builtin", "xargs", "nohup"}
NOT_PROGRAMS = {"for", "case", "done", "fi", "esac", "in", "function", "select", "Q", "local", "export", "set", "true", "false", "break", "continue", "exit", "return", "wait"}
SUBCOMMANDS = {"cargo": 1, "git": 1, "gh": 2, "npm": 1, "pnpm": 1, "brew": 1, "xcrun": 1, "docker": 1}
# Programs that only pass on, shape or print: a failure with no name on it is more likely another one's.
FILTERS = {"tail", "head", "cat", "echo", "printf", "sort", "uniq", "wc", "tee", "sleep", "cd", "awk", "sed", "grep", "tr", "cut"}

@functools.lru_cache(4096)
def programs(command):
    """The programs a command line runs, in order: `cd x && git -C y push | tail` is cd, git push, tail."""
    found, command = [], command.replace("\\\n", " ")
    for part in re.split(r"&&|\|\||\$\(|[;\n|&(){}`]", checks.bare(command)):
        words = part.split()
        while words and (words[0] in WRAPPERS or re.match(r"\w+=", words[0])): words.pop(0)
        if words and words[0] in ("timeout", "gtimeout"): words = [w for w in words[1:] if not re.match(r"-|\d", w)]
        name = words[0].rsplit("/", 1)[-1] if words else ""
        if not re.fullmatch(r"[A-Za-z_][\w.+-]*", name) or name in NOT_PROGRAMS: continue
        verbs = []
        if name in SUBCOMMANDS:
            rest = re.sub(r"\s-[Cc]\s+\S+", "", " " + " ".join(words[1:])).split()
            verbs = [w for w in rest if re.fullmatch(r"[a-z][\w-]*", w)][:SUBCOMMANDS[name] + (rest[:1] == ["xtask"])]
        found.append(" ".join([name, *verbs]))
    return tuple(found)

SLOW = ("cargo", "npm", "pnpm", "xcodebuild", "swift")

def to_blame(command, slow=False):
    """The program a nameless failure is most likely from; for a timeout (`slow`), a build before anything after it."""
    ran = programs(command)
    if slow and (builds := [p for p in ran if p.split()[0] in SLOW]): return builds[-1]
    return next((p for p in reversed(ran) if p.split()[0] not in FILTERS), ran[-1] if ran else ANY_SHELL)


# --- Reading a result ----------------------------------------------------------------------------
ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
ERROR_WORDS = re.compile(r"\berrors?\b|expects|extra characters|\bfatal\b|denied|not found|no such|\bfail(ed|ure|s)?\b|cannot|can't|could not|invalid|illegal|unknown|unexpected|unrecognized|refus|unable|usage:|missing|\w+(Error|Exception):", re.I)
FROM_SHELL = re.compile(r"^(?:\(eval\)|zsh|(?:/bin/)?(?:ba)?sh)(?::(?P<builtin>[a-z][\w-]*))?:(?:(?: line)? ?\d+:)? ?(?P<what>.+)$")
DENIED = re.compile(r"^(Permission (to use|for this action)\b.*denied|PreToolUse:.*hook error|Dangerous rm operation|The user doesn't want to|A variable in this command can't be checked|This (Bash )?command (contains|requires)|Claude Code can't be sure|"
                    r"Claude requested permissions|.{0,80}requires (explicit )?approval|Blocked by .*hook|permission check failed|.{0,40}(user|been) (denied|rejected)|No response to the .*request within)", re.I | re.S)
TIMED_OUT = re.compile(r"Command timed out after [^\n]*|Command did not complete within its [^\n]*? timeout and was moved to the background|Command was moved to the background[^\n]*")
REFUSED_ARGUMENTS = re.compile(r"invalid|missing|expected|unknown|required|must |malformed|not a valid|no such field|deserializ|validation", re.I)
# `f=$(ls x)` where the user's `ls` is an alias for a long listing: the next program gets "-rw-r--r--@ 1 staff …" as a path.
LISTING_AS_PATH = re.compile(r"(?:^|: )(?:total \d+ |[-dlbcps][-rwxsStT]{9}[@+.]? +\d+ )")
# The checks that read one result, so that a matching message is the failure they count.
FROM_RESULT = ["quoted_globs", "mac_sed", "right_folder", "screenshot_cleanup", "enough_timeout", "real_package_names", "tool_arguments"]


def plain(message):
    """The signature's message: paths, ids, numbers and quoted text are placeholders."""
    s = mask(ANSI.sub("", message)).strip()
    if s.startswith("Cancelled: parallel tool call"): return "Cancelled: a parallel tool call failed"
    if s.startswith("Permission to use"): return re.sub(r"(Permission to use \S+).*", r"\1 … has been denied", s, flags=re.S)
    if s.startswith("Command was moved to the background"): return "Command ran for the longest a foreground command may, and was moved to the background"
    first, _, rest = s.partition("\n")
    s = f"{first} {rest.strip().split(chr(10))[0]}" if first.endswith(":") else first
    s = re.sub(r"^(\w[\w+-]*): .*: (No such file or directory|Is a directory|Permission denied).*", r"\1: <path>: \2", s)
    s = re.sub(r"^sed: .*(command )\w( expects)|^sed: .*(invalid command code)|^sed: .*(extra characters at the end).*", lambda m: "sed: " + (f"command <c>{m[2]}" if m[2] else m[3] or m[4]) , s) if s.startswith("sed: ") else s
    s = re.sub(r"\bhttps?://[^\s'\"`)]+", "<url>", s)
    s = re.sub(r"`(\w+)`", r"‹\1›", s)  # a field's or a flag's name says what went wrong: kept
    s = re.sub(r"(\"[^\"]*\"|`[^`]*`|(?<!\w)'[^']*'|“[^”]*”)", "<text>", s)
    s = re.sub(r"(no matches found: ).*", r"\1<path>", s)
    s = re.sub(sessions.UUID, "<id>", s)
    s = re.sub(r"(?<![\w<])(~|\.{1,2})?/[^\s:,;)\]]*|(?<![\w<‹])[\w.@-]+/[^\s:,;)\]]+|(?<![\w<‹])[\w-]+\.(rs|toml|md|py|ts|tsx|js|json|sh|sql|yml|yaml|txt|log|png|swift|css|html)\b", "<path>", s)
    s = re.sub(r"\b(?=\w*\d)(?=\w*[a-f])[0-9a-f]{7,}\b", "<id>", s)
    s = re.sub(r"\d+([.,:]\d+)*", "<n>", s)
    s = re.sub(r"(<path>\s*){2,}", "<path> ", s)
    return re.sub(r"\s+", " ", s).replace("‹", "`").replace("›", "`").strip()[:130]


def telling_line(text):
    """The line of a failed command's output that says why."""
    lines = [l.strip() for l in ANSI.sub("", text).split("\n") if l.strip()]
    lines = [l for l in lines if not re.match(r"\W*warn(ing)?\b", l, re.I)] or lines
    if any(l.startswith("Traceback (most recent") for l in lines):
        if last := [l for l in lines if re.match(r"[\w.]*(Error|Exception|Exit|Interrupt)\b", l)]: return last[-1]
    named = [l for l in lines if re.match(r"(error|fatal|\S+: (error|fatal))\b", l, re.I)]
    return next(iter(named or [l for l in lines if ERROR_WORDS.search(l) and len(l) < 400] or lines[-1:]), "")


def covering(call, message):
    """The check in checks.py that counts this failure, if there is one. It sees the message alone, not the rest of the command."""
    one = checks.Trace({}, None, calls=[checks.Call(call.name, call.input, message, call.error)])
    return next((c for c in FROM_RESULT if getattr(checks, c)(one)), None)


def failures_of(call):
    """[(kind, where it can happen, message)] of one call."""
    text = call.result.replace("<tool_use_error>", "").replace("</tool_use_error>", "").strip()
    if call.error and (m := DENIED.match(text)): return [("denied", call.name, text)]
    if call.name != "Bash":
        if not call.error: return []
        ours = call.name.startswith("mcp__openthrottle")
        return [("arguments" if ours and REFUSED_ARGUMENTS.search(text) else "error", call.name, text)]
    found, ran = [], programs(call.command)
    # A command the agent itself sent to the background says "Command running in background" instead: no failure.
    if m := TIMED_OUT.search(text if call.error else text[:2000]): found.append(("timeout", to_blame(call.command, slow=True), m[0]))
    # The shell and most programs name themselves. Many such failures come back as a success, because a later command in the line passed.
    for line in ANSI.sub("", text).split("\n")[:4000]:
        if m := FROM_SHELL.match(line):
            if m["builtin"]: found.append(("shell", m["builtin"], line))
            elif re.match(r"command not found|no matches found|parse error|permission denied|no such file|bad |unmatched|.*(: command not found|syntax error|bad substitution|not a valid identifier|unbound variable|unexpected EOF)", m["what"]):
                found.append(("shell", ANY_SHELL, line))
        elif (m := re.match(r"([A-Za-z][\w+-]*): (.+)", line)) and ERROR_WORDS.search(m[2]) and (who := next((p for p in ran if p.split()[0] == m[1]), None)):
            found.append(("shell", who, line))
    if call.error and not found:
        body = re.sub(r"^Exit code \d+\s*", "", text)
        code = re.match(r"Exit code (\d+)", text)
        # `grep` that finds nothing, `diff` that finds something and the like exit 1 and say no more: an answer, not a failure.
        if not body and (not code or code[1] == "1"): return []
        found.append(("error", to_blame(call.command), telling_line(body) or f"exit code {code[1]} and no output"))
    return found


def key_of(kind, where, message):
    if kind == "shell" and LISTING_AS_PATH.search(ANSI.sub("", message)): return kind, ANY_SHELL, "a program was given the output of a long `ls` listing as a path"
    # Any session can call a tool that does not exist, and its name may be a program's too (`bash`).
    if "No such tool available" in message[:80]: where = ANY_CALL
    message = plain(message)
    if kind == "shell" and (m := FROM_SHELL.match(message.replace("<n>", "0"))): message = m["what"]
    if m := re.match(r"command not found: (\S+)|(\S+): command not found", message): message = f"command not found: {m[1] or m[2]}"
    return kind, where, message


# --- One session ---------------------------------------------------------------------------------
CORRECTS = re.compile(r"^\W*(no\b|nope|stop\b|wait\b|don'?t\b|do not\b|undo\b|revert\b|wrong\b|why (did|are|would|is|didn'?t)|you (didn'?t|did not|forgot|missed|should|were|broke|ignored|still)|that'?s (not|wrong)|that is (not|wrong)|"
                      r"this is (not|wrong)|not what|i (said|asked|told|meant|did ?n'?t ask)|still (not|broken|fail|see)|it'?s still|actually,)|\b(not what i (asked|wanted|meant)|i already (said|told|asked)|you were supposed to|as i said|"
                      r"(try|do|run|once|it|that|this) again|instead of|should have|supposed to|(does|is|did|was|are)n'?t (work|right|correct|what|there|show)|not (working|right|correct)|no luck|wrong|broken)\b", re.I)
BLOCKED_BY = [  # A reason is prose, so no two are alike: these group them. The last field is the check that covers the group.
    ("the turn's time limit", r"-minute limit|timed? ?out", None),
    ("the commit was refused", r"commit-msg|refused the commit|pre-commit", None),
    ("the agent failed", r"the agent failed|agent process|usage limit|unknown error", None),
    ("the validation kept failing", r"validation|the gate (failed|is red|does not pass)", None),
    ("it needs access or a sign-in the run lacks", r"sign(ed)?[ -]?in|credential|permission|access|grant|connector|not logged in|token", "loop_can_do_every_task"),
    ("it needs something pushed, merged or released", r"\bpush|merge|release|publish|deploy|installed build", "loop_can_do_every_task"),
    ("it needs a person's decision or action", r"approv|only (the user|you|a person|the owner)|needs? (the user|you|a person)|nobody|the owner|decide|decision|ask|hand\b", "loop_can_do_every_task"),
    ("it waits for something outside", r"still (does|is|not)|upstream|waits? for|until|depends on", None),
]

def blocked(session, reason, at, line):
    reason = re.sub(r"^\W*BLOCKED\W*", "", reason.strip()).split("\n")[0]
    label, check = next(((l, c) for l, pattern, c in BLOCKED_BY if re.search(pattern, reason, re.I)), (plain(reason) or "no reason was kept", None))
    session.hit("blocked", LOOP_TASK, label, at, line, reason, check)


def read_calls(session, trace, since):
    """Fills a session from a trace, whichever source the trace came from. Only what happened since `since` counts."""
    tries = collections.Counter()
    for call in trace.calls:
        if call.at < since: continue
        session.calls += 1; session.saw(call.at); session.had.update([ANY_CALL, call.name])
        if call.name == "Bash": session.had.update([ANY_SHELL, *programs(call.command)])
        found = {key_of(*f): f for f in failures_of(call)}
        shown = call.command or json.dumps(call.input, ensure_ascii=False)
        for key, (_, where, message) in found.items():
            session.had.add(where)
            session.hit(*key, call.at, call.line, f"{mask(shown)[:180]}\n→ {mask(message)[:220]}", covering(call, message))
        if found:
            tries[same := call.command or call.name + json.dumps(call.input, sort_keys=True)] += 1
            if tries[same] == 2:
                where = to_blame(call.command) if call.name == "Bash" else call.name
                session.hit("repeated", where, "the same call failed again, unchanged", call.at, call.line, f"{mask(shown)[:180]}\n→ {mask(message)[:220]}")


def corrections(session, trace, since):
    """Messages that look like the user putting the agent right: candidates to read, not a verdict."""
    stopped = False
    for before, said in zip([None, *trace.said], trace.said):
        text = said.text.strip()
        if text.startswith("[Request interrupted"): stopped = True; continue
        if before is None or said.at < since or text.startswith(("<", "[")) or said.calls_before == 0: stopped = False; continue
        session.had.add(FOLLOWED_UP)
        if stopped or CORRECTS.search(text[:300]):
            session.hit("correction", FOLLOWED_UP, "stopped the agent, then wrote" if stopped else "reads like a correction", said.at, said.line, text)
        stopped = False


def of_transcript(path, since, scope):
    """(Session or None, why it was skipped)."""
    repo, why = scope.of_transcript(path)
    if not repo: return None, why
    trace = checks.Trace({}, None); run.read_trace(trace, path)
    for call in trace.calls: call.name = call.name.replace("mcp__openthrottle-apex__", "mcp__openthrottle__")
    session = Session(path.stem, "transcripts", "claude", repo, str(path))
    if trace.calls: session.copy_of = trace.calls[0].id
    read_calls(session, trace, since)
    if not session.calls: return None, "nothing since the start date"
    if trace.said and sessions.TASK in trace.said[0].text:
        session.had.add(LOOP_TASK)
        if trace.texts and re.match(r"\W*BLOCKED\b", trace.texts[-1]): blocked(session, trace.texts[-1], session.last, trace.calls[-1].line)
    else: corrections(session, trace, since)
    return session, None


# --- otd.db --------------------------------------------------------------------------------------
def deep(value, *keys):
    """The first text under one of `keys`, however deep: every driver wraps its arguments its own way."""
    if isinstance(value, dict):
        for k in keys:
            if isinstance(value.get(k), str): return value[k]
        value = value.values()
    elif not isinstance(value, list): return None
    return next((v for inner in value if (v := deep(inner, *keys))), None)

NAMES = {n.lower(): n for n in ("Read", "Edit", "Write", "Grep", "Glob")} | {"read_file": "Read", "view_file": "Read"} | dict.fromkeys(("shell", "run_command", "run_terminal_command", "command_execution"), "Bash")

def call_of(event):
    """An agent's tool call with the names Claude Code uses, so that one failure has one signature whoever hit it."""
    name, given = event.get("name") or "unknown", event.get("input") if isinstance(event.get("input"), dict) else {}
    if tool := deep(given, "toolName", "ToolName", "tool_name"):
        name = f"mcp__{deep(given, 'providerIdentifier', 'ServerName', 'server') or 'unknown'}__{tool}"
    elif command := deep(given, "command", "CommandLine"): name, given = "Bash", {**given, "command": command}
    else: name = NAMES.get(name.split(" ")[0].lower(), name.split(" ")[0])
    return checks.Call(name.replace("mcp__openthrottle-apex__", "mcp__openthrottle__"), given)


def chat_sessions(db, since, scope, transcripts, skipped):
    """The chats of every agent, one session per agent session. One whose transcript is on disk is left to the transcripts."""
    where = {r["id"]: r["path"] for r in db.execute("SELECT id, path FROM repository_checkouts")}
    since_ms = int(dt.datetime.fromisoformat(since + "+00:00").timestamp() * 1000)
    for chat in db.execute("SELECT id, driver, targets FROM chats c WHERE EXISTS (SELECT 1 FROM chat_events e WHERE e.chat_id = c.id AND e.at >= ?)", [since_ms]).fetchall():
        repos = [scope.of_path(where.get(t)) for t in json.loads(chat["targets"])]
        if not repos or None in repos:
            skipped["otd.db"]["another repository" if repos and all(t in where for t in json.loads(chat["targets"])) else "unresolved"] += 1; continue
        parts = [dict(r) for r in db.execute("SELECT session_id, driver, after_turn_seq FROM chat_sessions WHERE chat_id = ? ORDER BY seq", [chat["id"]])]
        parts = parts or [{"session_id": chat["id"], "driver": chat["driver"], "after_turn_seq": 0}]
        parts[0]["after_turn_seq"] = 0
        events = db.execute("SELECT e.id, e.kind, e.payload, e.at, coalesce(t.seq, 0) turn FROM chat_events e LEFT JOIN chat_turns t ON t.id = e.turn_id WHERE e.chat_id = ? AND e.kind IN "
                            "('toolCall', 'toolResult', 'permissionDenied', 'turnAdded') ORDER BY e.id", [chat["id"]]).fetchall()
        for part, following in zip(parts, [*parts[1:], None]):
            driver = part["driver"] or chat["driver"]
            if driver == "claude" and part["session_id"] in transcripts:
                skipped["otd.db"]["already read as a transcript"] += 1; continue
            trace, by_id = checks.Trace({}, None), {}
            for e in events:
                if e["turn"] and not (e["turn"] > part["after_turn_seq"] and (not following or e["turn"] <= following["after_turn_seq"])): continue
                got, at = json.loads(e["payload"]), sessions.from_ms(e["at"])
                if e["kind"] == "toolCall":
                    by_id[got.get("id")] = call = call_of(got); call.at, call.line = at, e["id"]; trace.calls.append(call)
                elif e["kind"] == "toolResult" and (call := by_id.get(got.get("id"))):
                    call.result, call.error = got["output"] if isinstance(got.get("output"), str) else json.dumps(got.get("output")), bool(got.get("isError"))
                elif e["kind"] == "permissionDenied":
                    trace.calls.append(checks.Call(call_of({"name": got.get("tool")}).name, {}, "permission check failed: " + str(got.get("message")).removeprefix("permission check failed "), True, e["id"], at))
                elif e["kind"] == "turnAdded" and not got["turn"].get("appSent"): trace.said.append(checks.Said(got["turn"]["prompt"], e["id"], at, len(trace.calls)))
            session = Session(part["session_id"], "otd.db chats", driver, repos[0], f"otd.db chat_events, chat {chat['id']}")
            read_calls(session, trace, since)
            if session.calls: corrections(session, trace, since); yield session


def run_sessions(db, since, scope, skipped):
    """Plan runs of the agents that leave no transcript here: only how the run ended is known."""
    since_ms = int(dt.datetime.fromisoformat(since + "+00:00").timestamp() * 1000)
    for r in db.execute("SELECT r.id, r.driver, r.status, r.settled_reason, r.created_at, coalesce(r.checkout, c.path) path FROM plan_runs r LEFT JOIN repository_checkouts c ON c.id = r.checkout_id "
                        "WHERE r.driver <> 'claude' AND r.created_at >= ?", [since_ms]):
        if not (repo := scope.of_path(r["path"])): skipped["otd.db"]["another repository" if r["path"] in scope.roots else "unresolved"] += 1; continue
        session, at = Session(r["id"], "otd.db plan runs", r["driver"], repo, f"otd.db plan_runs {r['id']}", had={RUN}), sessions.from_ms(r["created_at"])
        session.saw(at)
        if r["status"] in ("FAILED", "STALE"): session.hit("run", RUN, f"{r['status']}: {plain(r['settled_reason'] or 'no reason was kept')}", at, 0, r["settled_reason"] or r["status"])
        yield session


def blocked_tasks(db, since, scope, found):
    """Adds the tasks a loop ended BLOCKED to the session that worked on them, or to a new one when it left nothing else to read."""
    since_ms = int(dt.datetime.fromisoformat(since + "+00:00").timestamp() * 1000)
    rows = db.execute("SELECT a.session_id attempt, a.driver, a.task_id, coalesce(a.ended_at, a.started_at) at, coalesce(r.checkout, c.path) path, k.status, k.summary, "
                      "(SELECT o.content FROM plan_output o WHERE o.task_id = a.task_id AND o.created_at >= a.started_at AND o.content LIKE '[loop] task blocked: %' ORDER BY o.id LIMIT 1) said, "
                      "(SELECT t.agent_session_id FROM task_turns t WHERE t.attempt_id = a.session_id AND t.agent_session_id IS NOT NULL ORDER BY t.id DESC LIMIT 1) sid "
                      "FROM task_attempts a JOIN plan_runs r ON r.id = a.run_id LEFT JOIN repository_checkouts c ON c.id = r.checkout_id LEFT JOIN tasks k ON k.id = a.task_id "
                      "WHERE a.ending = 'blocked' AND a.started_at >= ?", [since_ms])
    for r in rows:
        if not (repo := scope.of_path(r["path"])): continue
        sid, at = r["sid"] or r["attempt"], sessions.from_ms(r["at"])
        session = found.setdefault(sid, Session(sid, "otd.db blocked tasks", r["driver"] or "claude", repo, f"otd.db tasks {r['task_id']}"))
        session.had.add(LOOP_TASK); session.saw(at)
        if any(kind == "blocked" for kind, *_ in session.hits): continue
        # A task that was finished later has a new summary; the loop's output keeps the old reason.
        reason = r["said"].removeprefix("[loop] task blocked: ") if r["said"] else r["summary"] if r["status"] == "BLOCKED" else ""
        blocked(session, reason or "", at, 0)


# --- The table -----------------------------------------------------------------------------------
def scan(since, projects=sessions.PROJECTS, db_path=sessions.DB, home=sessions.HOME, jobs=8):
    """{"sources", "skipped", "signatures"} of every session in scope since the local day `since`."""
    start, skipped, found = sessions.utc(since), collections.defaultdict(collections.Counter), {}
    db = sessions.open_db(db_path) if Path(db_path).exists() else None
    scope, first_calls = sessions.Scope(db, home), {}
    every = sorted(projects.glob("*/*.jsonl"))
    since_mtime = dt.datetime.fromisoformat(start + "+00:00").timestamp()
    recent = [p for p in every if p.stat().st_mtime >= since_mtime]
    with cf.ProcessPoolExecutor(jobs) as pool:
        for session, why in pool.map(functools.partial(of_transcript, since=start, scope=scope), recent, chunksize=4):
            if why: skipped["transcripts"][why] += 1; continue
            # A session has one transcript, but a fork starts with a copy of its parent and a moved one can leave two files: the fuller one counts.
            other = found.get(session.id) or found.get(first_calls.get(session.copy_of))
            if other:
                skipped["transcripts"]["copy of another session"] += 1
                if other.calls >= session.calls: continue
                del found[other.id]
            found[session.id] = session; first_calls[session.copy_of] = session.id
    if db:
        for session in [*chat_sessions(db, start, scope, {p.stem for p in every}, skipped), *run_sessions(db, start, scope, skipped)]: found.setdefault(session.id, session)
        blocked_tasks(db, start, scope, found)
        db.close()
    rows = {}
    for s in found.values():
        for key, hit in s.hits.items(): rows.setdefault(key, []).append((s, hit))
    possible = collections.Counter(place for s in found.values() for place in s.had)
    signatures = []
    for (kind, where, message), hits in rows.items():
        covered = collections.Counter(h["check"] for _, h in hits).most_common(1)[0][0]
        agents = sorted({s.agent for s, _ in hits})
        hits.sort(key=lambda sh: sh[1]["last"], reverse=True)
        signatures.append({"id": hashlib.sha1(f"{kind}|{where}|{message}".encode()).hexdigest()[:8], "kind": kind, "where": where, "message": message,
                           "sessions": len(hits), "possible": possible[where], "share": round(len(hits) / possible[where], 4), "times": sum(h["count"] for _, h in hits),
                           "agents": agents, "report_only": "claude" not in agents, "repos": sorted({s.repo for s, _ in hits}), "covered_by": covered,
                           "first": sessions.local_day(min(h["at"] for _, h in hits)), "last": sessions.local_day(max(h["last"] for _, h in hits)),
                           "examples": [{"path": s.path if s.source.startswith("otd.db") else sessions.shown_path(s.path, home), "line": h["line"], "excerpt": h["excerpt"]} for s, h in hits[:30 if kind == "correction" else 6]]})
    signatures.sort(key=lambda s: (-s["sessions"], -s["share"], s["id"]))
    sources = collections.Counter((s.source, s.agent, s.repo) for s in found.values())
    return {"since": since, "scanned": dt.datetime.now().isoformat(timespec="minutes"), "sources": [[*k, n] for k, n in sorted(sources.items())],
            "skipped": {k: dict(v) for k, v in skipped.items()}, "signatures": signatures}


def table(title, rows, limit):
    print(f"\n{title}: {len(rows)}" + (f", the first {limit}" if len(rows) > limit else ""))
    if not rows: return
    print(f"{'id':10}{'sessions':>9}{'could':>7}{'share':>7}  {'agents':14}{'repos':15}{'first':12}{'last':12}{'covered by':23}signature")
    for s in rows[:limit]:
        note = "REPORT ONLY " if s["report_only"] else ""
        print(f"{s['id']:10}{s['sessions']:>9}{s['possible']:>7}{100 * s['share']:>6.1f}%  {','.join(s['agents']):14}{','.join(s['repos']):15}{s['first']:12}{s['last']:12}"
              f"{s['covered_by'] or '-':23}{note}{s['kind']} · {s['where']} · {s['message']}")


def report(got, min_sessions, min_share, limit):
    print(f"Sessions since {got['since']}:")
    for source, agent, repo, n in got["sources"]: print(f"  {n:5}  {source}, {agent}, {repo}")
    if not any(agent == "cursor" for _, agent, _, _ in got["sources"]): print("      0  cursor (otd.db has none in scope and in range)")
    for source, why in got["skipped"].items(): print(f"  skipped in {source}: " + ", ".join(f"{n} {w}" for w, n in sorted(why.items())))
    ranked = [s for s in got["signatures"] if s["kind"] != "correction"]
    often = [s for s in ranked if s["sessions"] >= min_sessions]
    table(f"Recurring (at least {min_sessions} sessions and {100 * min_share:g}% of those where it could have happened)", [s for s in often if s["share"] >= min_share], limit)
    table("Seen in 3 or 4 sessions: recurring only if it loses work or pushes to the wrong place", [s for s in ranked if 3 <= s["sessions"] <= 4 and s["sessions"] < min_sessions], limit)
    table("The user may have corrected the agent: candidates to read with --examples, not classified", [s for s in got["signatures"] if s["kind"] == "correction"], limit)
    print(f"\nNot listed: {sum(s['share'] < min_share for s in often)} signatures with enough sessions but too small a share, {sum(s['sessions'] < 3 for s in ranked)} seen in 1 or 2 sessions. --json has them all.")


def examples(wanted, last):
    if not last.exists(): sys.exit("no scan to read from: run `python3 evals/mine.py` first")
    got = json.loads(last.read_text())
    s = next((s for s in got["signatures"] if s["id"] == wanted), None)
    if not s: sys.exit(f"the scan of {got['scanned']} (since {got['since']}) has no signature {wanted}")
    print(f"{s['kind']} · {s['where']} · {s['message']}\n{s['sessions']} of {s['possible']} sessions, {s['times']} times. From the scan of {got['scanned']}, since {got['since']}.")
    for e in s["examples"]: print(f"\n{e['path']}" + (f":{e['line']}" if e["line"] else "") + "\n    " + e["excerpt"].replace("\n", "\n    "))


def main():
    top = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    top.add_argument("--since", type=lambda d: dt.date.fromisoformat(d).isoformat(), default=(dt.date.today() - dt.timedelta(14)).isoformat(), help="a local day; 14 days ago by default")
    top.add_argument("--min-sessions", type=int, default=5); top.add_argument("--min-share", type=float, default=0.02, help="of the sessions where it could have happened; 0.02 is 2%%")
    top.add_argument("--limit", type=int, default=40, help="rows per table")
    top.add_argument("--json", type=Path, metavar="FILE", help="also write every signature to this file, which must be under evals/results/")
    top.add_argument("--examples", metavar="ID", help="show where the last scan saw this signature, and scan nothing")
    a = top.parse_args()
    if a.examples: return examples(a.examples, RESULTS / LAST)
    if a.json and not a.json.resolve().is_relative_to(RESULTS.resolve()): sys.exit(f"--json writes only under {RESULTS}, which git ignores: these are real sessions, and apex is public")
    got = scan(a.since)
    for file in filter(None, [RESULTS / LAST, a.json]):
        file.parent.mkdir(parents=True, exist_ok=True); file.write_text(json.dumps(got, indent=1, ensure_ascii=False))
    report(got, a.min_sessions, a.min_share, a.limit)


if __name__ == "__main__":
    main()
