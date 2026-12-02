//! Forgejo and Gitea through the `fj` or `tea` CLI, pushing with `git`.
//!
//! A pull request is opened with `fj` when it is installed and new enough, else with `tea` (the
//! choice is [`Probe::forgejo_cli`], the same minimums the settings screen reports). Neither CLI
//! is trusted with a `--draft` flag: a draft is a title prefixed `WIP: `, which Forgejo and Gitea
//! both treat as a draft. The host always comes from the repository's remote, never from a CLI's
//! default login.
//!
//! `fj` has no machine-readable listing, so finding an existing pull request, reading one by
//! number and asking about a branch go through `tea` (JSON output) when it is installed; without
//! it those say so, which callers treat as no proof either way.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use ot_store::domain::{ForgeKind, normalize_remote_url};
use serde_json::Value;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::probe::{ForgejoCli, Probe, default_path, find_on_path};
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
        let url = run(
            &self.git,
            &self.path,
            &request.worktree,
            &["remote", "get-url", "--", &request.remote],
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
        let refspec = format!("HEAD:refs/heads/{}", request.branch);
        // Never forced: a branch that moved on the remote needs a human.
        run(
            &self.git,
            &self.path,
            &request.worktree,
            &["push", "--", &request.remote, &refspec],
            cancel,
        )
        .await?;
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
        pr_number_from_url(&out).ok_or_else(|| {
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
        // Without tea there is nothing to ask.
        let bin = Bin::new()?;
        fj_create(&bin)?;
        assert!(
            bin.forge("git.example.com")
                .pull_request(&dir, 3, &cancel)
                .await
                .is_err()
        );
        Ok(())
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
}
