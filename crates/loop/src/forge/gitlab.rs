//! GitLab through the `glab` CLI, pushing with `git`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_store::domain::{ForgeKind, NewRemoteRepository, OwnerKind, RemoteOwner, RemoteRepository};
use serde::Deserialize;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::remote::{self, FALLBACK_BRANCH};
use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestRequest, PullRequestState,
    PullRequestStatus,
};

/// The host `glab` talks to when `GITLAB_HOST` is not set.
const DEFAULT_HOST: &str = "gitlab.com";

/// GitLab through the `glab` CLI, pushing with `git`. A merge request is this forge's pull request.
#[derive(Clone, Debug)]
pub struct GlabForge {
    pub git: OsString,
    pub glab: OsString,
    /// The self-hosted GitLab's host (`git.example.com`), `None` for gitlab.com. Passed to `glab`
    /// as `GITLAB_HOST`; no `glab` config file is written.
    pub host: Option<String>,
}

impl Default for GlabForge {
    fn default() -> Self {
        Self {
            git: "git".into(),
            glab: "glab".into(),
            host: None,
        }
    }
}

/// Run a program in `dir` with a typed argv; its stdout on success. `host` becomes `GITLAB_HOST`.
async fn run(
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
        .env("NO_PROMPT", "1")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    if let Some(host) = host {
        command.env("GITLAB_HOST", format!("https://{host}"));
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

/// The iid in a merge request URL (`https://gitlab.com/g/p/-/merge_requests/12` is 12).
fn mr_iid_from_url(text: &str) -> Option<i64> {
    text.lines().rev().find_map(|line| {
        let (_, rest) = line.rsplit_once("/-/merge_requests/")?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<i64>().ok().filter(|iid| *iid > 0)
    })
}

/// A merge request's state as GitLab names it.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum MrState {
    Opened,
    Closed,
    Locked,
    Merged,
}

impl From<MrState> for PullRequestState {
    fn from(state: MrState) -> Self {
        match state {
            MrState::Opened | MrState::Locked => Self::Open,
            MrState::Closed => Self::Closed,
            MrState::Merged => Self::Merged,
        }
    }
}

/// What `glab mr view <n|branch> --output json` prints, in the parts used here.
#[derive(Deserialize)]
struct View {
    iid: i64,
    state: MrState,
    #[serde(default)]
    web_url: String,
    /// The head commit.
    #[serde(default)]
    sha: String,
    merge_commit_sha: Option<String>,
    squash_commit_sha: Option<String>,
}

impl View {
    fn parse(json: &str) -> Result<Self, ForgeError> {
        serde_json::from_str(json.trim())
            .map_err(|err| ForgeError::Failed(format!("glab mr view printed odd JSON: {err}")))
    }
}

fn non_empty(sha: Option<String>) -> Option<String> {
    sha.filter(|sha| !sha.is_empty())
}

/// A project as GitLab's REST API (`glab api projects...`) describes it.
#[derive(Deserialize)]
struct Project {
    path: String,
    path_with_namespace: String,
    #[serde(default)]
    ssh_url_to_repo: String,
    #[serde(default)]
    http_url_to_repo: String,
    #[serde(default)]
    web_url: String,
    /// `private`, `internal` or `public`.
    #[serde(default)]
    visibility: String,
    default_branch: Option<String>,
}

impl From<Project> for RemoteRepository {
    fn from(project: Project) -> Self {
        // The namespace is everything before the project's own path: `group/sub/app` is owned by
        // `group/sub`.
        let owner = project
            .path_with_namespace
            .rsplit_once('/')
            .map_or(String::new(), |(namespace, _)| namespace.to_owned());
        Self {
            owner,
            name: project.path,
            clone_url_ssh: project.ssh_url_to_repo,
            clone_url_https: project.http_url_to_repo,
            web_url: project.web_url,
            private: project.visibility != "public",
            default_branch: project
                .default_branch
                .filter(|branch| !branch.is_empty())
                .unwrap_or_else(|| FALLBACK_BRANCH.to_owned()),
        }
    }
}

fn parse_projects(json: &str) -> Result<Vec<RemoteRepository>, ForgeError> {
    serde_json::from_str::<Vec<Project>>(json.trim())
        .map(|projects| projects.into_iter().map(RemoteRepository::from).collect())
        .map_err(|err| ForgeError::Failed(format!("glab api printed odd JSON: {err}")))
}

fn parse_project(json: &str) -> Result<RemoteRepository, ForgeError> {
    serde_json::from_str::<Project>(json.trim())
        .map(RemoteRepository::from)
        .map_err(|err| ForgeError::Failed(format!("glab api printed odd JSON: {err}")))
}

/// `glab api user` (the account) and `glab api groups?min_access_level=30` (the groups it can
/// create projects in): the account first.
fn parse_owners(user: &str, groups: &str) -> Result<Vec<RemoteOwner>, ForgeError> {
    #[derive(Deserialize)]
    struct User {
        username: String,
    }
    #[derive(Deserialize)]
    struct Group {
        full_path: String,
    }
    let user: User = serde_json::from_str(user.trim())
        .map_err(|err| ForgeError::Failed(format!("glab api user printed odd JSON: {err}")))?;
    let groups: Vec<Group> = serde_json::from_str(groups.trim())
        .map_err(|err| ForgeError::Failed(format!("glab api groups printed odd JSON: {err}")))?;
    Ok(std::iter::once(RemoteOwner {
        display: user.username.clone(),
        id: user.username,
        kind: OwnerKind::Personal,
    })
    .chain(groups.into_iter().map(|group| RemoteOwner {
        display: group.full_path.clone(),
        id: group.full_path,
        kind: OwnerKind::Org,
    }))
    .collect())
}

impl GlabForge {
    async fn glab(&self, args: &[&str], cancel: &CancellationToken) -> Result<String, ForgeError> {
        run(
            &self.glab,
            &remote::scratch_dir(),
            args,
            self.host.as_deref(),
            cancel,
        )
        .await
    }

    /// The projects `owner` holds (a group, else a user), or the account's own.
    async fn list(
        &self,
        owner: Option<&str>,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<RemoteRepository>, ForgeError> {
        let tail = format!(
            "per_page={}&order_by=last_activity_at&search={}",
            remote::clamp(limit),
            remote::encode(query.trim())
        );
        let Some(owner) = owner else {
            let endpoint = format!("projects?membership=true&simple=false&{tail}");
            return parse_projects(&self.glab(&["api", &endpoint], cancel).await?);
        };
        remote::check_name("owner", owner)?;
        let encoded = remote::encode(owner);
        let group = format!("groups/{encoded}/projects?include_subgroups=true&{tail}");
        match self.glab(&["api", &group], cancel).await {
            Ok(json) => parse_projects(&json),
            // Not a group: a user's own namespace.
            Err(ForgeError::Failed(_)) => {
                let user = format!("users/{encoded}/projects?{tail}");
                parse_projects(&self.glab(&["api", &user], cancel).await?)
            }
            Err(err) => Err(err),
        }
    }

    async fn owners(&self, cancel: &CancellationToken) -> Result<Vec<RemoteOwner>, ForgeError> {
        let user = self.glab(&["api", "user"], cancel).await?;
        let groups = self
            .glab(&["api", "groups?min_access_level=30&per_page=100"], cancel)
            .await?;
        parse_owners(&user, &groups)
    }

    /// `glab repo create [--group owner]`, then the project read back through the API.
    async fn create(
        &self,
        request: &NewRemoteRepository,
        cancel: &CancellationToken,
    ) -> Result<RemoteRepository, ForgeError> {
        remote::check_name("repository", &request.name)?;
        let owner = match request.owner.as_deref() {
            Some(owner) => {
                remote::check_name("owner", owner)?;
                owner.to_owned()
            }
            None => {
                let user = self.glab(&["api", "user"], cancel).await?;
                parse_owners(&user, "[]")?
                    .into_iter()
                    .next()
                    .map(|owner| owner.id)
                    .ok_or_else(|| ForgeError::Failed("glab knows no signed-in user".to_owned()))?
            }
        };
        let mut args = vec![
            "repo",
            "create",
            &request.name,
            if request.private {
                "--private"
            } else {
                "--public"
            },
        ];
        if request.owner.is_some() {
            args.extend(["--group", &owner]);
        }
        let description = request.description.trim();
        if !description.is_empty() {
            args.extend(["--description", description]);
        }
        self.glab(&args, cancel).await?;
        let path = remote::encode(&format!("{owner}/{}", request.name));
        parse_project(
            &self
                .glab(&["api", &format!("projects/{path}")], cancel)
                .await?,
        )
    }

    /// A forge for the GitLab at `host`; gitlab.com (or none) needs no `GITLAB_HOST`.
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

    /// The merge request number a GitLab squash commit's message names: a first line ending
    /// `(!123)`, or a line `See merge request group/sub/proj!123` anywhere in it.
    #[must_use]
    pub fn parse_squash_subject(message: &str) -> Option<i64> {
        let positive = |text: &str| text.parse::<i64>().ok().filter(|number| *number >= 1);
        let first = message.lines().next().unwrap_or_default().trim_end();
        if let Some(number) = first
            .strip_suffix(')')
            .and_then(|rest| rest.rsplit_once("(!"))
            .and_then(|(_, number)| positive(number))
        {
            return Some(number);
        }
        message.lines().find_map(|line| {
            let reference = line.trim().strip_prefix("See merge request ")?;
            let (_, number) = reference.trim_end().rsplit_once('!')?;
            positive(number)
        })
    }

    /// `glab mr view <number|branch> --output json`, run in `dir`.
    async fn view(
        &self,
        dir: &Path,
        which: &str,
        cancel: &CancellationToken,
    ) -> Result<View, ForgeError> {
        let args = ["mr", "view", which, "--output", "json"];
        let json = run(
            &self.glab,
            &dir.to_path_buf(),
            &args,
            self.host.as_deref(),
            cancel,
        )
        .await?;
        View::parse(&json)
    }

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
        match self.view(dir, branch, cancel).await {
            Ok(view) => Ok(Some(PullRequestStatus {
                state: view.state.into(),
                head_ref_oid: view.sha,
            })),
            // `glab` exits non-zero both when there is no merge request and when it cannot work;
            // the first is an answer, the second is not.
            Err(ForgeError::Failed(why)) if why.contains("no merge request") => Ok(None),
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
        if let Ok(view) = self.view(&request.worktree, &request.branch, cancel).await
            && view.iid > 0
        {
            return Ok(view.iid);
        }
        let mut args = vec!["mr", "create"];
        if request.draft {
            args.push("--draft");
        }
        args.extend([
            "--source-branch",
            &request.branch,
            "--target-branch",
            &request.base,
            "--title",
            &request.title,
            "--description",
            &request.body,
            "--yes",
        ]);
        let out = run(
            &self.glab,
            &request.worktree,
            &args,
            self.host.as_deref(),
            cancel,
        )
        .await?;
        mr_iid_from_url(&out).ok_or_else(|| {
            ForgeError::Failed(format!(
                "glab mr create printed no merge request URL: {out}"
            ))
        })
    }
}

impl Forge for GlabForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::GitLab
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
            let view = self.view(dir, &number.to_string(), cancel).await?;
            let state = PullRequestState::from(view.state);
            let merge_sha = if state == PullRequestState::Merged {
                non_empty(view.merge_commit_sha).or_else(|| non_empty(view.squash_commit_sha))
            } else {
                None
            };
            Ok(PullRequest {
                state,
                merge_sha,
                url: view.web_url,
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
            let number = number.to_string();
            let args = ["mr", "update", &number, "--description", body];
            run(
                &self.glab,
                &dir.to_path_buf(),
                &args,
                self.host.as_deref(),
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
            let number = number.to_string();
            let args = ["mr", "update", &number, "--target-branch", base];
            run(
                &self.glab,
                &dir.to_path_buf(),
                &args,
                self.host.as_deref(),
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
            let number = number.to_string();
            let args = ["mr", "note", &number, "--message", body];
            run(
                &self.glab,
                &dir.to_path_buf(),
                &args,
                self.host.as_deref(),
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

    /// A directory of stub `git` and `glab` that append their argv (and `GITLAB_HOST`) to a log.
    struct Bin {
        dir: tempfile::TempDir,
    }

    impl Bin {
        fn new(glab: &str) -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let bin = Self { dir };
            bin.write("git", "echo \"git $*\" >> \"$0.log\"")?;
            bin.write(
                "glab",
                &format!("echo \"glab host=${{GITLAB_HOST:-}} $*\" >> \"$0.log\"\n{glab}"),
            )?;
            Ok(bin)
        }

        fn write(&self, name: &str, script: &str) -> anyhow::Result<()> {
            let path = self.dir.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(())
        }

        fn forge(&self, host: Option<&str>) -> GlabForge {
            GlabForge {
                git: self.dir.path().join("git").into(),
                glab: self.dir.path().join("glab").into(),
                ..GlabForge::for_host(host)
            }
        }

        fn log(&self, name: &str) -> String {
            fs::read_to_string(self.dir.path().join(format!("{name}.log"))).unwrap_or_default()
        }
    }

    fn request(draft: bool) -> PullRequestRequest {
        PullRequestRequest {
            kind: ForgeKind::GitLab,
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

    const CREATED: &str =
        "echo 'Creating merge request'\necho 'https://gitlab.com/g/s/p/-/merge_requests/17'";

    /// A stub that has no merge request for `view` and prints a URL for `create`.
    fn create_script() -> String {
        format!(
            "case \"$2\" in view) echo 'no open merge request available for feat/x' >&2; exit 1;; esac\n{CREATED}"
        )
    }

    #[tokio::test]
    async fn an_existing_merge_request_is_found_and_not_created_again() -> anyhow::Result<()> {
        let bin = Bin::new(r#"echo '{"iid":5,"state":"opened","sha":"s"}'"#)?;
        let iid = bin
            .forge(None)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(iid, 5);
        let log = bin.log("glab");
        assert!(log.contains("mr view feat/x --output json"), "{log}");
        assert!(!log.contains("mr create"), "{log}");
        assert_eq!(
            bin.log("git").trim(),
            "git ls-remote -- origin refs/heads/feat/x\ngit push -- origin HEAD:refs/heads/feat/x"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_new_merge_request_is_created_as_a_draft_and_its_iid_parsed() -> anyhow::Result<()> {
        let bin = Bin::new(&create_script())?;
        let iid = bin
            .forge(None)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(iid, 17);
        let log = bin.log("glab");
        assert!(
            log.contains(
                "mr create --draft --source-branch feat/x --target-branch main --title feat: x \
                 --description the body --yes"
            ),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn draft_is_only_passed_when_asked_for() -> anyhow::Result<()> {
        let bin = Bin::new(&create_script())?;
        bin.forge(None)
            .open_pull_request(&request(false), &CancellationToken::new())
            .await?;
        let log = bin.log("glab");
        assert!(log.contains("mr create --source-branch"), "{log}");
        assert!(!log.contains("--draft"), "{log}");
        Ok(())
    }

    #[tokio::test]
    async fn a_create_without_a_url_is_an_error() -> anyhow::Result<()> {
        let bin = Bin::new("case \"$2\" in view) exit 1;; esac\necho done")?;
        let err = bin
            .forge(None)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(
            matches!(err, Err(ForgeError::Failed(why)) if why.contains("no merge request URL"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_push_stops_before_glab_runs() -> anyhow::Result<()> {
        let bin = Bin::new(CREATED)?;
        bin.write("git", "echo rejected >&2; exit 1")?;
        let err = bin
            .forge(None)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(why)) if why.contains("rejected")));
        assert_eq!(bin.log("glab"), "");
        Ok(())
    }

    #[tokio::test]
    async fn a_hostile_branch_name_is_refused() {
        let forge = GlabForge::default();
        let mut bad = request(true);
        bad.branch = "--force".to_owned();
        let err = forge
            .open_pull_request(&bad, &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(_))));
    }

    #[tokio::test]
    async fn gitlab_host_is_set_for_a_self_hosted_host_only() -> anyhow::Result<()> {
        let view = r#"echo '{"iid":5,"state":"opened","sha":"s"}'"#;
        let bin = Bin::new(view)?;
        let cancel = CancellationToken::new();
        bin.forge(Some("git.example.com"))
            .open_pull_request(&request(true), &cancel)
            .await?;
        assert!(
            bin.log("glab")
                .contains("host=https://git.example.com mr view"),
            "{}",
            bin.log("glab")
        );

        let bin = Bin::new(view)?;
        bin.forge(Some("gitlab.com"))
            .open_pull_request(&request(true), &cancel)
            .await?;
        assert!(
            bin.log("glab").contains("glab host= mr view"),
            "{}",
            bin.log("glab")
        );
        Ok(())
    }

    #[tokio::test]
    async fn pull_request_maps_state_and_merge_sha() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        let cases = [
            (
                r#"{"iid":3,"state":"merged","web_url":"u","merge_commit_sha":"m1","squash_commit_sha":"s1"}"#,
                PullRequestState::Merged,
                Some("m1"),
            ),
            (
                r#"{"iid":3,"state":"merged","web_url":"u","merge_commit_sha":null,"squash_commit_sha":"s1"}"#,
                PullRequestState::Merged,
                Some("s1"),
            ),
            (
                r#"{"iid":3,"state":"merged","web_url":"u","merge_commit_sha":"","squash_commit_sha":"s1"}"#,
                PullRequestState::Merged,
                Some("s1"),
            ),
            (
                r#"{"iid":3,"state":"opened","web_url":"u","merge_commit_sha":null}"#,
                PullRequestState::Open,
                None,
            ),
            (
                r#"{"iid":3,"state":"closed","web_url":"u","merge_commit_sha":null}"#,
                PullRequestState::Closed,
                None,
            ),
        ];
        for (json, state, sha) in cases {
            let bin = Bin::new(&format!("echo '{json}'"))?;
            let found = bin.forge(None).pull_request(&dir, 3, &cancel).await?;
            assert_eq!(found.state, state, "{json}");
            assert_eq!(found.merge_sha.as_deref(), sha, "{json}");
            assert_eq!(found.url, "u");
            assert!(bin.log("glab").contains("mr view 3 --output json"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn status_reports_state_head_and_absence() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        let bin = Bin::new(r#"echo '{"iid":3,"state":"merged","sha":"head1"}'"#)?;
        let status = bin
            .forge(None)
            .pull_request_status(&dir, "feat/x", &cancel)
            .await?;
        assert_eq!(
            status,
            Some(PullRequestStatus {
                state: PullRequestState::Merged,
                head_ref_oid: "head1".to_owned()
            })
        );

        let none = Bin::new("echo 'no merge request found for branch' >&2; exit 1")?;
        assert_eq!(
            none.forge(None)
                .pull_request_status(&dir, "feat/x", &cancel)
                .await?,
            None
        );
        let broken = Bin::new("echo 'not logged in' >&2; exit 1")?;
        assert!(
            broken
                .forge(None)
                .pull_request_status(&dir, "feat/x", &cancel)
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn an_mr_url_gives_its_iid() {
        assert_eq!(
            mr_iid_from_url("https://gitlab.com/g/s/p/-/merge_requests/42\n"),
            Some(42)
        );
        assert_eq!(
            mr_iid_from_url("Creating...\nhttps://git.x.io/a/b/-/merge_requests/7?x=1"),
            Some(7)
        );
        assert_eq!(mr_iid_from_url("https://github.com/o/r/pull/3"), None);
        assert_eq!(mr_iid_from_url("nope"), None);
    }

    #[test]
    fn squash_subjects_and_bodies_name_the_merge_request() {
        let parse = GlabForge::parse_squash_subject;
        assert_eq!(parse("feat(x): thing (!42)"), Some(42));
        assert_eq!(parse("feat: thing (!42)  "), Some(42));
        assert_eq!(
            parse("feat: thing\n\nbody\n\nSee merge request group/sub/proj!77\n"),
            Some(77)
        );
        assert_eq!(
            parse("Merge branch 'x'\n\nSee merge request g/p!9"),
            Some(9)
        );
        assert_eq!(parse("feat: thing (#42)"), None);
        assert_eq!(parse("feat: thing (!42) more"), None);
        assert_eq!(parse("feat: thing (!0)"), None);
        assert_eq!(parse("feat: thing (!x)"), None);
        assert_eq!(parse("feat: thing"), None);
        // `(!N)` only counts on the first line.
        assert_eq!(parse("feat: thing\n\nrefs (!5)"), None);
    }

    const PROJECT: &str = r#"{"path":"app","path_with_namespace":"acme/tools/app",
      "ssh_url_to_repo":"git@gitlab.com:acme/tools/app.git",
      "http_url_to_repo":"https://gitlab.com/acme/tools/app.git",
      "web_url":"https://gitlab.com/acme/tools/app","visibility":"private","default_branch":"main"}"#;

    const PROJECTS: &str = r#"[
      {"path":"app","path_with_namespace":"acme/tools/app","namespace":{"full_path":"acme/tools"},
       "ssh_url_to_repo":"git@gitlab.com:acme/tools/app.git",
       "http_url_to_repo":"https://gitlab.com/acme/tools/app.git",
       "web_url":"https://gitlab.com/acme/tools/app","visibility":"private","default_branch":"trunk"},
      {"path":"open","path_with_namespace":"octo/open",
       "ssh_url_to_repo":"git@gitlab.com:octo/open.git",
       "http_url_to_repo":"https://gitlab.com/octo/open.git",
       "web_url":"https://gitlab.com/octo/open","visibility":"public","default_branch":null}
    ]"#;

    #[test]
    fn projects_parse_with_the_namespace_as_owner() -> Result<(), ForgeError> {
        let repos = parse_projects(PROJECTS)?;
        assert_eq!(
            repos[0],
            RemoteRepository {
                owner: "acme/tools".to_owned(),
                name: "app".to_owned(),
                clone_url_ssh: "git@gitlab.com:acme/tools/app.git".to_owned(),
                clone_url_https: "https://gitlab.com/acme/tools/app.git".to_owned(),
                web_url: "https://gitlab.com/acme/tools/app".to_owned(),
                private: true,
                default_branch: "trunk".to_owned(),
            }
        );
        assert!(!repos[1].private);
        assert_eq!(repos[1].default_branch, "main");
        Ok(())
    }

    #[tokio::test]
    async fn listing_an_owner_asks_the_group_then_falls_back_to_the_user() -> anyhow::Result<()> {
        let bin = Bin::new(&format!(
            "case \"$2\" in groups/*) echo '404 Group Not Found' >&2; exit 1;; users/*) echo '{PROJECTS}';; esac"
        ))?;
        let found = bin
            .forge(None)
            .list_repositories(Some("octo"), "open", 5, &CancellationToken::new())
            .await?;
        // GitLab filtered by `search=`; nothing is filtered again here.
        assert_eq!(found.len(), 2);
        let log = bin.log("glab");
        assert!(
            log.contains("api groups/octo/projects?include_subgroups=true&per_page=5&order_by=last_activity_at&search=open"),
            "{log}"
        );
        assert!(log.contains("api users/octo/projects?per_page=5"), "{log}");
        Ok(())
    }

    #[tokio::test]
    async fn listing_the_accounts_own_projects_uses_membership_and_the_host() -> anyhow::Result<()>
    {
        let bin = Bin::new(&format!("echo '{PROJECTS}'"))?;
        let found = bin
            .forge(Some("git.example.com"))
            .list_repositories(None, "", 50, &CancellationToken::new())
            .await?;
        assert_eq!(found.len(), 2);
        let log = bin.log("glab");
        assert!(
            log.contains("glab host=https://git.example.com api projects?membership=true"),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn owners_are_the_user_then_groups_with_developer_access() -> anyhow::Result<()> {
        let bin = Bin::new(
            r#"case "$2" in user) echo '{"username":"octo"}';; groups*) echo '[{"full_path":"acme"},{"full_path":"acme/tools"}]';; esac"#,
        )?;
        let owners = bin
            .forge(None)
            .list_owners(&CancellationToken::new())
            .await?;
        let ids: Vec<_> = owners.iter().map(|o| (o.id.as_str(), o.kind)).collect();
        assert_eq!(
            ids,
            [
                ("octo", OwnerKind::Personal),
                ("acme", OwnerKind::Org),
                ("acme/tools", OwnerKind::Org)
            ]
        );
        assert!(
            bin.log("glab")
                .contains("api groups?min_access_level=30&per_page=100"),
            "{}",
            bin.log("glab")
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_repository_is_created_in_a_group_and_read_back_by_path() -> anyhow::Result<()> {
        let bin = Bin::new(&format!(
            "case \"$1\" in repo) echo 'created';; api) echo '{PROJECT}';; esac"
        ))?;
        let request = NewRemoteRepository {
            owner: Some("acme/tools".to_owned()),
            name: "app".to_owned(),
            private: true,
            description: "A thing".to_owned(),
        };
        let created = bin
            .forge(None)
            .create_repository(&request, &CancellationToken::new())
            .await?;
        assert_eq!(created.owner, "acme/tools");
        let log = bin.log("glab");
        assert!(
            log.contains("repo create app --private --group acme/tools --description A thing"),
            "{log}"
        );
        assert!(log.contains("api projects/acme%2Ftools%2Fapp"), "{log}");
        Ok(())
    }
}
