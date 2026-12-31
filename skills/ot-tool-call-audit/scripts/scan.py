#!/usr/bin/env python3
"""How long agents waited on tools in this Mac's real apex sessions. Reads only; prints to stdout, or to --json.

    python3 skills/ot-tool-call-audit/scripts/scan.py --days 28
    python3 skills/ot-tool-call-audit/scripts/scan.py --group "cargo clippy" --examples 5
    python3 skills/ot-tool-call-audit/scripts/scan.py --group "cargo xtask codegen" --split 2026-12-29

Waiting is the union of a session's foreground calls, so two at once count once. Questions, permission cards, other
agents, background commands and foreground calls over 20 minutes are shown apart and are not in the total.
A chained command (`a && b`, `a; b`) counts whole in the group of each part, except quick filters such as tail, and is
marked: `alone` is the group without its chained calls, so a group's true time lies between `alone` and `hours`.
"""
import argparse, collections, concurrent.futures as cf, json, os, re, sqlite3, time
from datetime import datetime, timedelta
from pathlib import Path
from urllib.parse import quote

LONG = 20 * 60  # a foreground call over this was most likely the Mac asleep
LATE = 2 * 60 * 60  # a background command may run no longer; a notification after that came when a closed session was opened
KINDS = ("loop", "automation", "chat")
ASKS = {"AskUserQuestion", "ExitPlanMode"}
AGENTS = re.compile(r"^(Agent|Task|Workflow)$|__(delegate_\w+|wait_\w+)$")
REPO = "openthrottle/apex"


# ---- times and intervals

def ts(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp()


def union(spans):
    out = []
    for a, b in sorted(s for s in spans if s[1] > s[0]):
        if out and a <= out[-1][1]: out[-1][1] = max(out[-1][1], b)
        else: out.append([a, b])
    return out


def minus(spans, holes):
    out, holes = [], union(holes)
    for a, b in union(spans):
        for c, d in holes:
            if d <= a or c >= b: continue
            if c > a: out.append([a, c])
            a = max(a, d)
        if a < b: out.append([a, b])
    return out


def total(spans):
    return sum(b - a for a, b in spans)


def at(values, q):
    values = sorted(values)
    return values[min(len(values) - 1, int(len(values) * q))] if values else 0


# ---- privacy

HOME = str(Path.home())
SECRETS = [(re.compile(p, re.I), r) for p, r in [
    (r"-----BEGIN [\s\S]*?(-----END [^-]*-----|$)", "<token>"),
    (r"(://)[^/\s:@]+:[^/\s@]+@", r"\1<token>@"),
    (r"[\w.+-]+@[\w-]+(\.[\w-]+)+", "<email>"),
    (r"\b(authorization\s*:\s*)?(bearer|basic)\s+[\w.~+/=-]{6,}", "<token>"),
    (r"\b(gh[a-z]_|github_pat_|glpat-|sk-|xox[a-z]-|AKIA|AIza|eyJ|npm_|hf_)[\w.-]{8,}", "<token>"),
    (r"([\w-]*(?:token|secret|passw(?:or)?d|api[_-]?key|access[_-]?key|private[_-]?key)[\w-]*[\"']?(?:\s*[=:]\s*|\s+))"
     r"(\"[^\"]*\"|'[^']*'|[^\s\"';&|]+)", r"\1<token>"),
    (r"\b(?=[a-z_]*\d)(?=\d*[a-z_])[a-z0-9_]{24,}\b={0,2}", "<token>")]]


def mask(text, others=()):
    for path in others: text = re.sub(re.escape(path) + r"(?![\w-])[^\s\"';]*", "<other repository>", text, flags=re.I)
    text = text.replace(HOME, "~").replace(encode(HOME), "~")
    text = re.sub(r"/(Users|home)/[^/\s\"']+", "~", text)
    for pattern, by in SECRETS: text = pattern.sub(by, text)
    return re.sub(rf"\b{re.escape(Path(HOME).name)}\b", "<user>", text)


# ---- which command it was

TRIVIAL = set("echo printf cd export set pwd true false : test [ [[ ]] date wait exit unset source . local read shift trap "
              "mkdir touch return break continue done fi esac case for function } ) setopt unsetopt ulimit".split())
QUICK = set("cat head tail grep rg sed awk ls wc sort uniq cut tr tee jq diff basename dirname realpath stat which "
            "command cp mv rm ln chmod kill pkill ps pgrep comm paste xargs file nl column perl uptime df sysctl mktemp seq".split())
QUICK |= {"python3", "git status", "git diff", "git log", "git show", "git rev-parse", "git branch", "git add"}  # python3 is inline code; a script has its own group
KEYWORDS = {"do", "then", "else", "elif", "if", "while", "until", "{", "(", "!", "time", "nohup", "nice", "env", "exec", "sudo",
            "caffeinate", "stdbuf", "arch"}
DONE = r"(?<![\w./-])done\b"
BODY = rf"(?:(?!{DONE})[\s\S])*?"
LOOP = re.compile(rf"(?:^|(?<=[\s;&|(]))(?:(?:until|while)\s|for\s(?={BODY}\b(?:break|exit)\b)){BODY}\bsleep\s{BODY}{DONE}")
WAITS = [("GitHub", r"\bgh\s"), ("a background task's output", r"tasks/\S+\.output|\.output\b"),
         ("a process to end", r"\bpgrep\b|\bps\s|kill -0"), ("a server or port", r"\bcurl\b|\bnc\s|\blsof\b"),
         ("a log or result file", r"\.(log|txt|out|json|xml)\b|exit=|\$\{?(LOG|OUT)|\btail\b"),
         ("a file to appear", r"\[+ !? ?-[defsr] |test -[defs] "), ("otd", r"sqlite3|\bot\s|otd\b"), ("git", r"\bgit\s")]


def split(command):
    """The simple commands of a shell line, each a list of its pipeline's stages; quotes and $(…) are left whole."""
    out, stage, pipe, quoted, depth, i = [], "", [], "", 0, 0
    while i < len(command):
        c, two = command[i], command[i:i + 2]
        if quoted:
            if c == "\\" and quoted == '"': stage += two; i += 2; continue
            if c == quoted: quoted = ""
        elif c == "\\": stage += two; i += 2; continue
        elif c in "'\"`": quoted = c
        elif two == "$(": depth += 1; stage += two; i += 2; continue
        elif c == "(" and depth: depth += 1
        elif c == ")" and depth: depth -= 1
        if not quoted and not depth and c in ";\n&|":
            if c == "&" and (stage[-1:] == ">" or command[i + 1:i + 2] == ">"): stage += c; i += 1; continue
            pipe.append(stage); stage = ""
            if c != "|" or two == "||": out.append(pipe); pipe = []
            i += 2 if two in ("&&", "||", ";;", "|&") else 1
            continue
        stage += c; i += 1
    out.append(pipe + [stage])
    return out


def name(stage):
    wrapper, words = None, re.findall(r"""(?:[^\s"'`$\\]|\\[\s\S]|"(?:[^"\\]|\\[\s\S])*"|'[^']*'|`[^`]*`|\$\([^)]*\)|\$)+""", stage)
    while words:
        w = words[0]
        held = re.fullmatch(r"\w+\+?=\"?\$\(([\s\S]+)\)\"?", w)
        if held and len(words) == 1:  # out=$(command)
            inner = name(split(held[1])[0][0])
            return None if inner in QUICK else inner
        if w in KEYWORDS or re.match(r"\w+\+?=", w) or w[0] in "<>":
            wrapper = "caffeinate" if w == "caffeinate" else wrapper; words.pop(0)
            while w == "env" and words[:1] == ["-u"]: words = words[2:]
        elif w[0] == "(" and len(w) > 1: words[0] = w[1:]
        elif w in ("timeout", "gtimeout"):
            words.pop(0)
            while words and (words[0][0] == "-" or words[0][0].isdigit()): words.pop(0)
        elif w[0] == "-": words.pop(0)  # an option of a wrapper just dropped
        else: break
    if not words or words[0][0] == "#": return wrapper
    base, rest = os.path.basename(words[0].strip("\"')};")), words[1:]
    if not base: return None
    if base in TRIVIAL: return None
    if base == "git":
        while rest and rest[0][0] == "-": rest = rest[2 if rest[0] in ("-C", "-c") else 1:]
    rest = [w.rstrip(")") if re.fullmatch(r"[a-z][\w-]*\)+", w) else w for w in rest]  # the end of a ( subshell )
    if base == "cargo": rest = [w for w in rest if w[0] not in "+-"]
    plain = [w for w in rest if re.fullmatch(r"[a-z][\w-]*", w)]
    if base == "cargo" and plain[:1] == ["xtask"]: return " ".join(["cargo", *plain[:2]])
    if base in ("cargo", "git") and rest[:1] == plain[:1] and plain: return f"{base} {plain[0]}"
    if base == "gh": return " ".join(["gh", *plain[:2 if plain[:1] != ["api"] else 1]])
    if base in ("bash", "sh", "zsh", "python3", "python", "node", "uv"):
        script = next((w.strip("\"'") for w in rest if w[0] != "-"), "")
        if re.search(r"\w\.(sh|py|m?js)$", script): base = os.path.basename(script)
    return base if re.fullmatch(r"[A-Za-z][\w.+-]{0,39}", base) else "other command"


def without_heredocs(command):
    return re.sub(r"<<-?\s*(['\"]?)(\w+)\1([^\n]*)\n[\s\S]*?\n\s*\2(?=\n|$)", r"\3", command)


def groups(command):
    """(the groups a command counts in, whether it is chained, what a sleep in it waited for)"""
    command = re.sub(r"\\\n", " ", command)
    inner = re.fullmatch(r"\s*(?:/bin/)?(?:ba|z)?sh -l?c (['\"])([\s\S]*)\1\s*", command)
    if inner: command = inner[2]
    command = without_heredocs(command)
    # A function's body counts where it is defined; its name is no command.
    functions = re.findall(r"(?:^|[\s;&|])([\w-]+)\s*\(\)\s*\{", command)
    command = re.sub(r"(^|[\s;&|])[\w-]+\s*\(\)\s*\{", r"\1{ ", command)
    loops, bare = LOOP.findall(command), LOOP.sub(" waitloop ", command)
    parts = []
    for pipe in split(bare):
        names = [n for n in map(name, pipe) if n and n not in functions]
        if names: parts.append(next((n for n in names if n not in QUICK), names[0]))
    parts = ["sleep loop" if p == "waitloop" else p for p in parts]
    slow = [p for p in parts if p not in QUICK] or parts
    waits = None
    if "sleep" in slow or "sleep loop" in slow:
        shown = " ".join(loops) or re.sub(r"\bsleep\s+[\d.]+\w?", "", bare)
        waits = next((label for label, p in WAITS if re.search(p, shown)), "not shown")
    return list(dict.fromkeys(slow)) or ["shell builtins"], len(parts) > 1, waits


def tool_group(tool):
    tool = re.sub(r"^mcp__openthrottle[\w-]*?__", "ot-mcp ", tool)
    tool = re.sub(r"^mcp__(.+?)__", lambda m: f"{'mcp' if re.search(r'[0-9a-f]{8}-', m[1]) else m[1]} ", tool)
    return tool[:48]


def describe(call, tool, command, output):
    """Fill in a call's group, and what its output says of nextest and cargo's lock."""
    call.update(tool=tool, chained=False, waits=None, tests=None, lock=False)
    if command is None: call["groups"] = [tool_group(tool)]; return call
    call["groups"], call["chained"], call["waits"] = groups(command)
    if any(g.startswith("cargo") for g in call["groups"]):
        plain = re.sub(r"\x1b\[[\d;]*m", "", output)
        ran = [float(s) for s in re.findall(r"^\s*Summary \[\s*([\d.]+)s\]", plain, re.M)]
        call.update(tests=sum(ran) if ran else None, lock="waiting for file lock" in plain)
    return call


# ---- Claude Code transcripts

def encode(path):
    return re.sub(r"[^A-Za-z0-9]", "-", path)


def under(path, roots):
    path = path.rstrip("/").casefold()
    return any(path == r or path.startswith(r + "/") for r in roots)


def text_of(content):
    if isinstance(content, str): return content
    return "\n".join(x.get("text") or "" for x in content or [] if isinstance(x, dict) and x.get("type") == "text")


def first_cwd(path):
    with open(path, "rb") as f:
        for n, line in enumerate(f):
            if n > 400: return None
            if b'"cwd"' in line:
                try: cwd = json.loads(line).get("cwd")
                except ValueError: continue
                if cwd: return cwd


def read_transcript(job):
    """One transcript's finished calls, waits and working time, or why it was left alone: `other`, `unplaced`."""
    path, session, roots = job
    cwd = first_cwd(path)
    if not cwd or not under(cwd, roots): return {"skip": "other" if cwd else "unplaced"}
    sent, by_message, started, results, notes, active, last = {}, collections.defaultdict(list), {}, {}, {}, [], None
    with open(path, "rb") as f:
        for number, line in enumerate(f, 1):
            kind = re.match(rb'\{"type": ?"([\w-]+)"', line)
            if kind and kind[1] not in (b"user", b"assistant", b"attachment", b"queue-operation", b"call-started"): continue
            try: d = json.loads(line)
            except ValueError: continue
            if not isinstance(d, dict) or not d.get("timestamp"): continue
            t, kind = ts(d["timestamp"]), d.get("type")
            if kind == "call-started": started[d.get("toolUseId")] = t; continue
            message = d.get("message") if isinstance(d.get("message"), dict) else {}
            content = message.get("content")
            told = d.get("content") if kind == "queue-operation" else text_of(content) if kind == "user" else \
                str((d.get("attachment") or {}).get("prompt") or "") if kind == "attachment" else ""
            if isinstance(told, str) and "<task-notification>" in told and "<status>" in told:
                for i in re.findall(r"<tool-use-id>([^<]+)</tool-use-id>", told): notes.setdefault(i, t)
            if kind not in ("user", "assistant"): continue
            blocks = [x for x in content if isinstance(x, dict)] if isinstance(content, list) else []
            # A gap that ends in a prompt or a notification was nobody working; a long one, the Mac asleep.
            answered = kind == "assistant" or any(x.get("type") == "tool_result" for x in blocks)
            if last and answered and 0 < t - last <= LONG: active.append((last, t))
            last = max(t, last or 0)
            for x in blocks:
                if x.get("type") == "tool_use" and x.get("id") not in sent:
                    call = dict(id=x["id"], line=number, sent=t, name=str(x.get("name")), input=x.get("input") or {}, cwd=d.get("cwd") or cwd)
                    sent[x["id"]] = call; by_message[message.get("id") or x["id"]].append(call)
                elif x.get("type") == "tool_result" and x.get("tool_use_id") in sent:
                    results.setdefault(x["tool_use_id"], (t, x, d))
    out = dict(skip=None, session=session, file=path, calls=[], asks=[], cards=[], agents=[], notes=notes, active=union(active),
               repeats=[], unfinished=len(sent) - len(results), elsewhere=0, unclear=0)
    for siblings in by_message.values():
        ended = []
        for c in siblings:
            if c["id"] not in results: continue
            end, block, row = results[c["id"]]
            extra = row.get("toolUseResult") if isinstance(row.get("toolUseResult"), dict) else {}
            decided = row.get("permissionDecision") if isinstance(row.get("permissionDecision"), dict) else {}
            begun = started.get(c["id"])
            # Nobody waits on a tool while the model is still writing the rest of its message.
            begin = max(s["sent"] for s in siblings if s["sent"] <= end or s is c)
            if begun is None: begin = max([begin, *(e for e in ended if e <= end)])
            card = str(decided.get("source")) in ("user_temporary", "user_reject", "user")
            if card and decided.get("decision") == "reject": out["cards"].append((begin, end)); ended.append(end); continue
            if card and begun: out["cards"].append((c["sent"], begun))
            elif card: out["unclear"] += 1
            begin = min(max(begin, begun or 0), end); ended.append(end)
            if c["name"] in ASKS: out["asks"].append((begin, end)); continue
            if AGENTS.search(c["name"]): out["agents"].append((c["id"], begin, end)); continue
            if not under(c["cwd"], roots): out["elsewhere"] += 1; continue
            command = c["input"].get("command") if c["name"] == "Bash" else None
            asked = bool(c["input"].get("run_in_background")) and c["name"] == "Bash"
            call = dict(id=c["id"], start=begin, end=end, failed=bool(block.get("is_error")), line=c["line"], file=path, session=session,
                        source="Claude Code", background=asked or bool(extra.get("backgroundTaskId")), asked=asked,
                        command=(without_heredocs(command) if command is not None else json.dumps(c["input"]))[:6000])
            out["calls"].append(describe(call, c["name"], command, text_of(block.get("content"))))
    return out


# ---- otd's database

def open_db(path):
    db = sqlite3.connect(f"file:{quote(str(path))}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    return db


def other_agent_call(payload):
    """(tool, shell command or None, when the agent says it began) of another agent's toolCall payload."""
    tool, given = str(payload.get("name") or "tool"), payload.get("input")
    given, begun = given if isinstance(given, dict) else {}, None
    try: begun = int(given.get("startedAtMs")) / 1000
    except (TypeError, ValueError): pass
    for key, value in list(given.items()):
        if key.endswith("ToolCall") and isinstance(value, dict): tool, given = key[:-8], value.get("args") or {}
    command = given.get("command") or given.get("CommandLine")
    if isinstance(command, list): command = " ".join(map(str, command))
    if isinstance(command, str): return "Bash", command, begun
    inner = given.get("toolName") or given.get("ToolName") or given.get("tool_name")
    word = re.match(r"[A-Za-z_-]+", tool)
    known = {"read_file": "Read", "view_file": "Read", "read": "Read", "File": "Read", "glob": "Glob", "Find": "Glob", "grep": "Grep"}
    return (f"ot-mcp {inner}" if inner else known.get(word[0], word[0]) if word else "tool"), None, begun


class Daemon:
    """What otd.db knows: apex's folders, which session is a loop's or an automation's, cards, and other agents' calls."""

    def __init__(self, path, roots, since, until):
        self.db, self.roots, self.others = open_db(path) if path.exists() else None, set(roots), []
        self.kind, self.cards, self.asks = {}, collections.defaultdict(list), collections.defaultdict(list)
        self.since, self.until = since * 1000, until * 1000
        if not self.db: return
        for r in self.db.execute("SELECT k.path, r.remote_url, r.name FROM repository_checkouts k JOIN repositories r ON r.id = k.repository_id"):
            mine = REPO in (str(r["name"]).casefold(), re.sub(r"^https?://[^/]+/|\.git$", "", str(r["remote_url"]).casefold()))
            if mine: self.roots.add(r["path"].casefold())
            else: self.others.append(r["path"])
        # An otd from before migration 0174 calls the column schedule_id.
        column = {r["name"] for r in self.db.execute("PRAGMA table_info(chats)")} & {"automation_id", "schedule_id"}
        self.chats = {r["id"]: r for r in self.db.execute(f"SELECT id, driver, targets, {column.pop()} AS automation_id, parent_chat_id FROM chats")}
        for r in self.db.execute("SELECT session_id FROM run_agent_sessions"): self.kind[r[0]] = "loop"
        sessions = collections.defaultdict(list)
        for r in self.db.execute("SELECT chat_id, session_id, started_at FROM chat_sessions WHERE session_id IS NOT NULL ORDER BY started_at"):
            sessions[r["chat_id"]].append((r["started_at"], r["session_id"]))
            if self.chat_kind(r["chat_id"]) == "automation": self.kind.setdefault(r["session_id"], "automation")
        for r in self.db.execute("""SELECT t.chat_id, p.tool, p.requested_at, p.decided_at FROM chat_permission_requests p
                                    JOIN chat_turns t ON t.id = p.turn_id WHERE p.decided_at > p.requested_at"""):
            chat = r["chat_id"]
            if self.chats[chat]["driver"] != "claude": owner = chat
            else: owner = next((s for begun, s in reversed(sessions[chat]) if begun <= r["requested_at"]), None)
            (self.asks if r["tool"] in ASKS else self.cards)[owner].append((r["requested_at"] / 1000, r["decided_at"] / 1000))

    def chat_kind(self, chat):
        seen = set()
        while chat in self.chats and chat not in seen:
            if self.chats[chat]["automation_id"]: return "automation"
            seen.add(chat); chat = self.chats[chat]["parent_chat_id"]
        return "chat"

    def place(self, chat):
        first = (json.loads(self.chats[chat]["targets"]) or [None])[0]
        row = self.db.execute("SELECT path FROM repository_checkouts WHERE id = ?", (first,)).fetchone()
        return "unplaced" if not row else "apex" if under(row["path"], self.roots) else "other"

    def other_agents(self):
        """(sessions as read_transcript gives them, how many were skipped and why, sessions without timings by agent)"""
        found, skipped, untimed = [], collections.Counter(), collections.Counter()
        if not self.db: return found, skipped, untimed
        window = (self.since, self.until)
        for (chat,) in self.db.execute("""SELECT DISTINCT t.chat_id FROM chat_turns t JOIN chats c ON c.id = t.chat_id
                WHERE c.driver <> 'claude' AND coalesce(t.started_at, t.created_at) >= ? AND coalesce(t.started_at, t.created_at) < ?""", window):
            place, driver = self.place(chat), self.chats[chat]["driver"]
            if place != "apex": skipped[place] += 1; continue
            turns = self.db.execute("SELECT started_at, finished_at FROM chat_turns WHERE chat_id = ? AND finished_at > started_at", (chat,))
            got = dict(session=chat, file=f"otd.db chat {chat}", calls=[], asks=[], cards=[], agents=[], notes={}, repeats=[],
                       active=union((a / 1000, b / 1000) for a, b in turns), unfinished=0, elsewhere=0, unclear=0)
            open_calls, batch = {}, []
            for r in self.db.execute("SELECT id, kind, payload, at FROM chat_events WHERE chat_id = ? AND kind IN ('toolCall', 'toolResult') ORDER BY id", (chat,)):
                payload, when = json.loads(r["payload"]), r["at"] / 1000
                if r["kind"] == "toolCall":
                    if any(b["done"] for b in batch): batch = []
                    entry = dict(row=r["id"], sent=when, payload=payload, done=None, batch=batch)
                    batch.append(entry); open_calls[payload.get("id")] = entry
                    continue
                c = open_calls.pop(payload.get("id"), None)
                if not c: continue
                tool, command, begun = other_agent_call(c["payload"])
                begin = max([begun if begun and begun <= c["sent"] else c["sent"], *(b["done"] for b in c["batch"] if b["done"])])
                c["done"] = when
                call = dict(id=f"{chat}:{payload.get('id')}", start=min(begin, when), end=when, failed=bool(payload.get("isError")),
                            line=c["row"], file=got["file"], session=chat, source=driver, background=False, asked=False,
                            command=(without_heredocs(command) if command else json.dumps(c["payload"].get("input")))[:6000])
                got["calls"].append(describe(call, tool, command, str(payload.get("output") or "")))
            got["unfinished"] = len(open_calls)
            # An imported chat has every event at one moment: calls, but no timings.
            if any(c["end"] > c["start"] for c in got["calls"]): found.append(got)
            else: untimed[f"{driver} chats"] += 1
        for r in self.db.execute("""SELECT r.driver, coalesce(r.checkout, k.path) path FROM plan_runs r LEFT JOIN repository_checkouts k
                ON k.id = r.checkout_id WHERE r.driver NOT IN ('claude', 'stub') AND r.created_at >= ? AND r.created_at < ?""", window):
            if r["path"] and under(r["path"], self.roots): untimed[f"{r['driver']} loop runs"] += 1
            else: skipped["other" if r["path"] else "unplaced"] += 1
        return found, skipped, untimed


# ---- putting it together

def default_roots():
    roots = {f"{HOME}/.openthrottle/worktrees/{REPO}"}
    here = next((p for p in Path(__file__).resolve().parents if (p / ".git").exists()), None)
    if here:
        roots.add(str(here))
        if (here / ".git").is_file():
            main = re.match(r"gitdir: (.+)/\.git/worktrees/", (here / ".git").read_text())
            if main: roots.add(main[1])
    return {r.casefold() for r in roots}


def scan(since, until):
    daemon = Daemon(Path(HOME, ".openthrottle/apex/otd.db"), default_roots(), since, until)
    base, skipped, jobs = Path(HOME, ".claude/projects"), collections.Counter(), []
    names = [encode(r) for r in daemon.roots]
    for folder in sorted(base.iterdir()) if base.is_dir() else []:
        if not folder.is_dir(): continue
        low = folder.name.casefold()
        mine = any(low == n or low.startswith(n + "-") for n in names)
        for path in folder.rglob("*.jsonl"):
            stat = path.stat()
            if stat.st_mtime < since: continue
            if not mine: skipped["other"] += 1; continue
            parts = path.relative_to(folder).parts
            jobs.append((stat.st_mtime, stat.st_size, (str(path), parts[0].removesuffix(".jsonl"), daemon.roots)))
    # The biggest first, so no worker is left with one at the end.
    jobs.sort(key=lambda j: -j[1])
    with cf.ProcessPoolExecutor(4) as pool:
        got = list(zip((j[0] for j in jobs), pool.map(read_transcript, [j[2] for j in jobs], chunksize=4)))
    skipped.update(g["skip"] for _, g in got if g["skip"])
    # Oldest first: a fork or a resume repeats the calls of the session it came from.
    files = [g for _, g in sorted(got, key=lambda x: x[0]) if not g["skip"]]
    others, skipped_chats, untimed = daemon.other_agents()
    return collect(files + others, daemon, since, until, dict(transcripts=skipped, chats=skipped_chats), untimed)


def collect(files, daemon, since, until, skipped, untimed):
    seen, sessions, counts, calls = set(), {}, collections.Counter(), []
    notes = {}
    for f in files:
        for i, t in f["notes"].items(): notes[i] = min(t, notes.get(i, t))
    clip = lambda spans: [(max(a, since), min(b, until)) for a, b in spans if b > since and a < until]
    for f in files:
        key = f["session"]
        s = sessions.setdefault(key, dict(kind=daemon.kind.get(key) or daemon.chat_kind(key) if daemon.db else "chat", calls=[], active=[],
                                          asks=clip(daemon.asks.get(key, [])), cards=clip(daemon.cards.get(key, [])), agents=[]))
        repeated = [c["end"] for c in f["calls"] if c["id"] in seen]
        copied = max(repeated, default=0)
        counts["repeated"] += len(repeated); counts["unfinished"] += f["unfinished"]
        counts["elsewhere"] += f["elsewhere"]; counts["unclear"] += f["unclear"]
        for kind in ("active", "asks", "cards"): s[kind] += clip([(max(a, copied), b) for a, b in f[kind] if b > copied])
        for i, a, b in f["agents"]:
            if i not in seen: s["agents"] += clip([(a, notes.get(i, b))])
            seen.add(i)
        for c in f["calls"]:
            if c["id"] in seen: continue
            seen.add(c["id"])
            if since <= c["start"] < until: s["calls"].append(c)
    out = dict(kinds={k: collections.Counter() for k in KINDS}, sources=collections.defaultdict(lambda: [0, set()]))
    for key, s in sessions.items():
        waits, tally = [], out["kinds"][s["kind"]]
        apart = s["asks"] + s["cards"]
        for c in s["calls"]:
            c["kind"] = s["kind"]
            own = minus([(c["start"], c["end"])], apart)
            c["seconds"], c["long"] = total(own), False
            source = out["sources"][c["source"]]; source[0] += 1; source[1].add(key)
            if c["background"]:
                ran = notes.get(c["id"], 0) - c["start"]
                c["ran"] = ran if 0 < ran <= LATE + 60 else None
                if c["asked"]: continue
                # One that was moved to the background only after a while was waited on until then.
            c["long"] = c["seconds"] > LONG
            if c["long"]: tally["long"] += 1; tally["long_seconds"] += c["seconds"]
            else: waits += own
        waits = union(waits)
        tally["sessions"] += bool(s["calls"]); tally["calls"] += len(s["calls"])
        tally["waiting"] += total(waits)
        tally["session"] += total(union(minus(s["active"], apart) + waits))
        tally["questions"] += total(union(s["asks"])); tally["permission"] += total(minus(s["cards"], s["asks"]))
        tally["agents"] += total(union(s["agents"]))
        calls += s["calls"]
    out.update(calls=calls, counts=counts, skipped=skipped, untimed=untimed, others=daemon.others, database=bool(daemon.db))
    return out


def stats(calls, field="seconds"):
    times = [c[field] for c in calls]
    return dict(calls=len(calls), hours=sum(times) / 3600, p50=at(times, .5), p90=at(times, .9), max=max(times, default=0),
                failed=sum(c["failed"] for c in calls) / max(len(calls), 1),
                **{k: sum(c[field] for c in calls if c["kind"] == k) / 3600 for k in KINDS})


def summarize(got):
    fore, back = collections.defaultdict(list), collections.defaultdict(list)
    for c in got["calls"]:
        for g in c["groups"]:
            if c["background"]: back[g].append(c)
            if not c["asked"] and not c["long"]: fore[g].append(c)
    plain = [c for c in got["calls"] if not c["asked"] and not c["long"]]
    kinds = {k: dict(sessions=v["sessions"], calls=v["calls"], long_calls=v["long"], **{
        f"{n}_hours": v[k2] / 3600 for n, k2 in [("waiting", "waiting"), ("session", "session"), ("question", "questions"),
                                                 ("permission", "permission"), ("agent", "agents"), ("long", "long_seconds")]})
             for k, v in got["kinds"].items()}
    tests = [c for c in plain if c["tests"] is not None]
    waits = collections.defaultdict(lambda: [0, 0.0])
    for c in plain:
        if c["waits"]: waits[c["waits"]][0] += 1; waits[c["waits"]][1] += c["seconds"] / 3600
    background = []
    for g, cs in back.items():
        ran = [c for c in cs if c["ran"] is not None]
        background.append(dict(group=g, unreported=len(cs) - len(ran), all=stats(ran, "ran"),
                               alone=stats([c for c in ran if not c["chained"]], "ran")))
    def nextest(some):
        return dict(calls=len(some), test_hours=sum(min(c["tests"], c["seconds"]) for c in some) / 3600,
                    compile_and_rest_hours=sum(max(c["seconds"] - c["tests"], 0) for c in some) / 3600)
    return dict(
        total={k: sum(v[k] for v in kinds.values()) for k in kinds["chat"]}, kinds=kinds,
        sources={k: dict(calls=v[0], sessions=len(v[1])) for k, v in got["sources"].items()},
        without_timings=dict(got["untimed"]), skipped={k: dict(v) for k, v in got["skipped"].items()}, counts=dict(got["counts"]),
        groups=sorted((dict(group=g, all=stats(cs), alone=stats([c for c in cs if not c["chained"]])) for g, cs in fore.items()),
                      key=lambda g: -g["all"]["hours"]),
        background=sorted(background, key=lambda g: -g["all"]["hours"]),
        nextest=dict(all=nextest(tests), alone=nextest([c for c in tests if c["groups"] == ["cargo nextest"] and not c["chained"]])),
        file_lock=stats([c for c in plain if c["lock"]]),
        sleeps={k: dict(calls=n, hours=h) for k, (n, h) in sorted(waits.items(), key=lambda x: -x[1][1])})


def table(rows, top, background=False):
    print(f"{'group':34}{'hours':>7}{'alone':>7}{'calls':>7}{'alone':>7}{'p50':>7}{'alone':>7}{'p90':>7}{'alone':>7}{'max':>7}{'fail':>6}"
          f"{'loop h':>8}{'autom h':>8}{'chat h':>8}")
    for g in rows[:top]:
        a, b = g["all"], g["alone"]
        failed = "-" if background else f"{100 * a['failed']:.0f}%"
        print(f"{mask(g['group'])[:33]:34}{a['hours']:7.1f}{b['hours']:7.1f}{a['calls']:7}{b['calls']:7}{a['p50']:7.1f}{b['p50']:7.1f}"
              f"{a['p90']:7.1f}{b['p90']:7.1f}{a['max']:7.0f}{failed:>6}{a['loop']:8.1f}{a['automation']:8.1f}{a['chat']:8.1f}")
    if len(rows) > top: print(f"… and {len(rows) - top} more groups (--top)")


def report(r, database, top):
    t = r["total"]
    print(f"Waiting on tools: {t['waiting_hours']:.1f} h, {100 * t['waiting_hours'] / (t['session_hours'] or 1):.0f}% of {t['session_hours']:.1f} h "
          "of session time (sessions at work; idle time and waits for the user left out)")
    print(f"\n{'':10}{'waiting h':>10}{'session h':>10}{'sessions':>10}{'calls':>8}   apart: {'questions h':>12}{'permission h':>13}{'agents h':>9}{'over 20 min':>17}")
    for k, v in [*r["kinds"].items(), ("total", t)]:
        print(f"{k:10}{v['waiting_hours']:10.1f}{v['session_hours']:10.1f}{v['sessions']:10}{v['calls']:8}          {v['question_hours']:12.1f}"
              f"{v['permission_hours']:13.1f}{v['agent_hours']:9.1f}{v['long_calls']:6} ({v['long_hours']:.1f} h)")
    print("\nSources")
    for k, v in r["sources"].items(): print(f"  {k}: {v['calls']} calls in {v['sessions']} sessions")
    if not database: print("  otd.db was not found: every session counts as a chat, and other agents are missing")
    print("  Sessions without timings: " + (", ".join(f"{k} ({n})" for k, n in sorted(r["without_timings"].items())) or "none in this window"))
    for k, v in r["skipped"].items():
        print(f"  Skipped {k}: {v.get('other', 0)} of other folders, {v.get('unplaced', 0)} that could not be placed")
    c = r["counts"]
    print(f"  Left out: {c.get('repeated', 0)} repeated calls, {c.get('unfinished', 0)} without a result, {c.get('elsewhere', 0)} run in a folder outside apex; "
          f"{c.get('unclear', 0)} calls include a permission card of unknown length")
    print("\nForeground groups by hours (seconds for p50, p90 and max; a chained call counts whole in each group it names)")
    table(r["groups"], top)
    print("\nBackground commands, start to notification (the agent may have been working meanwhile)")
    table(r["background"], max(top // 3, 5), True)
    print(f"  {sum(g['unreported'] for g in r['background'])} had no completion notification, or one over 2 hours later")
    n, lock = r["nextest"], r["file_lock"]
    print()
    for label, v in [("all, with what is chained to it", n["all"]), ("alone", n["alone"])]:
        print(f"nextest, {label}: {v['calls']} calls show its summary, {v['test_hours']:.1f} h running tests, "
              f"{v['compile_and_rest_hours']:.1f} h compiling and the rest")
    print(f"cargo's file lock: {lock['calls']} calls waited for it at some point, {lock['hours']:.1f} h in all")
    print("\nWhat sleeps waited for")
    for k, v in r["sleeps"].items(): print(f"  {k:30}{v['calls']:6} calls{v['hours']:7.1f} h")


def excerpt(command, group, width=400):
    """The part of a long command that names the group, since what the group is about may come last."""
    found = command.find(group.split()[-1])
    start = max(0, found - width // 4) if found > width * 3 // 4 else 0
    return ("… " if start else "") + command[start:start + width]


def examples(calls, count, others, group):
    """The longest calls that count as waiting; those left out of it, or run in the background, only when there are too few."""
    for c in sorted(calls, key=lambda c: (c["background"] or c["long"], -(c.get("ran") or c["seconds"])))[:count]:
        marks = [c["kind"], *(["chained"] if c["chained"] else []), *(["failed"] if c["failed"] else []),
                 *(["background"] if c["background"] else []), *(["over 20 min, left out"] if c["long"] else [])]
        file = c["file"]
        # The folder's name holds the user's name; the session id alone finds the file.
        if c["source"] == "Claude Code": file = "~/.claude/projects/*/" + str(Path(file).relative_to(Path(HOME, ".claude/projects"))).split("/", 1)[1]
        print(f"\n{c.get('ran') or c['seconds']:.1f} s  {datetime.fromtimestamp(c['start']):%Y-%m-%d %H:%M}  {', '.join(marks)}\n  {file}:{c['line']}")
        print("  " + excerpt(re.sub(r"\s+", " ", mask(c["command"], others)), group))


def verdict(before, after, days):
    """Did an earlier win last? A real improvement is the bar a win was opened on: 30% off the p50 or p90, the other no worse."""
    if days < 14 or after["calls"] < 20 or not before["calls"]: return "too early"
    p50, p90 = (after[q] / before[q] if before[q] else 1 for q in ("p50", "p90"))
    return "held up" if min(p50, p90) <= .7 and max(p50, p90) <= 1 else "no improvement"


def compare(calls, since, day, until):
    """The group before and after `day`: foreground runs and background ones alike, since both ran the command."""
    timed = [dict(c, seconds=c["ran"] if c["background"] else c["seconds"]) for c in calls if not c["long"] and not (c["background"] and c["ran"] is None)]
    days, sides = (until - day) / 86400, {}
    for label, some in [("alone", [c for c in timed if not c["chained"]]), ("with chained", timed)]:
        sides[label] = [stats([c for c in some if c["start"] < day]), stats([c for c in some if c["start"] >= day])]
    judged = "alone" if min(s["calls"] for s in sides["alone"]) >= 20 else "with chained"
    return dict(verdict=verdict(*sides[judged], days), judged=judged, days_before=(day - since) / 86400, days_after=days, sides=sides)


def day(text):
    try: return datetime.fromisoformat(text).timestamp()
    except ValueError: raise argparse.ArgumentTypeError(f"not a date: {text} (write 2026-12-31)")


def main():
    top = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    top.add_argument("--days", type=float, help="how far back to look (default 28; with --split, 28 days before that date)")
    top.add_argument("--since", type=day, metavar="DATE", help="look from this day on, instead of --days")
    top.add_argument("--until", type=day, metavar="DATE", help="stop before this day (default now)")
    top.add_argument("--group", metavar="NAME", help="one group, by its name in the table")
    top.add_argument("--examples", type=int, metavar="N", help="with --group: its N longest calls, foreground first, masked, with transcript and line")
    top.add_argument("--split", type=day, metavar="DATE", help="with --group: before against after this day")
    top.add_argument("--top", type=int, default=40, help="how many groups to print (default 40)")
    top.add_argument("--json", metavar="FILE", help="also write the numbers here (never command text)")
    a = top.parse_args()
    if (a.examples or a.split) and not a.group: top.error("--examples and --split need --group")
    if a.days and a.since: top.error("give --days or --since, not both")
    until = min(a.until or time.time(), time.time())
    since = a.since or ((until if a.days else a.split or until) - timedelta(days=a.days or 28).total_seconds())
    if a.split and not since < a.split < until: top.error("--split must be inside the window")
    if since >= until: top.error("the window is empty")
    got = scan(since, until)
    print(f"apex, {datetime.fromtimestamp(since):%Y-%m-%d %H:%M} to {datetime.fromtimestamp(until):%Y-%m-%d %H:%M}\n")
    result = summarize(got)
    if a.group:
        calls = [c for c in got["calls"] if a.group in c["groups"]]
        if not calls: top.exit(1, f"no calls in the group {a.group!r}; the table without --group lists the names\n")
        result = {k: [g for g in result[k] if g["group"] == a.group] for k in ("groups", "background")}
        for k, title in [("groups", "Foreground"), ("background", "Background")]:
            if result[k]: print(title); table(result[k], 1, k == "background"); print()
        if a.split:
            s = result["split"] = compare(calls, since, a.split, until)
            print(f"{'':14}{'':8}{'calls':>7}{'a week':>8}{'p50':>8}{'p90':>8}{'hours':>8}")
            for label, pair in s["sides"].items():
                for when, side, days in zip(("before", "after"), pair, (s["days_before"], s["days_after"])):
                    print(f"{label:14}{when:8}{side['calls']:7}{side['calls'] / days * 7:8.1f}{side['p50']:8.1f}{side['p90']:8.1f}{side['hours']:8.1f}")
            print(f"\n{s['verdict']} (judged on the calls {s['judged']}, {s['days_after']:.0f} days after the date; background runs included)")
            if s["judged"] != "alone": print("Too few calls ran alone, so these times include the commands chained to it: check with --examples before trusting this")
        if a.examples: examples(calls, a.examples, got["others"], a.group)
    else: report(result, got["database"], a.top)
    if a.json: Path(a.json).write_text(json.dumps(dict(since=since, until=until, **result), indent=1) + "\n")


if __name__ == "__main__":
    main()
