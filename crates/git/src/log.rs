//! Reading commits' messages and times.

use std::path::Path;

use tokio_util::sync::CancellationToken;

use crate::git::{Git, GitError};
use crate::worktree::resolves;

/// Between the fields of a logged commit, and after each commit.
const FIELD: char = '\u{1f}';
const RECORD: char = '\u{1e}';

/// The most commits [`commits_naming`] answers.
const MAX_NAMING: &str = "--max-count=200";

/// One commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedCommit {
    /// The full sha.
    pub sha: String,
    /// The first line of the message.
    pub subject: String,
    /// The whole message.
    pub message: String,
    /// When it was committed, in seconds since the epoch.
    pub committed_at: i64,
}

/// The commits named by the full shas in `shas`, in their order. One this repository does not
/// have is left out.
///
/// # Errors
/// [`GitError::Failed`] when `dir` is not in a repository, [`GitError::Cancelled`] when `cancel`
/// fired, [`GitError::Spawn`] when git could not run.
pub async fn commits(
    git: &Git,
    dir: &Path,
    shas: &[&str],
    cancel: &CancellationToken,
) -> Result<Vec<LoggedCommit>, GitError> {
    if shas.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec!["--no-walk=unsorted", "--ignore-missing"];
    args.push("--end-of-options");
    args.extend(shas);
    let found = log(git, dir, &args, cancel).await?;
    Ok(shas
        .iter()
        .filter_map(|sha| found.iter().find(|c| c.sha.eq_ignore_ascii_case(sha)))
        .cloned()
        .collect())
}

/// The commits of `branch` whose message holds `text` (ignoring case), oldest first: those after
/// `base` when that resolves, else any. The local branch is read when there is one, else origin's;
/// with neither there are none.
///
/// # Errors
/// As [`commits`].
pub async fn commits_naming(
    git: &Git,
    dir: &Path,
    branch: &str,
    base: Option<&str>,
    text: &str,
    cancel: &CancellationToken,
) -> Result<Vec<LoggedCommit>, GitError> {
    let mut tip = None;
    for name in [
        format!("refs/heads/{branch}"),
        format!("refs/remotes/origin/{branch}"),
    ] {
        if resolves(git, dir, &name, cancel).await {
            tip = Some(name);
            break;
        }
    }
    let Some(tip) = tip else {
        return Ok(Vec::new());
    };
    let range = match base.filter(|base| !base.is_empty() && !base.starts_with('-')) {
        Some(base) if resolves(git, dir, base, cancel).await => format!("{base}..{tip}"),
        _ => tip,
    };
    let grep = format!("--grep={text}");
    let mut found = log(
        git,
        dir,
        &[
            MAX_NAMING,
            "--fixed-strings",
            "--regexp-ignore-case",
            &grep,
            "--end-of-options",
            &range,
        ],
        cancel,
    )
    .await?;
    found.reverse();
    Ok(found)
}

/// Which history [`branch_commits`] listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitScope {
    /// The commits after the merge base with the default branch.
    Branch,
    /// The newest commits of `HEAD`: the checkout is on the default branch, or it has none.
    History,
}

/// The commits of `HEAD`, newest first, at most `limit`: those after its merge base with
/// `default_branch` (origin's copy first, else the local branch), or, when `HEAD` is the default
/// branch itself (no commits after the merge base) or there is no default branch to measure
/// against, the newest from `HEAD`. A repository with no commits has none.
///
/// # Errors
/// As [`commits`].
pub async fn branch_commits(
    git: &Git,
    dir: &Path,
    default_branch: &str,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<(CommitScope, Vec<LoggedCommit>), GitError> {
    if !resolves(git, dir, "HEAD", cancel).await {
        return Ok((CommitScope::History, Vec::new()));
    }
    let max = format!("--max-count={limit}");
    let mut scope = CommitScope::History;
    let mut range = "HEAD".to_owned();
    for candidate in [
        format!("refs/remotes/origin/{default_branch}"),
        format!("refs/heads/{default_branch}"),
    ] {
        if default_branch.is_empty()
            || default_branch.starts_with('-')
            || !resolves(git, dir, &candidate, cancel).await
        {
            continue;
        }
        let base = git
            .output(dir, &["merge-base", "HEAD", &candidate], cancel)
            .await?;
        let base = base.stdout.trim();
        if !base.is_empty() {
            let head = git.run(dir, &["rev-parse", "HEAD"], cancel).await?;
            if base != head.trim() {
                scope = CommitScope::Branch;
                range = format!("{base}..HEAD");
            }
            break;
        }
    }
    let found = log(git, dir, &[&max, "--end-of-options", &range], cancel).await?;
    Ok((scope, found))
}

async fn log(
    git: &Git,
    dir: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> Result<Vec<LoggedCommit>, GitError> {
    let mut all = vec![
        "log",
        "--no-show-signature",
        "--no-color",
        "--encoding=UTF-8",
        "--format=%H%x1f%ct%x1f%s%x1f%B%x1e",
    ];
    all.extend(args);
    all.push("--");
    let out = git.run(dir, &all, cancel).await?;
    Ok(out
        .split(RECORD)
        .filter_map(|record| {
            let mut fields = record.trim_start_matches('\n').splitn(4, FIELD);
            let sha = fields.next().filter(|sha| !sha.is_empty())?;
            let committed_at = fields.next()?.parse().ok()?;
            let subject = fields.next()?;
            Some(LoggedCommit {
                sha: sha.to_owned(),
                subject: subject.to_owned(),
                message: fields.next()?.trim().to_owned(),
                committed_at,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{repo, sh, write};

    fn head(dir: &Path) -> String {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["rev-parse", "HEAD"])
            .output()
            .expect("git");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    fn commit(dir: &Path, name: &str, message: &str) -> String {
        write(dir, name, name);
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-q", "-m", message]);
        head(dir)
    }

    #[tokio::test]
    async fn commits_come_in_the_order_asked_and_a_missing_one_is_left_out() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let one = commit(p, "one", "feat: one\n\nBody\n\nTask-Id: x");
        let two = commit(p, "two", "fix: two");
        let gone = "1".repeat(40);
        let found = commits(&git, p, &[&two, &gone, &one], &cancel)
            .await
            .expect("log");
        let shas: Vec<&str> = found.iter().map(|c| c.sha.as_str()).collect();
        assert_eq!(shas, [two.as_str(), one.as_str()]);
        assert_eq!(found[1].subject, "feat: one");
        assert!(found[1].message.ends_with("Task-Id: x"));
        assert!(found[0].committed_at > 0);
        // Nothing found is nothing, never `HEAD`.
        assert!(
            commits(&git, p, &[&gone], &cancel)
                .await
                .expect("log")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn commits_naming_a_task_are_those_on_the_branch_after_its_base() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let before = commit(p, "before", "feat: before\n\nTask-Id: abc");
        sh(p, &["checkout", "-q", "-b", "ot/x"]);
        let one = commit(p, "one", "feat: one\n\nTask-Id: abc");
        commit(p, "other", "feat: other\n\nTask-Id: def");
        let two = commit(p, "two", "fix: two\n\ntask-id: ABC");
        sh(p, &["checkout", "-q", "-"]);
        let find = async |branch: &str, base: Option<&str>| {
            commits_naming(&git, p, branch, base, "Task-Id: abc", &cancel)
                .await
                .expect("log")
                .into_iter()
                .map(|c| c.sha)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            find("ot/x", Some(&before)).await,
            [one.clone(), two.clone()]
        );
        assert_eq!(find("ot/x", Some("no-such-base")).await, [before, one, two]);
        assert!(find("gone", None).await.is_empty());
    }

    #[tokio::test]
    async fn branch_commits_list_the_branch_after_its_merge_base_newest_first() {
        let dir = repo();
        let p = dir.path();
        let (git, cancel) = (Git::new("git"), CancellationToken::new());
        let default = crate::inspect::current_branch(&git, p, &cancel)
            .await
            .expect("branch")
            .expect("named");
        let before = commit(p, "before", "feat: before");
        sh(p, &["checkout", "-q", "-b", "ot/x"]);
        let one = commit(p, "one", "feat: one");
        let two = commit(p, "two", "feat: two");
        let three = commit(p, "three", "feat: three");
        let (scope, found) = branch_commits(&git, p, &default, 100, &cancel)
            .await
            .expect("log");
        assert_eq!(scope, CommitScope::Branch);
        let shas: Vec<&str> = found.iter().map(|c| c.sha.as_str()).collect();
        assert_eq!(shas, [three.as_str(), two.as_str(), one.as_str()]);
        let (_, limited) = branch_commits(&git, p, &default, 2, &cancel)
            .await
            .expect("log");
        assert_eq!(limited.len(), 2);
        assert_eq!(limited[0].sha, three);
        // On the default branch, the newest from HEAD.
        sh(p, &["checkout", "-q", &default]);
        let (scope, found) = branch_commits(&git, p, &default, 100, &cancel)
            .await
            .expect("log");
        assert_eq!(scope, CommitScope::History);
        assert_eq!(found[0].sha, before);
        assert!(found.len() > 1, "the history goes below the newest commit");
        let (_, limited) = branch_commits(&git, p, &default, 1, &cancel)
            .await
            .expect("log");
        assert_eq!(limited.len(), 1);
        // An unknown default branch: history too.
        sh(p, &["checkout", "-q", "ot/x"]);
        let (scope, found) = branch_commits(&git, p, "nope", 100, &cancel)
            .await
            .expect("log");
        assert_eq!(scope, CommitScope::History);
        assert_eq!(found[0].sha, three);
    }
}
