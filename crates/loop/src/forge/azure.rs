//! Azure DevOps through the `az repos` CLI (the `azure-devops` extension), pushing with `git`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_store::domain::{ForgeKind, normalize_remote_url};
use serde::Deserialize;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::{
    BoxFuture, Forge, ForgeError, PullRequest, PullRequestRequest, PullRequestState,
    PullRequestStatus,
};

/// Where a repository lives in Azure DevOps, parsed from its remote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AzureRepo {
    /// The organization URL passed as `--org` (`https://dev.azure.com/acme`).
    pub org_url: String,
    /// The web base the repository's pages live under (`https://dev.azure.com/acme/proj/_git/app`).
    pub web_url: String,
    pub project: String,
    pub repo: String,
}

/// Decode `%XX` escapes (Azure writes a space in a project name as `%20`).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = text.get(i + 1..i + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A name that is safe to hand to `az` as an option value.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('-') && !name.chars().any(char::is_control)
}

impl AzureRepo {
    /// Parse `https://dev.azure.com/{org}/{project}/_git/{repo}` (which every ssh and credentialed
    /// spelling normalizes to) or the legacy `https://{org}.visualstudio.com/{project}/_git/{repo}`.
    #[must_use]
    pub fn parse(remote_url: &str) -> Option<Self> {
        let normalized = normalize_remote_url(remote_url)?;
        let rest = normalized.strip_prefix("https://")?;
        let (host, path) = rest.split_once('/')?;
        let segments: Vec<&str> = path.split('/').collect();
        let git = segments.iter().position(|part| *part == "_git")?;
        let [repo] = segments[git + 1..] else {
            return None;
        };
        let before = &segments[..git];
        let (org, org_url, project) = if host == "dev.azure.com" {
            let (org, rest) = before.split_first()?;
            (
                (*org).to_owned(),
                format!("https://dev.azure.com/{org}"),
                rest,
            )
        } else {
            let org = host.strip_suffix(".visualstudio.com")?;
            (org.to_owned(), format!("https://{host}"), before)
        };
        // The legacy form may carry a `DefaultCollection`; the project is the last segment, and a
        // repository named like its project may omit it.
        let project = project
            .iter()
            .rev()
            .find(|part| !part.eq_ignore_ascii_case("DefaultCollection"))
            .copied()
            .unwrap_or(repo);
        let (project, repo) = (percent_decode(project), percent_decode(repo));
        if org.is_empty() || !valid_name(&project) || !valid_name(&repo) {
            return None;
        }
        let encoded = |name: &str| name.replace(' ', "%20");
        Some(Self {
            web_url: format!(
                "https://dev.azure.com/{org}/{}/_git/{}",
                encoded(&project),
                encoded(&repo)
            ),
            org_url,
            project,
            repo,
        })
    }
}

/// Azure DevOps through the `az` CLI, pushing with `git`.
#[derive(Clone, Debug)]
pub struct AzureForge {
    pub git: OsString,
    pub az: OsString,
    /// The repository's remote; `az` is told its organization, project and repository.
    pub remote_url: Option<String>,
}

impl Default for AzureForge {
    fn default() -> Self {
        Self {
            git: "git".into(),
            az: "az".into(),
            remote_url: None,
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
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("AZURE_CORE_ONLY_SHOW_ERRORS", "true")
        .env("AZURE_CORE_NO_COLOR", "true")
        .env("AZURE_EXTENSION_USE_DYNAMIC_INSTALL", "no")
        .stdin(Stdio::null())
        .kill_on_drop(true);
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
            args.iter().take(3).copied().collect::<Vec<_>>().join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// A pull request's status as Azure names it.
#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Status {
    Active,
    Abandoned,
    Completed,
    #[serde(other)]
    Other,
}

impl From<Status> for PullRequestState {
    fn from(status: Status) -> Self {
        match status {
            Status::Active | Status::Other => Self::Open,
            Status::Abandoned => Self::Closed,
            Status::Completed => Self::Merged,
        }
    }
}

#[derive(Deserialize)]
struct Commit {
    #[serde(rename = "commitId", default)]
    commit_id: String,
}

/// What `az repos pr show|list|create` print for one pull request, in the parts used here.
#[derive(Deserialize)]
struct Pr {
    #[serde(rename = "pullRequestId")]
    id: i64,
    status: Status,
    #[serde(rename = "sourceRefName", default)]
    source_ref_name: String,
    #[serde(rename = "lastMergeSourceCommit")]
    source_commit: Option<Commit>,
    #[serde(rename = "lastMergeCommit")]
    merge_commit: Option<Commit>,
}

fn odd(what: &str, err: impl std::fmt::Display) -> ForgeError {
    ForgeError::Failed(format!("az repos pr {what} printed odd JSON: {err}"))
}

fn non_empty(commit: Option<Commit>) -> Option<String> {
    commit.map(|c| c.commit_id).filter(|sha| !sha.is_empty())
}

fn check_name(what: &str, name: &str) -> Result<(), ForgeError> {
    if name.is_empty() || name.starts_with('-') {
        return Err(ForgeError::Failed(format!("{name:?} is not a {what} name")));
    }
    Ok(())
}

impl AzureForge {
    /// A forge for the repository at `remote_url`.
    #[must_use]
    pub fn for_remote(remote_url: Option<&str>) -> Self {
        Self {
            remote_url: remote_url.map(str::to_owned),
            ..Self::default()
        }
    }

    /// The pull request number an Azure squash commit's subject names: `Merged PR 123: title`.
    #[must_use]
    pub fn parse_squash_subject(message: &str) -> Option<i64> {
        let first = message.lines().next().unwrap_or_default();
        let rest = first.strip_prefix("Merged PR ")?;
        let (number, _) = rest.split_once(':')?;
        number.parse::<i64>().ok().filter(|number| *number >= 1)
    }

    fn repo(&self) -> Result<AzureRepo, ForgeError> {
        self.remote_url
            .as_deref()
            .and_then(AzureRepo::parse)
            .ok_or_else(|| {
                ForgeError::Failed(
                    "the remote is not an Azure DevOps repository URL \
                     (https://dev.azure.com/{org}/{project}/_git/{repo})"
                        .to_owned(),
                )
            })
    }

    /// `az repos pr list --source-branch <branch> --status <status>`: the pull request for the
    /// branch, newest first.
    async fn find(
        &self,
        dir: &Path,
        repo: &AzureRepo,
        branch: &str,
        status: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<Pr>, ForgeError> {
        check_name("branch", branch)?;
        let args = [
            "repos",
            "pr",
            "list",
            "--source-branch",
            branch,
            "--status",
            status,
            "--org",
            &repo.org_url,
            "--project",
            &repo.project,
            "--repository",
            &repo.repo,
            "--output",
            "json",
        ];
        let json = run(&self.az, &dir.to_path_buf(), &args, cancel).await?;
        let prs: Vec<Pr> = serde_json::from_str(json.trim()).map_err(|err| odd("list", err))?;
        let wanted = format!("refs/heads/{branch}");
        Ok(prs
            .into_iter()
            .find(|pr| pr.source_ref_name.is_empty() || pr.source_ref_name == wanted))
    }

    async fn publish(
        &self,
        request: &PullRequestRequest,
        cancel: &CancellationToken,
    ) -> Result<i64, ForgeError> {
        let repo = self.repo()?;
        for (what, name) in [
            ("remote", &request.remote),
            ("branch", &request.branch),
            ("base", &request.base),
        ] {
            check_name(what, name)?;
        }
        let refspec = format!("HEAD:refs/heads/{}", request.branch);
        // Never forced: a branch that moved on the remote needs a human.
        run(
            &self.git,
            &request.worktree,
            &["push", "--", &request.remote, &refspec],
            cancel,
        )
        .await?;
        if let Ok(Some(pr)) = self
            .find(&request.worktree, &repo, &request.branch, "active", cancel)
            .await
            && pr.id > 0
        {
            return Ok(pr.id);
        }
        let mut args = vec!["repos", "pr", "create"];
        if request.draft {
            args.extend(["--draft", "true"]);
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
            "--org",
            &repo.org_url,
            "--project",
            &repo.project,
            "--repository",
            &repo.repo,
            "--output",
            "json",
        ]);
        let out = run(&self.az, &request.worktree, &args, cancel).await?;
        let pr: Pr = serde_json::from_str(out.trim()).map_err(|err| odd("create", err))?;
        if pr.id <= 0 {
            return Err(ForgeError::Failed(format!(
                "az repos pr create printed no pull request id: {out}"
            )));
        }
        Ok(pr.id)
    }
}

impl Forge for AzureForge {
    fn kind(&self) -> ForgeKind {
        ForgeKind::AzureDevOps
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
            let repo = self.repo()?;
            let id = number.to_string();
            let args = [
                "repos",
                "pr",
                "show",
                "--id",
                &id,
                "--org",
                &repo.org_url,
                "--output",
                "json",
            ];
            let json = run(&self.az, &dir.to_path_buf(), &args, cancel).await?;
            let pr: Pr = serde_json::from_str(json.trim()).map_err(|err| odd("show", err))?;
            let state = PullRequestState::from(pr.status);
            let merge_sha = if state == PullRequestState::Merged {
                non_empty(pr.merge_commit)
            } else {
                None
            };
            Ok(PullRequest {
                state,
                merge_sha,
                url: format!("{}/pullrequest/{number}", repo.web_url),
            })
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
        Box::pin(async move {
            let repo = self.repo()?;
            Ok(self
                .find(dir, &repo, branch, "all", cancel)
                .await?
                .map(|pr| PullRequestStatus {
                    state: pr.status.into(),
                    head_ref_oid: non_empty(pr.source_commit).unwrap_or_default(),
                }))
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    const REMOTE: &str = "git@ssh.dev.azure.com:v3/acme/My%20Proj/app";

    /// A directory of stub `git` and `az` that append their argv to a log.
    struct Bin {
        dir: tempfile::TempDir,
    }

    impl Bin {
        fn new(az: &str) -> anyhow::Result<Self> {
            let dir = tempfile::tempdir()?;
            let bin = Self { dir };
            bin.write("git", "echo \"git $*\" >> \"$0.log\"")?;
            bin.write(
                "az",
                &format!(
                    "echo \"az quiet=${{AZURE_CORE_ONLY_SHOW_ERRORS:-}} $*\" >> \"$0.log\"\n{az}"
                ),
            )?;
            Ok(bin)
        }

        fn write(&self, name: &str, script: &str) -> anyhow::Result<()> {
            let path = self.dir.path().join(name);
            fs::write(&path, format!("#!/bin/sh\n{script}\n"))?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
            Ok(())
        }

        fn forge(&self, remote: &str) -> AzureForge {
            AzureForge {
                git: self.dir.path().join("git").into(),
                az: self.dir.path().join("az").into(),
                remote_url: Some(remote.to_owned()),
            }
        }

        fn log(&self, name: &str) -> String {
            fs::read_to_string(self.dir.path().join(format!("{name}.log"))).unwrap_or_default()
        }
    }

    fn request(draft: bool) -> PullRequestRequest {
        PullRequestRequest {
            kind: ForgeKind::AzureDevOps,
            worktree: std::env::temp_dir(),
            remote: "origin".to_owned(),
            branch: "feat/x".to_owned(),
            base: "main".to_owned(),
            draft,
            head_sha: "abc".to_owned(),
            title: "feat: x".to_owned(),
            body: "the body".to_owned(),
        }
    }

    /// Empty list for `list`, a created pull request 17 for `create`.
    const CREATE: &str = "case \"$3\" in list) echo '[]';; *) echo '{\"pullRequestId\":17,\"status\":\"active\"}';; esac";

    #[tokio::test]
    async fn an_existing_pull_request_is_reused_and_not_created_again() -> anyhow::Result<()> {
        let bin = Bin::new(
            r#"echo '[{"pullRequestId":5,"status":"active","sourceRefName":"refs/heads/feat/x"}]'"#,
        )?;
        let id = bin
            .forge(REMOTE)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(id, 5);
        let log = bin.log("az");
        assert!(
            log.contains(
                "repos pr list --source-branch feat/x --status active --org \
                 https://dev.azure.com/acme --project My Proj --repository app --output json"
            ),
            "{log}"
        );
        assert!(log.contains("quiet=true"), "{log}");
        assert!(!log.contains("pr create"), "{log}");
        assert_eq!(
            bin.log("git").trim(),
            "git push -- origin HEAD:refs/heads/feat/x"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_list_entry_for_another_branch_is_not_reused() -> anyhow::Result<()> {
        let bin = Bin::new(
            "case \"$3\" in list) echo '[{\"pullRequestId\":5,\"status\":\"active\",\"sourceRefName\":\"refs/heads/other\"}]';; *) echo '{\"pullRequestId\":9,\"status\":\"active\"}';; esac",
        )?;
        let id = bin
            .forge(REMOTE)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(id, 9);
        Ok(())
    }

    #[tokio::test]
    async fn a_new_pull_request_is_created_as_a_draft_and_its_id_parsed() -> anyhow::Result<()> {
        let bin = Bin::new(CREATE)?;
        let id = bin
            .forge(REMOTE)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        assert_eq!(id, 17);
        let log = bin.log("az");
        assert!(
            log.contains(
                "repos pr create --draft true --source-branch feat/x --target-branch main \
                 --title feat: x --description the body --org https://dev.azure.com/acme \
                 --project My Proj --repository app --output json"
            ),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn draft_is_only_passed_when_asked_for() -> anyhow::Result<()> {
        let bin = Bin::new(CREATE)?;
        bin.forge(REMOTE)
            .open_pull_request(&request(false), &CancellationToken::new())
            .await?;
        let log = bin.log("az");
        assert!(log.contains("repos pr create --source-branch"), "{log}");
        assert!(!log.contains("--draft"), "{log}");
        Ok(())
    }

    #[tokio::test]
    async fn a_create_without_an_id_is_an_error() -> anyhow::Result<()> {
        let bin = Bin::new("case \"$3\" in list) echo '[]';; *) echo '{}';; esac")?;
        let err = bin
            .forge(REMOTE)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(_))));
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_push_stops_before_az_runs() -> anyhow::Result<()> {
        let bin = Bin::new(CREATE)?;
        bin.write("git", "echo rejected >&2; exit 1")?;
        let err = bin
            .forge(REMOTE)
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(why)) if why.contains("rejected")));
        assert_eq!(bin.log("az"), "");
        Ok(())
    }

    #[tokio::test]
    async fn a_hostile_branch_or_a_foreign_remote_is_refused() {
        let forge = AzureForge::for_remote(Some(REMOTE));
        let mut bad = request(true);
        bad.branch = "--force".to_owned();
        let err = forge
            .open_pull_request(&bad, &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(_))));

        let foreign = AzureForge::for_remote(Some("https://github.com/a/b.git"));
        let err = foreign
            .open_pull_request(&request(true), &CancellationToken::new())
            .await;
        assert!(matches!(err, Err(ForgeError::Failed(why)) if why.contains("Azure DevOps")));
    }

    #[test]
    fn every_remote_form_gives_org_project_and_repo() {
        let want = |org: &str, web: &str, project: &str, repo: &str| {
            Some(AzureRepo {
                org_url: org.to_owned(),
                web_url: web.to_owned(),
                project: project.to_owned(),
                repo: repo.to_owned(),
            })
        };
        let plain = want(
            "https://dev.azure.com/acme",
            "https://dev.azure.com/acme/proj/_git/app",
            "proj",
            "app",
        );
        for raw in [
            "https://dev.azure.com/acme/proj/_git/app",
            "https://acme@dev.azure.com/acme/proj/_git/app",
            "git@ssh.dev.azure.com:v3/acme/proj/app",
            "ssh://git@ssh.dev.azure.com/v3/acme/proj/app",
        ] {
            assert_eq!(AzureRepo::parse(raw), plain, "{raw}");
        }
        assert_eq!(
            AzureRepo::parse("https://acme.visualstudio.com/proj/_git/app"),
            want(
                "https://acme.visualstudio.com",
                "https://dev.azure.com/acme/proj/_git/app",
                "proj",
                "app"
            )
        );
        assert_eq!(
            AzureRepo::parse("https://acme.visualstudio.com/DefaultCollection/proj/_git/app")
                .map(|r| r.project),
            Some("proj".to_owned())
        );
        let spaced = AzureRepo::parse("https://dev.azure.com/acme/My%20Proj/_git/my%20app");
        assert_eq!(
            spaced,
            want(
                "https://dev.azure.com/acme",
                "https://dev.azure.com/acme/My%20Proj/_git/my%20app",
                "My Proj",
                "my app"
            )
        );
        // A repository named like its project may omit the project.
        assert_eq!(
            AzureRepo::parse("https://dev.azure.com/acme/_git/app").map(|r| r.project),
            Some("app".to_owned())
        );
        assert_eq!(AzureRepo::parse("https://github.com/a/b"), None);
        assert_eq!(AzureRepo::parse("https://dev.azure.com/acme/proj"), None);
    }

    #[tokio::test]
    async fn the_visualstudio_org_is_passed_as_its_own_url() -> anyhow::Result<()> {
        let bin = Bin::new(CREATE)?;
        bin.forge("https://acme.visualstudio.com/proj/_git/app")
            .open_pull_request(&request(true), &CancellationToken::new())
            .await?;
        let log = bin.log("az");
        assert!(
            log.contains("--org https://acme.visualstudio.com --project proj --repository app"),
            "{log}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn pull_request_maps_state_merge_sha_and_the_web_url() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        let cases = [
            (
                r#"{"pullRequestId":3,"status":"completed","lastMergeCommit":{"commitId":"m1"}}"#,
                PullRequestState::Merged,
                Some("m1"),
            ),
            (
                r#"{"pullRequestId":3,"status":"completed","lastMergeCommit":null}"#,
                PullRequestState::Merged,
                None,
            ),
            (
                r#"{"pullRequestId":3,"status":"active","lastMergeCommit":{"commitId":"m1"}}"#,
                PullRequestState::Open,
                None,
            ),
            (
                r#"{"pullRequestId":3,"status":"abandoned"}"#,
                PullRequestState::Closed,
                None,
            ),
        ];
        for (json, state, sha) in cases {
            let bin = Bin::new(&format!("echo '{json}'"))?;
            let found = bin.forge(REMOTE).pull_request(&dir, 3, &cancel).await?;
            assert_eq!(found.state, state, "{json}");
            assert_eq!(found.merge_sha.as_deref(), sha, "{json}");
            assert_eq!(
                found.url,
                "https://dev.azure.com/acme/My%20Proj/_git/app/pullrequest/3"
            );
            assert!(
                bin.log("az").contains(
                    "repos pr show --id 3 --org https://dev.azure.com/acme --output json"
                )
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn status_reports_state_head_and_absence() -> anyhow::Result<()> {
        let cancel = CancellationToken::new();
        let dir = std::env::temp_dir();
        let bin = Bin::new(
            r#"echo '[{"pullRequestId":3,"status":"completed","sourceRefName":"refs/heads/feat/x","lastMergeSourceCommit":{"commitId":"head1"}}]'"#,
        )?;
        let status = bin
            .forge(REMOTE)
            .pull_request_status(&dir, "feat/x", &cancel)
            .await?;
        assert_eq!(
            status,
            Some(PullRequestStatus {
                state: PullRequestState::Merged,
                head_ref_oid: "head1".to_owned()
            })
        );
        assert!(
            bin.log("az")
                .contains("--source-branch feat/x --status all")
        );

        let none = Bin::new("echo '[]'")?;
        assert_eq!(
            none.forge(REMOTE)
                .pull_request_status(&dir, "feat/x", &cancel)
                .await?,
            None
        );
        let broken = Bin::new("echo 'Please run az login' >&2; exit 1")?;
        assert!(
            broken
                .forge(REMOTE)
                .pull_request_status(&dir, "feat/x", &cancel)
                .await
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn squash_subjects_name_the_pull_request() {
        let parse = AzureForge::parse_squash_subject;
        assert_eq!(parse("Merged PR 42: feat(x): thing"), Some(42));
        assert_eq!(parse("Merged PR 7: x\n\nbody"), Some(7));
        assert_eq!(parse("feat: thing (#42)"), None);
        assert_eq!(parse("Merged PR 0: x"), None);
        assert_eq!(parse("Merged PR x: x"), None);
        assert_eq!(parse("Merged PR 5 no colon"), None);
        assert_eq!(parse("feat: x\n\nMerged PR 5: y"), None);
    }
}
