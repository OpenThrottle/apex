//! The run's git worktree: where it goes, creating or reusing it, and the git steps a run takes in
//! it (status, stash, commit, squash). The shared git rules (slugs, branch names, the base ref) are
//! `ot-git`'s. Every command is a typed argv through [`Git`].

use std::path::{Path, PathBuf};

use ot_store::domain::{Submodules, TaskId, parse_commit_footers};
use tokio_util::sync::CancellationToken;

use crate::forge::ResolvedForge;
use crate::hooks::{MANAGED_EXCLUDE, SETTINGS_FILE};
use ot_git::{Git, GitError, branch_of, resolves, slug};

/// Separates a commit's fields in `git log` output, and its records.
const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// A run's worktree.
#[derive(Clone, Debug)]
pub(crate) struct Workspace {
    pub(crate) path: PathBuf,
    pub(crate) branch: String,
    /// The ref the branch started from and the pull request targets (the default branch).
    pub(crate) base: String,
    /// The forge the run's pull request goes to, and the settings it is opened under.
    pub(crate) forge: ResolvedForge,
    /// Whether a gitignore already ignores the runner's settings file. Then the exclude pathspec
    /// must not be used: git refuses a pathspec naming an ignored file.
    pub(crate) managed_ignored: bool,
}

/// The pathspecs every status, add and stash is limited to: the whole tree but the runner's own
/// settings file.
const SCOPE: &[&str] = &[".", MANAGED_EXCLUDE];

/// Whether a gitignore ignores the runner's settings file in `worktree`.
pub(crate) async fn managed_ignored(
    git: &Git,
    worktree: &Path,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    Ok(git
        .output(worktree, &["check-ignore", "-q", SETTINGS_FILE], cancel)
        .await?
        .success)
}

/// One commit on the run's branch.
#[derive(Clone, Debug)]
pub(crate) struct Commit {
    pub(crate) subject: String,
    pub(crate) message: String,
}

/// How a commit attempt went.
#[derive(Debug)]
pub(crate) enum Committed {
    /// HEAD moved to this commit.
    Sha(String),
    /// Nothing changed, so nothing was committed.
    Nothing,
    /// Git or a hook refused; what it printed.
    Refused(String),
}

/// `~` and `~/…` expanded against `home`; anything else as it is.
pub(crate) fn expand_home(location: &str, home: Option<&Path>) -> PathBuf {
    let location = location.trim();
    match (location, home) {
        ("~", Some(home)) => home.to_path_buf(),
        (rest, Some(home)) if rest.starts_with("~/") => home.join(&rest[2..]),
        _ => PathBuf::from(location),
    }
}

/// `text` as one folder name: characters outside `[A-Za-z0-9._-]` become `-`. `.`, `..` and an
/// empty name are refused.
fn segment(text: &str) -> Result<String, GitError> {
    let clean: String = text
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if clean.is_empty() || clean == "." || clean == ".." {
        return Err(GitError::Failed(format!(
            "{text:?} cannot be used as a worktree folder name"
        )));
    }
    Ok(clean)
}

/// Where a new worktree goes (OT plan 4ae66d2c): `<root>/<org>/<repo>/<branch-slug>`, with org and repo from
/// the normalized remote (`https://host/org/repo`), or `<root>/<repo-name>/<branch-slug>` for a
/// repository with no remote. A remote path deeper than two levels joins its leading parts with
/// `-` into the org.
pub(crate) fn layout(
    root: &Path,
    remote_url: Option<&str>,
    repository_name: &str,
    branch: &str,
) -> Result<PathBuf, GitError> {
    let from_remote = remote_url
        .and_then(|url| url.strip_prefix("https://"))
        .and_then(|rest| rest.split_once('/'))
        .map(|(_, path)| {
            path.split('/')
                .filter(|p| !p.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|parts| !parts.is_empty());
    let mut path = root.to_path_buf();
    match from_remote {
        Some(parts) => {
            let (repo, org) = parts.split_last().map_or(("", &[][..]), |(r, o)| (*r, o));
            if !org.is_empty() {
                let org = org
                    .iter()
                    .map(|p| segment(p))
                    .collect::<Result<Vec<_>, _>>()?;
                path.push(org.join("-"));
            }
            path.push(segment(repo)?);
        }
        None => path.push(segment(&slug(repository_name, 60))?),
    }
    let leaf = slug(branch, 80);
    path.push(if leaf.is_empty() { "branch" } else { &leaf });
    Ok(path)
}

/// Where a run's worktree goes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement<'a> {
    /// The repository's primary checkout, where `git worktree add` runs.
    pub(crate) primary: &'a Path,
    /// The folder a new worktree is created at (see [`layout`]).
    pub(crate) path: &'a Path,
    /// Worktrees an earlier attempt or earlier layout may have left: the first that is still on
    /// the branch is reused, wherever it is.
    pub(crate) existing: &'a [PathBuf],
    pub(crate) branch: &'a str,
    pub(crate) base: &'a str,
    pub(crate) submodules: Submodules,
}

/// Reuse the run's worktree if it still exists on its branch, else create one at the path: a new
/// branch from the base, or the existing branch when an earlier run left it. Returns the path and
/// whether it was created.
pub(crate) async fn prepare(
    git: &Git,
    placement: Placement<'_>,
    cancel: &CancellationToken,
) -> Result<(PathBuf, bool), GitError> {
    let Placement {
        primary,
        path,
        existing,
        branch,
        base,
        submodules,
    } = placement;
    for candidate in existing.iter().map(PathBuf::as_path).chain([path]) {
        if candidate.is_dir() {
            match branch_of(git, candidate, cancel).await {
                Some(on) if on == branch => return Ok((candidate.to_path_buf(), false)),
                on if candidate == path => {
                    return Err(GitError::Failed(format!(
                        "{} exists but is not a worktree on {branch} (it is on {on:?})",
                        path.display()
                    )));
                }
                _ => {}
            }
        }
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            GitError::Failed(format!("could not create {}: {err}", parent.display()))
        })?;
    }
    // A worktree folder deleted by hand is still registered until pruned.
    git.run(primary, &["worktree", "prune"], cancel).await?;
    let path_text = path.to_string_lossy().into_owned();
    let local = format!("refs/heads/{branch}");
    if resolves(git, primary, &local, cancel).await {
        git.run(primary, &["worktree", "add", &path_text, branch], cancel)
            .await?;
    } else {
        git.run(
            primary,
            &["worktree", "add", "-b", branch, &path_text, base],
            cancel,
        )
        .await?;
    }
    init_submodules(git, path, submodules, cancel).await?;
    Ok((path.to_path_buf(), true))
}

/// Initialise the submodules of a new worktree as the setting says. A failure is a warning: the
/// run can still work without them.
async fn init_submodules(
    git: &Git,
    path: &Path,
    submodules: Submodules,
    cancel: &CancellationToken,
) -> Result<(), GitError> {
    let args: &[&str] = match submodules {
        Submodules::None => return Ok(()),
        Submodules::Top => &["submodule", "update", "--init"],
        Submodules::Recursive => &["submodule", "update", "--init", "--recursive"],
    };
    match git.run(path, args, cancel).await {
        Ok(_) => Ok(()),
        Err(GitError::Cancelled) => Err(GitError::Cancelled),
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "could not initialise the submodules");
            Ok(())
        }
    }
}

impl Workspace {
    /// `args`, then `--` and the pathspecs that keep the runner's own files out.
    fn scoped<'a>(&self, args: &[&'a str]) -> Vec<&'a str> {
        let scope = if self.managed_ignored {
            &SCOPE[..1]
        } else {
            SCOPE
        };
        let mut all = args.to_vec();
        all.push("--");
        all.extend_from_slice(scope);
        all
    }

    /// HEAD's sha.
    pub(crate) async fn head(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        Ok(git
            .run(&self.path, &["rev-parse", "HEAD"], cancel)
            .await?
            .trim()
            .to_owned())
    }

    /// Whether anything (tracked or not, outside the runner's own files) is uncommitted.
    pub(crate) async fn dirty(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        let args = self.scoped(&["status", "--porcelain", "--untracked-files=all"]);
        let status = git.run(&self.path, &args, cancel).await?;
        Ok(!status.trim().is_empty())
    }

    /// Stash every uncommitted change, untracked files included, as `message`. Returns whether
    /// there was anything to stash.
    pub(crate) async fn stash(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        if !self.dirty(git, cancel).await? {
            return Ok(false);
        }
        let args = self.scoped(&["stash", "push", "--include-untracked", "-m", message]);
        git.run(&self.path, &args, cancel).await?;
        Ok(true)
    }

    /// Commit everything with `message`, the repository's hooks running. Verifies HEAD moved.
    pub(crate) async fn commit(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<Committed, GitError> {
        if !self.dirty(git, cancel).await? {
            return Ok(Committed::Nothing);
        }
        let args = self.scoped(&["add", "-A"]);
        git.run(&self.path, &args, cancel).await?;
        let before = self.head(git, cancel).await?;
        let out = git
            .output(&self.path, &["commit", "-m", message], cancel)
            .await?;
        if !out.success {
            return Ok(Committed::Refused(out.combined));
        }
        let after = self.head(git, cancel).await?;
        if after == before {
            return Ok(Committed::Refused(format!(
                "git commit succeeded but HEAD did not move: {}",
                out.combined.trim()
            )));
        }
        Ok(Committed::Sha(after))
    }

    /// Where the branch left the base.
    pub(crate) async fn merge_base(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        Ok(git
            .run(&self.path, &["merge-base", "HEAD", &self.base], cancel)
            .await?
            .trim()
            .to_owned())
    }

    /// The branch's own commits, oldest first.
    pub(crate) async fn commits(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Vec<Commit>, GitError> {
        let base = self.merge_base(git, cancel).await?;
        let range = format!("{base}..HEAD");
        let log = git
            .run(
                &self.path,
                &[
                    "log",
                    "--reverse",
                    "--no-show-signature",
                    "--encoding=UTF-8",
                    "--format=%H%x1f%s%x1f%B%x1e",
                    "--end-of-options",
                    &range,
                ],
                cancel,
            )
            .await?;
        Ok(log
            .split(RECORD)
            .filter_map(|record| {
                let mut fields = record.trim_start_matches('\n').splitn(3, FIELD);
                let (Some(_sha), Some(subject), Some(message)) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    return None;
                };
                Some(Commit {
                    subject: subject.to_owned(),
                    message: message.trim().to_owned(),
                })
            })
            .collect())
    }

    /// Whether a commit on the branch carries `Task-Id: <task_id>`.
    pub(crate) async fn has_task_commit(
        &self,
        git: &Git,
        task_id: TaskId,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        Ok(self.commits(git, cancel).await?.iter().any(|commit| {
            parse_commit_footers(&commit.message)
                .task_ids
                .contains(&task_id)
        }))
    }

    /// Undo commits made since `start` (an agent that committed on its own), keeping their
    /// changes in the tree. Returns whether there were any.
    pub(crate) async fn uncommit_since(
        &self,
        git: &Git,
        start: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, GitError> {
        if self.head(git, cancel).await? == start {
            return Ok(false);
        }
        git.run(&self.path, &["reset", "--soft", start], cancel)
            .await?;
        Ok(true)
    }

    /// Put the branch back at `sha` (a soft reset: the tree already matches), undoing a squash.
    pub(crate) async fn restore(
        &self,
        git: &Git,
        sha: &str,
        cancel: &CancellationToken,
    ) -> Result<(), GitError> {
        git.run(&self.path, &["reset", "--soft", sha], cancel)
            .await?;
        Ok(())
    }

    /// Squash the branch's commits into one with `message`: a soft reset to the merge-base, then
    /// one commit. If the commit is refused, the branch is put back as it was.
    pub(crate) async fn squash(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let base = self.merge_base(git, cancel).await?;
        let before = self.head(git, cancel).await?;
        git.run(&self.path, &["reset", "--soft", &base], cancel)
            .await?;
        let out = git
            .output(&self.path, &["commit", "-m", message], cancel)
            .await?;
        if !out.success {
            git.run(&self.path, &["reset", "--soft", &before], cancel)
                .await?;
            return Err(GitError::Failed(format!(
                "the squash commit was refused: {}",
                out.combined.trim()
            )));
        }
        self.head(git, cancel).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::process::Command;

    use ot_git::base_ref;

    use anyhow::{Context, ensure};

    /// Run real git in `dir`, with an identity set.
    fn sh(dir: &Path, args: &[&str]) -> anyhow::Result<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }

    fn commit(dir: &Path, file: &str, text: &str) -> anyhow::Result<String> {
        std::fs::write(dir.join(file), text)?;
        sh(dir, &["add", "."])?;
        sh(dir, &["commit", "-q", "-m", text])?;
        sh(dir, &["rev-parse", "HEAD"])
    }

    /// A git that allows `file://` submodules, as a developer's machine may.
    fn test_git(dir: &Path) -> anyhow::Result<Git> {
        use std::os::unix::fs::PermissionsExt;
        let script = dir.join("git-test");
        std::fs::write(
            &script,
            "#!/bin/sh\nexec git -c protocol.file.allow=always -c user.name=T \
             -c user.email=t@example.com \"$@\"\n",
        )?;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        Ok(Git::new(script))
    }

    /// A bare remote `remote.git` and a clone `repo` of it on `main`, one commit each.
    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        remote: PathBuf,
        repo: PathBuf,
    }

    fn fixture() -> anyhow::Result<Fixture> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let remote = root.join("remote.git");
        let repo = root.join("repo");
        std::fs::create_dir_all(&remote)?;
        sh(&remote, &["init", "-q", "--bare", "-b", "main"])?;
        std::fs::create_dir_all(&repo)?;
        sh(&repo, &["init", "-q", "-b", "main"])?;
        commit(&repo, "a.txt", "first")?;
        sh(
            &repo,
            &["remote", "add", "origin", &remote.to_string_lossy()],
        )?;
        sh(&repo, &["push", "-q", "-u", "origin", "main"])?;
        Ok(Fixture {
            _dir: dir,
            root,
            remote,
            repo,
        })
    }

    /// Move the remote's main ahead by one commit, from a second clone. Returns the new tip.
    fn advance_remote(f: &Fixture) -> anyhow::Result<String> {
        let other = f.root.join("other");
        sh(
            &f.root,
            &[
                "clone",
                "-q",
                &f.remote.to_string_lossy(),
                &other.to_string_lossy(),
            ],
        )?;
        let tip = commit(&other, "b.txt", "second")?;
        sh(&other, &["push", "-q", "origin", "main"])?;
        Ok(tip)
    }

    async fn base(f: &Fixture, from_remote: bool) -> anyhow::Result<String> {
        Ok(base_ref(
            &Git::new("git"),
            &f.repo,
            Some("main"),
            "origin",
            from_remote,
            &CancellationToken::new(),
        )
        .await?)
    }

    #[tokio::test]
    async fn start_from_remote_branches_at_the_remote_tip() -> anyhow::Result<()> {
        let f = fixture()?;
        let tip = advance_remote(&f)?;
        assert_ne!(sh(&f.repo, &["rev-parse", "main"])?, tip);

        let base_on = base(&f, true).await?;
        assert_eq!(base_on, "origin/main");
        assert_eq!(sh(&f.repo, &["rev-parse", &base_on])?, tip);

        let path = f.root.join("wt");
        let (path, created) = prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path: &path,
                existing: &[],
                branch: "ot/x",
                base: &base_on,
                submodules: Submodules::None,
            },
            &CancellationToken::new(),
        )
        .await?;
        assert!(created);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, tip);
        Ok(())
    }

    #[tokio::test]
    async fn without_start_from_remote_the_local_branch_is_used() -> anyhow::Result<()> {
        let f = fixture()?;
        let tip = advance_remote(&f)?;
        assert_eq!(base(&f, false).await?, "main");
        // Nothing was fetched.
        assert_ne!(sh(&f.repo, &["rev-parse", "origin/main"])?, tip);
        Ok(())
    }

    #[tokio::test]
    async fn the_base_falls_back_upstream_then_remote_then_local() -> anyhow::Result<()> {
        let f = fixture()?;
        // Upstream: main tracks a differently named remote branch.
        sh(&f.repo, &["push", "-q", "origin", "main:trunk"])?;
        sh(
            &f.repo,
            &["branch", "-q", "--set-upstream-to=origin/trunk", "main"],
        )?;
        sh(&f.repo, &["fetch", "-q", "origin", "trunk"])?;
        assert_eq!(base(&f, true).await?, "origin/trunk");

        // <remote>/<name>: no upstream configured.
        sh(&f.repo, &["branch", "-q", "--unset-upstream", "main"])?;
        assert_eq!(base(&f, true).await?, "origin/main");

        // Local: the remote is gone.
        sh(&f.repo, &["remote", "remove", "origin"])?;
        assert_eq!(base(&f, true).await?, "main");
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_fetch_falls_back_instead_of_failing() -> anyhow::Result<()> {
        let f = fixture()?;
        std::fs::remove_dir_all(&f.remote)?;
        // The remote is configured but unreachable: the stale tracking ref is used.
        assert_eq!(base(&f, true).await?, "origin/main");
        // With no tracking ref either, the local branch is.
        sh(&f.repo, &["update-ref", "-d", "refs/remotes/origin/main"])?;
        sh(&f.repo, &["branch", "-q", "--unset-upstream", "main"])?;
        assert_eq!(base(&f, true).await?, "main");
        Ok(())
    }

    /// A repository whose `main` has a submodule that itself has one.
    fn with_submodules(f: &Fixture) -> anyhow::Result<()> {
        let leaf = f.root.join("leaf");
        let mid = f.root.join("mid");
        for dir in [&leaf, &mid] {
            std::fs::create_dir_all(dir)?;
            sh(dir, &["init", "-q", "-b", "main"])?;
        }
        commit(&leaf, "leaf.txt", "leaf")?;
        sh(
            &mid,
            &["submodule", "add", "-q", &leaf.to_string_lossy(), "leaf"],
        )?;
        sh(&mid, &["commit", "-q", "-m", "add leaf"])?;
        sh(
            &f.repo,
            &["submodule", "add", "-q", &mid.to_string_lossy(), "mid"],
        )?;
        sh(&f.repo, &["commit", "-q", "-m", "add mid"])?;
        Ok(())
    }

    async fn worktree_with(
        f: &Fixture,
        git: &Git,
        name: &str,
        submodules: Submodules,
    ) -> anyhow::Result<PathBuf> {
        let path = f.root.join(name);
        let (path, _) = prepare(
            git,
            Placement {
                primary: &f.repo,
                path: &path,
                existing: &[],
                branch: name,
                base: "main",
                submodules,
            },
            &CancellationToken::new(),
        )
        .await?;
        Ok(path)
    }

    #[tokio::test]
    async fn submodules_are_initialised_as_set() -> anyhow::Result<()> {
        let f = fixture()?;
        with_submodules(&f)?;
        let git = test_git(&f.root)?;

        let none = worktree_with(&f, &git, "none", Submodules::None).await?;
        assert!(!none.join("mid/.git").exists());

        let top = worktree_with(&f, &git, "top", Submodules::Top).await?;
        assert!(top.join("mid/.git").exists());
        assert!(!top.join("mid/leaf/leaf.txt").exists());

        let deep = worktree_with(&f, &git, "deep", Submodules::Recursive).await?;
        assert!(deep.join("mid/leaf/leaf.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_submodule_failure_does_not_fail_the_worktree() -> anyhow::Result<()> {
        let f = fixture()?;
        with_submodules(&f)?;
        // The default git refuses file:// submodules; the worktree is still made.
        let path = worktree_with(&f, &Git::new("git"), "plain", Submodules::Top).await?;
        assert!(path.join("a.txt").exists());
        Ok(())
    }

    #[test]
    fn layout_is_org_repo_branch_with_sanitised_segments() -> anyhow::Result<()> {
        let root = Path::new("/w");
        assert_eq!(
            layout(
                root,
                Some("https://github.com/acme/app"),
                "app",
                "ot/Fix It-1a2b"
            )?,
            Path::new("/w/acme/app/ot-fix-it-1a2b")
        );
        assert_eq!(
            layout(root, None, "My Repo!", "ot/x")?,
            Path::new("/w/my-repo/ot-x")
        );
        assert_eq!(
            layout(root, Some("https://gitlab.com/g/sub/app"), "app", "b")?,
            Path::new("/w/g-sub/app/b")
        );
        assert_eq!(
            layout(root, Some("https://h/a b/c$d"), "x", "b")?,
            Path::new("/w/a-b/c-d/b")
        );
        assert!(layout(root, Some("https://h/org/.."), "x", "b").is_err());
        assert!(layout(root, Some("https://h/../repo"), "x", "b").is_err());
        assert!(layout(root, Some("https://h/./repo"), "x", "b").is_err());
        Ok(())
    }

    #[test]
    fn home_is_expanded() {
        let home = Path::new("/home/me");
        assert_eq!(
            expand_home("~/.openthrottle/worktrees", Some(home)),
            Path::new("/home/me/.openthrottle/worktrees")
        );
        assert_eq!(expand_home("~", Some(home)), home);
        assert_eq!(expand_home("/srv/w", Some(home)), Path::new("/srv/w"));
        assert_eq!(expand_home("~x/w", Some(home)), Path::new("~x/w"));
    }

    #[tokio::test]
    async fn an_old_layout_worktree_is_still_reused() -> anyhow::Result<()> {
        let f = fixture()?;
        let old = f.root.join("old-root/repo-ot-x");
        std::fs::create_dir_all(old.parent().context("parent")?)?;
        sh(
            &f.repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "ot/x",
                &old.to_string_lossy(),
                "main",
            ],
        )?;
        let new = layout(
            &f.root.join("new-root"),
            Some("https://github.com/acme/app"),
            "app",
            "ot/x",
        )?;
        let (path, created) = prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path: &new,
                existing: &[f.root.join("missing"), old.clone()],
                branch: "ot/x",
                base: "main",
                submodules: Submodules::None,
            },
            &CancellationToken::new(),
        )
        .await?;
        assert!(!created);
        assert_eq!(path, old);
        assert!(!new.exists());
        Ok(())
    }
}
