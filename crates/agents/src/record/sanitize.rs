//! Strip machine- and account-specific values from a recording so it can be committed. A port of
//! v1's `agentic-replay-testing` sanitizer (`sanitizer.ts`) for what Claude Code emits.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value};

/// Replaces a secret or a bulky host-specific value.
pub const REDACTED: &str = "<REDACTED>";
/// Replaces any email address.
pub const REDACTED_EMAIL: &str = "user@example.com";
/// The session id of a recording: the first UUID that appears.
pub const SESSION_PLACEHOLDER: &str = "00000000-0000-4000-8000-000000000001";

const PLACEHOLDER_PREFIX: &str = "00000000-0000-4000-8000-";

/// JSON keys that carry account configuration in every CLI recorded: v1's `DEFAULT_REDACT_KEYS`.
/// A driver's own keys ([`Sanitizer::with_redact_keys`]) extend them.
pub const DEFAULT_REDACT_KEYS: &[&str] = &[
    "account",
    "apiKeySource",
    "email",
    "organization",
    "organizationName",
    "plugins",
];

/// Claude's keys, and what [`Sanitizer::new`] redacts: the `init` event lists the host's
/// installed agents, skills, plugins, MCP servers and every tool they expose; all of it is replaced
/// wholesale wherever the key appears. v1's `DEFAULT_REDACT_KEYS` plus its Claude additions.
pub const REDACT_KEYS: &[&str] = &[
    "account",
    "agents",
    "apiKeySource",
    "email",
    "mcp_servers",
    "memory_paths",
    "organization",
    "organizationName",
    "plugins",
    "skills",
    "slash_commands",
    "tools",
];

#[allow(clippy::expect_used)] // static patterns, checked by the tests below
static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").expect("email pattern")
});

#[allow(clippy::expect_used)]
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
        .expect("uuid pattern")
});

/// The recorder's own working directory, whatever its random suffix or spelling.
#[allow(clippy::expect_used)]
static CWD_ANY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:/private)?/var/folders/[^/\s]+/[^/\s]+/T/ot-record-cwd-[A-Za-z0-9]+")
        .expect("cwd pattern")
});

/// The same folder URL-encoded: grok names a session's folder after its cwd, and prints that path.
#[allow(clippy::expect_used)]
static CWD_ENCODED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:%2Fprivate)?%2Fvar%2Ffolders%2F[^%/\s]+%2F[^%/\s]+%2FT%2Fot-record-cwd-[A-Za-z0-9]+",
    )
    .expect("encoded cwd pattern")
});

/// The Pi driver's extension folder (`crate::pi`), whatever its random suffix.
#[allow(clippy::expect_used)]
static PI_EXTENSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:/private)?/var/folders/[^/\s]+/[^/\s]+/T/ot-pi-[A-Za-z0-9]+")
        .expect("pi extension pattern")
});

/// Claude Code's per-session scratch folder, named after the cwd with its slashes turned to dashes
/// (`/private/tmp/claude-501/-private-var-folders-…-ot-record-cwd-XXXX/<session>/scratchpad`).
#[allow(clippy::expect_used)]
static CLAUDE_TMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:/private)?/tmp/claude-\d+/-[A-Za-z0-9_-]*ot-record-cwd-[A-Za-z0-9]+")
        .expect("claude tmp pattern")
});

/// Claude Code's project folder name for the cwd (`~/.claude/projects/-var-folders-…-ot-record-cwd-XXXX`),
/// the cwd with its slashes turned to dashes, which `/compact` names when it points at the memory
/// folder.
#[allow(clippy::expect_used)]
static CLAUDE_PROJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-(?:private-)?var-folders-[A-Za-z0-9_-]*?ot-record-cwd-[A-Za-z0-9]+")
        .expect("claude project pattern")
});

/// Secrets and account ids that must never reach a fixture: Anthropic, OpenAI and Google keys and
/// tokens, OpenAI account ids, GitHub tokens, bearer headers and JWTs.
#[allow(clippy::expect_used)]
static TOKENS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
    [
        r"sk-ant-[A-Za-z0-9_-]{8,}",
        r"sk-[A-Za-z0-9_-]{20,}",
        r"gh[pousr]_[A-Za-z0-9]{20,}",
        r"Bearer\s+[A-Za-z0-9._~+/-]+=*",
        r"eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}",
        // Google: an API key, and an OAuth access or refresh token.
        r"AIza[A-Za-z0-9_-]{30,}",
        r"ya29\.[A-Za-z0-9_-]{20,}",
        r"1//[A-Za-z0-9_-]{30,}",
        // OpenAI account, user and organization ids (Codex's login), not UUID-shaped.
        r"\b(?:user|org|acct)[-_][A-Za-z0-9]{16,}",
        // MCP server credentials (OT plan c95247a4): Linear, Sentry, Stripe, Notion, Atlassian
        // keys, GitHub fine-grained tokens, and any `Sentry-Bearer` or `Basic` header.
        r"lin_(?:api|oauth)_[A-Za-z0-9]{16,}",
        r"sntry[su]_[A-Za-z0-9_+/=-]{16,}",
        r"\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}",
        r"\bntn_[A-Za-z0-9]{16,}",
        r"ATATT[A-Za-z0-9_=-]{16,}",
        r"github_pat_[A-Za-z0-9_]{20,}",
        r"Sentry-Bearer\s+[A-Za-z0-9._~+/-]+=*",
        r"Basic\s+[A-Za-z0-9+/]{16,}=*",
    ]
    .iter()
    .map(|p| Regex::new(p).expect("token pattern"))
    .collect()
});

/// Replaces the recording host's login name.
pub const USER_TOKEN: &str = "<USER>";

/// The recording host's login names (`$USER`, `$LOGNAME`), leaving out the ones too short or too
/// generic to tell from ordinary words (`user` is also the `user@example.com` placeholder).
#[must_use]
pub fn login_names() -> Vec<String> {
    let mut names: Vec<String> = ["USER", "LOGNAME"]
        .iter()
        .filter_map(|key| std::env::var(key).ok())
        .map(|name| name.trim().to_owned())
        .filter(|name| name.len() >= 3 && !["user", "root"].contains(&name.to_lowercase().as_str()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// A pattern matching any of `names` as a whole word (`ls -la` prints the owner between spaces,
/// and a path has it between slashes). `None` for no names.
#[must_use]
pub fn login_pattern(names: &[String]) -> Option<Regex> {
    if names.is_empty() {
        return None;
    }
    let alternatives: Vec<String> = names.iter().map(|n| regex::escape(n)).collect();
    Regex::new(&format!(r"\b(?:{})\b", alternatives.join("|"))).ok()
}

/// [`login_pattern`] of this host's [`login_names`], built once.
static LOGIN: LazyLock<Option<Regex>> = LazyLock::new(|| login_pattern(&login_names()));

/// One absolute path to replace with a stable token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathToken {
    pub path: String,
    pub token: &'static str,
}

/// Every spelling of `path`: as given, resolved, and without macOS's `/private` prefix (a child's
/// cwd reports `/private/var/…` where the argv it was given says `/var/…`).
fn spellings(path: &Path) -> Vec<String> {
    let mut forms = BTreeSet::new();
    forms.insert(path.to_string_lossy().into_owned());
    if let Ok(resolved) = ot_platform::files::canonicalize(path) {
        forms.insert(resolved.to_string_lossy().into_owned());
    }
    let stripped: Vec<String> = forms
        .iter()
        .filter_map(|f| f.strip_prefix("/private").map(str::to_owned))
        .filter(|f| f.starts_with('/'))
        .collect();
    forms.extend(stripped);
    forms.into_iter().collect()
}

/// The machine paths a recording tokenizes: the run's `cwd` (`<CWD>`), then the temp dir (`<TMP>`)
/// and the home dir (`<HOME>`). Longest first when applied, so a cwd under the temp dir becomes
/// `<CWD>` and not `<TMP>/…`.
#[must_use]
pub fn host_paths(cwd: &Path) -> Vec<PathToken> {
    host_paths_with(cwd, &[])
}

/// [`host_paths`] plus the run's extra directories, tokenized `<EXTRA1>`, `<EXTRA2>` … in order.
#[must_use]
pub fn host_paths_with(cwd: &Path, extras: &[PathBuf]) -> Vec<PathToken> {
    const EXTRA: [&str; 3] = ["<EXTRA1>", "<EXTRA2>", "<EXTRA3>"];
    let mut entries = vec![(cwd.to_path_buf(), "<CWD>")];
    entries.extend(extras.iter().zip(EXTRA).map(|(p, t)| (p.clone(), t)));
    entries.push((std::env::temp_dir(), "<TMP>"));
    if let Some(home) = ot_platform::home_dir() {
        entries.push((home, "<HOME>"));
    }
    entries
        .iter()
        .flat_map(|(path, token)| {
            spellings(path)
                .into_iter()
                .map(move |path| PathToken { path, token })
        })
        .collect()
}

/// Sanitizes one scenario's recordings. Stateful: a UUID maps to the same placeholder every time,
/// so a session id sent in argv and reported in stdout (and again in a resume turn) agree. Use one
/// per scenario, and feed it the first turn's argv before anything else so the session id is `…01`.
#[derive(Debug)]
pub struct Sanitizer {
    paths: Vec<PathToken>,
    uuids: HashMap<String, String>,
    redact_keys: &'static [&'static str],
    /// The host's login name as a whole word, replaced with [`USER_TOKEN`].
    login: Option<Regex>,
}

impl Sanitizer {
    #[must_use]
    pub fn new(mut paths: Vec<PathToken>) -> Self {
        // Root-like paths would match everything.
        paths.retain(|p| p.path.len() > 1);
        paths.sort_by_key(|a| std::cmp::Reverse(a.path.len()));
        Self {
            paths,
            uuids: HashMap::new(),
            redact_keys: REDACT_KEYS,
            login: LOGIN.clone(),
        }
    }

    /// Scrub these login names instead of this host's (for tests).
    #[must_use]
    pub fn with_login_names(mut self, names: &[String]) -> Self {
        self.login = login_pattern(names);
        self
    }

    /// Redact these JSON keys instead of Claude's [`REDACT_KEYS`]: a driver's own list, usually
    /// [`DEFAULT_REDACT_KEYS`] and what its CLI adds.
    #[must_use]
    pub fn with_redact_keys(mut self, keys: &'static [&'static str]) -> Self {
        self.redact_keys = keys;
        self
    }

    /// The paths this sanitizer tokenizes: what a leak check must not find.
    pub fn forbidden(&self) -> impl Iterator<Item = &str> {
        self.paths.iter().map(|p| p.path.as_str())
    }

    fn remap(&mut self, found: &str) -> String {
        if found.to_ascii_lowercase().starts_with(PLACEHOLDER_PREFIX) {
            return found.to_owned();
        }
        let next = self.uuids.len() + 1;
        self.uuids
            .entry(found.to_ascii_lowercase())
            .or_insert_with(|| format!("{PLACEHOLDER_PREFIX}{next:012x}"))
            .clone()
    }

    /// Free text: an argv element, a stderr chunk, a string inside a JSON line.
    pub fn text(&mut self, text: &str) -> String {
        let out = CLAUDE_TMP.replace_all(text, "<CLAUDE_TMP>");
        let out = CLAUDE_PROJECT.replace_all(&out, "<CLAUDE_PROJECT>");
        let out = PI_EXTENSION.replace_all(&out, "<OT_PI>");
        let out = CWD_ENCODED.replace_all(&out, "%3CCWD%3E");
        let mut out = CWD_ANY.replace_all(&out, "<CWD>").into_owned();
        for entry in &self.paths {
            out = out.replace(&entry.path, entry.token);
        }
        for pattern in TOKENS.iter() {
            out = pattern.replace_all(&out, REDACTED).into_owned();
        }
        let mut out = EMAIL.replace_all(&out, REDACTED_EMAIL).into_owned();
        if let Some(login) = &self.login {
            out = login.replace_all(&out, USER_TOKEN).into_owned();
        }
        // `replace_all` takes a closure over `&Captures`; collect first to keep `self` free.
        let found: Vec<(usize, usize, String)> = UUID
            .find_iter(&out)
            .map(|m| (m.start(), m.end(), self.remap(m.as_str())))
            .collect();
        let mut result = String::with_capacity(out.len());
        let mut at = 0;
        for (start, end, replacement) in found {
            result.push_str(&out[at..start]);
            result.push_str(&replacement);
            at = end;
        }
        result.push_str(&out[at..]);
        result
    }

    fn value(&mut self, value: Value) -> Value {
        match value {
            Value::String(s) => Value::String(self.text(&s)),
            Value::Array(items) => Value::Array(items.into_iter().map(|v| self.value(v)).collect()),
            Value::Object(map) => Value::Object(
                map.into_iter()
                    .map(|(key, v)| {
                        let v = if self.redact_keys.contains(&key.as_str()) {
                            Value::String(REDACTED.to_owned())
                        } else {
                            self.value(v)
                        };
                        (key, v)
                    })
                    .collect::<Map<_, _>>(),
            ),
            other => other,
        }
    }

    /// One stdout line: JSON gets its strings sanitized and its host-config keys redacted; anything
    /// else is treated as text.
    pub fn stdout_line(&mut self, line: &str) -> String {
        match serde_json::from_str::<Value>(line) {
            Ok(value) => self.value(value).to_string(),
            Err(_) => self.text(line),
        }
    }
}

/// Line indexes of each streamed text that arrives in fragments: Claude's `input_json_delta`
/// fragments of one content block, and agy's `text_delta`s of one `agent_response` step, in order.
/// A fragment boundary can fall anywhere, so a path in the tool input or the answer can be split
/// across lines and no per-line rule sees it whole.
fn input_fragment_groups(lines: &[String]) -> Vec<Vec<usize>> {
    let mut open: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    let mut open_steps: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    let mut done: Vec<Vec<usize>> = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["event"] == "step_update" {
            let step = &v["step_update"];
            if step["step_type"] == "agent_response"
                && step["text_delta"].is_string()
                && let Some(index) = step["step_index"].as_u64()
            {
                open_steps.entry(index).or_default().push(i);
                if step["state"] != "ACTIVE"
                    && let Some(group) = open_steps.remove(&index)
                {
                    done.push(group);
                }
            }
            continue;
        }
        if v["type"] != "stream_event" {
            continue;
        }
        let event = &v["event"];
        let index = event["index"].as_u64();
        match event["type"].as_str() {
            Some("content_block_delta") if event["delta"]["type"] == "input_json_delta" => {
                if let Some(index) = index {
                    open.entry(index).or_default().push(i);
                }
            }
            Some("content_block_stop") => {
                if let Some(group) = index.and_then(|index| open.remove(&index)) {
                    done.push(group);
                }
            }
            Some("message_start" | "message_stop") => {
                done.extend(std::mem::take(&mut open).into_values());
            }
            _ => {}
        }
    }
    done.extend(open.into_values());
    done.extend(open_steps.into_values());
    done
}

/// The JSON pointer to the streamed text of a fragment line, whichever CLI wrote it.
fn fragment_slot(value: &Value) -> &'static str {
    if value["event"] == "step_update" {
        "/step_update/text_delta"
    } else {
        "/event/delta/partial_json"
    }
}

fn fragment(line: &str) -> String {
    serde_json::from_str::<Value>(line)
        .ok()
        .and_then(|v| v.pointer(fragment_slot(&v))?.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Each tool call's input (or agy answer) as streamed, fragments joined: what a leak check must
/// also read.
#[must_use]
pub fn tool_inputs(lines: &[String]) -> Vec<String> {
    input_fragment_groups(lines)
        .iter()
        .map(|group| group.iter().map(|&i| fragment(&lines[i])).collect())
        .collect()
}

impl Sanitizer {
    /// A whole stdout stream: every line as [`Sanitizer::stdout_line`], then each tool input
    /// streamed in fragments is sanitized as one string. A group that changes puts the whole
    /// sanitized text in its first fragment and leaves the rest empty (the fragment count is kept;
    /// the joined input is what a reader reassembles). A group that is already clean is untouched.
    pub fn stdout_lines<S: AsRef<str>>(&mut self, lines: &[S]) -> Vec<String> {
        let mut out: Vec<String> = lines.iter().map(|l| self.stdout_line(l.as_ref())).collect();
        for group in input_fragment_groups(&out) {
            let joined: String = group.iter().map(|&i| fragment(&out[i])).collect();
            let clean = self.text(&joined);
            if clean == joined {
                continue;
            }
            for (n, &i) in group.iter().enumerate() {
                if let Ok(mut v) = serde_json::from_str::<Value>(&out[i])
                    && let Some(slot) = v.pointer_mut(fragment_slot(&v))
                {
                    *slot = Value::String(if n == 0 { clean.clone() } else { String::new() });
                    out[i] = v.to_string();
                }
            }
        }
        out
    }
}

/// Claude Code replays the host user's `SessionStart` plugin hooks on every headless turn. Those
/// `system` `hook_*` events describe the recording machine (its plugins, its `CLAUDE.md`), never
/// protocol, so they are left out (v1's `isClaudeHookEvent`).
#[must_use]
pub fn is_host_only_line(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| {
        v["type"] == "system"
            && v["subtype"]
                .as_str()
                .is_some_and(|s| s.starts_with("hook_"))
    })
}

/// Codex reports a problem in the host user's `~/.codex/config.toml` as an `item.completed` error
/// item on every turn, quoting that file's settings (its MCP servers among them). Host-only, like
/// Claude's hook events (v1's `isCodexHostConfigWarning`).
#[must_use]
pub fn is_codex_host_config_warning(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| {
        v["type"] == "item.completed"
            && v["item"]["type"] == "error"
            && v["item"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("config.toml"))
    })
}

/// What a sanitized recording still leaks: a forbidden literal, an email other than the
/// placeholder, or a token-shaped secret. Empty means clean.
#[must_use]
pub fn find_leaks<'a>(text: &str, forbidden: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    find_leaks_for(text, forbidden, LOGIN.as_ref())
}

/// [`find_leaks`] against an explicit login-name pattern ([`login_pattern`]) instead of this host's.
#[must_use]
pub fn find_leaks_for<'a>(
    text: &str,
    forbidden: impl IntoIterator<Item = &'a str>,
    login: Option<&Regex>,
) -> Vec<String> {
    let mut leaks = Vec::new();
    for value in forbidden {
        if value.len() > 1 && text.contains(value) {
            leaks.push(format!("forbidden value: {value}"));
        }
    }
    if let Some(login) = login {
        for name in login.find_iter(text) {
            leaks.push(format!("login name: {}", name.as_str()));
        }
    }
    for email in EMAIL.find_iter(text) {
        if email.as_str() != REDACTED_EMAIL {
            leaks.push(format!("email: {}", email.as_str()));
        }
    }
    for marker in ["/var/folders", "-var-folders-", "/Users/"] {
        if let Some(at) = text.find(marker) {
            // A little of what follows, to see which path it was.
            let around: String = text[at..].chars().take(90).collect();
            leaks.push(format!("host path: {marker} ({around})"));
        }
    }
    for pattern in TOKENS.iter() {
        for token in pattern.find_iter(text) {
            leaks.push(format!(
                "token: {}…",
                token.as_str().chars().take(12).collect::<String>()
            ));
        }
    }
    leaks
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/Users/alice";
    const CWD: &str = "/Users/alice/work/repo";

    fn sanitizer() -> Sanitizer {
        Sanitizer::new(vec![
            PathToken {
                path: HOME.into(),
                token: "<HOME>",
            },
            PathToken {
                path: CWD.into(),
                token: "<CWD>",
            },
        ])
    }

    #[test]
    fn the_url_encoded_cwd_is_tokenized() {
        let text = "sessions/%2Fprivate%2Fvar%2Ffolders%2Fab%2Fcd%2FT%2Fot-record-cwd-Xy12/s";
        assert_eq!(
            Sanitizer::new(Vec::new()).text(text),
            "sessions/%3CCWD%3E/s"
        );
    }

    #[test]
    fn the_longest_path_wins() {
        assert_eq!(
            sanitizer().text(&format!("{CWD}/src and {HOME}/.claude")),
            "<CWD>/src and <HOME>/.claude"
        );
    }

    #[test]
    fn a_root_path_is_ignored() {
        let mut s = Sanitizer::new(vec![PathToken {
            path: "/".into(),
            token: "<ROOT>",
        }]);
        assert_eq!(s.text("/usr/bin"), "/usr/bin");
    }

    #[test]
    fn emails_and_tokens_are_replaced() {
        let mut s = sanitizer();
        assert_eq!(
            s.text("owner: alice.b+ot@corp.io"),
            "owner: user@example.com"
        );
        let text =
            s.text("k=sk-ant-api03-abcdefghijkl h=Bearer abc.def ghp_abcdefghijklmnopqrstuv");
        assert_eq!(text, "k=<REDACTED> h=<REDACTED> <REDACTED>");
    }

    #[test]
    fn mcp_credentials_are_replaced() {
        let mut s = sanitizer();
        for secret in [
            "lin_api_abcdefghijklmnopqrstuvwx",
            "sntryu_abcdefghijklmnopqrstuvwx",
            "sk_live_abcdefghijklmnopqrstuvwx",
            "rk_test_abcdefghijklmnopqrstuvwx",
            "ntn_abcdefghijklmnopqrstuvwx",
            "ATATTabcdefghijklmnopqrstuvwx",
            "github_pat_abcdefghijklmnopqrstuvwx",
            "Sentry-Bearer abcdefghijkl",
            "Basic abcdefghijklY29ycC5pbzp0b2tlbg==",
        ] {
            // `Sentry-Bearer` keeps its `Sentry-`: the generic Bearer pattern takes the rest.
            let out = s.text(&format!("x {secret} y"));
            assert!(
                out.contains(REDACTED) && !out.contains("abcdefghijkl"),
                "{out}"
            );
        }
    }

    #[test]
    fn uuids_map_to_sequential_placeholders_by_first_appearance() {
        let mut s = sanitizer();
        let a = "3f2b8c1e-9a4d-4e6f-8b7a-1c2d3e4f5a6b";
        let b = "11111111-2222-4333-8444-555555555555";
        assert_eq!(s.text(a), SESSION_PLACEHOLDER);
        assert_eq!(
            s.text(&format!("{b} {a} {}", a.to_uppercase())),
            format!(
                "00000000-0000-4000-8000-000000000002 {SESSION_PLACEHOLDER} {SESSION_PLACEHOLDER}"
            )
        );
        assert_eq!(s.text(SESSION_PLACEHOLDER), SESSION_PLACEHOLDER);
    }

    #[test]
    fn host_config_keys_are_redacted_wherever_they_appear() {
        let line = format!(
            r#"{{"type":"system","subtype":"init","cwd":"{CWD}","tools":["Bash","Read"],"nested":{{"skills":[1],"keep":"{HOME}/x"}},"email":"a@b.co"}}"#
        );
        let out: Value = serde_json::from_str(&sanitizer().stdout_line(&line)).unwrap_or_default();
        assert_eq!(out["cwd"], "<CWD>");
        assert_eq!(out["tools"], REDACTED);
        assert_eq!(out["nested"]["skills"], REDACTED);
        assert_eq!(out["nested"]["keep"], "<HOME>/x");
        assert_eq!(out["email"], REDACTED);
    }

    #[test]
    fn a_non_json_line_is_sanitized_as_text() {
        assert_eq!(sanitizer().stdout_line(&format!("at {CWD}")), "at <CWD>");
    }

    fn delta(index: u64, fragment: &str) -> String {
        serde_json::json!({"type":"stream_event","session_id":"s","event":{
            "type":"content_block_delta","index":index,
            "delta":{"type":"input_json_delta","partial_json":fragment}}})
        .to_string()
    }

    fn stop(index: u64) -> String {
        serde_json::json!({"type":"stream_event","event":{"type":"content_block_stop","index":index}})
            .to_string()
    }

    #[test]
    fn a_path_split_across_input_fragments_is_sanitized() {
        let dir = "/private/var/folders/dq/t8fhq_8s0/T/ot-record-cwd-AbC123";
        let mut s = Sanitizer::new(vec![PathToken {
            path: "/private/var/folders/dq/t8fhq_8s0/T".into(),
            token: "<TMP>",
        }]);
        // Split inside "/private/var/folders", inside the random segment, and in the file name;
        // block 1 interleaves with block 0 and is clean.
        let lines = vec![
            delta(0, "{\"file_path\": \"/priv"),
            delta(1, "{\"command\": \"ls\"}"),
            delta(0, "ate/var/fol"),
            delta(0, "ders/dq/t8fhq_8s0/T/ot-record-c"),
            delta(0, "wd-AbC123/out.txt\", \"content\": \"hello\"}"),
            stop(1),
            stop(0),
        ];
        let out = s.stdout_lines(&lines);
        assert_eq!(out.len(), lines.len(), "fragment count is kept");
        assert_eq!(out[1], lines[1], "a clean group is untouched");
        let inputs = tool_inputs(&out);
        assert_eq!(inputs.len(), 2);
        let fixed = inputs
            .iter()
            .find(|i| i.contains("file_path"))
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            fixed,
            r#"{"file_path": "<CWD>/out.txt", "content": "hello"}"#
        );
        for line in &out {
            assert!(
                !line.contains("var/folders") && !line.contains("t8fhq") && !line.contains(dir)
            );
        }
        assert!(find_leaks(&inputs.join("\n"), [dir]).is_empty());
        // The unsanitized stream is a leak the check sees once reassembled.
        assert!(!find_leaks(&tool_inputs(&lines).join("\n"), [dir]).is_empty());
        // Idempotent.
        assert_eq!(Sanitizer::new(vec![]).stdout_lines(&out), out);
    }

    fn agy_delta(step: u64, state: &str, text: &str) -> String {
        serde_json::json!({
            "event": "step_update",
            "step_update": {"state": state, "step_index": step, "step_type": "agent_response", "text_delta": text}
        })
        .to_string()
    }

    #[test]
    fn a_path_split_across_agy_answer_deltas_is_sanitized() {
        let mut s = Sanitizer::new(vec![PathToken {
            path: "/private/var/folders/dq/t8fhq_8s0/T".into(),
            token: "<TMP>",
        }]);
        let lines = vec![
            agy_delta(1, "ACTIVE", "Wrote [out.txt](file:///priv"),
            agy_delta(1, "ACTIVE", "ate/var/folders/dq/t8f"),
            agy_delta(1, "ACTIVE", "hq_8s0/T/out.txt) ok"),
            agy_delta(1, "DONE", "\n"),
            agy_delta(2, "ACTIVE", "clean"),
        ];
        let out = s.stdout_lines(&lines);
        assert_eq!(out.len(), lines.len(), "fragment count is kept");
        let answers = tool_inputs(&out);
        assert_eq!(answers[0], "Wrote [out.txt](file://<TMP>/out.txt) ok\n");
        assert_eq!(out[4], lines[4], "a clean step is untouched");
        assert!(!out.join("\n").contains("var/folders"));
        assert!(!find_leaks(&tool_inputs(&lines).join("\n"), []).is_empty());
        assert!(find_leaks(&answers.join("\n"), []).is_empty());
        assert_eq!(Sanitizer::new(vec![]).stdout_lines(&out), out);
    }

    #[test]
    fn the_claude_scratch_folder_name_is_tokenized() {
        let text = "/private/tmp/claude-501/-private-var-folders-dq-t8fhq-8s0-T-ot-record-cwd-20Herd/00000000-0000-4000-8000-000000000001/scratchpad";
        assert_eq!(
            sanitizer().text(text),
            "<CLAUDE_TMP>/00000000-0000-4000-8000-000000000001/scratchpad"
        );
    }

    #[test]
    fn the_claude_project_folder_name_is_tokenized() {
        let text = "see <HOME>/.claude/projects/-var-folders-dq-t8fhq-8s0-abc-T-ot-record-cwd-GEBEfS/memory/";
        assert_eq!(
            sanitizer().text(text),
            "see <HOME>/.claude/projects/<CLAUDE_PROJECT>/memory/"
        );
    }

    #[test]
    fn hook_events_are_host_only() {
        assert!(is_host_only_line(
            r#"{"type":"system","subtype":"hook_started"}"#
        ));
        assert!(!is_host_only_line(r#"{"type":"system","subtype":"init"}"#));
        assert!(!is_host_only_line("not json"));
    }

    #[test]
    fn the_leak_check_finds_what_is_left() {
        let leaks = find_leaks(
            "path /Users/alice/x mail me@corp.io sk-ant-abcdefghijk user@example.com",
            [HOME],
        );
        assert_eq!(leaks.len(), 4, "{leaks:?}");
        assert!(find_leaks("clean <CWD> user@example.com", [HOME]).is_empty());
    }

    #[test]
    fn the_login_name_is_replaced_as_a_whole_word_and_checked() {
        let names = vec!["alice".to_owned()];
        let mut s = sanitizer().with_login_names(&names);
        let listing = "drwx------  3 alice  staff    96 Dec  1 02:43 .\n-rw-r--r--  1 alice  staff    80 Dec  1 02:43 notes.md\nalicex malice alice-b";
        assert_eq!(
            s.text(listing),
            "drwx------  3 <USER>  staff    96 Dec  1 02:43 .\n-rw-r--r--  1 <USER>  staff    80 Dec  1 02:43 notes.md\nalicex malice <USER>-b"
        );
        // The leak check refuses what still has it.
        let pattern = login_pattern(&names);
        let leaks = find_leaks_for(listing, [HOME], pattern.as_ref());
        assert_eq!(leaks.len(), 3, "{leaks:?}");
        assert!(leaks.iter().all(|l| l.starts_with("login name")));
        assert!(find_leaks_for(&s.text(listing), [HOME], pattern.as_ref()).is_empty());
        assert!(login_pattern(&[]).is_none());
        // Too generic to be a name.
        assert!(login_names().iter().all(|n| n.len() >= 3 && n != "root"));
    }

    #[test]
    fn host_paths_cover_the_cwd_and_its_private_spelling() {
        let paths = host_paths(Path::new("/private/var/folders/x/T/ot-cwd"));
        let spelled: Vec<&str> = paths.iter().map(|p| p.path.as_str()).collect();
        assert!(spelled.contains(&"/private/var/folders/x/T/ot-cwd"));
        assert!(spelled.contains(&"/var/folders/x/T/ot-cwd"));
    }

    const CODEX_HOME: &str = "/Users/alice/.codex";
    const GEMINI_HOME: &str = "/Users/alice/.gemini";

    fn codex_sanitizer() -> Sanitizer {
        Sanitizer::new(vec![
            PathToken {
                path: HOME.into(),
                token: "<HOME>",
            },
            PathToken {
                path: CODEX_HOME.into(),
                token: "<CODEX_HOME>",
            },
        ])
        .with_redact_keys(&["account", "account_id", "email"])
    }

    #[test]
    fn codex_home_thread_and_account_ids_are_scrubbed() {
        let mut s = codex_sanitizer();
        let thread = "019a5d3c-7e1b-7c4f-9a2d-3b8e6f1a0c55";
        let lines = [
            format!(r#"{{"type":"thread.started","thread_id":"{thread}"}}"#),
            format!(
                r#"{{"type":"item.completed","item":{{"type":"error","message":"bad {CODEX_HOME}/config.toml for owner@corp.io"}},"account_id":"acct_Abcdefghijklmnop12"}}"#
            ),
            r#"{"type":"x","note":"user-AbCdEfGhIjKlMnOpQrSt1234 and org-AbCdEfGhIjKlMnOpQrSt1234"}"#
                .to_owned(),
        ];
        let out = s.stdout_lines(&lines);
        assert_eq!(
            out[0],
            format!(r#"{{"thread_id":"{SESSION_PLACEHOLDER}","type":"thread.started"}}"#)
        );
        let second: Value = serde_json::from_str(&out[1]).unwrap_or_default();
        assert_eq!(second["account_id"], REDACTED);
        assert_eq!(
            second["item"]["message"],
            "bad <CODEX_HOME>/config.toml for user@example.com"
        );
        assert_eq!(out[2], r#"{"note":"<REDACTED> and <REDACTED>","type":"x"}"#);
        let all = out.join("\n");
        assert!(find_leaks(&all, s.forbidden()).is_empty(), "{all}");
        // The unsanitized stream is refused.
        let raw = lines.join("\n");
        let leaks = find_leaks(&raw, s.forbidden());
        assert!(leaks.iter().any(|l| l.contains(CODEX_HOME)), "{leaks:?}");
        assert!(leaks.iter().any(|l| l.starts_with("email")), "{leaks:?}");
        assert!(leaks.iter().any(|l| l.starts_with("token")), "{leaks:?}");
    }

    #[test]
    fn the_gemini_home_conversation_and_google_email_are_scrubbed() {
        let mut s = Sanitizer::new(vec![
            PathToken {
                path: HOME.into(),
                token: "<HOME>",
            },
            PathToken {
                path: GEMINI_HOME.into(),
                token: "<GEMINI_HOME>",
            },
        ])
        .with_redact_keys(DEFAULT_REDACT_KEYS);
        let conversation = "5b0c1d2e-3f40-4152-8364-758697a8b9c0";
        let line = format!(
            r#"{{"event":"init","conversation_id":"{conversation}","init":{{"cwd":"{GEMINI_HOME}/antigravity/scratch","user":"jane.doe@gmail.com","email":"jane.doe@gmail.com","key":"AIzaSyA-bcdefghijklmnopqrstuvwxyz012345","tools":["run_command"]}}}}"#
        );
        let out = s.stdout_line(&line);
        let value: Value = serde_json::from_str(&out).unwrap_or_default();
        assert_eq!(value["conversation_id"], SESSION_PLACEHOLDER);
        assert_eq!(value["init"]["cwd"], "<GEMINI_HOME>/antigravity/scratch");
        assert_eq!(value["init"]["user"], REDACTED_EMAIL);
        assert_eq!(value["init"]["email"], REDACTED);
        assert_eq!(value["init"]["key"], REDACTED);
        assert_eq!(
            value["init"]["tools"],
            serde_json::json!(["run_command"]),
            "agy's tool list is protocol, kept"
        );
        assert!(find_leaks(&out, s.forbidden()).is_empty(), "{out}");
        let leaks = find_leaks(&line, s.forbidden());
        assert!(leaks.iter().any(|l| l.contains(GEMINI_HOME)), "{leaks:?}");
        assert!(leaks.iter().any(|l| l.contains("jane.doe@gmail.com")));
    }

    #[test]
    fn a_codex_config_warning_is_host_only() {
        assert!(is_codex_host_config_warning(
            r#"{"type":"item.completed","item":{"type":"error","message":"Error loading config.toml: x"}}"#
        ));
        assert!(!is_codex_host_config_warning(
            r#"{"type":"item.completed","item":{"type":"error","message":"rate limited"}}"#
        ));
        assert!(!is_codex_host_config_warning(r#"{"type":"turn.started"}"#));
    }
}
