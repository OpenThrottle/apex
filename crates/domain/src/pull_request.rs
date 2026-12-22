//! A repository's pull requests (GitLab's merge requests), as the composer's `#` menu lists them
//! (plan 01a29437): what a forge says of one, which URL names one, and which a query finds.

use serde::{Deserialize, Serialize};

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
    /// The branch it asks to merge.
    pub branch: String,
    /// Its web page.
    pub url: String,
    /// When it was opened, as the forge writes it (RFC 3339).
    #[serde(default)]
    pub created_at: Option<String>,
    /// Its branch is in another repository (a fork), so this one's remote does not have it.
    /// False when the forge does not say.
    #[serde(default)]
    pub from_fork: bool,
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
