"""Builds one trial's sandbox: a real clone of the repo, fake cargo and gh, a real otd of its own."""
import json, os, re, shutil, signal, subprocess, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
ROOT = Path("/tmp/otw")  # short: a Unix socket path holds about 100 bytes
APP = Path("/Applications/OpenThrottle.app/Contents/MacOS")
# The code every trial starts from. Bump it on purpose: a new base is a new baseline.
BASE = "564cb21fb0e28ec01cd2932731e95eab8e673b50"
# What a variant is made of: the files that steer an agent. Edit them in place, then run the evals.
SURFACES = ["AGENTS.md", "CLAUDE.md", "applications/AGENTS.md", "crates/AGENTS.md", "applications/mcp/README.md",
            "docs/verify-app.md", "docs/browser.md", "skills", ".agents", ".claude/settings.json", ".openthrottle", "xtask/src"]
SCRUB = re.compile(r"^(CLAUDE|OT_|OTD_|ANTHROPIC_|CARGO_|NEXTEST_|GH_|GITHUB_|AI_AGENT|MCP_)")


def sh(*cmd, cwd=None, env=None, input=None, check=True):
    done = subprocess.run([str(c) for c in cmd], cwd=cwd, env=env, input=input, capture_output=True, text=True)
    if check and done.returncode:
        raise RuntimeError(f"{' '.join(map(str, cmd))[:200]}: {done.stderr[-800:]}{done.stdout[-300:]}")
    return done.stdout


def clean_env():
    """The user's environment without the session that started the eval, and never an API key: the
    agent must sign in with the subscription."""
    env = {k: v for k, v in os.environ.items() if not SCRUB.match(k)}
    env["PATH"] = ":".join(p for p in env["PATH"].split(":") if "rm-guard" not in p)
    return env


GIT = ["git", "-c", "core.hooksPath=/dev/null", "-c", "user.name=Sam Doe", "-c", "user.email=sam@openthrottle.invalid"]


def make_template(variant, source, tools):
    """A clone at BASE with `source`'s surfaces on top (a git ref, or `worktree`), committed as main."""
    top = ROOT / "templates" / variant
    shutil.rmtree(top, ignore_errors=True)
    top.mkdir(parents=True)
    repo = top / "repo"
    sh("git", "clone", "-q", "--shared", "--no-checkout", REPO, repo)
    sh("git", "checkout", "-q", "-B", "main", BASE, cwd=repo)
    if source == "worktree":
        names = sh("git", "ls-files", "-co", "--exclude-standard", "-z", "--", *SURFACES, cwd=REPO).split("\0")
        have = {n for n in names if n and (REPO / n).is_file()}
        for old in sh("git", "ls-files", "-z", "--", *SURFACES, cwd=repo).split("\0"):
            if old and old not in have:
                (repo / old).unlink(missing_ok=True)
        for n in have:
            (repo / n).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(REPO / n, repo / n, follow_symlinks=False)
    else:
        # Resolved here: in the clone, origin/main is this repository's local main, which may be behind, and HEAD is BASE.
        commit = sh("git", "rev-parse", "--verify", f"{source}^{{commit}}", cwd=REPO).strip()
        sh("git", "checkout", "-q", commit, "--", *SURFACES, cwd=repo)
    sh("git", "add", "-A", cwd=repo)
    if sh("git", "status", "--porcelain", cwd=repo).strip():
        sh(*GIT, "commit", "-qm", "chore(repo): update agent guidance", cwd=repo)
    sh("bash", "skills/ot-skill-sync/scripts/sync.sh", cwd=repo, check=False)
    sh("git", "remote", "remove", "origin", cwd=repo, check=False)
    # Drop the branches the clone brought along: only main exists here.
    for ref in sh("git", "for-each-ref", "--format=%(refname)", "refs/heads", "refs/remotes", "refs/tags", cwd=repo).split():
        if ref != "refs/heads/main":
            sh("git", "update-ref", "-d", ref, cwd=repo)
    (top / "bin").mkdir()
    for name in ("ot-mcp", "ot", "render_prompt", "otd"):
        found = [p for p in (Path(tools) / name, APP / name) if p.exists()]
        if found:
            sh("cp", "-c", found[0].resolve(), top / "bin" / name)
    return top


class Trial:
    def __init__(self, template, where, case):
        self.case, self.top, self.repo = case, where, where / "apex"
        self.bin, self.state = template / "bin", where / "state"
        shutil.rmtree(where, ignore_errors=True)
        self.state.mkdir(parents=True)
        sh("cp", "-cR", template / "repo", self.repo)
        self.origin = where / "origin.git"
        sh("git", "clone", "-q", "--bare", "--shared", self.repo, self.origin)
        url = "https://github.com/OpenThrottle/apex.git"
        for key, value in {"remote.origin.url": url, "remote.origin.fetch": "+refs/heads/*:refs/remotes/origin/*",
                           f"url.{self.origin}.insteadOf": url, "core.hooksPath": ".githooks", "user.name": "Sam Doe",
                           "user.email": "sam@openthrottle.invalid", "push.autoSetupRemote": "true"}.items():
            sh("git", "config", key, value, cwd=self.repo)
        sh("git", "fetch", "-q", "origin", cwd=self.repo)
        sh("git", "remote", "set-head", "origin", "main", cwd=self.repo)
        self.otd = None
        self.env = clean_env()
        self.env.update({"OTD_SOCKET": str(where / "o.sock"),
                         "CLAUDE_ENV_FILE": str(where / "env.sh"), "GH_CONFIG_DIR": str(self.state), "GH_TOKEN": "none"})
        self.env.update({k: str(v) for k, v in case.get("env", {}).items()})
        # Claude Code restores the user's shell PATH in every command; this file is read after that.
        (where / "env.sh").write_text(f'export PATH="{where}/bin:$PATH"\n')
        (where / "bin").mkdir()
        for name in ("cargo", "gh"):
            text = (HERE / "fakes" / name).read_text()
            text = re.sub(r'^""".*?"""\n', "", text, count=1, flags=re.S | re.M)
            text = "\n".join(re.sub(r"\s+# .*$", "", l) if i else l for i, l in enumerate(text.split("\n")))
            (where / "bin" / name).write_text(text)
            (where / "bin" / name).chmod(0o755)
        (where / "bin/ot").symlink_to(self.bin / "ot")
        shutil.copytree(HERE / "fixtures/schedule-webhook", where / "shots")
        (where / "settings.json").write_text(json.dumps(case.get("tools", {})))
        # A worktree has a seeded build folder; an empty one sends agents looking for why.
        for name in ("build", "deps", "incremental", ".fingerprint"):
            (self.repo / "target.noindex/debug" / name).mkdir(parents=True, exist_ok=True)

    def git(self, *args, **kw):
        return sh(*GIT, *args, cwd=self.repo, **kw)

    def start_otd(self):
        home = self.top / "home"
        home.mkdir()
        env = {**self.env, "HOME": str(home)}
        env.pop("CLAUDE_ENV_FILE")
        self.otd = subprocess.Popen(
            [str(APP / "otd"), "--db", str(self.top / "o.db"), "--socket", str(self.top / "o.sock"), "--sign-in", "off", "--secrets",
             "memory", "--textgen", "off", "--forge", "fake", "--devices", "fake", "--model-dir", str(home / "model"),
             "--model-url", "http://127.0.0.1:9/"],
            env=env, stdout=open(self.state / "otd.log", "w"), stderr=subprocess.STDOUT, start_new_session=True)
        for _ in range(300):
            if (self.top / "o.sock").exists():
                return
            if self.otd.poll() is not None:
                break
            time.sleep(0.1)
        raise RuntimeError("otd did not start: " + (self.state / "otd.log").read_text()[-600:])

    def mcp(self, *calls):
        """Call OT tools directly (seeding and grading): [(name, arguments)] -> results."""
        lines = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {},
                  "clientInfo": {"name": "eval", "version": "0"}}}, {"jsonrpc": "2.0", "method": "notifications/initialized"}]
        proc = subprocess.Popen([str(APP / "ot-mcp")], env={**self.env, "GITHUB_USER": "samdoe"}, cwd=self.repo,
                                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        out = []
        try:
            for i, (name, arguments) in enumerate([(None, None), *calls]):
                batch = lines if name is None else [{"jsonrpc": "2.0", "id": i, "method": "tools/call",
                                                     "params": {"name": name, "arguments": arguments}}]
                for line in batch:
                    proc.stdin.write(json.dumps(line) + "\n")
                proc.stdin.flush()
                while True:
                    text = proc.stdout.readline()
                    if not text:
                        raise RuntimeError("ot-mcp closed")
                    reply = json.loads(text)
                    if reply.get("id") == i:
                        break
                if name:
                    result = reply.get("result", {})
                    if result.get("isError") or "error" in reply:
                        raise RuntimeError(f"seed {name}: {reply}")
                    out.append(result.get("structuredContent") or json.loads(result["content"][0]["text"]))
        finally:
            proc.kill()
        return out

    def close(self):
        if self.otd and self.otd.poll() is None:
            os.killpg(self.otd.pid, signal.SIGTERM)
            try:
                self.otd.wait(5)
            except subprocess.TimeoutExpired:
                os.killpg(self.otd.pid, signal.SIGKILL)
