//! Bitbucket Cloud through its REST API, pushing with `git`.
//!
//! Bitbucket has no CLI, so pull requests go through `reqwest` against
//! `api.bitbucket.org/2.0/repositories/{workspace}/{slug}/pullrequests`. The workspace and slug
//! come from the repository's normalized remote URL (`https://bitbucket.org/{workspace}/{slug}`).
//! The login is read from the daemon's secret store at call time (see [`super::credentials`]) and
//! sent as HTTP Basic auth: the username (or email, for an API token) and the token. It is never
//! logged and never part of an error message.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use ot_agents::secrets::SecretStore;
use ot_store::domain::{ForgeKind, RepositoryId, normalize_remote_url};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use url::Url;

use super::credentials::{self, ForgeCredential};
use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestRequest, PullRequestState,
    PullRequestStatus,
};

/// Bitbucket Cloud's REST root.
pub const DEFAULT_BASE_URL: &str = "https://api.bitbucket.org/2.0";

/// How long one request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const NOT_AUTHENTICATED: &str =
    "Bitbucket is not authenticated: add an API token in Source control settings";

fn failed(why: impl Into<String>) -> ForgeError {
    ForgeError::Failed(why.into())
}

/// Bitbucket Cloud over its REST API, pushing with `git`.
#[derive(Debug)]
pub struct BitbucketForge {
    git: OsString,
    secrets: Arc<dyn SecretStore>,
    base_url: String,
    /// The host the credential is filed under (`bitbucket.org`).
    host: String,
    /// The repository whose own credential, when it has one, beats the host's.
    repository: Option<RepositoryId>,
    /// `(workspace, slug)` from the remote URL, `None` when it names no repository.
    path: Option<(String, String)>,
}

impl BitbucketForge {
    /// The forge for the repository `repository` whose remote is `remote_url` on `host`.
    #[must_use]
    pub fn new(
        secrets: Arc<dyn SecretStore>,
        host: &str,
        repository: Option<RepositoryId>,
        remote_url: Option<&str>,
    ) -> Self {
        Self {
            git: "git".into(),
            secrets,
            base_url: DEFAULT_BASE_URL.to_owned(),
            host: host.trim().to_lowercase(),
            repository,
            path: remote_url.and_then(workspace_and_slug),
        }
    }

    /// The same forge talking to `base_url` instead of Bitbucket's own API (tests point it at a
    /// local server).
    #[must_use]
    pub fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').to_owned();
        self
    }

    /// The same forge pushing with another `git` program (tests).
    #[must_use]
    pub fn with_git(mut self, git: impl Into<OsString>) -> Self {
        self.git = git.into();
        self
    }

    /// The pull request number a Bitbucket squash commit's subject names:
    /// `Merged in <branch> (pull request #N)`. GitHub's bare `(#N)` is not one.
    #[must_use]
    pub fn parse_squash_subject(message: &str) -> Option<i64> {
        let first = message.lines().next().unwrap_or_default().trim();
        let rest = first.strip_prefix("Merged in ")?;
        let (_, number) = rest.strip_suffix(')')?.rsplit_once("(pull request #")?;
        number.parse::<i64>().ok().filter(|number| *number >= 1)
    }

    fn credential(&self) -> Result<ForgeCredential, ForgeError> {
        credentials::read(
            self.secrets.as_ref(),
            ForgeKind::Bitbucket,
            &self.host,
            self.repository,
        )
        .map_err(|err| failed(format!("could not read the Bitbucket credential: {err}")))?
        .ok_or_else(|| failed(NOT_AUTHENTICATED))
    }

    fn workspace_and_slug(&self) -> Result<&(String, String), ForgeError> {
        self.path.as_ref().ok_or_else(|| {
            failed(
                "Bitbucket needs a remote like https://bitbucket.org/workspace/repo: check this \
                 repository's remote URL",
            )
        })
    }

    /// `{base}/repositories/{workspace}/{slug}/pullrequests[/{number}]`.
    fn url(&self, number: Option<i64>) -> Result<Url, ForgeError> {
        let (workspace, slug) = self.workspace_and_slug()?;
        let mut url = Url::parse(&self.base_url)
            .map_err(|err| failed(format!("the Bitbucket API address is not a URL: {err}")))?;
        {
            let mut segments = url
                .path_segments_mut()
                .map_err(|()| failed("the Bitbucket API address cannot take a path"))?;
            segments.pop_if_empty();
            segments.extend(["repositories", workspace, slug, "pullrequests"]);
            if let Some(number) = number {
                segments.push(&number.to_string());
            }
        }
        Ok(url)
    }

    fn client() -> Result<reqwest::Client, ForgeError> {
        use rustls_platform_verifier::BuilderVerifierExt as _;
        let setup = |err: &dyn std::fmt::Display| failed(format!("could not set up TLS: {err}"));
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|err| setup(&err))?
        .with_platform_verifier()
        .map_err(|err| setup(&err))?
        .with_no_client_auth();
        reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(REQUEST_TIMEOUT)
            .user_agent(concat!("OpenThrottle/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| setup(&err))
    }

    /// Send a request signed with the credential; the JSON body of a success. A 401, 403 or 404
    /// on the repository says the token cannot see it, never a silent skip.
    async fn call(
        &self,
        method: reqwest::Method,
        url: Url,
        body: Option<&Value>,
        cancel: &CancellationToken,
    ) -> Result<Value, ForgeError> {
        let credential = self.credential()?;
        let mut request = Self::client()?
            .request(method, url)
            .basic_auth(&credential.username, Some(&credential.token))
            .header(reqwest::header::ACCEPT, "application/json");
        if let Some(body) = body {
            request = request.json(body);
        }
        let (status, bytes) = tokio::select! {
            result = async {
                let response = request.send().await?;
                let status = response.status();
                response.bytes().await.map(|bytes| (status, bytes))
            } => result.map_err(|err| failed(format!(
                "could not reach Bitbucket: {}", err.without_url()
            )))?,
            () = cancel.cancelled() => return Err(ForgeError::Cancelled),
        };
        if matches!(
            status,
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
        ) {
            let (workspace, slug) = self.workspace_and_slug()?;
            return Err(failed(format!(
                "Bitbucket token cannot see {workspace}/{slug}: check the credential in Source \
                 control settings"
            )));
        }
        let json: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if !status.is_success() {
            let why = json
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("no reason given");
            return Err(failed(format!("Bitbucket answered {status}: {why}")));
        }
        Ok(json)
    }

    /// The first pull request in `states` whose source branch is `branch`, newest first.
    async fn find(
        &self,
        branch: &str,
        states: &[&str],
        cancel: &CancellationToken,
    ) -> Result<Option<Value>, ForgeError> {
        let mut url = self.url(None)?;
        {
            let mut query = url.query_pairs_mut();
            query.append_pair(
                "q",
                &format!(
                    "source.branch.name=\"{}\"",
                    branch.replace('\\', "\\\\").replace('"', "\\\"")
                ),
            );
            for state in states {
                query.append_pair("state", state);
            }
            query.append_pair("sort", "-updated_on");
            query.append_pair("pagelen", "10");
        }
        let page = self.call(reqwest::Method::GET, url, None, cancel).await?;
        Ok(page
            .get("values")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|pr| pr.pointer("/source/branch/name").and_then(Value::as_str) == Some(branch))
            .cloned())
    }

    async fn publish(
        &self,
        request: &PullRequestRequest,
        cancel: &CancellationToken,
    ) -> Result<i64, ForgeError> {
        for (what, name) in [
            ("remote", &request.remote),
            ("branch", &request.branch),
            ("base", &request.base),
        ] {
            if name.is_empty() || name.starts_with('-') {
                return Err(failed(format!("{name:?} is not a {what} name")));
            }
        }
        // Never forced: a branch that moved on the remote needs a human.
        let refspec = format!("HEAD:refs/heads/{}", request.branch);
        run_git(
            &self.git,
            &request.worktree,
            &["push", "--", &request.remote, &refspec],
            cancel,
        )
        .await?;
        if let Some(open) = self.find(&request.branch, &["OPEN"], cancel).await?
            && let Some(id) = open.get("id").and_then(Value::as_i64)
        {
            return Ok(id);
        }
        let body = json!({
            "title": request.title,
            "description": request.body,
            "draft": request.draft,
            "source": { "branch": { "name": request.branch } },
            "destination": { "branch": { "name": request.base } },
        });
        let created = self
            .call(reqwest::Method::POST, self.url(None)?, Some(&body), cancel)
            .await?;
        created
            .get("id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| failed("Bitbucket created a pull request but sent no number"))
    }
}

/// `(workspace, slug)` of `https://bitbucket.org/{workspace}/{slug}`, whatever form the remote
/// URL was written in.
fn workspace_and_slug(remote_url: &str) -> Option<(String, String)> {
    let normalized = normalize_remote_url(remote_url)?;
    let path = normalized.strip_prefix("https://")?.split_once('/')?.1;
    let mut parts = path.split('/');
    let (workspace, slug) = (parts.next()?, parts.next()?);
    (parts.next().is_none() && !workspace.is_empty() && !slug.is_empty())
        .then(|| (workspace.to_owned(), slug.to_owned()))
}

/// Run `git` in `dir` with a typed argv; its stdout on success.
async fn run_git(
    program: &OsString,
    dir: &PathBuf,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<String, ForgeError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::select! {
        output = command.output() => output.map_err(|err| failed(format!(
            "could not run {}: {err}", program.to_string_lossy()
        )))?,
        () = cancel.cancelled() => return Err(ForgeError::Cancelled),
    };
    if !output.status.success() {
        return Err(failed(format!(
            "{} {} failed: {}",
            program.to_string_lossy(),
            args.iter().take(1).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A pull request's state as Bitbucket names it. A declined or superseded one is closed.
fn state_of(pr: &Value) -> Result<PullRequestState, ForgeError> {
    match pr.get("state").and_then(Value::as_str) {
        Some("OPEN") => Ok(PullRequestState::Open),
        Some("MERGED") => Ok(PullRequestState::Merged),
        Some("DECLINED" | "SUPERSEDED") => Ok(PullRequestState::Closed),
        other => Err(failed(format!(
            "Bitbucket sent an unknown pull request state {other:?}"
        ))),
    }
}

fn text(pr: &Value, pointer: &str) -> Option<String> {
    pr.pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

impl Forge for BitbucketForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Bitbucket
    }

    fn open_pull_request<'a>(
        &'a self,
        request: &'a PullRequestRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<i64, ForgeError>> {
        Box::pin(self.publish(request, cancel))
    }

    fn pull_request<'a>(
        &'a self,
        _dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>> {
        Box::pin(async move {
            let pr = self
                .call(reqwest::Method::GET, self.url(Some(number))?, None, cancel)
                .await?;
            let state = state_of(&pr)?;
            let merge_sha = if state == PullRequestState::Merged {
                text(&pr, "/merge_commit/hash")
            } else {
                None
            };
            Ok(PullRequest {
                state,
                merge_sha,
                url: text(&pr, "/links/html/href").unwrap_or_default(),
            })
        })
    }

    fn squash_pr_number(&self, subject: &str) -> Option<i64> {
        Self::parse_squash_subject(subject)
    }

    fn pull_request_status<'a>(
        &'a self,
        _dir: &'a Path,
        branch: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>> {
        Box::pin(async move {
            if branch.is_empty() || branch.starts_with('-') {
                return Err(failed(format!("{branch:?} is not a branch name")));
            }
            let found = self
                .find(
                    branch,
                    &["OPEN", "MERGED", "DECLINED", "SUPERSEDED"],
                    cancel,
                )
                .await?;
            found
                .map(|pr| {
                    Ok(PullRequestStatus {
                        state: state_of(&pr)?,
                        head_ref_oid: text(&pr, "/source/commit/hash").unwrap_or_default(),
                    })
                })
                .transpose()
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::sync::Mutex;

    use ot_agents::secrets::MemorySecretStore;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::credentials::credential_ref;
    use super::*;

    const TOKEN: &str = "ATBB-very-secret-token";

    /// One request the mock saw.
    #[derive(Clone, Debug)]
    struct Seen {
        method: String,
        target: String,
        authorization: Option<String>,
        body: String,
    }

    type Handler = dyn Fn(&Seen) -> (u16, String) + Send + Sync;

    /// A local HTTP server that answers each request with `handler` and records it.
    struct Mock {
        url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl Mock {
        async fn start(
            handler: impl Fn(&Seen) -> (u16, String) + Send + Sync + 'static,
        ) -> anyhow::Result<Self> {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("http://{}/2.0", listener.local_addr()?);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let handler: Arc<Handler> = Arc::new(handler);
            let log = Arc::clone(&seen);
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let (handler, log) = (Arc::clone(&handler), Arc::clone(&log));
                    tokio::spawn(async move {
                        let mut raw = Vec::new();
                        let mut chunk = [0_u8; 4096];
                        let (head, mut body) = loop {
                            let Ok(n) = stream.read(&mut chunk).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            }
                            raw.extend_from_slice(&chunk[..n]);
                            if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                                break (
                                    String::from_utf8_lossy(&raw[..at]).into_owned(),
                                    raw[at + 4..].to_vec(),
                                );
                            }
                        };
                        let header = |name: &str| {
                            head.lines().find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.eq_ignore_ascii_case(name)
                                    .then(|| value.trim().to_owned())
                            })
                        };
                        let length: usize = header("content-length")
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        while body.len() < length {
                            let Ok(n) = stream.read(&mut chunk).await else {
                                return;
                            };
                            if n == 0 {
                                break;
                            }
                            body.extend_from_slice(&chunk[..n]);
                        }
                        let mut first = head.lines().next().unwrap_or_default().split(' ');
                        let request = Seen {
                            method: first.next().unwrap_or_default().to_owned(),
                            target: first.next().unwrap_or_default().to_owned(),
                            authorization: header("authorization"),
                            body: String::from_utf8_lossy(&body).into_owned(),
                        };
                        let (status, reply) = handler(&request);
                        if let Ok(mut log) = log.lock() {
                            log.push(request);
                        }
                        let response = format!(
                            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                            reply.len()
                        );
                        let _ = stream.write_all(response.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    });
                }
            });
            Ok(Self { url, seen })
        }

        fn seen(&self) -> Vec<Seen> {
            self.seen
                .lock()
                .map(|seen| seen.clone())
                .unwrap_or_default()
        }
    }

    fn login(user: &str) -> ForgeCredential {
        ForgeCredential {
            username: user.to_owned(),
            token: TOKEN.to_owned(),
        }
    }

    fn secrets_with_host_login() -> anyhow::Result<Arc<MemorySecretStore>> {
        let secrets = Arc::new(MemorySecretStore::new());
        secrets.put(
            &credential_ref(ForgeKind::Bitbucket, "bitbucket.org", None),
            &login("me@example.com").to_secret()?,
        )?;
        Ok(secrets)
    }

    fn forge(secrets: Arc<MemorySecretStore>, mock: &Mock) -> BitbucketForge {
        BitbucketForge::new(
            secrets,
            "bitbucket.org",
            Some(RepositoryId::new_v7()),
            Some("git@bitbucket.org:acme/app.git"),
        )
        .with_base_url(&mock.url)
        // A `git push` that always succeeds: no remote is needed.
        .with_git("true")
    }

    fn request(draft: bool) -> PullRequestRequest {
        PullRequestRequest {
            kind: ForgeKind::Bitbucket,
            worktree: std::env::temp_dir(),
            remote: "origin".to_owned(),
            branch: "ot/run".to_owned(),
            base: "main".to_owned(),
            draft,
            head_sha: "abc".to_owned(),
            title: "A title".to_owned(),
            body: "A body".to_owned(),
        }
    }

    fn basic(user: &str) -> String {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{TOKEN}"));
        format!("Basic {encoded}")
    }

    const PRS: &str = "/2.0/repositories/acme/app/pullrequests";

    #[tokio::test]
    async fn an_open_pull_request_for_the_branch_is_found_not_created() -> anyhow::Result<()> {
        let mock = Mock::start(|seen| {
            assert_eq!(seen.method, "GET", "nothing may be created");
            (
                200,
                r#"{"values":[{"id":7,"source":{"branch":{"name":"ot/run"}}}]}"#.to_owned(),
            )
        })
        .await?;
        let number = forge(secrets_with_host_login()?, &mock)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(number, 7);
        let seen = mock.seen();
        assert_eq!(seen.len(), 1);
        assert!(seen[0].target.starts_with(PRS), "{}", seen[0].target);
        assert!(seen[0].target.contains("state=OPEN"), "{}", seen[0].target);
        assert!(
            seen[0].target.contains("source.branch.name"),
            "{}",
            seen[0].target
        );
        // Basic auth carries the username and token.
        assert_eq!(seen[0].authorization, Some(basic("me@example.com")));
        Ok(())
    }

    #[tokio::test]
    async fn a_pull_request_is_created_with_draft_as_asked() -> anyhow::Result<()> {
        for draft in [true, false] {
            let mock = Mock::start(|seen| {
                if seen.method == "POST" {
                    (201, r#"{"id":12}"#.to_owned())
                } else {
                    (200, r#"{"values":[]}"#.to_owned())
                }
            })
            .await?;
            let number = forge(secrets_with_host_login()?, &mock)
                .open_pull_request(&request(draft), &CancellationToken::new())
                .await?;
            assert_eq!(number, 12);
            let seen = mock.seen();
            let post = seen
                .iter()
                .find(|seen| seen.method == "POST")
                .ok_or_else(|| anyhow::anyhow!("no POST"))?;
            assert_eq!(post.target, PRS);
            let body: Value = serde_json::from_str(&post.body)?;
            assert_eq!(
                body,
                json!({
                    "title": "A title",
                    "description": "A body",
                    "draft": draft,
                    "source": {"branch": {"name": "ot/run"}},
                    "destination": {"branch": {"name": "main"}},
                })
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_token_that_cannot_see_the_repository_is_said_so_never_skipped() -> anyhow::Result<()>
    {
        for status in [401, 403, 404] {
            let mock = Mock::start(move |_| (status, r#"{"error":{"message":"nope"}}"#.to_owned()))
                .await?;
            let forge = forge(secrets_with_host_login()?, &mock);
            let cancel = CancellationToken::new();
            let why = forge
                .open_pull_request(&request(true), &cancel)
                .await
                .err()
                .map(|err| err.to_string())
                .unwrap_or_default();
            assert_eq!(
                why,
                "Bitbucket token cannot see acme/app: check the credential in Source control \
                 settings"
            );
            assert!(!why.contains(TOKEN));
            let status = forge
                .pull_request_status(Path::new("."), "ot/run", &cancel)
                .await
                .err()
                .map(|err| err.to_string());
            assert_eq!(status, Some(why));
        }
        Ok(())
    }

    #[tokio::test]
    async fn no_credential_is_an_authentication_error_without_a_request() -> anyhow::Result<()> {
        let mock = Mock::start(|_| (200, "{}".to_owned())).await?;
        let why = forge(Arc::new(MemorySecretStore::new()), &mock)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await
            .err()
            .map(|err| err.to_string());
        assert_eq!(
            why.as_deref(),
            Some("Bitbucket is not authenticated: add an API token in Source control settings")
        );
        assert!(mock.seen().is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn other_failures_name_the_status_and_never_the_secret() -> anyhow::Result<()> {
        let mock = Mock::start(|_| (500, r#"{"error":{"message":"boom"}}"#.to_owned())).await?;
        let why = forge(secrets_with_host_login()?, &mock)
            .pull_request(Path::new("."), 3, &CancellationToken::new())
            .await
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(why.contains("500") && why.contains("boom"), "{why}");
        assert!(!why.contains(TOKEN) && !why.contains("me@example.com"));
        Ok(())
    }

    #[tokio::test]
    async fn pull_request_maps_state_and_merge_sha() -> anyhow::Result<()> {
        let mock = Mock::start(|seen| {
            let body = if seen.target.ends_with("/1") {
                r#"{"state":"OPEN","links":{"html":{"href":"https://bitbucket.org/acme/app/pull-requests/1"}}}"#
            } else if seen.target.ends_with("/2") {
                r#"{"state":"MERGED","merge_commit":{"hash":"deadbeef"},"links":{"html":{"href":"u2"}}}"#
            } else if seen.target.ends_with("/3") {
                r#"{"state":"DECLINED","merge_commit":{"hash":"ignored"}}"#
            } else {
                r#"{"state":"SUPERSEDED"}"#
            };
            (200, body.to_owned())
        })
        .await?;
        let forge = forge(secrets_with_host_login()?, &mock);
        let cancel = CancellationToken::new();
        let get = |n| forge.pull_request(Path::new("."), n, &cancel);
        let open = get(1).await?;
        assert_eq!(open.state, PullRequestState::Open);
        assert_eq!(open.merge_sha, None);
        assert_eq!(open.url, "https://bitbucket.org/acme/app/pull-requests/1");
        let merged = get(2).await?;
        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(merged.merge_sha.as_deref(), Some("deadbeef"));
        let declined = get(3).await?;
        assert_eq!(declined.state, PullRequestState::Closed);
        assert_eq!(declined.merge_sha, None);
        assert_eq!(get(4).await?.state, PullRequestState::Closed);
        Ok(())
    }

    #[tokio::test]
    async fn pull_request_status_reads_the_branchs_pull_request_and_head() -> anyhow::Result<()> {
        let mock = Mock::start(|seen| {
            let body = if seen.target.contains("none") {
                r#"{"values":[]}"#
            } else {
                r#"{"values":[{"id":5,"state":"MERGED","source":{"branch":{"name":"ot/run"},"commit":{"hash":"c0ffee"}}}]}"#
            };
            (200, body.to_owned())
        })
        .await?;
        let forge = forge(secrets_with_host_login()?, &mock);
        let cancel = CancellationToken::new();
        let found = forge
            .pull_request_status(Path::new("."), "ot/run", &cancel)
            .await?;
        assert_eq!(
            found,
            Some(PullRequestStatus {
                state: PullRequestState::Merged,
                head_ref_oid: "c0ffee".to_owned()
            })
        );
        let target = &mock.seen()[0].target;
        assert!(target.contains("state=MERGED") && target.contains("state=DECLINED"));
        assert_eq!(
            forge
                .pull_request_status(Path::new("."), "none", &cancel)
                .await?,
            None
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_repositorys_own_credential_beats_the_hosts() -> anyhow::Result<()> {
        let repository = RepositoryId::new_v7();
        let secrets = secrets_with_host_login()?;
        secrets.put(
            &credential_ref(ForgeKind::Bitbucket, "bitbucket.org", Some(repository)),
            &login("repo-user").to_secret()?,
        )?;
        let mock = Mock::start(|_| (200, r#"{"values":[]}"#.to_owned())).await?;
        let make = |repository| {
            BitbucketForge::new(
                secrets.clone(),
                "bitbucket.org",
                repository,
                Some("https://bitbucket.org/acme/app"),
            )
            .with_base_url(&mock.url)
        };
        let cancel = CancellationToken::new();
        make(Some(repository))
            .pull_request_status(Path::new("."), "b", &cancel)
            .await?;
        make(Some(RepositoryId::new_v7()))
            .pull_request_status(Path::new("."), "b", &cancel)
            .await?;
        let seen = mock.seen();
        assert_eq!(seen[0].authorization, Some(basic("repo-user")));
        assert_eq!(seen[1].authorization, Some(basic("me@example.com")));
        Ok(())
    }

    #[test]
    fn squash_subjects_name_bitbucket_pull_requests_only() {
        let parse = BitbucketForge::parse_squash_subject;
        assert_eq!(
            parse("Merged in feature/x (pull request #42)\n\nbody"),
            Some(42)
        );
        assert_eq!(parse("Merged in ot/run-1 (pull request #7)"), Some(7));
        assert_eq!(parse("Add a thing (#42)"), None);
        assert_eq!(parse("Merged in x (pull request #0)"), None);
        assert_eq!(parse("body\nMerged in x (pull request #5)"), None);
        assert_eq!(parse("Merged in x (pull request #)"), None);
    }

    #[test]
    fn workspace_and_slug_come_from_any_remote_form() {
        for url in [
            "https://bitbucket.org/acme/app.git",
            "git@bitbucket.org:acme/app.git",
            "ssh://git@bitbucket.org/acme/app",
            "https://me@bitbucket.org/acme/app/",
        ] {
            assert_eq!(
                workspace_and_slug(url),
                Some(("acme".to_owned(), "app".to_owned())),
                "{url}"
            );
        }
        assert_eq!(workspace_and_slug("https://bitbucket.org/acme"), None);
        assert_eq!(workspace_and_slug("https://bitbucket.org/a/b/c"), None);
    }

    #[test]
    fn a_credential_never_prints() {
        let text = format!("{:?}", login("me@example.com"));
        assert!(!text.contains(TOKEN) && !text.contains("me@example.com"));
    }
}
