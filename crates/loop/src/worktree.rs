//! The run's git worktree: creating or reusing it, and the git steps a run takes in it (status,
//! stash, commit, squash). Every command is a typed argv through [`Git`].

use std::path::{Path, PathBuf};

use ot_store::domain::{TaskId, parse_commit_footers};
use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::hooks::{MANAGED_EXCLUDE, SETTINGS_FILE};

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

/// A folder-name-safe slug of `text`: lower-case ASCII letters, digits and single dashes.
pub(crate) fn slug(text: &str, max: usize) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
        if slug.len() >= max {
            break;
        }
    }
    slug.trim_matches('-').to_owned()
}

/// Whether `name` is a branch name git accepts (and cannot be read as an option).
pub(crate) async fn valid_branch(
    git: &Git,
    dir: &Path,
    name: &str,
    cancel: &CancellationToken,
) -> Result<bool, GitError> {
    if name.is_empty() || name.starts_with('-') {
        return Ok(false);
    }
    Ok(git
        .output(dir, &["check-ref-format", "--branch", name], cancel)
        .await?
        .success)
}

async fn resolves(git: &Git, dir: &Path, rev: &str, cancel: &CancellationToken) -> bool {
    let object = format!("{rev}^{{commit}}");
    git.output(dir, &["rev-parse", "--verify", "--quiet", &object], cancel)
        .await
        .is_ok_and(|out| out.success)
}

/// The ref a run branches from: the repository's default branch (or its remote copy when only
/// that exists), or, with no default branch recorded, whatever the primary checkout is on.
pub(crate) async fn base_ref(
    git: &Git,
    primary: &Path,
    default_branch: Option<&str>,
    remote: &str,
    cancel: &CancellationToken,
) -> Result<String, GitError> {
    let branch = match default_branch.map(str::trim).filter(|b| !b.is_empty()) {
        Some(branch) => branch.to_owned(),
        None => git
            .run(primary, &["symbolic-ref", "--short", "HEAD"], cancel)
            .await?
            .trim()
            .to_owned(),
    };
    if branch.starts_with('-') {
        return Err(GitError::Failed(format!("{branch:?} is not a branch name")));
    }
    for candidate in [branch.clone(), format!("{remote}/{branch}")] {
        if resolves(git, primary, &candidate, cancel).await {
            return Ok(candidate);
        }
    }
    Err(GitError::Failed(format!(
        "the base branch {branch:?} does not exist in {}",
        primary.display()
    )))
}

/// The branch a worktree is on, if it is a git worktree at all.
async fn branch_of(git: &Git, dir: &Path, cancel: &CancellationToken) -> Option<String> {
    let out = git
        .output(dir, &["symbolic-ref", "--short", "HEAD"], cancel)
        .await
        .ok()?;
    out.success.then(|| out.stdout.trim().to_owned())
}

/// Where a run's worktree goes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Placement<'a> {
    /// The repository's primary checkout, where `git worktree add` runs.
    pub(crate) primary: &'a Path,
    /// The folder worktrees are created in, and the run's folder name there.
    pub(crate) root: &'a Path,
    pub(crate) folder: &'a str,
    /// The folder an earlier attempt of the run recorded.
    pub(crate) existing: Option<&'a Path>,
    pub(crate) branch: &'a str,
    pub(crate) base: &'a str,
}

/// Reuse the run's worktree if it still exists on its branch, else create one under the root:
/// a new branch from the base, or the existing branch when an earlier run left it. Returns the
/// path and whether it was created.
pub(crate) async fn prepare(
    git: &Git,
    placement: Placement<'_>,
    cancel: &CancellationToken,
) -> Result<(PathBuf, bool), GitError> {
    let Placement {
        primary,
        root,
        folder,
        existing,
        branch,
        base,
    } = placement;
    let path = root.join(folder);
    for candidate in existing.into_iter().chain([path.as_path()]) {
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
    std::fs::create_dir_all(root)
        .map_err(|err| GitError::Failed(format!("could not create {}: {err}", root.display())))?;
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
    Ok((path, true))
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

    #[test]
    fn slugs_are_folder_safe() {
        assert_eq!(
            slug("Add the OT Loop: runner!", 60),
            "add-the-ot-loop-runner"
        );
        assert_eq!(slug("--x--", 60), "x");
        assert_eq!(slug("abcdefghij", 4), "abcd");
    }
}
