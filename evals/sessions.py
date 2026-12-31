"""Which real sessions the evals may read, and what may be shown of them. mine.py and history.py both go through here.

apex is public, and this Mac also holds other companies' repositories. So a session is read only when its working directory is a
checkout of one of REPOS. That is decided from its folder's name, then from its first `cwd`; when unsure, it is not read.
"""
import datetime as dt, json, os, re, sqlite3
from pathlib import Path

HOME = Path.home()
REPOS = ("OpenThrottle/apex", "OpenThrottle/monorepo")
DB = HOME / ".openthrottle/apex/otd.db"
PROJECTS = HOME / ".claude/projects"
TASK = "You are working one task from a plan, inside a git worktree"  # how a loop task's prompt begins


def open_db(path=DB):
    """Read-only: SQLite refuses every write on this connection."""
    db = sqlite3.connect(f"{Path(path).resolve().as_uri()}?mode=ro", uri=True)
    db.row_factory = sqlite3.Row
    return db


class Scope:
    """Says which of REPOS a folder belongs to: "apex", "monorepo", or None for any other or unknown one."""

    def __init__(self, db=None, home=HOME):
        # Every checkout otd knows, so that another repository's checkout inside one of ours is not taken for ours.
        rows = db.execute("SELECT c.path, r.name FROM repository_checkouts c JOIN repositories r ON r.id = c.repository_id") if db else []
        self.roots = {os.path.realpath(path): name.split("/")[1] if name in REPOS else None for path, name in rows}
        # A worktree otd has since forgotten still has its place: <this folder>/<owner>/<repository>/<name>.
        self.worktrees = {os.path.realpath(home / ".openthrottle/worktrees" / name): name.split("/")[1] for name in REPOS}
        ours = [p for p, repo in self.roots.items() if repo] + list(self.worktrees)
        self.folders = tuple({re.sub(r"[^A-Za-z0-9]", "-", p) for p in ours})

    def of_path(self, path):
        if not path or not os.path.isabs(path): return None
        path = os.path.realpath(path)
        for folder in (path, *map(str, Path(path).parents)):
            if folder in self.roots: return self.roots[folder]
            if (above := os.path.dirname(folder)) in self.worktrees: return self.worktrees[above]
        return None

    def of_transcript(self, path):
        """(repository, None), or (None, why not). A transcript in another repository's folder is not opened."""
        if not any(path.parent.name == f or path.parent.name.startswith(f + "-") for f in self.folders): return None, "another repository"
        with open(path, errors="replace") as lines:
            for _, line in zip(range(60), lines):
                try: cwd = json.loads(line).get("cwd")
                except (ValueError, AttributeError): continue
                if cwd: return (repo, None) if (repo := self.of_path(cwd)) else (None, "unresolved")
        return None, "unresolved"


def utc(day):
    """The start of a local day, in the form of a transcript's timestamps, so the two compare as text."""
    return dt.datetime.fromisoformat(day).astimezone(dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S")

def local_day(stamp):
    return dt.datetime.fromisoformat(stamp.replace("Z", "+00:00")).astimezone().strftime("%Y-%m-%d") if stamp else ""

def from_ms(ms):
    return dt.datetime.fromtimestamp(ms / 1000, dt.timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.") + f"{ms % 1000:03}Z"


UUID = r"\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b"
SECRETS = [
    (re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(-----END [A-Z ]*PRIVATE KEY-----|\Z)", re.S), "<token>"),
    (re.compile(r"[\w.+-]+@[\w-]+(\.[\w-]+)+"), "<email>"),
    (re.compile(r"(://)[^/\s:@]+:[^/\s@]+@"), r"\1<token>@"),
    (re.compile(r"\b(sk|pk|rk|gh[a-z]|github_pat|glpat|xox[a-z]|npm|AKIA|ASIA|AIza|lin_api|hf)[-_]?[A-Za-z0-9_-]{12,}"), "<token>"),
    (re.compile(r"\beyJ[\w-]{8,}(\.[\w-]+)*"), "<token>"),
    (re.compile(r"(?i)\b(bearer|basic)\s+[\w.+/=~-]{8,}"), r"\1 <token>"),
    (re.compile(r"""(?i)([\w-]*(?:token|secret|passw(?:or)?d|api[_-]?key|credential|cookie)[\w-]*["']?\s*[=:]\s*["']?)[^\s"',;&)]{6,}"""), r"\1<token>"),
    # Anything long that mixes letters and digits, except a plain UUID.
    (re.compile(rf"(?i)(?!{UUID}(?![\w+=-]))(?<![\w+=-])(?=[\w+=-]*\d)(?=[\w+=-]*[a-z])[\w+=-]{{28,}}"), "<token>"),
]

def mask(text, home=HOME):
    """No home directory, email address or anything that looks like a token."""
    for h in {str(home), os.path.realpath(home)}:
        text = text.replace(h, "~").replace(re.sub(r"[^A-Za-z0-9]", "-", h), "~")
    text = re.sub(r"/(Users|home)/[^/\s\"':]+", "~", text)
    for pattern, stand_in in SECRETS: text = pattern.sub(stand_in, text)
    return text


def shown_path(path, home=HOME):
    """A transcript's path without the home directory. Its folder's name spells the home out too: `*` there still finds the file."""
    return str(path).replace(str(home), "~").replace(re.sub(r"[^A-Za-z0-9]", "-", str(home)), "*")
