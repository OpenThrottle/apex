//! A repository's pull requests (GitLab's merge requests), as the composer's `#` menu lists them
//! (plan 01a29437): what a forge says of one, which URL names one, and which a query finds.

use serde::{Deserialize, Serialize};

use crate::IssueUser;

/// The most pull requests one listing returns.
pub const PULL_REQUEST_LIST_LIMIT: usize = 100;

/// Where a listed pull request stands.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepositoryPullRequestState {
    #[default]
    Open,
    Merged,
    /// Closed without merging.
    Closed,
}

/// Where a listed pull request's checks stand, when the forge says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestChecksState {
    Passing,
    Failing,
    Pending,
}

/// Where a listed pull request's review stands, when the forge says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestVerdict {
    Approved,
    ChangesRequested,
    ReviewRequired,
}

/// One of a repository's pull requests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPullRequest {
    /// The forge's number for it.
    pub number: u64,
    pub title: String,
    pub state: RepositoryPullRequestState,
    /// The author's login, when the forge names one.
    #[serde(default)]
    pub author: Option<String>,
    /// The account that opened it, to be compared by `id`: `author` may be a display name, which
    /// anyone can take. `None` when the forge names no account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opened_by: Option<IssueUser>,
    /// The branch it asks to merge.
    pub branch: String,
    /// The branch it asks to merge into, when the forge's listing says (a stack is found by it).
    #[serde(default)]
    pub base: Option<String>,
    /// Its web page.
    pub url: String,
    /// When it was opened, as the forge writes it (RFC 3339).
    #[serde(default)]
    pub created_at: Option<String>,
    /// Whether its branch is in another repository (a fork), so this one's remote does not have it.
    /// `None` when the forge does not say: whoever would run its code must then take it for a fork.
    /// Left out of the JSON then, as an older app reads a boolean here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_fork: Option<bool>,
    /// The repository it was listed from, set by a search across repositories.
    #[serde(default)]
    pub repository_id: Option<crate::RepositoryId>,
    /// Whether it is a draft, when the forge says.
    #[serde(default)]
    pub draft: Option<bool>,
    /// Its labels' names, when the forge lists them.
    #[serde(default)]
    pub labels: Vec<String>,
    /// The logins asked to review it, when the forge says.
    #[serde(default)]
    pub review_requested: Vec<String>,
    /// When it last changed, as the forge writes it (RFC 3339).
    #[serde(default)]
    pub updated_at: Option<String>,
    /// Where its checks stand, when the forge's listing says.
    #[serde(default)]
    pub checks: Option<PullRequestChecksState>,
    /// Where its review stands, when the forge's listing says.
    #[serde(default)]
    pub review: Option<PullRequestVerdict>,
}

/// What a listing is asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PullRequestQuery {
    /// The open ones.
    Open,
    /// The one with this number, whatever its state, and open ones whose number starts with it.
    Number(u64),
    /// Those whose title holds every word, whatever their state.
    Text(String),
}

impl PullRequestQuery {
    /// What `query` asks for: nothing, a number (with or without `#`), else words of a title.
    #[must_use]
    pub fn parse(query: &str) -> Self {
        let trimmed = query.trim();
        let bare = trimmed.strip_prefix('#').unwrap_or(trimmed);
        if bare.is_empty() {
            return Self::Open;
        }
        if bare.bytes().all(|b| b.is_ascii_digit())
            && let Ok(number) = bare.parse()
        {
            return Self::Number(number);
        }
        Self::Text(trimmed.to_owned())
    }
}

/// How well `pull_request` answers `query`, best first; `None` when it does not. An exact number
/// comes before a number that starts with the digits, and both before a title.
#[must_use]
pub fn pull_request_rank(pull_request: &RepositoryPullRequest, query: &str) -> Option<u8> {
    let in_title = |words: &str| {
        let title = pull_request.title.to_lowercase();
        words
            .to_lowercase()
            .split_whitespace()
            .all(|word| title.contains(word))
    };
    match PullRequestQuery::parse(query) {
        PullRequestQuery::Open => {
            (pull_request.state == RepositoryPullRequestState::Open).then_some(0)
        }
        PullRequestQuery::Number(number) => {
            let (own, wanted) = (pull_request.number.to_string(), number.to_string());
            if pull_request.number == number {
                Some(0)
            } else if own.starts_with(&wanted) {
                Some(1)
            } else {
                in_title(&wanted).then_some(2)
            }
        }
        PullRequestQuery::Text(words) => in_title(&words).then_some(2),
    }
}

/// Order pull requests newest first: by when they were opened, then by number.
pub fn newest_first(pull_requests: &mut [RepositoryPullRequest]) {
    pull_requests.sort_by(|a, b| (&b.created_at, b.number).cmp(&(&a.created_at, a.number)));
}

/// The number of the pull request `url` names: GitHub's `…/<owner>/<repo>/pull/<n>`, Forgejo's
/// and Gitea's `…/pulls/<n>`, GitLab's `…/-/merge_requests/<n>` and Azure DevOps'
/// `…/_git/<repo>/pullrequest/<n>`. A page under a pull request (`…/pull/3/files`) is not one.
#[must_use]
pub fn pull_request_url_number(url: &str) -> Option<u64> {
    let url = url.trim();
    if url.contains(char::is_whitespace) {
        return None;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() {
        return None;
    }
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let number = match parts.as_slice() {
        [_, .., "-", "merge_requests", number]
        | [.., "_git", _, "pullrequest", number]
        | [.., _, _, "pull" | "pulls", number] => number,
        _ => return None,
    };
    if !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    number.parse().ok().filter(|number| *number > 0)
}

/// Where a pull request's mergeability stands, as its forge reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestMergeability {
    /// It merges cleanly.
    Mergeable,
    /// Its branch conflicts with the base.
    Conflicting,
    /// The forge has not worked it out yet, or cannot say.
    Unknown,
}

/// What one reviewer has said.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestReviewState {
    /// Asked to review; has not.
    Requested,
    Approved,
    ChangesRequested,
    /// Left comments without a verdict.
    Commented,
    /// A review that was withdrawn.
    Dismissed,
}

/// A reviewer and where their review stands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewer {
    pub login: String,
    pub state: PullRequestReviewState,
}

/// One comment, on a line of a diff or in the conversation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestComment {
    /// The forge's id for it, when it names one.
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    pub body: String,
    /// When it was written, as the forge writes it.
    #[serde(default)]
    pub created_at: Option<String>,
}

/// A discussion on a line of the diff.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestReviewThread {
    #[serde(default)]
    pub id: Option<String>,
    /// The file it is on.
    #[serde(default)]
    pub path: Option<String>,
    /// The line it is on, in the new version of the file (the old one for a removed line).
    #[serde(default)]
    pub line: Option<u32>,
    /// Whether it is marked resolved; `None` when the forge has no such mark.
    #[serde(default)]
    pub resolved: Option<bool>,
    pub comments: Vec<PullRequestComment>,
}

/// How one check or CI job ended up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestCheckState {
    Pending,
    Running,
    Passed,
    Failed,
    /// Skipped, cancelled or neutral.
    Skipped,
}

/// One check run or CI job.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCheck {
    pub name: String,
    pub state: PullRequestCheckState,
    /// Its page on the forge.
    #[serde(default)]
    pub url: Option<String>,
}

/// One commit of a pull request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestCommit {
    pub sha: String,
    /// Its first line.
    pub headline: String,
    /// The rest of its message: prose and footers.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub author: Option<String>,
}

/// One file a pull request changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFile {
    pub path: String,
    /// Where it was before a rename.
    #[serde(default)]
    pub old_path: Option<String>,
    #[serde(default)]
    pub additions: Option<u32>,
    #[serde(default)]
    pub deletions: Option<u32>,
    /// Its unified diff, when the forge gives one.
    #[serde(default)]
    pub patch: Option<String>,
    /// Why there are no changed lines to show although the file changed (binary, too large), for a
    /// person. `None` when the patch has them, and for a file with none (moved as it was).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub patch_omitted: Option<String>,
    /// The file's changes on the forge, given with [`Self::patch_omitted`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// How many files of a pull request are read for whoever needs them all (a review guide, the
/// viewed marks, `pullRequests.get` with its files). What is past it is said to be left out.
pub const PULL_REQUEST_FILES_READ_MAX: usize = 1000;

/// One page of the files a pull request changes, with their patches.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestFilesPage {
    pub files: Vec<PullRequestFile>,
    /// The `cursor` that asks for the next page; none when this is the last.
    #[serde(default)]
    pub next: Option<String>,
    /// How many files the pull request changes, when the forge says.
    #[serde(default)]
    pub total: Option<u32>,
    /// The head commit these files are of.
    #[serde(default)]
    pub head_sha: Option<String>,
    /// The pull request moved since the page the cursor came from: this is the first page of what
    /// it is now, and every page before it is out of date.
    #[serde(default)]
    pub restarted: bool,
    /// Why the patches could not be read, although the files could.
    #[serde(default)]
    pub diff_missing: Option<String>,
    /// Why there is no next page although the forge has more files.
    #[serde(default)]
    pub incomplete: Option<String>,
}

/// A branch of a pull request and the commit it is at.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRef {
    pub name: String,
    #[serde(default)]
    pub sha: Option<String>,
}

/// A part of a pull request that is read apart from the pull request itself, and so can fail
/// alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PullRequestPart {
    /// The files' patches.
    Diff,
    /// Which files it changes.
    Files,
    ReviewThreads,
    /// The conversation's comments.
    Comments,
    /// What the reviewers said: one listed as asked may have answered.
    Approvals,
    Checks,
    Commits,
    /// Which merge methods the repository allows.
    MergeMethods,
    /// One a newer otd names and this build does not know.
    #[serde(other)]
    Other,
}

impl PullRequestPart {
    /// It in a sentence: "the review threads".
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Diff => "the diff",
            Self::Files => "the list of changed files",
            Self::ReviewThreads => "the review threads",
            Self::Comments => "the conversation",
            Self::Approvals => "the approvals",
            Self::Checks => "the checks",
            Self::Commits => "the commits",
            Self::MergeMethods => "the allowed merge methods",
            Self::Other => "a part of it",
        }
    }

    /// Several in a sentence: "the checks, the approvals and the commits".
    #[must_use]
    pub fn labels(parts: &[Self]) -> String {
        match parts {
            [] => String::new(),
            [only] => only.label().to_owned(),
            [first @ .., last] => format!(
                "{} and {}",
                first
                    .iter()
                    .map(|part| part.label())
                    .collect::<Vec<_>>()
                    .join(", "),
                last.label()
            ),
        }
    }
}

/// A part the forge did not give, and why in plain words. What it holds is unknown, not empty.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissingPullRequestPart {
    pub part: PullRequestPart,
    /// For a person: no CLI output and no API address (those are in otd's log).
    pub reason: String,
}

/// Everything a forge says about one pull request (plan 01a2a1b0). A field the forge does not
/// report is `None` (a list the forge has no way to read is `None` too, not empty). A part that
/// could not be read this time is named in `missing`, and its field says nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestDetail {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: RepositoryPullRequestState,
    #[serde(default)]
    pub draft: Option<bool>,
    /// The branch it asks to merge into.
    #[serde(default)]
    pub base: Option<PullRequestRef>,
    /// The branch it asks to merge.
    #[serde(default)]
    pub head: Option<PullRequestRef>,
    /// As [`RepositoryPullRequest::from_fork`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_fork: Option<bool>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub mergeability: Option<PullRequestMergeability>,
    /// The forge's own word for it (`BLOCKED`, `conflicts`), when it has one.
    #[serde(default)]
    pub merge_status: Option<String>,
    /// The methods the repository's settings allow; `None` when the forge does not say.
    #[serde(default)]
    pub allowed_merge_methods: Option<Vec<crate::pull_request_write::MergeMethod>>,
    /// Whether auto-merge is on now; `None` when the forge does not say.
    #[serde(default)]
    pub auto_merge: Option<bool>,
    #[serde(default)]
    pub reviewers: Vec<PullRequestReviewer>,
    /// The labels on it, by name.
    #[serde(default)]
    pub labels: Vec<String>,
    /// `None` when the forge has no way to read them.
    #[serde(default)]
    pub review_threads: Option<Vec<PullRequestReviewThread>>,
    #[serde(default)]
    pub comments: Vec<PullRequestComment>,
    /// `None` when the forge has no way to read them.
    #[serde(default)]
    pub checks: Option<Vec<PullRequestCheck>>,
    #[serde(default)]
    pub commits: Vec<PullRequestCommit>,
    /// Empty when they were not asked for (`pullRequests.files` reads them by the page).
    #[serde(default)]
    pub files: Vec<PullRequestFile>,
    /// How many files it changes, when the forge says; `files` may hold fewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<u32>,
    /// Why `files` does not hold every file, when they were asked for and it does not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_left_out: Option<String>,
    /// How many workflow runs wait for a maintainer to approve them (a fork's pull request on
    /// GitHub); `None` when the forge does not say.
    #[serde(default)]
    pub awaiting_runs: Option<u32>,
    /// The parts that could not be read. Empty from an otd that fails the whole read instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<MissingPullRequestPart>,
}

impl PullRequestDetail {
    /// Say that `part` could not be read, dropping what its field holds. The first reason stays.
    pub fn mark_missing(&mut self, part: PullRequestPart, reason: impl Into<String>) {
        match part {
            PullRequestPart::Diff => {
                for file in &mut self.files {
                    file.patch = None;
                }
            }
            PullRequestPart::Files => self.files.clear(),
            PullRequestPart::ReviewThreads => self.review_threads = None,
            PullRequestPart::Comments => self.comments.clear(),
            PullRequestPart::Checks => self.checks = None,
            PullRequestPart::Commits => self.commits.clear(),
            PullRequestPart::MergeMethods => self.allowed_merge_methods = None,
            // Who was asked to review is the pull request's own record.
            PullRequestPart::Approvals | PullRequestPart::Other => {}
        }
        if self.missing_reason(part).is_none() {
            self.missing.push(MissingPullRequestPart {
                part,
                reason: reason.into(),
            });
        }
    }

    /// Why `part` could not be read; `None` when it was.
    #[must_use]
    pub fn missing_reason(&self, part: PullRequestPart) -> Option<&str> {
        self.missing
            .iter()
            .find(|missing| missing.part == part)
            .map(|missing| missing.reason.as_str())
    }

    /// Why the patches are not here although the forge has them: the diff, or even the list of
    /// files, could not be read.
    #[must_use]
    pub fn diff_missing(&self) -> Option<&str> {
        self.missing_reason(PullRequestPart::Diff)
            .or_else(|| self.missing_reason(PullRequestPart::Files))
    }

    /// The parts somebody merging would want to have seen, and that could not be read.
    #[must_use]
    pub fn unread_before_merge(&self) -> Vec<PullRequestPart> {
        [
            PullRequestPart::Checks,
            PullRequestPart::Approvals,
            PullRequestPart::ReviewThreads,
        ]
        .into_iter()
        .filter(|part| self.missing_reason(*part).is_some())
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(number: u64, title: &str, state: RepositoryPullRequestState) -> RepositoryPullRequest {
        RepositoryPullRequest {
            number,
            title: title.to_owned(),
            state,
            ..RepositoryPullRequest::default()
        }
    }

    #[test]
    fn an_unknown_fork_is_left_out_of_the_json_and_read_back_as_unknown() -> serde_json::Result<()>
    {
        // An older app reads a boolean here, and refuses a null.
        let mut pull = pr(1, "x", RepositoryPullRequestState::Open);
        let json = serde_json::to_value(&pull)?;
        assert_eq!(json.get("fromFork"), None);
        assert_eq!(serde_json::from_value::<RepositoryPullRequest>(json)?, pull);
        pull.from_fork = Some(false);
        assert_eq!(serde_json::to_value(&pull)?["fromFork"], false);
        Ok(())
    }

    #[test]
    fn a_missing_part_is_left_out_of_the_json_when_there_is_none_and_a_newer_one_is_read()
    -> serde_json::Result<()> {
        let mut pull = PullRequestDetail {
            checks: Some(Vec::new()),
            review_threads: Some(Vec::new()),
            ..PullRequestDetail::default()
        };
        let json = serde_json::to_value(&pull)?;
        assert_eq!(json.get("missing"), None);
        // An older otd sends no such field.
        assert_eq!(serde_json::from_value::<PullRequestDetail>(json)?, pull);

        pull.mark_missing(PullRequestPart::Checks, "why");
        pull.mark_missing(PullRequestPart::Checks, "again");
        assert_eq!(pull.checks, None);
        assert_eq!(pull.missing_reason(PullRequestPart::Checks), Some("why"));
        assert_eq!(pull.unread_before_merge(), [PullRequestPart::Checks]);
        assert_eq!(pull.diff_missing(), None);
        let mut json = serde_json::to_value(&pull)?;
        assert_eq!(
            json["missing"],
            serde_json::json!([{ "part": "checks", "reason": "why" }])
        );
        json["missing"][0]["part"] = "somethingNewer".into();
        let newer: PullRequestDetail = serde_json::from_value(json)?;
        assert_eq!(newer.missing[0].part, PullRequestPart::Other);
        Ok(())
    }

    #[test]
    fn a_query_is_nothing_a_number_or_words() {
        assert_eq!(PullRequestQuery::parse(" "), PullRequestQuery::Open);
        assert_eq!(PullRequestQuery::parse("#12"), PullRequestQuery::Number(12));
        assert_eq!(PullRequestQuery::parse("12 "), PullRequestQuery::Number(12));
        assert_eq!(
            PullRequestQuery::parse("fix it"),
            PullRequestQuery::Text("fix it".to_owned())
        );
    }

    #[test]
    fn a_number_or_part_of_a_title_finds_a_pull_request() {
        use RepositoryPullRequestState::{Merged, Open};
        let merged = pr(12, "Fix the crash on launch", Merged);
        assert_eq!(pull_request_rank(&merged, "12"), Some(0));
        assert_eq!(pull_request_rank(&merged, "1"), Some(1));
        assert_eq!(pull_request_rank(&merged, "crash launch"), Some(2));
        assert_eq!(pull_request_rank(&merged, "crash boot"), None);
        // Nothing asked lists the open ones only.
        assert_eq!(pull_request_rank(&merged, ""), None);
        assert_eq!(pull_request_rank(&pr(3, "x", Open), ""), Some(0));
    }

    #[test]
    fn pull_request_urls_name_their_number() {
        for (url, number) in [
            ("https://github.com/o/r/pull/42", Some(42)),
            ("https://github.com/o/r/pull/42/", Some(42)),
            ("https://ghe.acme.com/o/r/pull/7#issuecomment-1", Some(7)),
            ("https://codeberg.org/o/r/pulls/12", Some(12)),
            ("https://gitlab.com/g/sub/p/-/merge_requests/3", Some(3)),
            (
                "https://dev.azure.com/org/proj/_git/app/pullrequest/9",
                Some(9),
            ),
            ("https://github.com/o/r/issues/42", None),
            ("https://github.com/o/r/pull/42/files", None),
            ("https://github.com/o/pull/4", None),
            ("see https://github.com/o/r/pull/4", None),
            ("o/r/pull/4", None),
        ] {
            assert_eq!(pull_request_url_number(url), number, "{url}");
        }
    }

    #[test]
    fn newest_comes_first() {
        let mut list = [(1, "2026-01-01"), (2, "2026-03-01"), (3, "2026-02-01")].map(|(n, at)| {
            RepositoryPullRequest {
                created_at: Some(at.to_owned()),
                ..pr(n, "", RepositoryPullRequestState::Open)
            }
        });
        newest_first(&mut list);
        assert_eq!(list.map(|p| p.number), [2, 3, 1]);
    }
}
