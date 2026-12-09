//! The run's git worktree: where it goes, creating or reusing it, and the git steps a run takes in
//! it (status, stash, commit, squash). The shared git rules (slugs, branch names, the base ref) are
//! `ot-git`'s. Every command is a typed argv through [`Git`].

use std::path::{Path, PathBuf};

use ot_store::domain::{Submodules, TaskId, parse_commit_footers};
use tokio_util::sync::CancellationToken;

use crate::forge::ResolvedForge;
use crate::hooks::{MANAGED_EXCLUDE, SETTINGS_FILE};
use ot_git::{Git, GitError, branch_of, is_ancestor, lock_repository, resolves, slug};

/// Separates a commit's fields in `git log` output, and its records.
const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// A run's worktree.
#[derive(Clone, Debug)]
pub(crate) struct Workspace {
    pub(crate) path: PathBuf,
    pub(crate) branch: String,
    /// The ref the branch started from and the pull request targets: the default branch (as
    /// `origin/main`, say), or a stacked-on loop's branch.
    pub(crate) base: String,
    /// The commit `base` pointed at when the run first prepared its worktree (recorded on the run
    /// row). Every merge-base and diff works from this, never from `base` by name, so the base
    /// branch being deleted locally or on the remote cannot fail the run.
    pub(crate) base_sha: String,
    /// Set when `base` is an earlier loop's branch (a chain's stacking): before the pull request
    /// opens, the runner checks whether that loop's pull request merged or its branch is gone,
    /// and if so rebases onto the default branch.
    pub(crate) stacked: Option<StackedBase>,
    /// The repository's primary checkout: fetches of the default branch run there.
    pub(crate) primary: PathBuf,
    /// The default branch's name (`main`), what a retarget moves the pull request to.
    pub(crate) default_branch: Option<String>,
    /// The forge the run's pull request goes to, and the settings it is opened under.
    pub(crate) forge: ResolvedForge,
    /// Whether a gitignore already ignores the runner's settings file. Then the exclude pathspec
    /// must not be used: git refuses a pathspec naming an ignored file.
    pub(crate) managed_ignored: bool,
}

/// The earlier loop's branch a stacked run started from.
#[derive(Clone, Debug)]
pub(crate) struct StackedBase {
    pub(crate) branch: String,
    /// That loop's pull request, when it opened one.
    pub(crate) pr: Option<i64>,
}

/// How a rebase went.
#[derive(Debug)]
pub(crate) enum Rebased {
    /// HEAD is at this commit, on top of the new base.
    Sha(String),
    /// Git stopped on a conflict (or refused); the rebase was aborted and the branch is as it
    /// was. What git printed.
    Conflict(String),
}

/// What [`Workspace::align`] did to put a worktree's branch on the run's recorded base.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Aligned {
    /// The branch already descends from the base: nothing moved.
    OnBase,
    /// The branch had no commits of its own and was behind (or beside) the base: it was reset to
    /// the base. The commit it was at.
    Reset { from: String },
    /// The branch's own commits (those after `from`, where it left the base's history) were
    /// rebased onto the base; HEAD is now `head`.
    Rebased { from: String, head: String },
    /// Rebasing the branch's commits onto the base conflicted, so the rebase was aborted and the
    /// branch is as it was. `kept` is the base the branch really has (its merge-base with the
    /// recorded base); what git printed is `output`.
    Conflict { kept: String, output: String },
}

/// What [`Workspace::uncommit_since`] did after an agent turn.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Uncommitted {
    /// HEAD had not moved.
    Nothing,
    /// The agent's own commits since the task started were undone, their changes kept.
    Undone,
    /// The agent rebased the branch onto `onto`, a newer commit of the base branch: HEAD was
    /// kept, except `undone` commits beyond the branch's own, undone with their changes kept.
    Rebased { onto: String, undone: usize },
}

/// What [`Workspace::refresh`] did when asked to bring the branch up to date with its base branch.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refreshed {
    /// The base branch's tip (`base` at `base_sha`) is already in the branch's history: nothing
    /// moved.
    UpToDate { base: String, base_sha: String },
    /// The branch's own commits (those after `from`) were rebased onto the base branch's tip
    /// (`base` at `base_sha`); HEAD is now `head`.
    Rebased {
        base: String,
        base_sha: String,
        from: String,
        head: String,
    },
    /// Rebasing onto the base branch's tip (`base` at `base_sha`) conflicted, so the rebase was
    /// aborted and the branch is as it was. What git printed.
    Conflict {
        base: String,
        base_sha: String,
        output: String,
    },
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
/// whether it was created. Holds the repository's lock ([`lock_repository`]) throughout, so
/// concurrent loops in one repository take turns at the primary checkout.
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
    // Held through the checks too: two loops of one branch must not both see no worktree and
    // both add one.
    let _locked = lock_repository(primary, cancel).await?;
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

/// A commit's short form, for messages.
fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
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

    /// Where the branch left the base: the merge-base of HEAD and the recorded base commit
    /// ([`Self::base_sha`]), which needs no branch to exist.
    pub(crate) async fn merge_base(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        Ok(git
            .run(&self.path, &["merge-base", "HEAD", &self.base_sha], cancel)
            .await?
            .trim()
            .to_owned())
    }

    /// Move the branch's own commits (those after `upstream`) onto `onto`: `git rebase --onto
    /// <onto> <upstream>`. A conflict aborts the rebase, leaving the branch as it was.
    pub(crate) async fn rebase_onto(
        &self,
        git: &Git,
        onto: &str,
        upstream: &str,
        cancel: &CancellationToken,
    ) -> Result<Rebased, GitError> {
        let out = git
            .output(
                &self.path,
                &["rebase", "--no-autostash", "--onto", onto, upstream],
                cancel,
            )
            .await?;
        if out.success {
            return Ok(Rebased::Sha(self.head(git, cancel).await?));
        }
        let aborted = git
            .output(&self.path, &["rebase", "--abort"], cancel)
            .await?;
        if !aborted.success {
            tracing::warn!(path = %self.path.display(), output = %aborted.combined.trim(), "could not abort a failed rebase");
        }
        Ok(Rebased::Conflict(out.combined))
    }

    /// Bring the branch up to date with its base branch: fetch it (from the forge's remote, unless
    /// the base is a stacked-on loop's local branch, which is this daemon's own work), resolve its
    /// tip, and rebase the branch's own commits (those after where it left the recorded base)
    /// onto it. A conflict aborts the rebase and leaves the branch as it was. The caller records
    /// the new base; this only moves the branch.
    pub(crate) async fn refresh(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Refreshed, GitError> {
        let remote = self.forge.remote.as_str();
        let (name, from_remote) = match &self.stacked {
            Some(stacked) => (stacked.branch.as_str(), false),
            None => (
                self.base
                    .strip_prefix(remote)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .unwrap_or(&self.base),
                true,
            ),
        };
        // Fetching writes the primary checkout's refs and `FETCH_HEAD`: one loop at a time.
        let locked = lock_repository(&self.primary, cancel).await?;
        let base =
            ot_git::base_ref(git, &self.primary, Some(name), remote, from_remote, cancel).await?;
        let object = format!("{base}^{{commit}}");
        let base_sha = git
            .run(
                &self.primary,
                &["rev-parse", "--verify", "--end-of-options", &object],
                cancel,
            )
            .await?
            .trim()
            .to_owned();
        drop(locked);
        let head = self.head(git, cancel).await?;
        if is_ancestor(git, &self.path, &base_sha, &head, cancel).await? {
            return Ok(Refreshed::UpToDate { base, base_sha });
        }
        let from = self.merge_base(git, cancel).await?;
        Ok(
            match self.rebase_onto(git, &base_sha, &from, cancel).await? {
                Rebased::Sha(head) => Refreshed::Rebased {
                    base,
                    base_sha,
                    from,
                    head,
                },
                Rebased::Conflict(output) => Refreshed::Conflict {
                    base,
                    base_sha,
                    output,
                },
            },
        )
    }

    /// Put a reused branch on the recorded base ([`Self::base_sha`]). A branch that already
    /// descends from it is left alone. Otherwise, with a clean tree: a branch with no commits
    /// beyond the base's history is reset to it, and one with commits has them rebased onto it
    /// (a conflict aborts the rebase and reports the base the branch really has). A dirty tree
    /// that would have to move is refused, so nothing uncommitted is lost.
    pub(crate) async fn align(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<Aligned, GitError> {
        let head = self.head(git, cancel).await?;
        if is_ancestor(git, &self.path, &self.base_sha, &head, cancel).await? {
            return Ok(Aligned::OnBase);
        }
        if self.dirty(git, cancel).await? {
            return Err(GitError::Failed(format!(
                "the reused worktree {} has uncommitted changes and its branch {} is at {}, not \
                 on the run's base {}: commit, stash or discard them, then retry",
                self.path.display(),
                self.branch,
                short_sha(&head),
                short_sha(&self.base_sha)
            )));
        }
        let fork = self.merge_base(git, cancel).await?;
        if fork == head {
            git.run(
                &self.path,
                &["reset", "-q", "--hard", &self.base_sha],
                cancel,
            )
            .await?;
            return Ok(Aligned::Reset { from: head });
        }
        match self.rebase_onto(git, &self.base_sha, &fork, cancel).await? {
            Rebased::Sha(moved) => Ok(Aligned::Rebased {
                from: fork,
                head: moved,
            }),
            Rebased::Conflict(output) => Ok(Aligned::Conflict { kept: fork, output }),
        }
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

    /// Undo commits the agent made on its own since `start` (the task's starting HEAD), keeping
    /// their changes in the tree. Only commits that descend from `start` are undone. When `start`
    /// is no longer in HEAD's history but HEAD sits on a newer commit of the base branch
    /// ([`Self::base`]) that descends from the recorded base, the agent rebased: HEAD is kept,
    /// bar any commits beyond the branch's own (rebased) ones, and the new base is reported for
    /// the caller to record.
    pub(crate) async fn uncommit_since(
        &self,
        git: &Git,
        start: &str,
        cancel: &CancellationToken,
    ) -> Result<Uncommitted, GitError> {
        let head = self.head(git, cancel).await?;
        if head == start {
            return Ok(Uncommitted::Nothing);
        }
        if !is_ancestor(git, &self.path, start, &head, cancel).await?
            && let Some(onto) = self.rebased_onto(git, &head, cancel).await?
        {
            let own = self.count(git, &self.base_sha, start, cancel).await?;
            let now = self.count(git, &onto, &head, cancel).await?;
            let undone = now.saturating_sub(own);
            if undone > 0 {
                let back = format!("HEAD~{undone}");
                git.run(&self.path, &["reset", "--soft", &back], cancel)
                    .await?;
            }
            return Ok(Uncommitted::Rebased { onto, undone });
        }
        git.run(&self.path, &["reset", "--soft", start], cancel)
            .await?;
        Ok(Uncommitted::Undone)
    }

    /// The newer base commit `head` was rebased onto: its merge-base with the base branch, when
    /// that descends from (and is not) the recorded base. `None` when the base branch does not
    /// resolve here or HEAD is not on a newer commit of it.
    async fn rebased_onto(
        &self,
        git: &Git,
        head: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, GitError> {
        let out = git
            .output(&self.path, &["merge-base", head, &self.base], cancel)
            .await?;
        if !out.success {
            return Ok(None);
        }
        let onto = out.stdout.trim().to_owned();
        if onto.is_empty()
            || onto == self.base_sha
            || !is_ancestor(git, &self.path, &self.base_sha, &onto, cancel).await?
        {
            return Ok(None);
        }
        Ok(Some(onto))
    }

    /// How many commits are in `to` but not in `from`.
    async fn count(
        &self,
        git: &Git,
        from: &str,
        to: &str,
        cancel: &CancellationToken,
    ) -> Result<usize, GitError> {
        let range = format!("{from}..{to}");
        let out = git
            .run(&self.path, &["rev-list", "--count", &range], cancel)
            .await?;
        out.trim()
            .parse()
            .map_err(|err| GitError::Failed(format!("git rev-list --count {range}: {err}")))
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

    /// The commit the squash goes on: the run's recorded base ([`Self::base_sha`], moved by an
    /// alignment or a kept rebase), when HEAD descends from it. With no base recorded, or one HEAD
    /// does not descend from, it falls back to the merge-base, so the squash never rewrites the
    /// tree back to a commit outside the branch's history.
    pub(crate) async fn squash_base(
        &self,
        git: &Git,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let recorded = self.base_sha.trim();
        if !recorded.is_empty() {
            let head = self.head(git, cancel).await?;
            if is_ancestor(git, &self.path, recorded, &head, cancel).await? {
                return Ok(recorded.to_owned());
            }
            tracing::warn!(
                path = %self.path.display(),
                base = recorded,
                "HEAD does not descend from the recorded base; squashing onto the merge-base"
            );
            return self.merge_base(git, cancel).await;
        }
        let out = git
            .output(&self.path, &["merge-base", "HEAD", &self.base], cancel)
            .await?;
        if !out.success {
            return Err(GitError::Failed(format!(
                "no base is recorded and HEAD has no merge-base with {:?}: {}",
                self.base,
                out.combined.trim()
            )));
        }
        Ok(out.stdout.trim().to_owned())
    }

    /// Squash the branch's commits into one with `message`: a soft reset to the run's recorded
    /// base ([`Self::squash_base`]), then one commit. If the commit is refused, the branch is put
    /// back as it was.
    pub(crate) async fn squash(
        &self,
        git: &Git,
        message: &str,
        cancel: &CancellationToken,
    ) -> Result<String, GitError> {
        let base = self.squash_base(git, cancel).await?;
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
    use std::sync::Arc;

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

    /// Prepare `branch` at `<root>/wt/<branch slug>` in `f.repo`, from main.
    async fn prepare_branch(
        f: &Fixture,
        branch: &'static str,
    ) -> Result<(PathBuf, bool), GitError> {
        let path = f.root.join("wt").join(slug(branch, 80));
        prepare(
            &Git::new("git"),
            Placement {
                primary: &f.repo,
                path: &path,
                existing: &[],
                branch,
                base: "main",
                submodules: Submodules::None,
            },
            &CancellationToken::new(),
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_prepares_in_one_repository_take_turns() -> anyhow::Result<()> {
        let f = Arc::new(fixture()?);
        let branches: [&'static str; 6] = ["ot/a", "ot/b", "ot/c", "ot/d", "ot/e", "ot/f"];
        let tasks: Vec<_> = branches
            .into_iter()
            .map(|branch| {
                let f = Arc::clone(&f);
                tokio::spawn(async move { prepare_branch(&f, branch).await })
            })
            .collect();
        for (task, branch) in tasks.into_iter().zip(branches) {
            let (path, created) = task.await??;
            ensure!(created, "{branch} was not created");
            assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, branch);
        }
        let listed = sh(&f.repo, &["worktree", "list", "--porcelain"])?;
        assert_eq!(
            listed
                .lines()
                .filter(|l| l.starts_with("worktree "))
                .count(),
            branches.len() + 1
        );
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_concurrent_prepares_of_one_branch_make_one_worktree() -> anyhow::Result<()> {
        let f = Arc::new(fixture()?);
        let (first, second) = tokio::join!(
            tokio::spawn({
                let f = Arc::clone(&f);
                async move { prepare_branch(&f, "ot/same").await }
            }),
            tokio::spawn({
                let f = Arc::clone(&f);
                async move { prepare_branch(&f, "ot/same").await }
            }),
        );
        let (first, second) = (first??, second??);
        assert_eq!(first.0, second.0);
        // Exactly one created it; the other found it there and reused it.
        assert!(first.1 ^ second.1, "created: {} and {}", first.1, second.1);
        Ok(())
    }

    /// A run's worktree on `ot/x`, branched from main's first commit, with the run's base
    /// recorded as `base_sha`.
    fn workspace(f: &Fixture, path: &Path, base_sha: &str) -> Workspace {
        Workspace {
            path: path.to_path_buf(),
            branch: "ot/x".to_owned(),
            base: "main".to_owned(),
            base_sha: base_sha.to_owned(),
            stacked: None,
            primary: f.repo.clone(),
            default_branch: Some("main".to_owned()),
            forge: ResolvedForge {
                kind: ot_store::domain::ForgeKind::GitHub,
                remote: "origin".to_owned(),
                draft: true,
                base: None,
                forge: Arc::new(crate::forge::FakeForge::new(None)),
            },
            managed_ignored: false,
        }
    }

    /// A worktree on `ot/x` left at main's first commit (by a cancelled run, say), then main
    /// moved on by one commit that changes `a.txt`. Returns the worktree, the old base and the
    /// new one.
    async fn stale_worktree(f: &Fixture) -> anyhow::Result<(PathBuf, String, String)> {
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        let new = commit(&f.repo, "a.txt", "main moved on")?;
        Ok((path, old, new))
    }

    #[tokio::test]
    async fn a_reused_worktree_without_commits_is_reset_to_the_base() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        let ws = workspace(&f, &path, &new);
        let aligned = ws
            .align(&Git::new("git"), &CancellationToken::new())
            .await?;
        assert_eq!(aligned, Aligned::Reset { from: old });
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, new);
        assert_eq!(
            std::fs::read_to_string(path.join("a.txt"))?,
            "main moved on"
        );
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        Ok(())
    }

    #[tokio::test]
    async fn a_reused_worktree_with_commits_is_rebased_onto_the_base() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        commit(&path, "task.txt", "task work")?;
        let ws = workspace(&f, &path, &new);
        let aligned = ws
            .align(&Git::new("git"), &CancellationToken::new())
            .await?;
        let head = sh(&path, &["rev-parse", "HEAD"])?;
        assert_eq!(
            aligned,
            Aligned::Rebased {
                from: old,
                head: head.clone()
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, new);
        assert_eq!(std::fs::read_to_string(path.join("task.txt"))?, "task work");
        assert_eq!(
            std::fs::read_to_string(path.join("a.txt"))?,
            "main moved on"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_conflicting_rebase_is_aborted_and_keeps_the_real_base() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        let before = commit(&path, "a.txt", "the task's own a")?;
        let ws = workspace(&f, &path, &new);
        let aligned = ws
            .align(&Git::new("git"), &CancellationToken::new())
            .await?;
        let Aligned::Conflict { kept, .. } = aligned else {
            anyhow::bail!("expected a conflict, got {aligned:?}");
        };
        assert_eq!(kept, old);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, before);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "");
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        Ok(())
    }

    #[tokio::test]
    async fn a_dirty_reused_worktree_off_the_base_is_refused() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, old, new) = stale_worktree(&f).await?;
        std::fs::write(path.join("wip.txt"), "uncommitted")?;
        let ws = workspace(&f, &path, &new);
        let err = ws
            .align(&Git::new("git"), &CancellationToken::new())
            .await
            .err()
            .context("a dirty tree off the base must be refused")?;
        assert!(err.to_string().contains("uncommitted changes"), "{err}");
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, old);
        assert!(path.join("wip.txt").exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_worktree_already_on_the_base_is_left_alone() -> anyhow::Result<()> {
        let f = fixture()?;
        let base = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        let head = commit(&path, "task.txt", "task work")?;
        // Uncommitted work is fine while nothing has to move: a resumed attempt stashes it later.
        std::fs::write(path.join("wip.txt"), "uncommitted")?;
        let ws = workspace(&f, &path, &base);
        let aligned = ws
            .align(&Git::new("git"), &CancellationToken::new())
            .await?;
        assert_eq!(aligned, Aligned::OnBase);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, head);
        Ok(())
    }
    /// Give the fixture's repository an identity, so the workspace's own `git commit` works.
    fn identity(f: &Fixture) -> anyhow::Result<()> {
        sh(&f.repo, &["config", "user.name", "T"])?;
        sh(&f.repo, &["config", "user.email", "t@example.com"])?;
        sh(&f.repo, &["config", "commit.gpgsign", "false"])?;
        Ok(())
    }

    /// A worktree on `ot/x` with one task commit on the run's base (main's first commit), then
    /// main moved on and the agent rebased the branch onto it. Returns the worktree, the task's
    /// starting HEAD (before the rebase), the old base and main's new commit.
    async fn rebased_worktree(f: &Fixture) -> anyhow::Result<(PathBuf, String, String, String)> {
        identity(f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        let start = commit(&path, "task.txt", "first task")?;
        let new = commit(&f.repo, "a.txt", "main moved on")?;
        sh(&path, &["rebase", "main"])?;
        Ok((path, start, old, new))
    }

    #[tokio::test]
    async fn an_agent_rebase_onto_a_newer_base_survives_the_next_task_commit() -> anyhow::Result<()>
    {
        let f = fixture()?;
        let (path, start, old, new) = rebased_worktree(&f).await?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let rebased = sh(&path, &["rev-parse", "HEAD"])?;
        let mut ws = workspace(&f, &path, &old);
        let undone = ws.uncommit_since(&git, &start, &cancel).await?;
        assert_eq!(
            undone,
            Uncommitted::Rebased {
                onto: new.clone(),
                undone: 0
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, rebased);
        // The runner records the new base on the workspace, as it does on the run.
        ws.base_sha = new.clone();
        std::fs::write(path.join("next.txt"), "next task")?;
        let Committed::Sha(head) = ws.commit(&git, "feat: next task", &cancel).await? else {
            anyhow::bail!("the next task's commit did not land");
        };
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, rebased);
        assert_eq!(sh(&path, &["rev-parse", "HEAD~2"])?, new);
        // Only the branch's own commits are in it, and nothing of main's leaks into the squash.
        assert_eq!(ws.commits(&git, &cancel).await?.len(), 2);
        let squashed = ws.squash(&git, "feat: the plan", &cancel).await?;
        assert_ne!(squashed, head);
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, new);
        assert_eq!(
            sh(&path, &["diff", "--name-only", &new, "HEAD"])?,
            "next.txt\ntask.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_squash_goes_on_the_recorded_base_after_a_mid_run_rebase() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, _, old, new) = rebased_worktree(&f).await?;
        commit(&path, "next.txt", "next task")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        // The kept rebase moved the run's recorded base to main's new commit.
        let ws = workspace(&f, &path, &new);
        assert_eq!(ws.squash_base(&git, &cancel).await?, new);
        ws.squash(&git, "feat: the plan", &cancel).await?;
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, new);
        assert_ne!(new, old);
        assert_eq!(
            sh(&path, &["diff", "--name-only", "HEAD~1", "HEAD"])?,
            "next.txt\ntask.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_squash_falls_back_to_the_merge_base_off_the_recorded_base() -> anyhow::Result<()> {
        let f = fixture()?;
        identity(&f)?;
        let old = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        commit(&path, "task.txt", "first task")?;
        // Main moved on, but the branch was never rebased onto it.
        let new = commit(&f.repo, "b.txt", "main moved on")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let stale = workspace(&f, &path, &new);
        assert_eq!(stale.squash_base(&git, &cancel).await?, old);
        // No base recorded: the merge-base with the base ref.
        let unrecorded = workspace(&f, &path, "");
        assert_eq!(unrecorded.squash_base(&git, &cancel).await?, old);
        stale.squash(&git, "feat: the plan", &cancel).await?;
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, old);
        assert_eq!(
            sh(&path, &["diff", "--name-only", "HEAD~1", "HEAD"])?,
            "task.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_commit_on_top_of_an_agent_rebase_is_undone_and_the_rebase_kept() -> anyhow::Result<()>
    {
        let f = fixture()?;
        let (path, start, old, new) = rebased_worktree(&f).await?;
        let rebased = sh(&path, &["rev-parse", "HEAD"])?;
        commit(&path, "stray.txt", "the agent's own commit")?;
        let ws = workspace(&f, &path, &old);
        let undone = ws
            .uncommit_since(&Git::new("git"), &start, &CancellationToken::new())
            .await?;
        assert_eq!(
            undone,
            Uncommitted::Rebased {
                onto: new,
                undone: 1
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, rebased);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "A  stray.txt");
        Ok(())
    }

    #[tokio::test]
    async fn a_stray_agent_commit_is_undone_with_its_changes_kept() -> anyhow::Result<()> {
        let f = fixture()?;
        let base = sh(&f.repo, &["rev-parse", "HEAD"])?;
        let (path, _) = prepare_branch(&f, "ot/x").await?;
        let start = commit(&path, "task.txt", "first task")?;
        // main moving on is not a rebase: the agent's commit still descends from `start`.
        commit(&f.repo, "a.txt", "main moved on")?;
        commit(&path, "stray.txt", "the agent's own commit")?;
        let ws = workspace(&f, &path, &base);
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let undone = ws.uncommit_since(&git, &start, &cancel).await?;
        assert_eq!(undone, Uncommitted::Undone);
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, start);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "A  stray.txt");
        assert_eq!(
            ws.uncommit_since(&git, &start, &cancel).await?,
            Uncommitted::Nothing
        );
        Ok(())
    }

    /// Push a commit writing `file` to the remote's main from a second clone named `clone`, as
    /// another pull request landing would. Returns the new tip.
    fn land_on_remote(f: &Fixture, clone: &str, file: &str, text: &str) -> anyhow::Result<String> {
        let other = f.root.join(clone);
        sh(
            &f.root,
            &[
                "clone",
                "-q",
                &f.remote.to_string_lossy(),
                &other.to_string_lossy(),
            ],
        )?;
        let tip = commit(&other, file, text)?;
        sh(&other, &["push", "-q", "origin", "main"])?;
        Ok(tip)
    }

    /// A worktree on `ot/x` from `origin/main` with one task commit writing `file`, the run's
    /// base recorded as `origin/main` at its first commit. Returns the worktree, its workspace and
    /// the task commit.
    async fn run_on_origin(
        f: &Fixture,
        file: &str,
    ) -> anyhow::Result<(PathBuf, Workspace, String)> {
        identity(f)?;
        let base_sha = sh(&f.repo, &["rev-parse", "origin/main"])?;
        let (path, _) = prepare_branch(f, "ot/x").await?;
        let task = commit(&path, file, "first task")?;
        let mut ws = workspace(f, &path, &base_sha);
        ws.base = "origin/main".to_owned();
        Ok((path, ws, task))
    }

    #[tokio::test]
    async fn a_refresh_fetches_and_rebases_onto_the_base_branch_tip() -> anyhow::Result<()> {
        let f = fixture()?;
        let (path, ws, _) = run_on_origin(&f, "task.txt").await?;
        let old = ws.base_sha.clone();
        let tip = land_on_remote(&f, "other", "b.txt", "landed on main")?;
        let git = Git::new("git");
        let cancel = CancellationToken::new();
        let refreshed = ws.refresh(&git, &cancel).await?;
        let head = sh(&path, &["rev-parse", "HEAD"])?;
        assert_eq!(
            refreshed,
            Refreshed::Rebased {
                base: "origin/main".to_owned(),
                base_sha: tip.clone(),
                from: old,
                head,
            }
        );
        assert_eq!(sh(&path, &["rev-parse", "HEAD~1"])?, tip);
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        assert_eq!(
            sh(&path, &["diff", "--name-only", &tip, "HEAD"])?,
            "task.txt"
        );
        assert!(path.join("b.txt").exists());
        // Asked again with nothing new on main: nothing moves.
        assert_eq!(
            ws.refresh(&git, &cancel).await?,
            Refreshed::UpToDate {
                base: "origin/main".to_owned(),
                base_sha: tip,
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_conflicting_refresh_is_aborted_and_leaves_the_branch_as_it_was() -> anyhow::Result<()>
    {
        let f = fixture()?;
        let (path, ws, task) = run_on_origin(&f, "a.txt").await?;
        let tip = land_on_remote(&f, "other", "a.txt", "main's own a")?;
        let refreshed = ws
            .refresh(&Git::new("git"), &CancellationToken::new())
            .await?;
        let Refreshed::Conflict { base, base_sha, .. } = refreshed else {
            anyhow::bail!("expected a conflict, got {refreshed:?}");
        };
        assert_eq!((base.as_str(), base_sha), ("origin/main", tip));
        assert_eq!(sh(&path, &["rev-parse", "HEAD"])?, task);
        assert_eq!(sh(&path, &["status", "--porcelain"])?, "");
        assert_eq!(sh(&path, &["symbolic-ref", "--short", "HEAD"])?, "ot/x");
        assert_eq!(std::fs::read_to_string(path.join("a.txt"))?, "first task");
        Ok(())
    }
}
