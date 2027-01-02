//! Importing the MCP servers a repository configures for itself (OT plan 01a23052).
//!
//! Runs pass `--strict-mcp-config`, so a repository's own `.mcp.json` no longer loads silently.
//! [`parse_mcp_file`] reads one of the files a repository may carry and turns each server in it
//! into an [`McpImportCandidate`] the user can pick: the server as it would be stored, with every
//! literal that looks like a secret replaced by a [`McpValue::Secret`] marker and its masked hint.
//! The values themselves are kept apart, on [`McpParsedServer::secrets`], which is never
//! serialized: the daemon moves them into its secret store and nothing else sees them.
//!
//! `${VAR}` references are kept as they are, as plain values: they name a variable of the agent's
//! environment, not a secret. Cursor's and VS Code's `${env:VAR}` is rewritten to `${VAR}`, the
//! form Claude Code expands. VS Code's `${input:id}` prompts cannot be answered by a headless run,
//! so such a field becomes an empty secret the user saves after the import.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::jsonc::strip_jsonc;
use crate::mcp::{MCP_NAME_MAX, McpField, McpName, McpTransport, McpValue};
use crate::secret_reference::{check_reference, credential_hint};

/// A file a repository may configure MCP servers in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpImportSource {
    /// Claude Code's project file, `.mcp.json`.
    ClaudeCode,
    /// Cursor's project file, `.cursor/mcp.json`.
    Cursor,
    /// VS Code's workspace file, `.vscode/mcp.json`.
    VsCode,
}

impl McpImportSource {
    /// Every source, in the order a scan reads them.
    pub const ALL: [Self; 3] = [Self::ClaudeCode, Self::Cursor, Self::VsCode];

    /// The file's path relative to the checkout's root.
    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::ClaudeCode => ".mcp.json",
            Self::Cursor => ".cursor/mcp.json",
            Self::VsCode => ".vscode/mcp.json",
        }
    }

    /// The top-level key holding the servers.
    const fn servers_key(self) -> &'static str {
        match self {
            Self::ClaudeCode | Self::Cursor => "mcpServers",
            Self::VsCode => "servers",
        }
    }

    /// The source whose path is `path`.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|source| source.path() == path)
    }
}

impl fmt::Display for McpImportSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.path())
    }
}

/// What a field's value was found to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum McpImportValueKind {
    /// Kept as it is.
    Plain,
    /// Holds a `${VAR}` reference, kept as it is and expanded from the agent's environment.
    EnvRef,
    /// A literal that looks like a secret: it is moved into the secret store on import.
    Secret,
    /// A VS Code `${input:…}` prompt: imported as an empty secret the user must save.
    Input,
}

/// One env var or header of a candidate, and what its value was found to be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportField {
    pub field: McpField,
    pub kind: McpImportValueKind,
}

/// A server found in a repository's file, as it would be imported. Nothing here holds a secret's
/// value: a detected secret is a [`McpValue::Secret`] whose hint is the masked value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportCandidate {
    pub source: McpImportSource,
    /// The server's key in the file.
    pub key: String,
    /// The name it is imported under unless the user picks another: the key as a slug.
    pub name: McpName,
    pub transport: McpTransport,
    /// Every env var or header, and what its value is.
    pub fields: Vec<McpImportField>,
    /// What the import changes about the server (an SSE server imported as streamable HTTP, an
    /// `envFile` left behind).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

impl McpImportCandidate {
    /// How many fields hold a literal secret.
    #[must_use]
    pub fn secret_count(&self) -> usize {
        self.fields
            .iter()
            .filter(|field| field.kind == McpImportValueKind::Secret)
            .count()
    }
}

/// A candidate and the literal secret values it carries, to be moved into the secret store.
/// Deliberately not serializable, and its `Debug` prints only the fields' names.
#[derive(Clone, PartialEq, Eq)]
pub struct McpParsedServer {
    pub candidate: McpImportCandidate,
    /// Each secret field's value, without the prefix its marker carries.
    pub secrets: Vec<(McpField, String)>,
}

impl fmt::Debug for McpParsedServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let fields: Vec<String> = self
            .secrets
            .iter()
            .map(|(field, _)| field.to_string())
            .collect();
        f.debug_struct("McpParsedServer")
            .field("candidate", &self.candidate)
            .field("secrets", &fields)
            .finish()
    }
}

/// A server in the file that cannot be imported, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpImportProblem {
    pub key: String,
    pub reason: String,
}

/// Everything one file holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpParsedFile {
    pub servers: Vec<McpParsedServer>,
    pub problems: Vec<McpImportProblem>,
}

/// Why a whole file could not be read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum McpImportError {
    #[error("{file} is not valid JSON: {message}")]
    Json {
        file: McpImportSource,
        message: String,
    },
    #[error("{file}: `{key}` is not an object of servers")]
    Shape {
        file: McpImportSource,
        key: &'static str,
    },
}

/// Parse one MCP config file. An empty file (or one with no servers key) has no servers; a file
/// that is not JSON, or whose servers key is not an object, is an error. A server that cannot be
/// imported is a [`McpImportProblem`], and the others are still returned. VS Code's file may carry
/// comments and trailing commas, so they are accepted in every source.
///
/// # Errors
/// [`McpImportError`] when the file as a whole cannot be read.
pub fn parse_mcp_file(
    source: McpImportSource,
    text: &str,
) -> Result<McpParsedFile, McpImportError> {
    let cleaned = strip_jsonc(text);
    if cleaned.trim().is_empty() {
        return Ok(McpParsedFile::default());
    }
    let root: Value = serde_json::from_str(&cleaned).map_err(|err| McpImportError::Json {
        file: source,
        message: err.to_string(),
    })?;
    let Value::Object(root) = root else {
        return Err(McpImportError::Shape {
            file: source,
            key: source.servers_key(),
        });
    };
    let servers = match root.get(source.servers_key()) {
        None | Some(Value::Null) => return Ok(McpParsedFile::default()),
        Some(Value::Object(servers)) => servers,
        Some(_) => {
            return Err(McpImportError::Shape {
                file: source,
                key: source.servers_key(),
            });
        }
    };
    let mut parsed = McpParsedFile::default();
    for (key, entry) in servers {
        match parse_server(source, key, entry) {
            Ok(Some(server)) => parsed.servers.push(server),
            Ok(None) => {}
            Err(reason) => parsed.problems.push(McpImportProblem {
                key: key.clone(),
                reason,
            }),
        }
    }
    Ok(parsed)
}

/// One server entry; `Ok(None)` for one the file turns off.
fn parse_server(
    source: McpImportSource,
    key: &str,
    entry: &Value,
) -> Result<Option<McpParsedServer>, String> {
    let Value::Object(entry) = entry else {
        return Err("the entry is not an object".to_owned());
    };
    if entry.get("disabled").and_then(Value::as_bool) == Some(true) {
        return Ok(None);
    }
    let kind = entry.get("type").and_then(Value::as_str);
    let mut warnings = Vec::new();
    if entry.contains_key("envFile") {
        warnings.push(
            "its `envFile` is not imported: add those variables as env vars after importing"
                .to_owned(),
        );
    }
    let mut fields = Vec::new();
    let mut secrets = Vec::new();
    let transport = match (kind, entry.get("url"), entry.get("command")) {
        (Some("stdio") | None, _, Some(command)) => {
            let command = string(command).ok_or("`command` is not a string")?;
            if command.trim().is_empty() {
                return Err("`command` is empty".to_owned());
            }
            let args = match entry.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(args)) => args
                    .iter()
                    .map(|arg| scalar(arg).map(|arg| env_syntax(&arg)))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("an argument in `args` is not a string")?,
                Some(_) => return Err("`args` is not a list".to_owned()),
            };
            if args.iter().any(|arg| looks_like_token(arg)) {
                return Err(
                    "an argument looks like a secret: move it into `env` (or a `${VAR}` \
                            reference) and scan again"
                        .to_owned(),
                );
            }
            let env = values(entry.get("env"), "env", |name| {
                McpField::Env(name.to_owned())
            })?;
            let env = classify_all(env, &mut fields, &mut secrets);
            McpTransport::Stdio {
                command: env_syntax(&command),
                args,
                env,
            }
        }
        (Some("http" | "sse" | "streamable-http") | None, Some(url), _) => {
            if kind == Some("sse") {
                warnings.push(
                    "it is an SSE server, imported as streamable HTTP: check that its URL \
                     answers that"
                        .to_owned(),
                );
            }
            let url = string(url).ok_or("`url` is not a string")?;
            let headers = values(entry.get("headers"), "headers", |name| {
                McpField::Header(name.to_owned())
            })?;
            let headers = classify_all(headers, &mut fields, &mut secrets);
            McpTransport::Http {
                url: env_syntax(&url),
                headers,
            }
        }
        (Some(other), _, _) if !matches!(other, "stdio" | "http" | "sse" | "streamable-http") => {
            return Err(format!("its type `{other}` is not one apex runs"));
        }
        _ => return Err("it has neither a `command` nor a `url`".to_owned()),
    };
    transport.check().map_err(|err| err.to_string())?;
    Ok(Some(McpParsedServer {
        candidate: McpImportCandidate {
            source,
            key: key.to_owned(),
            name: slug_name(key),
            transport,
            fields,
            warnings,
        },
        secrets,
    }))
}

/// The string values of an `env` or `headers` object, by field.
fn values(
    value: Option<&Value>,
    what: &str,
    field: impl Fn(&str) -> McpField,
) -> Result<Vec<(McpField, String)>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Object(map)) => map
            .iter()
            .map(|(name, value)| {
                scalar(value)
                    .map(|value| (field(name), value))
                    .ok_or_else(|| format!("`{what}.{name}` is not a string"))
            })
            .collect(),
        Some(_) => Err(format!("`{what}` is not an object")),
    }
}

fn classify_all(
    values: Vec<(McpField, String)>,
    fields: &mut Vec<McpImportField>,
    secrets: &mut Vec<(McpField, String)>,
) -> BTreeMap<String, McpValue> {
    values
        .into_iter()
        .map(|(field, raw)| {
            let name = match &field {
                McpField::Env(name) | McpField::Header(name) => name.clone(),
            };
            let (kind, value, secret) = classify_value(&field, &raw);
            fields.push(McpImportField {
                field: field.clone(),
                kind,
            });
            if let Some(secret) = secret {
                secrets.push((field, secret));
            }
            (name, value)
        })
        .collect()
}

/// What to store for one field, and the secret to move into the secret store, if any.
#[must_use]
pub fn classify_value(
    field: &McpField,
    raw: &str,
) -> (McpImportValueKind, McpValue, Option<String>) {
    if raw.contains("${input:") {
        let prefix = auth_prefix(raw).map(|(prefix, _)| prefix);
        return (
            McpImportValueKind::Input,
            McpValue::secret(prefix.as_deref()),
            None,
        );
    }
    let value = env_syntax(raw);
    if has_env_ref(&value) {
        return (McpImportValueKind::EnvRef, McpValue::plain(value), None);
    }
    let name = match field {
        McpField::Env(name) | McpField::Header(name) => name,
    };
    let (prefix, secret) = match auth_prefix(&value) {
        Some((prefix, rest)) => (Some(prefix), rest),
        None => (None, value.clone()),
    };
    let secretish = !secret.trim().is_empty()
        && (secret_name(name)
            || looks_like_token(&secret)
            || has_url_password(&secret)
            || check_reference(&secret).is_ok());
    if secretish {
        let hint = credential_hint(&secret);
        (
            McpImportValueKind::Secret,
            McpValue::Secret {
                prefix,
                hint: Some(hint),
            },
            Some(secret),
        )
    } else {
        (McpImportValueKind::Plain, McpValue::plain(value), None)
    }
}

/// A key whose value is a credential by its name.
fn secret_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper == "AUTHORIZATION"
        || [
            "TOKEN",
            "KEY",
            "SECRET",
            "PASSWORD",
            "PASSWD",
            "CREDENTIAL",
            "COOKIE",
        ]
        .iter()
        .any(|part| upper.contains(part))
}

/// A header value's auth scheme, split from its credential: `Bearer abc` → (`Bearer `, `abc`).
fn auth_prefix(value: &str) -> Option<(String, String)> {
    ["Bearer ", "Basic ", "Sentry-Bearer ", "Token "]
        .iter()
        .find_map(|scheme| {
            value
                .strip_prefix(scheme)
                .filter(|rest| !rest.trim().is_empty())
                .map(|rest| ((*scheme).to_owned(), rest.to_owned()))
        })
}

/// Token shapes the recording sanitizer (`ot-agents`' `record::sanitize`) knows, by prefix and
/// length, so `ot-domain` needs no regex: Anthropic, OpenAI, GitHub, Google, Linear, Sentry,
/// Stripe, Notion, Atlassian and Slack credentials, and JWTs.
#[must_use]
pub fn looks_like_token(value: &str) -> bool {
    let token_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '=');
    let prefixed = |prefix: &str, min: usize| {
        value
            .split(|c: char| !token_char(c) && c != '/')
            .any(|word| {
                word.strip_prefix(prefix)
                    .is_some_and(|rest| rest.len() >= min && rest.chars().all(token_char))
            })
    };
    const PREFIXES: &[(&str, usize)] = &[
        ("sk-ant-", 8),
        ("sk-", 20),
        ("ghp_", 20),
        ("gho_", 20),
        ("ghu_", 20),
        ("ghs_", 20),
        ("ghr_", 20),
        ("github_pat_", 20),
        ("AIza", 30),
        ("ya29.", 20),
        ("lin_api_", 16),
        ("lin_oauth_", 16),
        ("sntrys_", 16),
        ("sntryu_", 16),
        ("sk_live_", 16),
        ("sk_test_", 16),
        ("rk_live_", 16),
        ("rk_test_", 16),
        ("ntn_", 16),
        ("ATATT", 16),
        ("xoxb-", 16),
        ("xoxp-", 16),
    ];
    PREFIXES.iter().any(|(prefix, min)| prefixed(prefix, *min))
        || value.split_whitespace().any(|word| {
            let parts: Vec<&str> = word.split('.').collect();
            word.starts_with("eyJ")
                && parts.len() == 3
                && parts.iter().all(|part| {
                    part.len() >= 8
                        && part
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                })
        })
}

/// A URL carrying a password (`postgresql://user:pass@host/db`).
fn has_url_password(value: &str) -> bool {
    value.split_once("://").is_some_and(|(_, rest)| {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        authority.rsplit_once('@').is_some_and(|(userinfo, _)| {
            userinfo.split_once(':').is_some_and(|(_, p)| !p.is_empty())
        })
    })
}

/// Whether a value holds a `${VAR}` (or `${VAR:-default}`) reference.
#[must_use]
pub fn has_env_ref(value: &str) -> bool {
    !env_refs(value).is_empty()
}

/// The variable names a value references as `${VAR}` or `${VAR:-default}`.
#[must_use]
pub fn env_refs(value: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for (name, _) in env_refs_with_defaults(value) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Every `${VAR}` reference in order, with whether it has a `:-default`.
fn env_refs_with_defaults(value: &str) -> Vec<(String, bool)> {
    let mut refs = Vec::new();
    let scanned: Result<String, std::convert::Infallible> =
        rewrite_env_refs(value, |name, default| {
            refs.push((name.to_owned(), default.is_some()));
            Ok(String::new())
        });
    drop(scanned);
    refs
}

/// `value` with each `${NAME}` or `${NAME:-default}` replaced by what `replace(NAME, default)`
/// returns (OT plan 01a23a7f). Text that is not a valid reference (`${1}`, an unclosed `${`) is
/// kept as it is.
///
/// # Errors
/// The first error `replace` returns.
pub fn rewrite_env_refs<E>(
    value: &str,
    mut replace: impl FnMut(&str, Option<&str>) -> Result<String, E>,
) -> Result<String, E> {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        let inner = &after[..end];
        let (name, default) = match inner.split_once(":-") {
            Some((name, default)) => (name, Some(default)),
            None => (inner, None),
        };
        let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        out.push_str(&rest[..start]);
        if valid {
            out.push_str(&replace(name, default)?);
        } else {
            out.push_str(&rest[start..start + 2 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// `${env:VAR}` (Cursor, VS Code) as `${VAR}` (Claude Code).
fn env_syntax(value: &str) -> String {
    value.replace("${env:", "${")
}

fn string(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

/// A string, or a number or boolean written as one.
fn scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A server key as an instance name: lower case, anything else as single hyphens, starting with a
/// letter, at most [`MCP_NAME_MAX`] long.
#[must_use]
pub fn slug_name(key: &str) -> McpName {
    let mut slug = String::new();
    for c in key.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-').to_owned();
    if slug.is_empty() {
        return fallback_name();
    }
    let mut slug = slug;
    if !slug.starts_with(|c: char| c.is_ascii_lowercase()) {
        slug.insert_str(0, "mcp-");
    }
    slug.truncate(MCP_NAME_MAX);
    let slug = slug.trim_end_matches('-');
    slug.parse().unwrap_or_else(|_| fallback_name())
}

#[allow(clippy::expect_used)] // a literal slug, checked by the tests
fn fallback_name() -> McpName {
    "server".parse().expect("a valid literal name")
}

/// The first of `name`, `name-2`, `name-3`… that `taken` does not hold.
#[must_use]
pub fn unique_name(name: &McpName, taken: impl Fn(&McpName) -> bool) -> McpName {
    if !taken(name) {
        return name.clone();
    }
    (2..)
        .find_map(|n| {
            let suffix = format!("-{n}");
            let mut base = name.as_str().to_owned();
            base.truncate(MCP_NAME_MAX - suffix.len());
            let candidate: McpName = format!("{}{suffix}", base.trim_end_matches('-'))
                .parse()
                .ok()?;
            (!taken(&candidate)).then_some(candidate)
        })
        .unwrap_or_else(|| name.clone())
}

/// Whether two transports run the same server: the same command and arguments, or the same URL.
#[must_use]
pub fn same_server(a: &McpTransport, b: &McpTransport) -> bool {
    match (a, b) {
        (
            McpTransport::Stdio {
                command: ca,
                args: aa,
                ..
            },
            McpTransport::Stdio {
                command: cb,
                args: ab,
                ..
            },
        ) => ca == cb && aa == ab,
        (McpTransport::Http { url: ua, .. }, McpTransport::Http { url: ub, .. }) => {
            ua.trim_end_matches('/') == ub.trim_end_matches('/')
        }
        _ => false,
    }
}

/// The same server found in one or more config files: one import candidate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpImportGroup {
    /// The first member in [`McpImportSource::ALL`] order: its key, name and values stand for all.
    pub server: McpParsedServer,
    /// Every `(file, key)` the server was found under, in `ALL` order.
    pub members: Vec<(McpImportSource, String)>,
}

impl McpImportGroup {
    /// The files the server was found in, in `ALL` order, each once.
    #[must_use]
    pub fn sources(&self) -> Vec<McpImportSource> {
        let mut sources: Vec<McpImportSource> = self.members.iter().map(|(s, _)| *s).collect();
        sources.dedup();
        sources
    }

    /// Whether `key` in `source` is one of the members.
    #[must_use]
    pub fn has(&self, source: McpImportSource, key: &str) -> bool {
        self.members.iter().any(|(s, k)| *s == source && k == key)
    }
}

fn settled(transport: &McpTransport) -> (&BTreeMap<String, McpValue>, bool) {
    match transport {
        McpTransport::Stdio { env, .. } => (env, false),
        McpTransport::Http { headers, .. } => (headers, true),
    }
}

fn sorted_secrets(server: &McpParsedServer) -> Vec<&(McpField, String)> {
    let mut secrets: Vec<_> = server.secrets.iter().collect();
    secrets.sort();
    secrets
}

/// Whether two parsed servers are one: they run the same server ([`same_server`]) and their
/// settled fields (env, headers, secret values) are equal.
fn same_settled(a: &McpParsedServer, b: &McpParsedServer) -> bool {
    same_server(&a.candidate.transport, &b.candidate.transport)
        && settled(&a.candidate.transport) == settled(&b.candidate.transport)
        && sorted_secrets(a) == sorted_secrets(b)
}

/// Group the servers of every file: the same server in several files is one group. A server that
/// shares a transport but differs in env, headers or secrets stays a group of its own. Groups come
/// out in `ALL` order of their first member, then the file's order.
#[must_use]
pub fn group_mcp_servers(servers: Vec<McpParsedServer>) -> Vec<McpImportGroup> {
    let mut servers = servers;
    servers.sort_by_key(|server| server.candidate.source);
    let mut groups: Vec<McpImportGroup> = Vec::new();
    for server in servers {
        let member = (server.candidate.source, server.candidate.key.clone());
        match groups
            .iter_mut()
            .find(|group| same_settled(&group.server, &server))
        {
            Some(group) => group.members.push(member),
            None => groups.push(McpImportGroup {
                server,
                members: vec![member],
            }),
        }
    }
    groups
}

/// Every `${VAR}` a transport references, sorted and unique: what a run must pass through to the
/// agent for the server to work.
#[must_use]
pub fn transport_env_refs(transport: &McpTransport) -> Vec<String> {
    let mut names: Vec<String> = transport_texts(transport)
        .into_iter()
        .flat_map(env_refs)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// The `${VAR}`s a transport references at least once without a `:-default`, sorted and unique:
/// a run without them set cannot start the server.
#[must_use]
pub fn transport_required_env(transport: &McpTransport) -> Vec<String> {
    let mut names: Vec<String> = transport_texts(transport)
        .into_iter()
        .flat_map(env_refs_with_defaults)
        .filter(|(_, default)| !default)
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// `transport` with every text that may hold a `${VAR}` (the command, arguments, URL and plain
/// env and header values; never a secret marker) passed through `rewrite`. Env values go first,
/// so `rewrite` sees them before the command and arguments that may refer to them.
///
/// # Errors
/// The first error `rewrite` returns.
pub fn map_transport_texts<E>(
    transport: &McpTransport,
    mut rewrite: impl FnMut(TransportText<'_>) -> Result<String, E>,
) -> Result<McpTransport, E> {
    let plain_map = |map: &BTreeMap<String, McpValue>,
                     rewrite: &mut dyn FnMut(TransportText<'_>) -> Result<String, E>|
     -> Result<BTreeMap<String, McpValue>, E> {
        map.iter()
            .map(|(key, value)| {
                let value = match value {
                    McpValue::Plain { value } => McpValue::Plain {
                        value: rewrite(TransportText::Value { key, text: value })?,
                    },
                    secret @ McpValue::Secret { .. } => secret.clone(),
                };
                Ok((key.clone(), value))
            })
            .collect()
    };
    Ok(match transport {
        McpTransport::Stdio { command, args, env } => {
            let env = plain_map(env, &mut rewrite)?;
            McpTransport::Stdio {
                command: rewrite(TransportText::Other(command))?,
                args: args
                    .iter()
                    .map(|arg| rewrite(TransportText::Other(arg)))
                    .collect::<Result<_, _>>()?,
                env,
            }
        }
        McpTransport::Http { url, headers } => McpTransport::Http {
            url: rewrite(TransportText::Other(url))?,
            headers: plain_map(headers, &mut rewrite)?,
        },
    })
}

/// A text [`map_transport_texts`] hands its callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportText<'a> {
    /// A plain env var's or header's value, under its key.
    Value { key: &'a str, text: &'a str },
    /// The command, an argument or the URL.
    Other(&'a str),
}

impl<'a> TransportText<'a> {
    /// The text itself.
    #[must_use]
    pub const fn text(self) -> &'a str {
        match self {
            Self::Value { text, .. } | Self::Other(text) => text,
        }
    }
}

fn transport_texts(transport: &McpTransport) -> Vec<&str> {
    let mut texts: Vec<&str> = Vec::new();
    match transport {
        McpTransport::Stdio { command, args, env } => {
            texts.push(command);
            texts.extend(args.iter().map(String::as_str));
            texts.extend(env.values().filter_map(plain_text));
        }
        McpTransport::Http { url, headers } => {
            texts.push(url);
            texts.extend(headers.values().filter_map(plain_text));
        }
    }
    texts
}

fn plain_text(value: &McpValue) -> Option<&str> {
    match value {
        McpValue::Plain { value } => Some(value),
        McpValue::Secret { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123";

    fn parse(source: McpImportSource, text: &str) -> McpParsedFile {
        match parse_mcp_file(source, text) {
            Ok(parsed) => parsed,
            Err(err) => panic!("{err}"),
        }
    }

    fn server<'a>(parsed: &'a McpParsedFile, key: &str) -> &'a McpParsedServer {
        match parsed.servers.iter().find(|s| s.candidate.key == key) {
            Some(server) => server,
            None => panic!("no server {key}"),
        }
    }

    fn kind(server: &McpParsedServer, field: &McpField) -> Option<McpImportValueKind> {
        server
            .candidate
            .fields
            .iter()
            .find(|f| &f.field == field)
            .map(|f| f.kind)
    }

    #[test]
    fn claude_code_files_give_stdio_and_http_candidates() {
        let text = format!(
            r#"{{
              "mcpServers": {{
                "GitHub Tools": {{
                  "command": "npx",
                  "args": ["-y", "@modelcontextprotocol/server-github"],
                  "env": {{ "GITHUB_PERSONAL_ACCESS_TOKEN": "{TOKEN}", "LOG_LEVEL": "debug" }}
                }},
                "linear": {{
                  "type": "http",
                  "url": "https://mcp.linear.app/mcp",
                  "headers": {{ "Authorization": "Bearer ${{LINEAR_TOKEN}}" }}
                }},
                "old": {{ "type": "sse", "url": "https://x.example/sse" }}
              }}
            }}"#
        );
        let parsed = parse(McpImportSource::ClaudeCode, &text);
        assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
        assert_eq!(parsed.servers.len(), 3);

        let github = server(&parsed, "GitHub Tools");
        assert_eq!(github.candidate.name.as_str(), "github-tools");
        let token = McpField::Env("GITHUB_PERSONAL_ACCESS_TOKEN".to_owned());
        assert_eq!(kind(github, &token), Some(McpImportValueKind::Secret));
        assert_eq!(
            kind(github, &McpField::Env("LOG_LEVEL".to_owned())),
            Some(McpImportValueKind::Plain)
        );
        assert_eq!(github.secrets, vec![(token, TOKEN.to_owned())]);
        assert_eq!(github.candidate.secret_count(), 1);

        let linear = server(&parsed, "linear");
        let auth = McpField::Header("Authorization".to_owned());
        assert_eq!(kind(linear, &auth), Some(McpImportValueKind::EnvRef));
        assert!(linear.secrets.is_empty());
        assert_eq!(
            transport_env_refs(&linear.candidate.transport),
            ["LINEAR_TOKEN"]
        );

        let old = server(&parsed, "old");
        assert!(matches!(old.candidate.transport, McpTransport::Http { .. }));
        assert_eq!(old.candidate.warnings.len(), 1);
    }

    #[test]
    fn no_secret_value_survives_serialization() -> Result<(), serde_json::Error> {
        let text = format!(
            r#"{{"mcpServers": {{
                "a": {{"command": "run", "env": {{"API_KEY": "plainlooking-but-named-key"}}}},
                "b": {{"url": "https://x.example/mcp", "headers": {{"Authorization": "Bearer {TOKEN}"}}}}
            }}}}"#
        );
        let parsed = parse(McpImportSource::ClaudeCode, &text);
        for server in &parsed.servers {
            let json = serde_json::to_string(&server.candidate)?;
            for (_, value) in &server.secrets {
                assert!(!json.contains(value.as_str()), "{json}");
            }
            assert!(!format!("{server:?}").contains("plainlooking"));
        }
        let b = server(&parsed, "b");
        let McpTransport::Http { headers, .. } = &b.candidate.transport else {
            panic!("http");
        };
        assert_eq!(
            headers.get("Authorization"),
            Some(&McpValue::Secret {
                prefix: Some("Bearer ".to_owned()),
                hint: Some(credential_hint(TOKEN)),
            })
        );
        assert_eq!(
            b.secrets,
            vec![(
                McpField::Header("Authorization".to_owned()),
                TOKEN.to_owned()
            )]
        );
        Ok(())
    }

    #[test]
    fn cursor_files_rewrite_env_references() {
        let text = r#"{"mcpServers": {"pg": {
            "command": "uvx", "args": ["postgres-mcp"],
            "env": {"DATABASE_URI": "${env:DATABASE_URI}", "PASSWORD": ""}
        }}}"#;
        let parsed = parse(McpImportSource::Cursor, text);
        let pg = server(&parsed, "pg");
        let McpTransport::Stdio { env, .. } = &pg.candidate.transport else {
            panic!("stdio");
        };
        assert_eq!(
            env.get("DATABASE_URI"),
            Some(&McpValue::plain("${DATABASE_URI}"))
        );
        // An empty value under a secret-sounding name is nothing to move.
        assert_eq!(env.get("PASSWORD"), Some(&McpValue::plain("")));
        assert!(pg.secrets.is_empty());
    }

    #[test]
    fn vscode_files_take_comments_and_mark_inputs() {
        let text = r#"{
          // VS Code writes JSONC
          "inputs": [{"type": "promptString", "id": "token", "password": true}],
          "servers": {
            "remote": {
              "type": "http",
              "url": "https://api.example.com/mcp", /* trailing comma next */
              "headers": {"Authorization": "Bearer ${input:token}",},
            },
            "local": {"type": "stdio", "command": "node", "args": ["server.js"], "envFile": ".env"},
          },
        }"#;
        let parsed = parse(McpImportSource::VsCode, text);
        assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
        let remote = server(&parsed, "remote");
        let auth = McpField::Header("Authorization".to_owned());
        assert_eq!(kind(remote, &auth), Some(McpImportValueKind::Input));
        let McpTransport::Http { headers, .. } = &remote.candidate.transport else {
            panic!("http");
        };
        assert_eq!(
            headers.get("Authorization"),
            Some(&McpValue::secret(Some("Bearer ")))
        );
        assert!(remote.secrets.is_empty());
        assert_eq!(server(&parsed, "local").candidate.warnings.len(), 1);
        // A VS Code file's servers are under `servers`, not `mcpServers`.
        assert!(parse(McpImportSource::ClaudeCode, text).servers.is_empty());
    }

    #[test]
    fn empty_and_malformed_files() {
        for empty in ["", "  \n", "{}", r#"{"mcpServers": null}"#, "// nothing\n"] {
            let parsed = parse(McpImportSource::ClaudeCode, empty);
            assert!(
                parsed.servers.is_empty() && parsed.problems.is_empty(),
                "{empty:?}"
            );
        }
        for bad in [
            "{",
            "not json",
            r#"{"mcpServers": [1]}"#,
            "[]",
            r#"{"a": "}"#,
        ] {
            assert!(
                parse_mcp_file(McpImportSource::ClaudeCode, bad).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_bad_entry_is_a_problem_not_a_failure() {
        let text = format!(
            r#"{{"mcpServers": {{
                "ok": {{"command": "run"}},
                "none": {{"args": []}},
                "num": 3,
                "ws": {{"type": "websocket", "url": "wss://x"}},
                "badurl": {{"url": "ftp://x"}},
                "argsecret": {{"command": "run", "args": ["--token", "{TOKEN}"]}},
                "off": {{"command": "run", "disabled": true}}
            }}}}"#
        );
        let parsed = parse(McpImportSource::ClaudeCode, &text);
        assert_eq!(parsed.servers.len(), 1);
        let mut keys: Vec<&str> = parsed.problems.iter().map(|p| p.key.as_str()).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["argsecret", "badurl", "none", "num", "ws"]);
        let argsecret = parsed.problems.iter().find(|p| p.key == "argsecret");
        assert!(argsecret.is_some_and(|p| !p.reason.contains(TOKEN)));
    }

    #[test]
    fn tokens_are_recognised_by_shape() {
        // The samples the recording sanitizer is tested against.
        for token in [
            "sk-ant-api03-abcdefghijkl",
            "ghp_abcdefghijklmnopqrstuv",
            "lin_api_abcdefghijklmnopqrstuvwx",
            "sntryu_abcdefghijklmnopqrstuvwx",
            "sk_live_abcdefghijklmnopqrstuvwx",
            "rk_test_abcdefghijklmnopqrstuvwx",
            "ntn_abcdefghijklmnopqrstuvwx",
            "ATATTabcdefghijklmnopqrstuvwx",
            "github_pat_abcdefghijklmnopqrstuvwx",
            "AIzaSyA-bcdefghijklmnopqrstuvwxyz012345",
            "eyJhbGciOiJI.eyJzdWIiOiIx.SflKxwRJSMeK",
        ] {
            assert!(looks_like_token(token), "{token}");
        }
        for plain in [
            "debug",
            "https://x.example/mcp",
            "sk-short",
            "ghp_",
            "eyJ.a.b",
        ] {
            assert!(!looks_like_token(plain), "{plain}");
        }
    }

    #[test]
    fn values_are_classified() {
        let env = |n: &str| McpField::Env(n.to_owned());
        let check = |field: McpField, raw: &str| classify_value(&field, raw).0;
        assert_eq!(
            check(env("GITHUB_TOKEN"), "abc"),
            McpImportValueKind::Secret
        );
        assert_eq!(
            check(env("STRIPE_SECRET"), "x1"),
            McpImportValueKind::Secret
        );
        assert_eq!(
            check(env("DB_PASSWORD"), "hunter2"),
            McpImportValueKind::Secret
        );
        assert_eq!(
            check(env("GITHUB_TOKEN"), "${GITHUB_TOKEN}"),
            McpImportValueKind::EnvRef
        );
        assert_eq!(
            check(env("X"), "${X:-fallback}"),
            McpImportValueKind::EnvRef
        );
        assert_eq!(check(env("MODE"), "readonly"), McpImportValueKind::Plain);
        assert_eq!(check(env("ANYTHING"), TOKEN), McpImportValueKind::Secret);
        assert_eq!(
            check(env("DATABASE_URI"), "postgresql://u:pw@localhost/db"),
            McpImportValueKind::Secret
        );
        assert_eq!(
            check(env("DATABASE_URI"), "postgresql://localhost/db"),
            McpImportValueKind::Plain
        );
        let (_, value, secret) = classify_value(
            &McpField::Header("Authorization".to_owned()),
            "Basic dXNlcjpwYXNz",
        );
        assert_eq!(secret.as_deref(), Some("dXNlcjpwYXNz"));
        assert!(matches!(value, McpValue::Secret { prefix: Some(p), .. } if p == "Basic "));
    }

    #[test]
    fn env_references_are_found() {
        assert_eq!(env_refs("Bearer ${A} ${B:-x} ${A} ${1BAD} $C"), ["A", "B"]);
        assert!(env_refs("${unterminated").is_empty());
        let transport = McpTransport::Stdio {
            command: "${BIN:-node}".to_owned(),
            args: vec!["${ROOT}".to_owned()],
            env: BTreeMap::from([("X".to_owned(), McpValue::plain("${ROOT:-.} ${TOKEN}"))]),
        };
        assert_eq!(transport_env_refs(&transport), ["BIN", "ROOT", "TOKEN"]);
        assert_eq!(transport_required_env(&transport), ["ROOT", "TOKEN"]);
    }

    #[test]
    fn references_are_rewritten_in_place() {
        let rewritten: Result<String, String> =
            rewrite_env_refs("a ${X} b ${Y:-d} ${1BAD} $Z ${open", |name, default| {
                Ok(format!("<{name}|{}>", default.unwrap_or("-")))
            });
        assert_eq!(
            rewritten.as_deref(),
            Ok("a <X|-> b <Y|d> ${1BAD} $Z ${open")
        );
        let failed = rewrite_env_refs("${A} ${B}", |name, _| Err::<String, _>(name.to_owned()));
        assert_eq!(failed, Err("A".to_owned()));
        let transport = McpTransport::Http {
            url: "https://${HOST}/mcp".to_owned(),
            headers: BTreeMap::from([
                ("X-Plain".to_owned(), McpValue::plain("${HOST}")),
                ("X-Secret".to_owned(), McpValue::secret(None)),
            ]),
        };
        let mapped = map_transport_texts(&transport, |text| {
            Ok::<_, ()>(text.text().replace("${HOST}", "example.com"))
        });
        assert_eq!(
            mapped,
            Ok(McpTransport::Http {
                url: "https://example.com/mcp".to_owned(),
                headers: BTreeMap::from([
                    ("X-Plain".to_owned(), McpValue::plain("example.com")),
                    ("X-Secret".to_owned(), McpValue::secret(None)),
                ]),
            })
        );
    }

    #[test]
    fn keys_become_slugs() {
        for (key, slug) in [
            ("github", "github"),
            ("GitHub Tools", "github-tools"),
            ("my_server--x", "my-server-x"),
            ("1password", "mcp-1password"),
            ("@scope/pkg", "scope-pkg"),
            ("!!!", "server"),
            ("", "server"),
        ] {
            assert_eq!(slug_name(key).as_str(), slug, "{key}");
        }
        assert!(slug_name(&"a".repeat(80)).as_str().len() <= MCP_NAME_MAX);
    }

    #[test]
    fn clashing_names_get_a_suffix() -> Result<(), crate::McpValueError> {
        let name: McpName = "github".parse()?;
        let taken = ["github", "github-2"];
        assert_eq!(
            unique_name(&name, |n| taken.contains(&n.as_str())).as_str(),
            "github-3"
        );
        assert_eq!(unique_name(&name, |_| false), name);
        let long: McpName = "a".repeat(MCP_NAME_MAX).parse()?;
        let suffixed = unique_name(&long, |n| n == &long);
        assert!(suffixed.as_str().ends_with("-2") && suffixed.as_str().len() <= MCP_NAME_MAX);
        Ok(())
    }

    #[test]
    fn sources_have_paths() {
        assert_eq!(
            McpImportSource::from_path(".vscode/mcp.json"),
            Some(McpImportSource::VsCode)
        );
        assert_eq!(McpImportSource::from_path("mcp.json"), None);
    }

    fn parsed_servers(source: McpImportSource, text: &str) -> Vec<McpParsedServer> {
        parse(source, text).servers
    }

    #[test]
    fn the_same_server_in_every_file_is_one_group() {
        let body = r#""command": "npx", "args": ["-y", "x"], "env": { "A": "1" }"#;
        let mut servers = parsed_servers(
            McpImportSource::VsCode,
            &format!(r#"{{ "servers": {{ "vs": {{ {body} }} }} }}"#),
        );
        servers.extend(parsed_servers(
            McpImportSource::ClaudeCode,
            &format!(r#"{{ "mcpServers": {{ "main": {{ {body} }} }} }}"#),
        ));
        servers.extend(parsed_servers(
            McpImportSource::Cursor,
            &format!(r#"{{ "mcpServers": {{ "cur": {{ {body} }} }} }}"#),
        ));
        let groups = group_mcp_servers(servers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].server.candidate.key, "main");
        assert_eq!(groups[0].server.candidate.name.as_str(), "main");
        assert_eq!(groups[0].sources(), McpImportSource::ALL);
        assert!(groups[0].has(McpImportSource::VsCode, "vs"));
    }

    #[test]
    fn a_different_env_header_or_secret_keeps_servers_apart() {
        let a = parsed_servers(
            McpImportSource::ClaudeCode,
            &format!(
                r#"{{ "mcpServers": {{
                  "a": {{ "command": "c", "env": {{ "K": "{TOKEN}" }} }},
                  "h": {{ "type": "http", "url": "https://x.example/mcp/", "headers": {{ "X": "1" }} }}
                }} }}"#
            ),
        );
        let b = parsed_servers(
            McpImportSource::Cursor,
            &format!(
                r#"{{ "mcpServers": {{
                  "a": {{ "command": "c", "env": {{ "K": "{}" }} }},
                  "h": {{ "type": "http", "url": "https://x.example/mcp", "headers": {{ "X": "2" }} }}
                }} }}"#,
                TOKEN.replace("abc", "xyz")
            ),
        );
        let groups = group_mcp_servers([a, b].concat());
        assert_eq!(groups.len(), 4);
        assert!(groups.iter().all(|g| g.members.len() == 1));
    }

    #[test]
    fn a_url_with_a_trailing_slash_groups_with_the_same_url() {
        let text = |url: &str| {
            format!(r#"{{ "mcpServers": {{ "r": {{ "type": "http", "url": "{url}" }} }} }}"#)
        };
        let mut servers =
            parsed_servers(McpImportSource::ClaudeCode, &text("https://x.example/m/"));
        servers.extend(parsed_servers(
            McpImportSource::Cursor,
            &text("https://x.example/m"),
        ));
        let groups = group_mcp_servers(servers);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].sources().len(), 2);
    }
}
