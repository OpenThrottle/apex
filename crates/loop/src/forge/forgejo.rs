//! Forgejo and Gitea through the `fj` or `tea` CLI, pushing with `git`.
//!
//! A pull request is opened with `fj` when it is installed and new enough, else with `tea` (the
//! choice is [`Probe::forgejo_cli`], the same minimums the settings screen reports). Neither CLI
//! is trusted with a `--draft` flag: a draft is a title prefixed `WIP: `, which Forgejo and Gitea
//! both treat as a draft. The host always comes from the repository's remote, never from a CLI's
//! default login.
//!
//! `fj` has no machine-readable listing, so finding an existing pull request and asking about a
//! branch go through `tea` (JSON output) when it is installed; without it those say so, which
//! callers treat as no proof either way. With only `fj`, a pull request is read with `fj pr view`
//! (state from its text, URL built from the remote) and its body is edited with `fj pr edit`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_store::domain::{
    ForgeKind, NewRemoteRepository, OwnerKind, RemoteOwner, RemoteRepository, normalize_remote_url,
};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::probe::{ForgejoCli, Probe, default_path, find_on_path};
use super::remote::{self, FALLBACK_BRANCH};
use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestRequest, PullRequestState,
    PullRequestStatus,
};

/// The prefix Forgejo and Gitea read as "this pull request is a draft".
const DRAFT_PREFIX: &str = "WIP: ";

/// Forgejo or Gitea through `fj` or `tea`, pushing with `git`.
#[derive(Clone, Debug)]
pub struct ForgejoForge {
    pub git: OsString,
    /// A `PATH`-style list the CLIs are looked up on.
    pub path: OsString,
    /// The instance's host (`codeberg.org`, `git.example.com`).
    pub host: String,
}

fn failed(why: impl Into<String>) -> ForgeError {
    ForgeError::Failed(why.into())
}

/// Run `program` in `dir` with a typed argv, `PATH` set to `path`; its stdout on success.
async fn run(
    program: &OsString,
    path: &OsString,
    dir: &PathBuf,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<String, ForgeError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("PATH", path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_PROMPT", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::select! {
        output = command.output() => output.map_err(|err| failed(format!(
            "could not run {}: {err}", program.to_string_lossy()
        )))?,
        () = cancel.cancelled() => return Err(ForgeError::Cancelled),
    };
    if !output.status.success() {
        let name = Path::new(program)
            .file_name()
            .unwrap_or(program)
            .to_string_lossy()
            .into_owned();
        return Err(failed(format!(
            "{name} {} failed: {}",
            args.iter()
                .filter(|arg| !arg.starts_with('-'))
                .take(2)
                .copied()
                .collect::<Vec<_>>()
                .join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The number in a pull request URL (`https://codeberg.org/o/r/pulls/12` is 12).
fn pr_number_from_url(text: &str) -> Option<i64> {
    text.lines().rev().find_map(|line| {
        let (_, rest) = line.rsplit_once("/pulls/")?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<i64>().ok().filter(|number| *number > 0)
    })
}

/// The pull request number in `fj pr create` output: its URL, else a `#12` token (`fj` may print
/// only "Created pull request #12").
fn pr_number_from_output(text: &str) -> Option<i64> {
    pr_number_from_url(text).or_else(|| {
        text.lines().rev().find_map(|line| {
            line.split_whitespace().find_map(|word| {
                let digits = word
                    .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '#')
                    .strip_prefix('#')?;
                digits.parse::<i64>().ok().filter(|number| *number > 0)
            })
        })
    })
}

/// The state in `fj pr view` text: a `State:` or `Status:` line, else the first line naming one.
fn state_from_fj(text: &str) -> Option<PullRequestState> {
    let named = |line: &str| {
        let line = line.to_ascii_lowercase();
        let word = |w: &str| {
            line.split(|c: char| !c.is_ascii_alphabetic())
                .any(|part| part == w)
        };
        if word("merged") {
            Some(PullRequestState::Merged)
        } else if word("closed") {
            Some(PullRequestState::Closed)
        } else if word("open") || word("opened") {
            Some(PullRequestState::Open)
        } else {
            None
        }
    };
    let labelled = text.lines().find_map(|line| {
        let (label, rest) = line.split_once(':')?;
        matches!(
            label.trim().to_ascii_lowercase().as_str(),
            "state" | "status"
        )
        .then(|| named(rest))
        .flatten()
    });
    labelled.or_else(|| text.lines().find_map(named))
}

/// The first pull request URL printed in `text`.
fn text_url(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|word| word.starts_with("http") && pr_number_from_url(word).is_some())
        .map(|word| word.trim_end_matches(['.', ',', ')']).to_owned())
}

/// A string field, or a number or boolean written as one (`tea` prints every JSON value quoted).
fn text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

fn state_of(value: &Value) -> Result<PullRequestState, ForgeError> {
    if text(value, "merged").as_deref() == Some("true") {
        return Ok(PullRequestState::Merged);
    }
    match text(value, "state")
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "merged" => Ok(PullRequestState::Merged),
        "open" | "opened" => Ok(PullRequestState::Open),
        "closed" => Ok(PullRequestState::Closed),
        other => Err(failed(format!("tea printed an unknown state {other:?}"))),
    }
}

/// The head commit, from `head_sha` or a `head` object's `sha`.
fn head_sha(value: &Value) -> String {
    text(value, "head_sha")
        .or_else(|| value.get("head").and_then(|head| text(head, "sha")))
        .unwrap_or_default()
}

fn parse_json(json: &str, what: &str) -> Result<Value, ForgeError> {
    serde_json::from_str(json.trim())
        .map_err(|err| failed(format!("tea {what} printed odd JSON: {err}")))
}

/// One repository as Forgejo's REST API (through `tea api`) describes it.
fn repository_from(value: &Value) -> Result<RemoteRepository, ForgeError> {
    let name =
        text(value, "name").ok_or_else(|| failed("tea api sent a repository with no name"))?;
    let owner = value
        .get("owner")
        .and_then(|owner| text(owner, "login").or_else(|| text(owner, "username")))
        .or_else(|| {
            text(value, "full_name")
                .and_then(|full| full.rsplit_once('/').map(|(owner, _)| owner.to_owned()))
        })
        .ok_or_else(|| failed("tea api sent a repository with no owner"))?;
    Ok(RemoteRepository {
        owner,
        name,
        clone_url_ssh: text(value, "ssh_url").unwrap_or_default(),
        clone_url_https: text(value, "clone_url").unwrap_or_default(),
        web_url: text(value, "html_url").unwrap_or_default(),
        private: text(value, "private").as_deref() == Some("true"),
        default_branch: text(value, "default_branch").unwrap_or_else(|| FALLBACK_BRANCH.to_owned()),
    })
}

/// A list of repositories: a JSON array, or `{"data": [...]}` as `repos/search` wraps it.
fn parse_repositories(json: &str) -> Result<Vec<RemoteRepository>, ForgeError> {
    let value = parse_json(json, "api repos")?;
    remote::array(&value, "data", "tea api repos")?
        .iter()
        .map(repository_from)
        .collect()
}

/// The owners from `/user` (an object) and `/user/orgs` (an array): the account first.
fn parse_owners(user: &str, orgs: &str) -> Result<Vec<RemoteOwner>, ForgeError> {
    let user = parse_json(user, "api user")?;
    let login = text(&user, "login")
        .or_else(|| text(&user, "username"))
        .ok_or_else(|| failed("tea api sent a user with no login"))?;
    let orgs = parse_json(orgs, "api user/orgs")?;
    let mut owners = vec![RemoteOwner {
        id: login.clone(),
        display: login,
        kind: OwnerKind::Personal,
    }];
    for org in remote::array(&orgs, "data", "tea api user/orgs")? {
        if let Some(name) = text(org, "username").or_else(|| text(org, "name")) {
            owners.push(RemoteOwner {
                display: name.clone(),
                id: name,
                kind: OwnerKind::Org,
            });
        }
    }
    Ok(owners)
}

impl Default for ForgejoForge {
    fn default() -> Self {
        Self::for_host("codeberg.org")
    }
}

impl ForgejoForge {
    /// A forge for the Forgejo or Gitea instance at `host`, with the CLIs on the user's `PATH`.
    #[must_use]
    pub fn for_host(host: &str) -> Self {
        Self {
            git: "git".into(),
            path: default_path(),
            host: host.trim().to_ascii_lowercase(),
        }
    }

    /// The pull request number a squash commit's subject ends with: `feat: x (#123)` is 123,
    /// as on GitHub.
    #[must_use]
    pub fn parse_squash_subject(subject: &str) -> Option<i64> {
        super::GhForge::parse_squash_subject(subject)
    }

    /// `tea api <endpoint>` (with `args` first) on this host's login, in a scratch folder.
    /// `owner/repo` of pull request `number`, read from the pull request's own address
    /// (`https://host/owner/repo/pulls/N`), so no remote is read.
    async fn pr_slug(
        &self,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<String, ForgeError> {
        let view = self.view(dir, number, cancel).await?;
        let url = text(&view, "html_url")
            .or_else(|| text(&view, "url"))
            .unwrap_or_default();
        normalize_remote_url(&url)
            .and_then(|url| {
                let path = url.strip_prefix("https://")?.split_once('/')?.1;
                let (slug, _) = path.rsplit_once("/pulls/")?;
                Some(slug.to_owned())
            })
            .ok_or_else(|| failed(format!("{url:?} is not a Forgejo pull request address")))
    }

    async fn api(
        &self,
        args: &[&str],
        endpoint: &str,
        cancel: &CancellationToken,
    ) -> Result<String, ForgeError> {
        let tea = self.need_tea("listing and creating repositories")?;
        let dir = remote::scratch_dir();
        let login = self.login(&tea, &dir, cancel).await?;
        let mut argv = vec!["api", "--login", &login];
        argv.extend_from_slice(args);
        argv.push(endpoint);
        run(&tea, &self.path, &dir, &argv, cancel).await
    }

    /// The repositories of `owner` (an organization, else a user) or the account's own, through
    /// the REST API. Forgejo cannot filter these, so `query` is applied here.
    async fn list(
        &self,
        owner: Option<&str>,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<RemoteRepository>, ForgeError> {
        // Forgejo pages at 50 at most; the first page is what a picker shows.
        let page = format!("limit={}", remote::fetch_limit(query, limit).min(50));
        let json = match owner {
            None => {
                self.api(&[], &format!("/user/repos?{page}"), cancel)
                    .await?
            }
            Some(owner) => {
                remote::check_name("owner", owner)?;
                let encoded = remote::encode(owner);
                match self
                    .api(&[], &format!("/orgs/{encoded}/repos?{page}"), cancel)
                    .await
                {
                    Ok(json) => json,
                    Err(ForgeError::Failed(_)) => {
                        self.api(&[], &format!("/users/{encoded}/repos?{page}"), cancel)
                            .await?
                    }
                    Err(err) => return Err(err),
                }
            }
        };
        Ok(remote::narrow(parse_repositories(&json)?, query, limit))
    }

    async fn owners(&self, cancel: &CancellationToken) -> Result<Vec<RemoteOwner>, ForgeError> {
        let user = self.api(&[], "/user", cancel).await?;
        let orgs = self.api(&[], "/user/orgs?limit=50", cancel).await?;
        parse_owners(&user, &orgs)
    }

    /// `POST /user/repos` or `POST /orgs/{owner}/repos` through `tea api`.
    async fn create(
        &self,
        request: &NewRemoteRepository,
        cancel: &CancellationToken,
    ) -> Result<RemoteRepository, ForgeError> {
        remote::check_name("repository", &request.name)?;
        let body = json!({
            "name": request.name,
            "private": request.private,
            "description": request.description.trim(),
            "auto_init": false,
        })
        .to_string();
        let args = ["--method", "POST", "--data", body.as_str()];
        let mut endpoint = "/user/repos".to_owned();
        if let Some(owner) = request.owner.as_deref() {
            remote::check_name("owner", owner)?;
            let user = parse_json(&self.api(&[], "/user", cancel).await?, "api user")?;
            let personal = text(&user, "login").or_else(|| text(&user, "username"));
            if personal.is_none_or(|login| !login.eq_ignore_ascii_case(owner)) {
                endpoint = format!("/orgs/{}/repos", remote::encode(owner));
            }
        }
        let created = parse_json(&self.api(&args, &endpoint, cancel).await?, "api create")?;
        repository_from(&created)
    }

    /// `tea`'s executable, when it is installed.
    fn tea(&self) -> Option<OsString> {
        find_on_path("tea", &self.path).map(PathBuf::into_os_string)
    }

    fn need_tea(&self, what: &str) -> Result<OsString, ForgeError> {
        self.tea().ok_or_else(|| {
            failed(format!(
                "{what} needs `tea` 0.9+ (`fj` cannot print JSON): install it and run `tea login add`"
            ))
        })
    }

    /// The name of the `tea` login for this host (`tea login list --output json`).
    async fn login(
        &self,
        tea: &OsString,
        dir: &PathBuf,
        cancel: &CancellationToken,
    ) -> Result<String, ForgeError> {
        let json = run(
            tea,
            &self.path,
            dir,
            &["login", "list", "--output", "json"],
            cancel,
        )
        .await?;
        let logins = parse_json(&json, "login list")?;
        logins
            .as_array()
            .into_iter()
            .flatten()
            .find(|login| {
                text(login, "url").is_some_and(|url| {
                    let rest = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
                    let authority = rest.split('/').next().unwrap_or_default();
                    authority
                        .rsplit_once('@')
                        .map_or(authority, |(_, host)| host)
                        .eq_ignore_ascii_case(&self.host)
                })
            })
            .and_then(|login| text(login, "name"))
            .ok_or_else(|| {
                failed(format!(
                    "tea has no login for {}: run `tea login add`",
                    self.host
                ))
            })
    }

    /// `owner/repo` of the worktree's `remote`.
    async fn slug(
        &self,
        request: &PullRequestRequest,
        cancel: &CancellationToken,
    ) -> Result<String, ForgeError> {
        self.slug_of(&request.worktree, &request.remote, cancel)
            .await
    }

    /// `owner/repo` of `remote` in `dir`.
    async fn slug_of(
        &self,
        dir: &Path,
        remote: &str,
        cancel: &CancellationToken,
    ) -> Result<String, ForgeError> {
        let url = run(
            &self.git,
            &self.path,
            &dir.to_path_buf(),
            &["remote", "get-url", "--", remote],
            cancel,
        )
        .await?;
        normalize_remote_url(&url)
            .and_then(|url| {
                url.strip_prefix("https://")
                    .and_then(|rest| rest.split_once('/'))
                    .map(|(_, path)| path.to_owned())
            })
            .ok_or_else(|| failed(format!("{:?} is not a Forgejo remote URL", url.trim())))
    }

    /// The open pull request whose head is `branch`, through `tea pr list`.
    async fn find_open(
        &self,
        tea: &OsString,
        dir: &PathBuf,
        slug: Option<&str>,
        branch: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<i64>, ForgeError> {
        let login = self.login(tea, dir, cancel).await?;
        let mut args = vec!["pr", "list", "--login", &login];
        if let Some(slug) = slug {
            args.extend(["--repo", slug]);
        }
        args.extend([
            "--state",
            "open",
            "--fields",
            "index,head,url",
            "--output",
            "json",
            "--limit",
            "100",
        ]);
        let json = run(tea, &self.path, dir, &args, cancel).await?;
        let list = parse_json(&json, "pr list")?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .find(|pr| text(pr, "head").as_deref() == Some(branch))
            .and_then(|pr| text(pr, "index")?.parse::<i64>().ok())
            .filter(|number| *number > 0))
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
        let cli = Probe::new(self.path.clone())
            .forgejo_cli()
            .await
            .ok_or_else(|| failed("Not available: install `fj` 0.6+ or `tea` 0.9+"))?;
        // Pushed through the shared helper: plain, or a lease over the loop's own earlier squash.
        super::push_branch(&self.git, Some(&self.path), request, cancel).await?;
        let title = if request.draft {
            format!("{DRAFT_PREFIX}{}", request.title)
        } else {
            request.title.clone()
        };
        let slug = match cli {
            ForgejoCli::Tea => Some(self.slug(request, cancel).await?),
            ForgejoCli::Fj => None,
        };
        if let Some(tea) = self.tea()
            && let Some(number) = self
                .find_open(
                    &tea,
                    &request.worktree,
                    slug.as_deref(),
                    &request.branch,
                    cancel,
                )
                .await?
        {
            return Ok(number);
        }
        let out = match cli {
            ForgejoCli::Fj => {
                let fj = find_on_path("fj", &self.path)
                    .ok_or_else(|| failed("`fj` is no longer on PATH"))?
                    .into_os_string();
                let args = [
                    "--host",
                    &self.host,
                    "pr",
                    "create",
                    "--base",
                    &request.base,
                    "--head",
                    &request.branch,
                    "--body",
                    &request.body,
                    "--",
                    &title,
                ];
                run(&fj, &self.path, &request.worktree, &args, cancel).await?
            }
            ForgejoCli::Tea => {
                let tea = self.need_tea("opening a pull request")?;
                let login = self.login(&tea, &request.worktree, cancel).await?;
                let slug = slug.as_deref().unwrap_or_default();
                let args = [
                    "pr",
                    "create",
                    "--login",
                    &login,
                    "--repo",
                    slug,
                    "--base",
                    &request.base,
                    "--head",
                    &request.branch,
                    "--title",
                    &title,
                    "--description",
                    &request.body,
                ];
                run(&tea, &self.path, &request.worktree, &args, cancel).await?
            }
        };
        pr_number_from_output(&out).ok_or_else(|| {
            failed(format!(
                "the pull request create printed no pull request URL: {out}"
            ))
        })
    }

    /// `tea pr <number> --output json` in `dir`.
    async fn view(
        &self,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<Value, ForgeError> {
        let tea = self.need_tea("reading a pull request")?;
        let dir = dir.to_path_buf();
        let login = self.login(&tea, &dir, cancel).await?;
        let number = number.to_string();
        let args = ["pr", &number, "--login", &login, "--output", "json"];
        parse_json(
            &run(&tea, &self.path, &dir, &args, cancel).await?,
            "pr view",
        )
    }

    /// `fj`'s executable, when it is installed.
    fn fj(&self) -> Option<OsString> {
        find_on_path("fj", &self.path).map(PathBuf::into_os_string)
    }

    /// `https://<host>/<owner>/<repo>/pulls/<n>`, from the `origin` remote.
    async fn built_url(
        &self,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<String, ForgeError> {
        let slug = self.slug_of(dir, "origin", cancel).await?;
        Ok(format!("https://{}/{slug}/pulls/{number}", self.host))
    }

    /// A pull request read with `fj pr view` alone (no `tea`): its state from the text, its URL
    /// built from the remote. `fj` prints no merge commit, so `merge_sha` stays empty.
    async fn pull_request_with_fj(
        &self,
        fj: &OsString,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<PullRequest, ForgeError> {
        let number_arg = number.to_string();
        let args = ["--host", &self.host, "pr", "view", &number_arg];
        let out = run(fj, &self.path, &dir.to_path_buf(), &args, cancel).await?;
        let state = state_from_fj(&out)
            .ok_or_else(|| failed(format!("fj pr view printed no pull request state: {out}")))?;
        let url = match text_url(&out) {
            Some(url) => url,
            None => self.built_url(dir, number, cancel).await?,
        };
        Ok(PullRequest {
            state,
            merge_sha: None,
            url,
        })
    }

    async fn status(
        &self,
        dir: &Path,
        branch: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<PullRequestStatus>, ForgeError> {
        if branch.is_empty() || branch.starts_with('-') {
            return Err(failed(format!("{branch:?} is not a branch name")));
        }
        let tea = self.need_tea("asking about a branch's pull request")?;
        let dir = dir.to_path_buf();
        let login = self.login(&tea, &dir, cancel).await?;
        let args = [
            "pr",
            "list",
            "--login",
            &login,
            "--state",
            "all",
            "--fields",
            "index,state,head",
            "--output",
            "json",
            "--limit",
            "100",
        ];
        let json = run(&tea, &self.path, &dir, &args, cancel).await?;
        let list = parse_json(&json, "pr list")?;
        // The newest pull request for the branch: the highest index.
        let Some(found) = list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|pr| text(pr, "head").as_deref() == Some(branch))
            .max_by_key(|pr| text(pr, "index").and_then(|i| i.parse::<i64>().ok()))
        else {
            return Ok(None);
        };
        let state = state_of(found)?;
        let head_ref_oid = match text(found, "index").and_then(|i| i.parse::<i64>().ok()) {
            Some(number) => head_sha(&self.view(&dir, number, cancel).await?),
            None => String::new(),
        };
        Ok(Some(PullRequestStatus {
            state,
            head_ref_oid,
        }))
    }
}

impl Forge for ForgejoForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::Forgejo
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
        dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequest, ForgeError>> {
        Box::pin(async move {
            if self.tea().is_none()
                && let Some(fj) = self.fj()
            {
                return self.pull_request_with_fj(&fj, dir, number, cancel).await;
            }
            let view = self.view(dir, number, cancel).await?;
            let state = state_of(&view)?;
            let merge_sha = (state == PullRequestState::Merged)
                .then(|| text(&view, "merge_commit_sha").or_else(|| text(&view, "merged_commit")))
                .flatten();
            let url = text(&view, "html_url")
                .or_else(|| text(&view, "url"))
                .unwrap_or_default();
            Ok(PullRequest {
                state,
                merge_sha,
                url,
            })
        })
    }

    fn update_pull_request_body<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            if self.tea().is_none()
                && let Some(fj) = self.fj()
            {
                // `fj pr edit` finds the repository from the worktree's remote.
                let number = number.to_string();
                let args = ["--host", &self.host, "pr", "edit", &number, "body", body];
                return run(&fj, &self.path, &dir.to_path_buf(), &args, cancel)
                    .await
                    .map(|_| ());
            }
            let slug = self.pr_slug(dir, number, cancel).await?;
            let data = json!({ "body": body }).to_string();
            let endpoint = format!("/repos/{slug}/pulls/{number}");
            self.api(
                &["--method", "PATCH", "--data", data.as_str()],
                &endpoint,
                cancel,
            )
            .await
            .map(|_| ())
        })
    }

    fn update_pull_request_base<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        base: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            let slug = self.pr_slug(dir, number, cancel).await?;
            let data = json!({ "base": base }).to_string();
            let endpoint = format!("/repos/{slug}/pulls/{number}");
            self.api(
                &["--method", "PATCH", "--data", data.as_str()],
                &endpoint,
                cancel,
            )
            .await
            .map(|_| ())
        })
    }

    fn comment_on_pull_request<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            let slug = self.pr_slug(dir, number, cancel).await?;
            let data = json!({ "body": body }).to_string();
            let endpoint = format!("/repos/{slug}/issues/{number}/comments");
            self.api(
                &["--method", "POST", "--data", data.as_str()],
                &endpoint,
                cancel,
            )
            .await
            .map(|_| ())
        })
    }

    fn squash_pr_number(&self, subject: &str) -> Option<i64> {
        Self::parse_squash_subject(subject)
    }

    fn pull_request_status<'a>(
        &'a self,
        dir: &'a Path,
        branch: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Option<PullRequestStatus>, ForgeError>> {
        Box::pin(self.status(dir, branch, cancel))
    }

    fn list_repositories<'a>(
        &'a self,
        owner: Option<&'a str>,
        query: &'a str,
        limit: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteRepository>, ForgeError>> {
        Box::pin(self.list(owner, query, limit, cancel))
    }

    fn list_owners<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<RemoteOwner>, ForgeError>> {
        Box::pin(self.owners(cancel))
    }

    fn create_repository<'a>(
        &'a self,
        request: &'a NewRemoteRepository,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<RemoteRepository, ForgeError>> {
        Box::pin(self.create(request, cancel))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    /// A directory of stub CLIs that append their argv to one `log`, and are the whole `PATH`.
    struct Bin {
        dir: tempfile::TempDir,
    }

    const FJ_VERSION: &str = r#"case "$1" in --version) echo "fj 0.6.1"; exit 0;; esac"#;
    const TEA_VERSION: &str = r#"case "$1" in --version) echo "tea version 0.10.1"; exit 0;; esac"#;
    const LOGINS: &str = r#"case "$1 $2" in "login list") echo '[{"name":"other","url":"https://elsewhere.org"},{"name":"mine","url":"https://git.example.com"}]'; exit 0;; esac"#;

    impl Bin {
        fn new() -> anyhow::Result<Self> {
            let bin = Self {
                dir: tempfile::tempdir()?,
            };
            bin.stub(
                "git",
                r#"case "$1" in remote) echo "git@git.example.com:acme/app.git";; esac"#,
            )?;
            Ok(bin)
        }

        /// A stub `name` that logs `name <argv>`, then runs `script`.
        fn stub(&self, name: &str, script: &str) -> anyhow::Result<()> {
            let path = self.dir.path().join(name);
            fs::write(
                &path,
                format!(
                    "#!/bin/sh\ncase \"$1\" in --version) ;; *) echo \"{name} $*\" >> \"${{0%/*}}/log\";; esac\n{script}\n"
                ),
            )?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(())
        }

        fn forge(&self, host: &str) -> ForgejoForge {
            ForgejoForge {
                git: self.dir.path().join("git").into(),
                path: self.dir.path().into(),
                host: host.to_owned(),
            }
        }

        fn log(&self) -> String {
            fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
        }
    }

    fn request(draft: bool) -> PullRequestRequest {
        PullRequestRequest {
            kind: ForgeKind::Forgejo,
            worktree: std::env::temp_dir(),
            remote: "origin".to_owned(),
            branch: "feat/x".to_owned(),
            base: "main".to_owned(),
            draft,
            head_sha: "abc".to_owned(),
            own_history: "abc".to_owned(),
            recorded_heads: Vec::new(),
            title: "feat: x".to_owned(),
            body: "the body".to_owned(),
        }
    }

    fn fj_create(bin: &Bin) -> anyhow::Result<()> {
        bin.stub(
            "fj",
            &format!(
                "{FJ_VERSION}\necho 'Created pull request'\necho 'https://git.example.com/acme/app/pulls/17'"
            ),
        )
    }

    fn tea_script(list: &str) -> String {
        format!(
            "{TEA_VERSION}\n{LOGINS}\ncase \"$1 $2\" in \"pr list\") echo '{list}'; exit 0;; \"pr create\") echo 'https://git.example.com/acme/app/pulls/23'; exit 0;; esac"
        )
    }

    #[tokio::test]
    async fn fj_is_used_when_installed_with_the_host_passed_explicitly() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        fj_create(&bin)?;
        let number = bin
            .forge("git.example.com")
            .open_pull_request(&request(false), &CancellationToken::new())
            .await?;
        assert_eq!(number, 17);
        let log = bin.log();
        assert!(
            log.contains("git push -- origin HEAD:refs/heads/feat/x"),
            "{log}"
        );
        assert!(
            log.contains(
                "fj --host git.example.com pr create --base main --head feat/x --body the body -- feat: x"
            ),
            "{log}"
        );
        assert!(!log.contains("tea"), "{log}");
        Ok(())
    }

    #[tokio::test]
    async fn fj_wins_over_tea_and_a_new_enough_tea_is_the_fallback() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        fj_create(&bin)?;
        bin.stub("tea", &tea_script("[]"))?;
        bin.forge("git.example.com")
            .open_pull_request(&request(false), &CancellationToken::new())
            .await?;
        let log = bin.log();
        assert!(log.contains("fj --host git.example.com pr create"), "{log}");
        assert!(!log.contains("tea pr create"), "{log}");

        // fj too old: tea.
        let bin = Bin::new()?;
        bin.stub("fj", r#"case "$1" in --version) echo "fj 0.5.0";; esac"#)?;
        bin.stub("tea", &tea_script("[]"))?;
        bin.forge("git.example.com")
            .open_pull_request(&request(false), &CancellationToken::new())
            .await?;
        assert!(!bin.log().contains("fj "), "{}", bin.log());
        Ok(())
    }

    #[tokio::test]
    async fn tea_is_the_fallback_when_fj_is_missing() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        bin.stub("tea", &tea_script("[]"))?;
        let number = bin
            .forge("git.example.com")
            .open_pull_request(&request(false), &CancellationToken::new())
            .await?;
        assert_eq!(number, 23);
        let log = bin.log();
        assert!(log.contains("tea login list --output json"), "{log}");
        assert!(
            log.contains(
                "tea pr create --login mine --repo acme/app --base main --head feat/x --title feat: x --description the body"
            ),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_wip_prefix_is_added_only_for_a_draft() -> anyhow::Result<()> {
        for (draft, title) in [(true, "-- WIP: feat: x"), (false, "-- feat: x")] {
            let bin = Bin::new()?;
            fj_create(&bin)?;
            bin.forge("git.example.com")
                .open_pull_request(&request(draft), &CancellationToken::new())
                .await?;
            assert!(bin.log().trim_end().ends_with(title), "{}", bin.log());
            assert!(!bin.log().contains("--draft"));

            let bin = Bin::new()?;
            bin.stub("tea", &tea_script("[]"))?;
            bin.forge("git.example.com")
                .open_pull_request(&request(draft), &CancellationToken::new())
                .await?;
            let want = if draft {
                "--title WIP: feat: x --description"
            } else {
                "--title feat: x --description"
            };
            assert!(bin.log().contains(want), "{}", bin.log());
        }
        Ok(())
    }

    #[tokio::test]
    async fn an_existing_open_pull_request_is_reused() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        fj_create(&bin)?;
        bin.stub(
            "tea",
            &tea_script(
                r#"[{"index":"4","head":"other"},{"index":"9","head":"feat/x","url":"u"}]"#,
            ),
        )?;
        let number = bin
            .forge("git.example.com")
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(number, 9);
        let log = bin.log();
        assert!(log.contains("tea pr list --login mine"), "{log}");
        assert!(!log.contains("pr create"), "{log}");
        Ok(())
    }

    #[tokio::test]
    async fn no_cli_a_failed_push_and_hostile_names_are_errors() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        let err = bin
            .forge("git.example.com")
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(why)) if why.contains("install `fj`")));

        fj_create(&bin)?;
        bin.stub("git", "echo rejected >&2; exit 1")?;
        let err = bin
            .forge("git.example.com")
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(why)) if why.contains("rejected")));
        assert!(!bin.log().contains("pr create"));

        let mut bad = request(true);
        bad.branch = "--force".to_owned();
        let err = bin
            .forge("git.example.com")
            .open_pull_request(&bad, &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(_))));
        Ok(())
    }

    #[tokio::test]
    async fn a_create_without_a_url_is_an_error() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        bin.stub("fj", &format!("{FJ_VERSION}\necho done"))?;
        let err = bin
            .forge("git.example.com")
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(why)) if why.contains("no pull request URL")));
        Ok(())
    }

    #[tokio::test]
    async fn pull_request_maps_state_and_merge_sha() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        let cases = [
            (
                r#"{"index":"3","state":"closed","merged":"true","merge_commit_sha":"m1","html_url":"u"}"#,
                PullRequestState::Merged,
                Some("m1"),
            ),
            (
                r#"{"state":"merged","merge_commit_sha":"","url":"u"}"#,
                PullRequestState::Merged,
                None,
            ),
            (
                r#"{"state":"open","merged":false,"url":"u"}"#,
                PullRequestState::Open,
                None,
            ),
            (
                r#"{"state":"closed","merged":false,"merge_commit_sha":"zzz","url":"u"}"#,
                PullRequestState::Closed,
                None,
            ),
        ];
        for (json, state, sha) in cases {
            let bin = Bin::new()?;
            bin.stub(
                "tea",
                &format!("{TEA_VERSION}\n{LOGINS}\ncase \"$1\" in pr) echo '{json}';; esac"),
            )?;
            let found = bin
                .forge("git.example.com")
                .pull_request(&dir, 3, &cancel)
                .await?;
            assert_eq!(found.state, state, "{json}");
            assert_eq!(found.merge_sha.as_deref(), sha, "{json}");
            assert_eq!(found.url, "u");
            assert!(
                bin.log().contains("tea pr 3 --login mine --output json"),
                "{}",
                bin.log()
            );
        }
        // Without either CLI there is nothing to ask.
        let bin = Bin::new()?;
        assert!(
            bin.forge("git.example.com")
                .pull_request(&dir, 3, &cancel)
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn fj_alone_creates_reads_and_edits_a_pull_request() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        // The create output has no URL, only the number.
        let bin = Bin::new()?;
        bin.stub(
            "fj",
            &format!(
                "{FJ_VERSION}\ncase \"$4\" in create) echo 'Created pull request #17';; view) printf 'Title\\nState: Merged\\n';; edit) ;; esac"
            ),
        )?;
        let forge = bin.forge("git.example.com");
        assert_eq!(forge.open_pull_request(&request(false), &cancel).await?, 17);
        let found = forge.pull_request(&dir, 17, &cancel).await?;
        assert_eq!(found.state, PullRequestState::Merged);
        assert_eq!(found.url, "https://git.example.com/acme/app/pulls/17");
        forge
            .update_pull_request_body(&dir, 17, "new body", &cancel)
            .await?;
        let log = bin.log();
        assert!(
            log.contains("fj --host git.example.com pr view 17"),
            "{log}"
        );
        assert!(
            log.contains("fj --host git.example.com pr edit 17 body new body"),
            "{log}"
        );
        assert!(!log.contains("tea"), "{log}");

        // A URL in the view text wins over the built one.
        let bin = Bin::new()?;
        bin.stub(
            "fj",
            &format!(
                "{FJ_VERSION}\necho 'https://git.example.com/other/thing/pulls/4'; echo 'Status: open'"
            ),
        )?;
        let found = bin
            .forge("git.example.com")
            .pull_request(&dir, 4, &cancel)
            .await?;
        assert_eq!(found.state, PullRequestState::Open);
        assert_eq!(found.url, "https://git.example.com/other/thing/pulls/4");
        Ok(())
    }

    #[test]
    fn fj_output_gives_a_number_and_a_state() {
        assert_eq!(
            pr_number_from_output("Created pull request #17\n"),
            Some(17)
        );
        assert_eq!(pr_number_from_output("done"), None);
        assert_eq!(
            state_from_fj("title\nstate: Closed\n"),
            Some(PullRequestState::Closed)
        );
        assert_eq!(state_from_fj("nothing"), None);
    }

    #[tokio::test]
    async fn status_reports_state_head_and_absence() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        let bin = Bin::new()?;
        bin.stub(
            "tea",
            &format!(
                "{TEA_VERSION}\n{LOGINS}\ncase \"$1 $2\" in \"pr list\") echo '[{{\"index\":\"2\",\"state\":\"closed\",\"head\":\"feat/x\"}},{{\"index\":\"5\",\"state\":\"open\",\"head\":\"feat/x\"}}]';; \"pr 5\") echo '{{\"state\":\"open\",\"head\":{{\"sha\":\"head1\"}}}}';; esac"
            ),
        )?;
        let status = bin
            .forge("git.example.com")
            .pull_request_status(&dir, "feat/x", &cancel)
            .await?;
        assert_eq!(
            status,
            Some(PullRequestStatus {
                state: PullRequestState::Open,
                head_ref_oid: "head1".to_owned()
            })
        );
        assert_eq!(
            bin.forge("git.example.com")
                .pull_request_status(&dir, "nope", &cancel)
                .await?,
            None
        );
        Ok(())
    }

    #[test]
    fn a_pull_url_gives_its_number() {
        assert_eq!(
            pr_number_from_url("https://codeberg.org/o/r/pulls/42\n"),
            Some(42)
        );
        assert_eq!(
            pr_number_from_url("Creating...\nhttps://git.x.io/a/b/pulls/7?x=1"),
            Some(7)
        );
        assert_eq!(pr_number_from_url("https://github.com/o/r/pull/3"), None);
        assert_eq!(pr_number_from_url("nope"), None);
    }

    #[test]
    fn squash_subjects_end_in_the_number_as_on_github() {
        let parse = ForgejoForge::parse_squash_subject;
        assert_eq!(parse("feat(x): thing (#42)"), Some(42));
        assert_eq!(parse("feat: thing (#42)  "), Some(42));
        assert_eq!(parse("feat: thing (!42)"), None);
        assert_eq!(parse("feat: thing (#0)"), None);
        assert_eq!(parse("feat: thing"), None);
    }

    const API_REPO: &str = r#"{"name":"app","full_name":"acme/app","owner":{"login":"acme"},
      "ssh_url":"git@git.example.com:acme/app.git","clone_url":"https://git.example.com/acme/app.git",
      "html_url":"https://git.example.com/acme/app","private":true,"default_branch":"trunk"}"#;

    /// `tea` answering `tea api` from recorded Forgejo output, by the endpoint it was given last.
    fn tea_api() -> String {
        format!(
            r#"{TEA_VERSION}
{LOGINS}
for last; do :; done
case "$last" in
  /user) echo '{{"login":"octo"}}';;
  /user/orgs?limit=50) echo '[{{"username":"acme","id":2}},{{"name":"old-style"}}]';;
  /user/repos?limit=50) echo '[{API_REPO}]';;
  /orgs/ghosts/repos?limit=50) echo 'not an organization' >&2; exit 1;;
  /users/ghosts/repos?limit=50) echo '[{API_REPO}]';;
  /orgs/acme/repos?limit=50) echo '[{API_REPO}]';;
  /orgs/acme/repos|/user/repos) echo '{API_REPO}';;
esac"#
        )
    }

    #[test]
    fn repositories_parse_from_the_rest_shape_and_the_search_wrapper() -> Result<(), ForgeError> {
        let expected = RemoteRepository {
            owner: "acme".to_owned(),
            name: "app".to_owned(),
            clone_url_ssh: "git@git.example.com:acme/app.git".to_owned(),
            clone_url_https: "https://git.example.com/acme/app.git".to_owned(),
            web_url: "https://git.example.com/acme/app".to_owned(),
            private: true,
            default_branch: "trunk".to_owned(),
        };
        assert_eq!(
            parse_repositories(&format!("[{API_REPO}]"))?,
            std::slice::from_ref(&expected)
        );
        assert_eq!(
            parse_repositories(&format!(r#"{{"ok":true,"data":[{API_REPO}]}}"#))?,
            [expected]
        );
        // A repository with no branch yet, and an owner only in `full_name`.
        let bare = parse_repositories(r#"[{"name":"x","full_name":"o/x","private":"false"}]"#)?;
        assert_eq!(bare[0].owner, "o");
        assert_eq!(bare[0].default_branch, "main");
        assert!(!bare[0].private);
        assert!(parse_repositories("{}").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn the_accounts_own_repositories_come_from_user_repos() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        bin.stub("tea", &tea_api())?;
        let found = bin
            .forge("git.example.com")
            .list_repositories(None, "app", 10, &CancellationToken::new())
            .await?;
        assert_eq!(found.len(), 1);
        let log = bin.log();
        assert!(log.contains("tea login list --output json"), "{log}");
        assert!(
            log.contains("tea api --login mine /user/repos?limit=50"),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_owner_that_is_not_an_organization_is_asked_as_a_user() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        bin.stub("tea", &tea_api())?;
        let found = bin
            .forge("git.example.com")
            .list_repositories(Some("ghosts"), "", 50, &CancellationToken::new())
            .await?;
        assert_eq!(found.len(), 1);
        assert!(
            bin.log().contains("/users/ghosts/repos?limit=50"),
            "{}",
            bin.log()
        );
        Ok(())
    }

    #[tokio::test]
    async fn owners_are_the_user_then_their_organizations() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        bin.stub("tea", &tea_api())?;
        let owners = bin
            .forge("git.example.com")
            .list_owners(&CancellationToken::new())
            .await?;
        let ids: Vec<_> = owners.iter().map(|o| (o.id.as_str(), o.kind)).collect();
        assert_eq!(
            ids,
            [
                ("octo", OwnerKind::Personal),
                ("acme", OwnerKind::Org),
                ("old-style", OwnerKind::Org)
            ]
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_is_posted_to_the_user_or_to_an_organization() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        bin.stub("tea", &tea_api())?;
        let forge = bin.forge("git.example.com");
        let mut request = NewRemoteRepository {
            owner: None,
            name: "app".to_owned(),
            private: true,
            description: "A thing".to_owned(),
        };
        let created = forge
            .create_repository(&request, &CancellationToken::new())
            .await?;
        assert_eq!(created.name, "app");
        let log = bin.log();
        assert!(
            log.contains(
                r#"--method POST --data {"auto_init":false,"description":"A thing","name":"app","private":true} /user/repos"#
            ),
            "{log}"
        );
        request.owner = Some("acme".to_owned());
        forge
            .create_repository(&request, &CancellationToken::new())
            .await?;
        assert!(bin.log().contains("/orgs/acme/repos"), "{}", bin.log());
        // The account's own name is still `/user/repos`.
        request.owner = Some("OCTO".to_owned());
        forge
            .create_repository(&request, &CancellationToken::new())
            .await?;
        assert!(!bin.log().contains("/orgs/OCTO/repos"), "{}", bin.log());
        Ok(())
    }

    #[tokio::test]
    async fn without_tea_listing_says_what_to_install() -> anyhow::Result<()> {
        let bin = Bin::new()?;
        fj_create(&bin)?;
        let err = bin
            .forge("git.example.com")
            .list_owners(&CancellationToken::new())
            .await
            .err()
            .map(|err| err.to_string())
            .unwrap_or_default();
        assert!(err.contains("needs `tea`"), "{err}");
        Ok(())
    }
}
