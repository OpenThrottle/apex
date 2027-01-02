//! Bringing a checkout's default branch up to date without the user (OT plan 01a2bf4f, decision
//! 15): a fetch of the branch's configured upstream, then `git merge --ff-only`. Never a rebase, a
//! reset or a merge commit, and nothing at all where the user has work in the checkout.
//!
//! Three steps, so the caller can hold the repository lock for the quick one only:
//! [`check_pull`] says why the checkout is left alone, [`fetch_for_pull`] gets the commits into a
//! ref of its own (the network may take minutes, and two fetches of one remote-tracking ref race),
//! and [`fast_forward`] checks again, moves the remote-tracking branch and merges.
//!
//! Nothing here can ask a question: no terminal prompt, no askpass window, SSH in batch mode.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::GitSpan;
use crate::custom_worktree::kill_group;
use crate::git::{Git, GitError};
use crate::status::status;

/// Where a fetch leaves the upstream's commit until the checkout is moved to it.
const FETCHED_REF: &str = "refs/openthrottle/pull";

/// How long the fast-forward may take, the user's `post-merge` hook included.
const MERGE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long to wait for the rest of git's stderr once git itself ended: a hook may leave a
/// background process holding it.
const READER_GRACE: Duration = Duration::from_secs(1);

/// The most of git's stderr kept for a message.
const STDERR_MAX: usize = 64 * 1024;

/// Why a checkout is left alone.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PullSkip {
    #[error("it has no working tree")]
    Bare,
    /// `merge`, `rebase`, `bisect`, `cherry-pick` or `revert`.
    #[error("a {0} is in progress")]
    InProgress(&'static str),
    #[error("no branch is checked out")]
    Detached,
    #[error("on {current}, not {default}")]
    OtherBranch { current: String, default: String },
    #[error("local changes")]
    LocalChanges,
    #[error("untracked files")]
    UntrackedFiles,
    #[error("{0} has no upstream branch")]
    NoUpstream(String),
    /// Commits the upstream does not have.
    #[error("{0} local {noun}", noun = plural(.0))]
    LocalCommits(u32),
}

const fn plural(commits: &u32) -> &'static str {
    if *commits == 1 { "commit" } else { "commits" }
}

/// What a pull did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pulled {
    /// The branch moved forward by this many commits.
    Updated(u32),
    UpToDate,
    Skipped(PullSkip),
}

/// Why a pull did not finish.
#[derive(Debug, thiserror::Error)]
pub enum PullError {
    #[error(transparent)]
    Git(#[from] GitError),
    /// Git ran and refused; the text is what it printed.
    #[error("{0}")]
    Refused(String),
    #[error("git took longer than {} seconds", .0.as_secs())]
    TimedOut(Duration),
}

/// A branch's configured upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Upstream {
    /// `branch.<name>.remote`.
    remote: String,
    /// `branch.<name>.merge`: the ref on the remote.
    remote_ref: String,
    /// The local ref that follows it (`refs/remotes/origin/main`).
    tracking: String,
}

/// What [`fetch_for_pull`] got.
#[derive(Clone, Debug)]
pub struct Fetched {
    upstream: Upstream,
    /// The upstream's commit.
    commit: String,
    /// What the remote-tracking branch was at before the fetch.
    tracking_before: Option<String>,
}

/// Whether the checkout at `dir` may be pulled while it is on `default_branch`: its upstream, or
/// why it is left alone. Reads only. Local commits are not looked for here: what the remote has is
/// known only after the fetch.
pub async fn check_pull(
    git: &Git,
    dir: &Path,
    default_branch: &str,
    cancel: &CancellationToken,
) -> Result<Result<Upstream, PullSkip>, GitError> {
    let place = git
        .run(
            dir,
            &["rev-parse", "--is-inside-work-tree", "--absolute-git-dir"],
            cancel,
        )
        .await?;
    let Some(git_dir) = place.strip_prefix("true\n") else {
        return Ok(Err(PullSkip::Bare));
    };
    if let Some(what) = in_progress(Path::new(git_dir.trim_end_matches('\n'))) {
        return Ok(Err(PullSkip::InProgress(what)));
    }
    let status = status(git, dir, cancel).await?;
    let Some(current) = status.branch.clone() else {
        return Ok(Err(PullSkip::Detached));
    };
    if current != default_branch {
        return Ok(Err(PullSkip::OtherBranch {
            current,
            default: default_branch.to_owned(),
        }));
    }
    if !status.is_clean() {
        return Ok(Err(if status.entries.iter().all(|entry| entry.untracked) {
            PullSkip::UntrackedFiles
        } else {
            PullSkip::LocalChanges
        }));
    }
    // By name, so it is there even when the remote-tracking branch was never fetched.
    let configured = git
        .run(
            dir,
            &[
                "for-each-ref",
                "--format=%(upstream)%09%(upstream:remotename)%09%(upstream:remoteref)",
                &format!("refs/heads/{current}"),
            ],
            cancel,
        )
        .await?;
    let mut parts = configured.trim_end_matches('\n').split('\t');
    let mut part = || parts.next().filter(|part| !part.is_empty());
    match (part(), part(), part()) {
        (Some(tracking), Some(remote), Some(remote_ref)) => Ok(Ok(Upstream {
            remote: remote.to_owned(),
            remote_ref: remote_ref.to_owned(),
            tracking: tracking.to_owned(),
        })),
        _ => Ok(Err(PullSkip::NoUpstream(current))),
    }
}

/// The operation a checkout is in the middle of, from the files git keeps for it.
fn in_progress(git_dir: &Path) -> Option<&'static str> {
    [
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("MERGE_HEAD", "merge"),
        ("BISECT_LOG", "bisect"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        // A cherry-pick or revert of several commits, between two of them.
        ("sequencer", "cherry-pick or revert"),
    ]
    .into_iter()
    .find_map(|(file, what)| git_dir.join(file).exists().then_some(what))
}

/// Fetch `upstream`'s commit. Only the ref this module keeps for itself is written: the checkout
/// and its branches, remote-tracking ones included, stay as they are. Needs no repository lock.
pub async fn fetch_for_pull(
    git: &Git,
    dir: &Path,
    upstream: Upstream,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<Fetched, PullError> {
    let tracking_before = commit_of(git, dir, &upstream.tracking, cancel).await?;
    let refspec = format!("+{}:{FETCHED_REF}", upstream.remote_ref);
    let args = [
        "fetch",
        "--quiet",
        // Another fetch may be running: leave alone everything two fetches both write.
        "--no-tags",
        "--no-prune",
        "--no-write-fetch-head",
        "--refmap=",
        "--no-recurse-submodules",
        "--",
        &upstream.remote,
        &refspec,
    ];
    run_unattended(git, dir, &args, timeout, OnDrop::Kill, cancel).await?;
    let commit = commit_of(git, dir, FETCHED_REF, cancel)
        .await?
        .ok_or_else(|| PullError::Refused("the fetch brought no commit".to_owned()))?;
    Ok(Fetched {
        upstream,
        commit,
        tracking_before,
    })
}

/// Move the checkout at `dir` to what was fetched, after checking it again. Hold the repository
/// lock ([`crate::lock_repository`]) for the whole call.
pub async fn fast_forward(
    git: &Git,
    dir: &Path,
    default_branch: &str,
    fetched: &Fetched,
    cancel: &CancellationToken,
) -> Result<Pulled, PullError> {
    let done = fast_forward_checked(git, dir, default_branch, fetched, cancel).await;
    // Only this module's ref; left behind, the next fetch overwrites it.
    let _ = git
        .output(dir, &["update-ref", "-d", FETCHED_REF], cancel)
        .await;
    done
}

async fn fast_forward_checked(
    git: &Git,
    dir: &Path,
    default_branch: &str,
    fetched: &Fetched,
    cancel: &CancellationToken,
) -> Result<Pulled, PullError> {
    let upstream = match check_pull(git, dir, default_branch, cancel).await? {
        Ok(upstream) => upstream,
        Err(skip) => return Ok(Pulled::Skipped(skip)),
    };
    if upstream != fetched.upstream {
        return Err(PullError::Refused(
            "the branch's upstream changed during the fetch".to_owned(),
        ));
    }
    let tracking = commit_of(git, dir, &upstream.tracking, cancel).await?;
    let target = if tracking == fetched.tracking_before {
        if tracking.as_deref() != Some(&fetched.commit) {
            // An empty old value says the ref must not exist yet.
            let old = tracking.as_deref().unwrap_or("");
            let args = [
                "update-ref",
                "-m",
                "fetch: OpenThrottle pull",
                &upstream.tracking,
                &fetched.commit,
                old,
            ];
            git.run(dir, &args, cancel).await?;
        }
        fetched.commit.clone()
    } else {
        // Somebody else fetched meanwhile, so theirs is the newer answer.
        tracking.unwrap_or_else(|| fetched.commit.clone())
    };
    let counts = git
        .run(
            dir,
            &[
                "rev-list",
                "--left-right",
                "--count",
                &format!("HEAD...{target}"),
            ],
            cancel,
        )
        .await?;
    let mut counts = counts.split_whitespace().map(str::parse::<u32>);
    let (Some(Ok(ahead)), Some(Ok(behind))) = (counts.next(), counts.next()) else {
        return Err(PullError::Refused(
            "git did not say how far apart the branches are".to_owned(),
        ));
    };
    if ahead > 0 {
        return Ok(Pulled::Skipped(PullSkip::LocalCommits(ahead)));
    }
    if behind == 0 {
        return Ok(Pulled::UpToDate);
    }
    let args = [
        "-c",
        "merge.autoStash=false",
        "merge",
        "--quiet",
        // Over whatever `branch.<name>.mergeOptions` says.
        "--ff-only",
        "--no-squash",
        // Unlike a pull by hand, nobody is there to notice an ignored file being replaced.
        "--no-overwrite-ignore",
        &target,
    ];
    // Not cancelled half way: a killed checkout would leave the files between two commits.
    let uncancelled = CancellationToken::new();
    run_unattended(
        git,
        dir,
        &args,
        MERGE_TIMEOUT,
        OnDrop::LetFinish,
        &uncancelled,
    )
    .await?;
    Ok(Pulled::Updated(behind))
}

/// The commit `name` points at, `None` when there is no such ref.
async fn commit_of(
    git: &Git,
    dir: &Path,
    name: &str,
    cancel: &CancellationToken,
) -> Result<Option<String>, GitError> {
    let spec = format!("{name}^{{commit}}");
    let out = git
        .output(dir, &["rev-parse", "--verify", "--quiet", &spec], cancel)
        .await?;
    Ok(out.success.then(|| out.stdout.trim().to_owned()))
}

/// What happens to a git whose caller went away.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OnDrop {
    Kill,
    LetFinish,
}

/// Kills git and everything it started (ssh, a credential helper) unless it ended.
struct Group {
    pid: Option<u32>,
    on_drop: OnDrop,
}

impl Drop for Group {
    fn drop(&mut self) {
        if self.on_drop == OnDrop::Kill {
            kill_group(self.pid);
        }
    }
}

/// Run git where nobody can answer it: every way it has to ask a question is off, and it and its
/// children are killed after `timeout`.
async fn run_unattended(
    git: &Git,
    dir: &Path,
    args: &[&str],
    timeout: Duration,
    on_drop: OnDrop,
    cancel: &CancellationToken,
) -> Result<(), PullError> {
    let mut command = Command::new(git.program());
    command
        .args(["-c", "credential.interactive=false"])
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        // Set but empty beats both `core.askPass` and `SSH_ASKPASS`.
        .env("GIT_ASKPASS", "")
        .env_remove("SSH_ASKPASS")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(on_drop == OnDrop::Kill);
    if let Some(ssh) = batch_mode_ssh(git, dir, cancel).await? {
        command.env("GIT_SSH_COMMAND", ssh);
    }
    #[cfg(unix)]
    command.process_group(0);
    let span = GitSpan::new(args);
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(source) => {
            span.failed("spawn");
            return Err(GitError::Spawn {
                program: git.program().to_string_lossy().into_owned(),
                source,
            }
            .into());
        }
    };
    let mut group = Group {
        pid: child.id(),
        on_drop,
    };
    let (send, mut said) = tokio::sync::watch::channel(Vec::new());
    let reader = child.stderr.take().map(|mut stderr| {
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(read @ 1..) = stderr.read(&mut chunk).await {
                send.send_modify(|all| {
                    let room = STDERR_MAX.saturating_sub(all.len()).min(read);
                    all.extend_from_slice(&chunk[..room]);
                });
            }
        })
    });
    let ended = tokio::select! {
        ended = child.wait() => Ok(ended),
        () = tokio::time::sleep(timeout) => Err(PullError::TimedOut(timeout)),
        () = cancel.cancelled() => Err(GitError::Cancelled.into()),
    };
    match &ended {
        Ok(Ok(status)) => span.exited(*status, false),
        Ok(Err(_)) => span.failed("io"),
        Err(PullError::TimedOut(_)) => span.failed("timed_out"),
        // Cancelled, which the span records when it is dropped.
        Err(_) => drop(span),
    }
    if ended.is_err() {
        kill_group(group.pid);
        let _ = child.kill().await;
    }
    // Its process id may be another's from here on.
    group.pid = None;
    if let Some(reader) = reader {
        let abort = reader.abort_handle();
        if tokio::time::timeout(READER_GRACE, reader).await.is_err() {
            abort.abort();
        }
    }
    let status = ended?.map_err(|source| GitError::Spawn {
        program: git.program().to_string_lossy().into_owned(),
        source,
    })?;
    if status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&said.borrow_and_update()).into_owned();
    Err(PullError::Refused(if said.trim().is_empty() {
        format!("git ended with {status}")
    } else {
        said.trim().to_owned()
    }))
}

/// The SSH command git would use here, told never to ask. `None` leaves git to its own: the user
/// has a program of their own there (`GIT_SSH`, a wrapper) that may not know the option.
async fn batch_mode_ssh(
    git: &Git,
    dir: &Path,
    cancel: &CancellationToken,
) -> Result<Option<OsString>, GitError> {
    let from_env = std::env::var("GIT_SSH_COMMAND")
        .ok()
        .filter(|command| !command.trim().is_empty());
    let configured = match from_env {
        Some(command) => Some(command),
        None => {
            let out = git
                .output(dir, &["config", "--get", "core.sshCommand"], cancel)
                .await?;
            let command = out.stdout.trim();
            (out.success && !command.is_empty()).then(|| command.to_owned())
        }
    };
    if configured.is_none() && std::env::var_os("GIT_SSH").is_some() {
        return Ok(None);
    }
    Ok(with_batch_mode(configured.as_deref().unwrap_or("ssh")).map(OsString::from))
}

fn with_batch_mode(command: &str) -> Option<String> {
    let program = command.split_whitespace().next()?.trim_matches(['"', '\'']);
    let name = PathBuf::from(program);
    let name = name.file_stem()?.to_str()?;
    (name == "ssh").then(|| format!("{command} -o BatchMode=yes"))
}

#[cfg(test)]
mod tests;
