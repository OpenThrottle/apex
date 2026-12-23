//! GitHub through the `gh` CLI, pushing with `git`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_store::domain::{ForgeKind, NewRemoteRepository, OwnerKind, RemoteOwner, RemoteRepository};
use serde::Deserialize;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::remote::{self, FALLBACK_BRANCH};
use super::{
    BoxFuture, FailedCheck, Forge, ForgeError, PullRequest, PullRequestActivity,
    PullRequestRequest, PullRequestReviewNote, PullRequestState, PullRequestStatus,
};

/// The host `gh` talks to when `GH_HOST` is not set.
const DEFAULT_HOST: &str = "github.com";

/// GitHub through the `gh` CLI, pushing with `git`.
#[derive(Clone, Debug)]
pub struct GhForge {
    pub git: OsString,
    pub gh: OsString,
    /// The GitHub Enterprise host (`git.example.com`), `None` for github.com. Passed to `gh` as
    /// `GH_HOST`, for the calls that are not about a checkout (listing and creating).
    pub host: Option<String>,
}

impl Default for GhForge {
    fn default() -> Self {
        Self {
            git: "git".into(),
            gh: "gh".into(),
            host: None,
        }
    }
}

/// Run a program in `dir` with a typed argv; its stdout on success.
async fn run(
    program: &OsString,
    dir: &PathBuf,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<String, ForgeError> {
    run_on(program, dir, args, None, cancel).await
}

/// [`run`] with `GH_HOST` set to `host` when given.
async fn run_on(
    program: &OsString,
    dir: &PathBuf,
    args: &[&str],
    host: Option<&str>,
    cancel: &CancellationToken,
) -> Result<String, ForgeError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(host) = host {
        command.env("GH_HOST", host);
    }
    let output = tokio::select! {
        output = command.output() => output.map_err(|err| ForgeError::Failed(format!(
            "could not run {}: {err}", program.to_string_lossy()
        )))?,
        () = cancel.cancelled() => return Err(ForgeError::Cancelled),
    };
    if !output.status.success() {
        return Err(ForgeError::Failed(format!(
            "{} {} failed: {}",
            program.to_string_lossy(),
            args.iter().take(2).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The number at the end of a pull request URL (`https://github.com/o/r/pull/12` is 12).
fn pr_number_from_url(url: &str) -> Option<i64> {
    url.trim()
        .lines()
        .rev()
        .find_map(|line| line.trim().rsplit('/').next()?.parse::<i64>().ok())
        .filter(|number| *number > 0)
}

/// What `gh pr view <n> --json state,mergeCommit,url` prints.
#[derive(Deserialize)]
struct View {
    state: PullRequestState,
    #[serde(rename = "mergeCommit")]
    merge_commit: Option<MergeCommit>,
    url: String,
}

/// What `gh pr view --json headRefOid,mergeable,statusCheckRollup,reviews,comments` prints.
#[derive(Deserialize)]
struct ActivityView {
    #[serde(rename = "headRefOid", default)]
    head_ref_oid: String,
    #[serde(default)]
    mergeable: String,
    #[serde(rename = "statusCheckRollup", default)]
    checks: Vec<Rollup>,
    #[serde(default)]
    reviews: Vec<ReviewJson>,
    #[serde(default)]
    comments: Vec<CommentJson>,
}

/// A check run or a commit status in `statusCheckRollup`.
#[derive(Deserialize)]
struct Rollup {
    name: Option<String>,
    context: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
    #[serde(rename = "detailsUrl")]
    details_url: Option<String>,
    #[serde(rename = "targetUrl")]
    target_url: Option<String>,
    #[serde(rename = "workflowName")]
    workflow_name: Option<String>,
}

#[derive(Deserialize)]
struct Author {
    login: Option<String>,
}

#[derive(Deserialize)]
struct ReviewJson {
    id: String,
    author: Option<Author>,
    #[serde(default)]
    state: String,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
struct CommentJson {
    id: String,
    author: Option<Author>,
    #[serde(default)]
    body: String,
    url: Option<String>,
}

/// An entry of `repos/{owner}/{repo}/pulls/{n}/comments`.
#[derive(Deserialize)]
struct LineComment {
    id: i64,
    user: Option<LineUser>,
    #[serde(default)]
    body: String,
    html_url: Option<String>,
}

#[derive(Deserialize)]
struct LineUser {
    login: Option<String>,
}

impl ActivityView {
    fn into_activity(self, viewer: Option<String>, lines: Vec<LineComment>) -> PullRequestActivity {
        let failed_checks = self
            .checks
            .into_iter()
            .filter(|check| {
                matches!(
                    check.conclusion.as_deref(),
                    Some("FAILURE" | "TIMED_OUT" | "STARTUP_FAILURE")
                ) || matches!(check.state.as_deref(), Some("FAILURE" | "ERROR"))
            })
            .map(|check| {
                let name = check.name.or(check.context).unwrap_or_default();
                let name = match check.workflow_name.filter(|workflow| !workflow.is_empty()) {
                    Some(workflow) => format!("{workflow} / {name}"),
                    None => name,
                };
                FailedCheck {
                    name,
                    summary: check
                        .conclusion
                        .or(check.state)
                        .map(|result| result.to_lowercase().replace('_', " ")),
                    url: check
                        .details_url
                        .or(check.target_url)
                        .filter(|url| !url.is_empty()),
                }
            })
            .collect();
        let login = |author: Option<Author>| {
            author
                .and_then(|author| author.login)
                .unwrap_or_else(|| "someone".to_owned())
        };
        let mut reviews = Vec::new();
        for review in self.reviews {
            // A pending review is its author's draft; a comment-only review with no text is the
            // wrapper of line comments, which are read apart.
            if review.state == "PENDING" || (review.state == "COMMENTED" && review.body.is_empty())
            {
                continue;
            }
            reviews.push(PullRequestReviewNote {
                id: format!("review:{}", review.id),
                author: login(review.author),
                verdict: Some(review.state),
                body: review.body,
                url: None,
            });
        }
        for comment in self.comments {
            reviews.push(PullRequestReviewNote {
                id: format!("comment:{}", comment.id),
                author: login(comment.author),
                verdict: None,
                body: comment.body,
                url: comment.url,
            });
        }
        for line in lines {
            reviews.push(PullRequestReviewNote {
                id: format!("line:{}", line.id),
                author: line
                    .user
                    .and_then(|user| user.login)
                    .unwrap_or_else(|| "someone".to_owned()),
                verdict: None,
                body: line.body,
                url: line.html_url,
            });
        }
        PullRequestActivity {
            head_sha: self.head_ref_oid,
            viewer,
            failed_checks,
            reviews,
            conflicting: self.mergeable == "CONFLICTING",
        }
    }
}

#[derive(Deserialize)]
struct MergeCommit {
    oid: String,
}

/// The fields `gh repo list|view --json` is asked for.
const REPO_FIELDS: &str = "name,owner,url,sshUrl,isPrivate,defaultBranchRef";

/// What `gh repo list|view --json name,owner,url,sshUrl,isPrivate,defaultBranchRef` prints for one
/// repository.
#[derive(Deserialize)]
struct Repo {
    name: String,
    owner: Login,
    url: String,
    #[serde(rename = "sshUrl", default)]
    ssh_url: String,
    #[serde(rename = "isPrivate", default)]
    is_private: bool,
    /// `null` for an empty repository.
    #[serde(rename = "defaultBranchRef")]
    default_branch: Option<Branch>,
}

#[derive(Deserialize)]
struct Login {
    login: String,
}

#[derive(Deserialize)]
struct Branch {
    name: String,
}

impl From<Repo> for RemoteRepository {
    fn from(repo: Repo) -> Self {
        Self {
            owner: repo.owner.login,
            name: repo.name,
            clone_url_ssh: repo.ssh_url,
            clone_url_https: format!("{}.git", repo.url.trim_end_matches('/')),
            web_url: repo.url,
            private: repo.is_private,
            default_branch: repo
                .default_branch
                .map_or_else(|| FALLBACK_BRANCH.to_owned(), |branch| branch.name),
        }
    }
}

/// `gh repo list --json ...` output: a JSON array of repositories.
fn parse_repositories(json: &str) -> Result<Vec<RemoteRepository>, ForgeError> {
    serde_json::from_str::<Vec<Repo>>(json.trim())
        .map(|repos| repos.into_iter().map(RemoteRepository::from).collect())
        .map_err(|err| ForgeError::Failed(format!("gh repo list printed odd JSON: {err}")))
}

/// `gh repo view --json ...` output: one repository.
fn parse_repository(json: &str) -> Result<RemoteRepository, ForgeError> {
    serde_json::from_str::<Repo>(json.trim())
        .map(RemoteRepository::from)
        .map_err(|err| ForgeError::Failed(format!("gh repo view printed odd JSON: {err}")))
}

/// The owners from `gh api user` (a JSON object) and `gh api user/orgs` (an array): the account
/// first, then its organizations.
fn parse_owners(user: &str, orgs: &str) -> Result<Vec<RemoteOwner>, ForgeError> {
    #[derive(Deserialize)]
    struct Account {
        login: String,
    }
    let user: Account = serde_json::from_str(user.trim())
        .map_err(|err| ForgeError::Failed(format!("gh api user printed odd JSON: {err}")))?;
    let orgs: Vec<Account> = serde_json::from_str(orgs.trim())
        .map_err(|err| ForgeError::Failed(format!("gh api user/orgs printed odd JSON: {err}")))?;
    let owner = |account: Account, kind| RemoteOwner {
        display: account.login.clone(),
        id: account.login,
        kind,
    };
    Ok(std::iter::once(owner(user, OwnerKind::Personal))
        .chain(orgs.into_iter().map(|org| owner(org, OwnerKind::Org)))
        .collect())
}

/// `owner/name` from the URL `gh repo create` prints (`https://github.com/o/r`).
fn slug_from_url(output: &str) -> Option<String> {
    output.lines().rev().find_map(|line| {
        let rest = line.trim().split_once("://")?.1;
        let mut parts = rest.split('/').skip(1);
        let (owner, name) = (parts.next()?, parts.next()?);
        let name = name.strip_suffix(".git").unwrap_or(name);
        (!owner.is_empty() && !name.is_empty()).then(|| format!("{owner}/{name}"))
    })
}

impl GhForge {
    /// A forge for the GitHub at `host`; github.com (or none) needs no `GH_HOST`.
    #[must_use]
    pub fn for_host(host: Option<&str>) -> Self {
        Self {
            host: host
                .map(str::trim)
                .filter(|host| !host.is_empty() && !host.eq_ignore_ascii_case(DEFAULT_HOST))
                .map(str::to_owned),
            ..Self::default()
        }
    }

    async fn gh(&self, args: &[&str], cancel: &CancellationToken) -> Result<String, ForgeError> {
        run_on(
            &self.gh,
            &remote::scratch_dir(),
            args,
            self.host.as_deref(),
            cancel,
        )
        .await
    }

    /// `gh repo list [owner] --json ...`, filtered by `query` here (`gh` has no search flag).
    async fn list(
        &self,
        owner: Option<&str>,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<RemoteRepository>, ForgeError> {
        let fetch = remote::fetch_limit(query, limit).to_string();
        let mut args = vec!["repo", "list"];
        if let Some(owner) = owner {
            remote::check_name("owner", owner)?;
            args.push(owner);
        }
        args.extend(["--limit", &fetch, "--no-archived", "--json", REPO_FIELDS]);
        let repositories = parse_repositories(&self.gh(&args, cancel).await?)?;
        Ok(remote::narrow(repositories, query, limit))
    }

    /// `gh api user` and `gh api user/orgs`.
    async fn owners(&self, cancel: &CancellationToken) -> Result<Vec<RemoteOwner>, ForgeError> {
        let user = self.gh(&["api", "user"], cancel).await?;
        let orgs = self.gh(&["api", "user/orgs?per_page=100"], cancel).await?;
        parse_owners(&user, &orgs)
    }

    /// `gh repo create [owner/]name`, then `gh repo view` for what it made.
    async fn create(
        &self,
        request: &NewRemoteRepository,
        cancel: &CancellationToken,
    ) -> Result<RemoteRepository, ForgeError> {
        remote::check_name("repository", &request.name)?;
        let slug = match request.owner.as_deref() {
            Some(owner) => {
                remote::check_name("owner", owner)?;
                format!("{owner}/{}", request.name)
            }
            None => request.name.clone(),
        };
        let mut args = vec![
            "repo",
            "create",
            &slug,
            if request.private {
                "--private"
            } else {
                "--public"
            },
        ];
        let description = request.description.trim();
        if !description.is_empty() {
            args.extend(["--description", description]);
        }
        let out = self.gh(&args, cancel).await?;
        let slug = slug_from_url(&out).unwrap_or(slug);
        parse_repository(
            &self
                .gh(&["repo", "view", &slug, "--json", REPO_FIELDS], cancel)
                .await?,
        )
    }
}

impl GhForge {
    /// The pull request number a GitHub squash commit's subject ends with: `feat: x (#123)` is 123.
    #[must_use]
    pub fn parse_squash_subject(subject: &str) -> Option<i64> {
        let digits = subject.trim_end().strip_suffix(')')?;
        let (_, number) = digits.rsplit_once("(#")?;
        let number: i64 = number.parse().ok()?;
        (number >= 1).then_some(number)
    }

    /// `gh pr view <number> --json state,mergeCommit,url`, run in `dir`.
    async fn view(
        &self,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<PullRequest, ForgeError> {
        let number = number.to_string();
        let args = ["pr", "view", &number, "--json", "state,mergeCommit,url"];
        let json = run(&self.gh, &dir.to_path_buf(), &args, cancel).await?;
        let view: View = serde_json::from_str(json.trim())
            .map_err(|err| ForgeError::Failed(format!("gh pr view printed odd JSON: {err}")))?;
        Ok(PullRequest {
            state: view.state,
            merge_sha: view.merge_commit.map(|commit| commit.oid),
            url: view.url,
        })
    }

    /// `gh pr view <number> --json headRefOid,mergeable,statusCheckRollup,reviews,comments`, the
    /// signed-in login and the line comments, run in `dir`.
    async fn activity(
        &self,
        dir: &Path,
        number: i64,
        cancel: &CancellationToken,
    ) -> Result<PullRequestActivity, ForgeError> {
        let dir = dir.to_path_buf();
        let number = number.to_string();
        let fields = "headRefOid,mergeable,statusCheckRollup,reviews,comments";
        let json = run(
            &self.gh,
            &dir,
            &["pr", "view", &number, "--json", fields],
            cancel,
        )
        .await?;
        let view: ActivityView = serde_json::from_str(json.trim())
            .map_err(|err| ForgeError::Failed(format!("gh pr view printed odd JSON: {err}")))?;
        // The login and the line comments are extras: a failure leaves them out.
        let viewer = match run(&self.gh, &dir, &["api", "user", "--jq", ".login"], cancel).await {
            Ok(login) => Some(login.trim().to_owned()).filter(|login| !login.is_empty()),
            Err(ForgeError::Cancelled) => return Err(ForgeError::Cancelled),
            Err(_) => None,
        };
        let path = format!("repos/{{owner}}/{{repo}}/pulls/{number}/comments");
        let lines = match run(&self.gh, &dir, &["api", &path, "--paginate"], cancel).await {
            Ok(json) => serde_json::from_str::<Vec<LineComment>>(json.trim()).unwrap_or_default(),
            Err(ForgeError::Cancelled) => return Err(ForgeError::Cancelled),
            Err(_) => Vec::new(),
        };
        Ok(view.into_activity(viewer, lines))
    }

    /// `gh pr view <branch> --json state,headRefOid`, run in `dir`.
    async fn status(
        &self,
        dir: &Path,
        branch: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<PullRequestStatus>, ForgeError> {
        if branch.is_empty() || branch.starts_with('-') {
            return Err(ForgeError::Failed(format!(
                "{branch:?} is not a branch name"
            )));
        }
        let dir = dir.to_path_buf();
        let args = ["pr", "view", branch, "--json", "state,headRefOid"];
        match run(&self.gh, &dir, &args, cancel).await {
            Ok(json) => serde_json::from_str(json.trim())
                .map(Some)
                .map_err(|err| ForgeError::Failed(format!("gh pr view printed odd JSON: {err}"))),
            // `gh` exits non-zero both when there is no pull request and when it cannot work;
            // the first is an answer, the second is not.
            Err(ForgeError::Failed(why)) if why.contains("no pull requests found") => Ok(None),
            Err(err) => Err(err),
        }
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
                return Err(ForgeError::Failed(format!("{name:?} is not a {what} name")));
            }
        }
        // Pushed through the shared helper: plain, or a lease over the loop's own earlier squash.
        super::push_branch(&self.git, None, request, cancel).await?;
        if let Ok(number) = run(
            &self.gh,
            &request.worktree,
            &[
                "pr",
                "view",
                &request.branch,
                "--json",
                "number",
                "--jq",
                ".number",
            ],
            cancel,
        )
        .await
            && let Ok(number) = number.trim().parse::<i64>()
        {
            return Ok(number);
        }
        let mut args = vec!["pr", "create"];
        if request.draft {
            args.push("--draft");
        }
        args.extend([
            "--base",
            &request.base,
            "--head",
            &request.branch,
            "--title",
            &request.title,
            "--body",
            &request.body,
        ]);
        let url = run(&self.gh, &request.worktree, &args, cancel).await?;
        pr_number_from_url(&url).ok_or_else(|| {
            ForgeError::Failed(format!("gh pr create printed no pull request URL: {url}"))
        })
    }
}

impl Forge for GhForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitHub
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
        Box::pin(self.view(dir, number, cancel))
    }

    fn pull_request_activity<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<PullRequestActivity, ForgeError>> {
        Box::pin(self.activity(dir, number, cancel))
    }

    fn update_pull_request_body<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        body: &'a str,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), ForgeError>> {
        Box::pin(async move {
            let number = number.to_string();
            let args = ["pr", "edit", &number, "--body", body];
            run(&self.gh, &dir.to_path_buf(), &args, cancel)
                .await
                .map(|_| ())
        })
    }

    fn pull_request_body<'a>(
        &'a self,
        dir: &'a Path,
        number: i64,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<String, ForgeError>> {
        Box::pin(async move {
            let number = number.to_string();
            let args = ["pr", "view", &number, "--json", "body", "--jq", ".body"];
            run(&self.gh, &dir.to_path_buf(), &args, cancel).await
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
            let number = number.to_string();
            let args = ["pr", "edit", &number, "--base", base];
            run(&self.gh, &dir.to_path_buf(), &args, cancel)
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
            let number = number.to_string();
            let args = ["pr", "comment", &number, "--body", body];
            run(&self.gh, &dir.to_path_buf(), &args, cancel)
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

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = r#"[
      {"name":"app","owner":{"id":"MDQ6","login":"octo"},"url":"https://github.com/octo/app",
       "sshUrl":"git@github.com:octo/app.git","isPrivate":true,
       "defaultBranchRef":{"name":"trunk"}},
      {"name":"empty","owner":{"id":"MDQ6","login":"octo"},"url":"https://github.com/octo/empty",
       "sshUrl":"git@github.com:octo/empty.git","isPrivate":false,"defaultBranchRef":null}
    ]"#;

    #[test]
    fn a_repo_list_maps_every_field_and_defaults_an_empty_branch() -> Result<(), ForgeError> {
        let repos = parse_repositories(LIST)?;
        assert_eq!(
            repos[0],
            RemoteRepository {
                owner: "octo".to_owned(),
                name: "app".to_owned(),
                clone_url_ssh: "git@github.com:octo/app.git".to_owned(),
                clone_url_https: "https://github.com/octo/app.git".to_owned(),
                web_url: "https://github.com/octo/app".to_owned(),
                private: true,
                default_branch: "trunk".to_owned(),
            }
        );
        assert_eq!(repos[1].default_branch, "main");
        assert!(!repos[1].private);
        assert!(parse_repositories("not json").is_err());
        Ok(())
    }

    #[test]
    fn owners_put_the_account_first_then_its_organizations() -> Result<(), ForgeError> {
        let owners = parse_owners(
            r#"{"login":"octo","id":1}"#,
            r#"[{"login":"acme"},{"login":"widgets"}]"#,
        )?;
        let ids: Vec<_> = owners.iter().map(|o| (o.id.as_str(), o.kind)).collect();
        assert_eq!(
            ids,
            [
                ("octo", OwnerKind::Personal),
                ("acme", OwnerKind::Org),
                ("widgets", OwnerKind::Org)
            ]
        );
        Ok(())
    }

    #[test]
    fn the_created_repository_is_found_in_the_url_gh_prints() {
        assert_eq!(
            slug_from_url("https://github.com/octo/new\n").as_deref(),
            Some("octo/new")
        );
        assert_eq!(
            slug_from_url("Created\nhttps://ghe.example.com/acme/x.git").as_deref(),
            Some("acme/x")
        );
        assert_eq!(slug_from_url("nope"), None);
    }

    #[test]
    fn gh_pr_view_json_parses() -> Result<(), serde_json::Error> {
        let status: PullRequestStatus =
            serde_json::from_str(r#"{"headRefOid":"abc123","state":"MERGED"}"#)?;
        assert_eq!(status.state, PullRequestState::Merged);
        assert_eq!(status.head_ref_oid, "abc123");
        Ok(())
    }

    #[test]
    fn the_view_json_maps_state_and_merge_commit() -> Result<(), serde_json::Error> {
        let merged: View = serde_json::from_str(
            r#"{"state":"MERGED","mergeCommit":{"oid":"abc"},"url":"https://github.com/o/r/pull/3"}"#,
        )?;
        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(merged.merge_commit.map(|c| c.oid).as_deref(), Some("abc"));
        let open: View = serde_json::from_str(
            r#"{"state":"OPEN","mergeCommit":null,"url":"https://github.com/o/r/pull/4"}"#,
        )?;
        assert_eq!(open.state, PullRequestState::Open);
        assert!(open.merge_commit.is_none());
        Ok(())
    }

    #[test]
    fn a_pr_url_gives_its_number() {
        assert_eq!(
            pr_number_from_url("https://github.com/o/r/pull/42\n"),
            Some(42)
        );
        assert_eq!(
            pr_number_from_url("Creating...\nhttps://github.com/o/r/pull/7"),
            Some(7)
        );
        assert_eq!(pr_number_from_url("nope"), None);
    }

    #[test]
    fn a_squash_subject_ends_with_the_number() {
        let parse = GhForge::parse_squash_subject;
        assert_eq!(parse("feat(x): thing (#42)"), Some(42));
        assert_eq!(parse("feat: thing (#42)  "), Some(42));
        assert_eq!(parse("feat: thing (#42) more"), None);
        assert_eq!(parse("feat: thing (#0)"), None);
        assert_eq!(parse("feat: thing (#x)"), None);
        assert_eq!(parse("feat: thing"), None);
    }
}

#[cfg(all(test, unix))]
mod remote_tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const REPO: &str = r#"{"name":"new","owner":{"login":"acme"},"url":"https://github.com/acme/new","sshUrl":"git@github.com:acme/new.git","isPrivate":true,"defaultBranchRef":null}"#;

    /// A `gh` stub that logs `GH_HOST` and its argv, and answers from recorded output.
    struct Gh {
        dir: tempfile::TempDir,
    }

    impl Gh {
        fn new() -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let script = format!(
                r#"#!/bin/sh
echo "host=${{GH_HOST:-}} $*" >> "$0.log"
case "$1 $2" in
  "repo list") echo '[{{"name":"app","owner":{{"login":"acme"}},"url":"https://github.com/acme/app","sshUrl":"git@github.com:acme/app.git","isPrivate":false,"defaultBranchRef":{{"name":"main"}}}},{{"name":"site","owner":{{"login":"acme"}},"url":"https://github.com/acme/site","sshUrl":"git@github.com:acme/site.git","isPrivate":false,"defaultBranchRef":{{"name":"main"}}}}]';;
  "api user") echo '{{"login":"octo"}}';;
  "api user/orgs?per_page=100") echo '[{{"login":"acme"}}]';;
  "repo create") echo 'https://github.com/acme/new';;
  "repo view") echo '{REPO}';;
  *) echo "unexpected: $*" >&2; exit 1;;
esac
"#
            );
            let path = dir.path().join("gh");
            fs::write(&path, script)?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(Self { dir })
        }

        fn forge(&self, host: Option<&str>) -> GhForge {
            GhForge {
                gh: self.dir.path().join("gh").into(),
                ..GhForge::for_host(host)
            }
        }

        fn log(&self) -> String {
            fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default()
        }
    }

    #[tokio::test]
    async fn listing_asks_gh_for_the_owner_and_filters_by_query() -> anyhow::Result<()> {
        let gh = Gh::new()?;
        let found = gh
            .forge(None)
            .list_repositories(Some("acme"), "site", 20, &CancellationToken::new())
            .await?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "site");
        let log = gh.log();
        assert!(
            log.contains(&format!(
                "host= repo list acme --limit 100 --no-archived --json {REPO_FIELDS}"
            )),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_query_asks_for_exactly_the_limit() -> anyhow::Result<()> {
        let gh = Gh::new()?;
        let found = gh
            .forge(None)
            .list_repositories(None, "", 1, &CancellationToken::new())
            .await?;
        assert_eq!(found.len(), 1);
        assert!(gh.log().contains("repo list --limit 1 "), "{}", gh.log());
        Ok(())
    }

    #[tokio::test]
    async fn owners_ask_the_user_and_their_organizations() -> anyhow::Result<()> {
        let gh = Gh::new()?;
        let owners = gh
            .forge(None)
            .list_owners(&CancellationToken::new())
            .await?;
        assert_eq!(owners.len(), 2);
        assert_eq!(owners[0].kind, OwnerKind::Personal);
        assert_eq!(owners[1].id, "acme");
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_is_created_then_read_back() -> anyhow::Result<()> {
        let gh = Gh::new()?;
        let request = NewRemoteRepository {
            owner: Some("acme".to_owned()),
            name: "new".to_owned(),
            private: true,
            description: "A thing".to_owned(),
        };
        let created = gh
            .forge(None)
            .create_repository(&request, &CancellationToken::new())
            .await?;
        assert_eq!(created.owner, "acme");
        assert_eq!(created.default_branch, "main");
        let log = gh.log();
        assert!(
            log.contains("repo create acme/new --private --description A thing"),
            "{log}"
        );
        assert!(log.contains("repo view acme/new --json"), "{log}");
        Ok(())
    }

    #[tokio::test]
    async fn an_enterprise_host_is_passed_and_a_hostile_name_is_refused() -> anyhow::Result<()> {
        let gh = Gh::new()?;
        gh.forge(Some("git.example.com"))
            .list_owners(&CancellationToken::new())
            .await?;
        assert!(
            gh.log().contains("host=git.example.com api user"),
            "{}",
            gh.log()
        );
        let hostile = NewRemoteRepository {
            owner: None,
            name: "--web".to_owned(),
            private: false,
            description: String::new(),
        };
        assert!(
            gh.forge(None)
                .create_repository(&hostile, &CancellationToken::new())
                .await
                .is_err()
        );
        Ok(())
    }
}
