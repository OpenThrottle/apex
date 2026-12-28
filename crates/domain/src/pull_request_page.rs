//! What the Pull requests page keeps and asks (plan 01a2a1b0): a search across every repository
//! with its filters and order, a saved view of one, review comments drafted locally until they are
//! submitted, and which files of a pull request the user has marked viewed.

use serde::{Deserialize, Serialize};

use crate::{
    DraftReviewCommentId, PullRequestChecksState, PullRequestFile, PullRequestViewId, RepositoryId,
    RepositoryPullRequest, RepositoryPullRequestState, ReviewLineSide, UnixMillis,
};

/// Which states a search lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestStateFilter {
    #[default]
    Open,
    Merged,
    Closed,
    All,
}

impl PullRequestStateFilter {
    #[must_use]
    pub fn admits(self, state: RepositoryPullRequestState) -> bool {
        match self {
            Self::All => true,
            Self::Open => state == RepositoryPullRequestState::Open,
            Self::Merged => state == RepositoryPullRequestState::Merged,
            Self::Closed => state == RepositoryPullRequestState::Closed,
        }
    }
}

/// What a search keeps. Every field narrows; an empty one keeps everything.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFilter {
    #[serde(default)]
    pub state: PullRequestStateFilter,
    /// The author's login (compared without case).
    #[serde(default)]
    pub author: Option<String>,
    /// A login whose review was asked for.
    #[serde(default)]
    pub review_requested: Option<String>,
    /// Only these repositories; none means every one.
    #[serde(default)]
    pub repository_ids: Vec<RepositoryId>,
    /// Labels it must all carry (compared without case).
    #[serde(default)]
    pub labels: Vec<String>,
    /// Words its title or number holds.
    #[serde(default)]
    pub text: Option<String>,
    /// Only those whose checks stand here; one the forge does not report checks for is left out.
    #[serde(default)]
    pub checks: Option<PullRequestChecksState>,
}

/// What a search orders by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestSort {
    /// When it last changed (when it was opened, if the forge does not say).
    #[default]
    Updated,
    Created,
    Number,
    Title,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestSortOrder {
    #[default]
    Descending,
    Ascending,
}

/// What kept a repository's pull requests from being listed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestFailureKind {
    /// The forge did not answer (a 502, 503, 504, a timeout, no network): asking again may work.
    Temporary,
    /// Nobody is signed in to the forge.
    SignedOut,
    /// The forge has no such repository, or hides it from this account.
    NotFound,
    /// Anything else, and a kind a newer daemon names.
    #[default]
    #[serde(other)]
    Other,
}

/// A repository whose pull requests could not be listed, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestSearchFailure {
    pub repository_id: RepositoryId,
    /// A sentence for people ("GitHub did not answer (502)").
    pub reason: String,
    #[serde(default)]
    pub kind: PullRequestFailureKind,
    /// What the forge or its CLI said, when `reason` puts it another way.
    #[serde(default)]
    pub detail: Option<String>,
}

/// A page of a search: what the repositories that could be read hold, and those that could not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestSearch {
    pub pull_requests: Vec<RepositoryPullRequest>,
    pub failures: Vec<PullRequestSearchFailure>,
    /// The `cursor` that asks for the next page; none when this is the last. A page may be short,
    /// or empty, and still have a next one.
    #[serde(default)]
    pub next: Option<String>,
    /// How many the whole search finds, when every forge read gives a count.
    #[serde(default)]
    pub total: Option<u64>,
    /// A forge cannot order by what was asked, so the order holds only among the rows loaded: a
    /// later page may hold one that belongs before these.
    #[serde(default)]
    pub partial_sort: bool,
    /// A forge serves no more results although it finds more (GitHub stops at 1000).
    #[serde(default)]
    pub capped: bool,
}

fn lower(text: &str) -> String {
    text.trim().to_lowercase()
}

/// `pulls` kept by `filter` and ordered, most-recent-first by default. Ties break by repository
/// then number so the order is stable.
#[must_use]
pub fn apply_pull_request_filter(
    mut pulls: Vec<RepositoryPullRequest>,
    filter: &PullRequestFilter,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
) -> Vec<RepositoryPullRequest> {
    let author = filter
        .author
        .as_deref()
        .map(lower)
        .filter(|a| !a.is_empty());
    let reviewer = filter
        .review_requested
        .as_deref()
        .map(lower)
        .filter(|a| !a.is_empty());
    let labels: Vec<String> = filter.labels.iter().map(|l| lower(l)).collect();
    let words: Vec<String> = filter
        .text
        .as_deref()
        .map(|t| lower(t).split_whitespace().map(str::to_owned).collect())
        .unwrap_or_default();
    pulls.retain(|pull| {
        filter.state.admits(pull.state)
            && (filter.repository_ids.is_empty()
                || pull
                    .repository_id
                    .is_some_and(|id| filter.repository_ids.contains(&id)))
            && author
                .as_ref()
                .is_none_or(|a| pull.author.as_deref().is_some_and(|p| lower(p) == *a))
            && reviewer
                .as_ref()
                .is_none_or(|r| pull.review_requested.iter().any(|p| lower(p) == *r))
            && filter.checks.is_none_or(|c| pull.checks == Some(c))
            && labels
                .iter()
                .all(|l| pull.labels.iter().any(|p| lower(p) == *l))
            && {
                let hay = format!("{} #{}", pull.title.to_lowercase(), pull.number);
                words
                    .iter()
                    .all(|w| hay.contains(w.trim_start_matches('#')))
            }
    });
    pulls.sort_by(|a, b| compare_pull_requests(a, b, sort, order));
    pulls
}

/// How `a` and `b` stand to each other in a listing ordered by `sort`. Ties break by repository
/// then number so the order is stable.
#[must_use]
pub fn compare_pull_requests(
    a: &RepositoryPullRequest,
    b: &RepositoryPullRequest,
    sort: PullRequestSort,
    order: PullRequestSortOrder,
) -> std::cmp::Ordering {
    let when = |p: &RepositoryPullRequest| p.updated_at.clone().or_else(|| p.created_at.clone());
    let by = match sort {
        PullRequestSort::Updated => when(a).cmp(&when(b)),
        PullRequestSort::Created => a.created_at.cmp(&b.created_at),
        PullRequestSort::Number => a.number.cmp(&b.number),
        PullRequestSort::Title => a.title.to_lowercase().cmp(&b.title.to_lowercase()),
    };
    let by = by.then_with(|| (a.repository_id, a.number).cmp(&(b.repository_id, b.number)));
    match order {
        PullRequestSortOrder::Ascending => by,
        PullRequestSortOrder::Descending => by.reverse(),
    }
}

/// A search the user kept under a name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedPullRequestView {
    pub id: PullRequestViewId,
    pub name: String,
    pub filter: PullRequestFilter,
    pub sort: PullRequestSort,
    pub order: PullRequestSortOrder,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// A review comment written locally and not yet submitted, on the head commit the diff was at.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftReviewComment {
    pub id: DraftReviewCommentId,
    pub repository_id: RepositoryId,
    pub number: u64,
    pub head_sha: String,
    pub path: String,
    pub line: u32,
    pub side: ReviewLineSide,
    pub body: String,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// A draft comment to add.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewDraftReviewComment {
    pub repository_id: RepositoryId,
    pub number: u64,
    pub head_sha: String,
    pub path: String,
    pub line: u32,
    pub side: ReviewLineSide,
    pub body: String,
}

/// A file of a pull request marked viewed, and the hash of its blob or patch when it was: a change
/// to the file makes the hash differ, so the mark no longer holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewedFile {
    pub repository_id: RepositoryId,
    pub number: u64,
    pub path: String,
    pub hash: String,
    pub marked_at: UnixMillis,
}

impl PullRequestFile {
    /// What marking this file viewed is tied to: a hash of its patch (FNV-1a, so the same on every
    /// machine and run), or of the head commit when the forge gives no patch. A push that changes
    /// the file gives another hash, so its mark no longer holds.
    #[must_use]
    pub fn viewed_hash(&self, head_sha: Option<&str>) -> String {
        let text = match &self.patch {
            Some(patch) => patch.clone(),
            None => format!("{}@{}", self.path, head_sha.unwrap_or_default()),
        };
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in text.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{hash:016x}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pull(number: u64, title: &str, author: &str) -> RepositoryPullRequest {
        RepositoryPullRequest {
            number,
            title: title.to_owned(),
            author: Some(author.to_owned()),
            created_at: Some(format!("2026-12-{number:02}T00:00:00Z")),
            ..RepositoryPullRequest::default()
        }
    }

    #[test]
    fn an_answer_in_the_old_shape_and_a_newer_failure_kind_parse() -> Result<(), serde_json::Error>
    {
        let id = "00000000-0000-7000-8000-000000000000";
        let old: PullRequestSearch = serde_json::from_value(serde_json::json!({
            "pullRequests": [],
            "failures": [{ "repositoryId": id, "reason": "HTTP 502" }],
        }))?;
        assert_eq!(old.failures[0].kind, PullRequestFailureKind::Other);
        assert_eq!(old.failures[0].detail, None);
        assert_eq!((old.next, old.total), (None, None));
        assert!(!old.partial_sort && !old.capped);
        let newer: PullRequestSearchFailure = serde_json::from_value(serde_json::json!({
            "repositoryId": id, "reason": "x", "kind": "rateLimited",
        }))?;
        assert_eq!(newer.kind, PullRequestFailureKind::Other);
        Ok(())
    }

    #[test]
    fn filters_narrow_and_sort_orders() {
        let mut a = pull(1, "Fix crash", "Alice");
        a.labels = vec!["Bug".to_owned()];
        let mut b = pull(2, "Add toggle", "bob");
        b.review_requested = vec!["alice".to_owned()];
        b.state = RepositoryPullRequestState::Merged;
        let all = vec![a.clone(), b.clone()];
        let run = |filter: PullRequestFilter| {
            apply_pull_request_filter(
                all.clone(),
                &filter,
                PullRequestSort::Number,
                PullRequestSortOrder::Ascending,
            )
            .iter()
            .map(|p| p.number)
            .collect::<Vec<_>>()
        };
        assert_eq!(run(PullRequestFilter::default()), [1]);
        let any = PullRequestFilter {
            state: PullRequestStateFilter::All,
            ..PullRequestFilter::default()
        };
        assert_eq!(run(any.clone()), [1, 2]);
        let by = |f: fn(&mut PullRequestFilter)| {
            let mut filter = any.clone();
            f(&mut filter);
            run(filter)
        };
        assert_eq!(by(|f| f.author = Some("ALICE".to_owned())), [1]);
        assert_eq!(by(|f| f.review_requested = Some("Alice".to_owned())), [2]);
        assert_eq!(by(|f| f.labels = vec!["bug".to_owned()]), [1]);
        assert_eq!(by(|f| f.text = Some("toggle".to_owned())), [2]);
        assert_eq!(by(|f| f.text = Some("#2".to_owned())), [2]);
        assert_eq!(by(|f| f.state = PullRequestStateFilter::Merged), [2]);
        let newest = apply_pull_request_filter(
            all,
            &any,
            PullRequestSort::Created,
            PullRequestSortOrder::Descending,
        );
        assert_eq!(newest[0].number, 2);
    }
}

/// One stop of a review guide: a hunk to read, why, and what to look at closely in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewGuideStep {
    pub path: String,
    /// The hunk's number in the file's diff, counting from 1.
    pub hunk: u32,
    /// One line on why to read it at this point.
    pub why: String,
    /// A risky spot in the hunk, in one line; none when the hunk needs no extra care.
    #[serde(default)]
    pub look_closely: Option<String>,
}

/// An agent-written tour of a pull request (plan 01a2a1b0): the hunks in the order to read them.
/// It is kept with the head commit it was written for; once the pull request is at another commit
/// the guide is stale and is written again.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewGuide {
    pub repository_id: RepositoryId,
    pub number: u64,
    /// The head commit the guide was written for.
    pub head_sha: String,
    /// What wrote it (`claude · haiku`).
    pub generator: String,
    pub summary: String,
    pub steps: Vec<ReviewGuideStep>,
    pub created_at: UnixMillis,
}

impl ReviewGuide {
    /// Whether the pull request has moved on from the commit this guide was written for.
    #[must_use]
    pub fn is_stale(&self, head_sha: Option<&str>) -> bool {
        head_sha.is_some_and(|head| head != self.head_sha)
    }
}
