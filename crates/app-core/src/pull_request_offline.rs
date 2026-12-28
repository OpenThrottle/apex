//! Pull requests on a phone that is away from the daemon (plan 01a2a1b0, mobile PR review): what the
//! Pull requests screens last loaded is kept on the device with the time it was fetched, and the
//! comments and reviews written while the daemon was away wait here and are sent on reconnect, as
//! settle and snooze do (`offline_queue`).
//!
//! Two files, both beside the offline cache: the saved copies live in the cache itself
//! ([`PullRequestsSnapshot`], in `app-cache.json`), and the queue in `pull-request-queue.json`, apart
//! for each daemon so a write never reaches another one. Line comments are drafts in otd, so only
//! a comment, a reply and a review with a verdict and a summary can be written offline.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use ot_client::domain::{
    PullRequestCapabilities, PullRequestDetail, PullRequestWrite, RepositoryId,
    RepositoryPullRequest, RepositoryPullRequestState, ReviewGuide, UnixMillis,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::app::Event;
use crate::client::AppClient;
use crate::effects::Out;
use crate::pull_request_detail;
use crate::toasts::Toast;

/// The queue's file inside the cache directory.
pub const FILE: &str = "pull-request-queue.json";

/// Bump only when an older entry would be misread: an unknown version holds no queue.
pub const VERSION: u32 = 1;

/// How many opened pull requests the device keeps, most recently opened first.
pub const MAX_DETAILS: usize = 20;

/// The list as it was last fetched. The repositories that could not be read are not part of it: a
/// failure is only true of the moment it happened, so those an older file holds are ignored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedList {
    pub pull_requests: Vec<RepositoryPullRequest>,
    pub fetched_at: UnixMillis,
}

/// One pull request as it was last opened: the detail with its files' patches, and its guide.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedPullRequest {
    pub repository_id: RepositoryId,
    pub number: u64,
    pub detail: PullRequestDetail,
    pub capabilities: Option<PullRequestCapabilities>,
    pub guide: Option<ReviewGuide>,
    pub fetched_at: UnixMillis,
}

/// What the offline cache keeps of the Pull requests screens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestsSnapshot {
    #[serde(default)]
    pub list: Option<SavedList>,
    #[serde(default)]
    pub opened: Vec<SavedPullRequest>,
}

/// A write the user made while the daemon was away.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedWrite {
    pub repository_id: RepositoryId,
    pub number: u64,
    /// The pull request's title, to name it by in a toast.
    pub title: String,
    /// A comment, a reply or a review without line comments.
    pub write: PullRequestWrite,
    /// The head commit the user was looking at; a review is not sent over a newer one.
    pub head_sha: Option<String>,
    pub at: UnixMillis,
}

impl QueuedWrite {
    /// What the pending line on the pull request's page says.
    #[must_use]
    pub fn label(&self) -> String {
        match &self.write {
            PullRequestWrite::Comment { .. } => "Comment waiting to send".to_owned(),
            PullRequestWrite::ReplyToThread { .. } => "Reply waiting to send".to_owned(),
            PullRequestWrite::Review(_) => "Review waiting to send".to_owned(),
            _ => "Change waiting to send".to_owned(),
        }
    }

    fn noun(&self) -> &'static str {
        match &self.write {
            PullRequestWrite::Comment { .. } => "comment",
            PullRequestWrite::ReplyToThread { .. } => "reply",
            PullRequestWrite::Review(_) => "review",
            _ => "change",
        }
    }
}

/// Whether a write can wait for the daemon.
#[must_use]
pub const fn can_wait(write: &PullRequestWrite) -> bool {
    match write {
        PullRequestWrite::Comment { .. } | PullRequestWrite::ReplyToThread { .. } => true,
        PullRequestWrite::Review(review) => review.comments.is_empty(),
        _ => false,
    }
}

/// Why a queued write was not sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SkipReason {
    Merged,
    Closed,
    /// New commits were pushed after the review was written.
    NewCommits,
    Gone,
    Refused(String),
}

/// What became of one queued write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Sent,
    Skipped(SkipReason),
}

/// The file: each daemon's entries by its key. Entries stay raw until used, so one that cannot be
/// read never costs the others.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    daemons: BTreeMap<String, Vec<Value>>,
}

fn read(dir: &Path) -> Stored {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
        .filter(|stored| stored.version == VERSION)
        .unwrap_or_default()
}

/// What waits in `dir` for `daemon` (`AppConfig::daemon_key`).
#[must_use]
pub fn load(dir: &Path, daemon: &str) -> Vec<QueuedWrite> {
    let mut entries: Vec<QueuedWrite> = read(dir)
        .daemons
        .get(daemon)
        .into_iter()
        .flatten()
        .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
        .collect();
    entries.sort_by_key(|entry| entry.at);
    entries
}

/// Write `entries` as what `dir` keeps for `daemon`, atomically: a crash leaves the old file.
pub fn save(dir: &Path, daemon: &str, entries: &[QueuedWrite]) -> io::Result<()> {
    let mut stored = read(dir);
    let raw = entries
        .iter()
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()
        .map_err(io::Error::other)?;
    stored.version = VERSION;
    if raw.is_empty() {
        stored.daemons.remove(daemon);
    } else {
        stored.daemons.insert(daemon.to_owned(), raw);
    }
    std::fs::create_dir_all(dir)?;
    let temp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(
        &temp,
        serde_json::to_vec(&stored).map_err(io::Error::other)?,
    )?;
    std::fs::rename(&temp, dir.join(FILE))
}

/// Whether `entry` may still be sent over `detail`, the pull request as the forge has it now.
#[must_use]
pub fn moved_on(entry: &QueuedWrite, detail: &PullRequestDetail) -> Option<SkipReason> {
    match detail.state {
        RepositoryPullRequestState::Merged => return Some(SkipReason::Merged),
        RepositoryPullRequestState::Closed => return Some(SkipReason::Closed),
        RepositoryPullRequestState::Open => {}
    }
    let now = detail.head.as_ref().and_then(|head| head.sha.as_deref());
    match (&entry.write, entry.head_sha.as_deref(), now) {
        (PullRequestWrite::Review(_), Some(was), Some(now)) if was != now => {
            Some(SkipReason::NewCommits)
        }
        _ => None,
    }
}

/// Send what waits, in the order the user wrote it, until nothing does or the connection is
/// lost. Each answer is [`pull_request_detail::Event::QueueAnswered`]; the end is
/// [`pull_request_detail::Event::QueueSent`].
pub(crate) async fn send<C: AppClient>(client: &C, entries: Vec<QueuedWrite>, out: &Out) {
    let mut lost = false;
    for entry in entries {
        let outcome = match client
            .pull_request_detail(entry.repository_id, entry.number)
            .await
        {
            Err(failure) if failure.is_unanswered() => {
                out.unanswered(&failure);
                lost = true;
                break;
            }
            Err(failure) if failure.kind == crate::client::FailureKind::NotFound => {
                Outcome::Skipped(SkipReason::Gone)
            }
            Err(failure) => Outcome::Skipped(SkipReason::Refused(failure.message)),
            Ok(detail) => match moved_on(&entry, &detail) {
                Some(reason) => Outcome::Skipped(reason),
                None => match client
                    .pull_request_write(entry.repository_id, entry.number, entry.write.clone())
                    .await
                {
                    Ok(()) => Outcome::Sent,
                    Err(failure) if failure.is_unanswered() => {
                        out.unanswered(&failure);
                        lost = true;
                        break;
                    }
                    Err(failure) => Outcome::Skipped(SkipReason::Refused(failure.message)),
                },
            },
        };
        out.send(Event::PullRequest(
            pull_request_detail::Event::QueueAnswered {
                repository_id: entry.repository_id,
                number: entry.number,
                at: entry.at,
                outcome,
            },
        ));
    }
    out.send(Event::PullRequest(pull_request_detail::Event::QueueSent {
        lost,
    }));
}

/// The one toast for everything a sync did not send, naming the pull requests.
pub(crate) fn skipped_toast(skipped: &[(QueuedWrite, SkipReason)]) -> Toast {
    let count = skipped.len();
    let title = if count == 1 {
        "1 offline pull request change not sent".to_owned()
    } else {
        format!("{count} offline pull request changes not sent")
    };
    let body: Vec<String> = skipped
        .iter()
        .map(|(entry, reason)| {
            let name = format!(
                "your {} on #{} “{}”",
                entry.noun(),
                entry.number,
                entry.title
            );
            match reason {
                SkipReason::Merged => format!("{name}: it was merged since"),
                SkipReason::Closed => format!("{name}: it was closed since"),
                SkipReason::NewCommits => {
                    format!("{name}: new commits were pushed since you wrote it")
                }
                SkipReason::Gone => format!("{name}: it is gone"),
                SkipReason::Refused(message) => format!("{name}: {message}"),
            }
        })
        .collect();
    Toast::warning(title).with_body(body.join(". "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_client::domain::{PullRequestRef, ReviewSubmission, ReviewVerdict};

    fn dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("ot-pr-queue-{}", uuid::Uuid::now_v7()))
    }

    fn entry(write: PullRequestWrite, head: Option<&str>, at: i64) -> QueuedWrite {
        QueuedWrite {
            repository_id: RepositoryId::new_v7(),
            number: 15,
            title: "Fix the crash".to_owned(),
            write,
            head_sha: head.map(str::to_owned),
            at: UnixMillis(at),
        }
    }

    fn review() -> PullRequestWrite {
        PullRequestWrite::Review(ReviewSubmission {
            verdict: ReviewVerdict::Approve,
            body: "ok".to_owned(),
            comments: Vec::new(),
            head_sha: Some("aaa".to_owned()),
        })
    }

    fn detail(state: RepositoryPullRequestState, sha: &str) -> PullRequestDetail {
        PullRequestDetail {
            state,
            head: Some(PullRequestRef {
                name: "fix".to_owned(),
                sha: Some(sha.to_owned()),
            }),
            ..PullRequestDetail::default()
        }
    }

    #[test]
    fn a_list_saved_with_failures_still_loads_without_them() -> Result<(), serde_json::Error> {
        let old: SavedList = serde_json::from_value(serde_json::json!({
            "pullRequests": [],
            "failures": [{
                "repositoryId": "00000000-0000-7000-8000-000000000000",
                "reason": "HTTP 502",
            }],
            "fetchedAt": 1,
        }))?;
        assert_eq!(old.fetched_at, UnixMillis(1));
        let written = serde_json::to_value(&old)?;
        assert!(written.get("failures").is_none(), "{written}");
        Ok(())
    }

    #[test]
    fn each_daemon_keeps_its_own_queue_and_it_survives_a_restart() -> anyhow::Result<()> {
        let dir = dir();
        let a = entry(PullRequestWrite::Comment { body: "hi".into() }, None, 2);
        let b = entry(review(), Some("aaa"), 1);
        save(&dir, "one", &[a.clone(), b.clone()])?;
        save(&dir, "two", std::slice::from_ref(&b))?;
        assert_eq!(load(&dir, "one"), [b.clone(), a]);
        assert_eq!(load(&dir, "two"), [b]);
        save(&dir, "one", &[])?;
        assert_eq!(load(&dir, "one"), []);
        assert_eq!(load(&dir, "two").len(), 1);
        Ok(())
    }

    #[test]
    fn only_a_comment_a_reply_and_a_review_without_lines_can_wait() {
        assert!(can_wait(&PullRequestWrite::Comment { body: "x".into() }));
        assert!(can_wait(&review()));
        assert!(!can_wait(&PullRequestWrite::Close));
        assert!(!can_wait(&PullRequestWrite::DisableAutoMerge));
    }

    #[test]
    fn a_pull_request_that_moved_on_is_named_not_written_to() {
        let comment = entry(PullRequestWrite::Comment { body: "hi".into() }, None, 1);
        let review = entry(review(), Some("aaa"), 1);
        let open = |sha| detail(RepositoryPullRequestState::Open, sha);
        assert_eq!(moved_on(&comment, &open("bbb")), None);
        assert_eq!(moved_on(&review, &open("aaa")), None);
        assert_eq!(
            moved_on(&review, &open("bbb")),
            Some(SkipReason::NewCommits)
        );
        assert_eq!(
            moved_on(&comment, &detail(RepositoryPullRequestState::Merged, "a")),
            Some(SkipReason::Merged)
        );
        assert_eq!(
            moved_on(&review, &detail(RepositoryPullRequestState::Closed, "a")),
            Some(SkipReason::Closed)
        );
    }

    #[test]
    fn the_toast_names_what_was_not_sent_and_why() {
        let skipped = [(entry(review(), Some("aaa"), 1), SkipReason::NewCommits)];
        let toast = skipped_toast(&skipped);
        assert_eq!(
            toast,
            Toast::warning("1 offline pull request change not sent").with_body(
                "your review on #15 “Fix the crash”: new commits were pushed since you wrote it"
            )
        );
    }
}
