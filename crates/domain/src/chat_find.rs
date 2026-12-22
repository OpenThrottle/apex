//! What a thread is found by besides its title (OT plan 01a29ab9, decision 4): the branches of its
//! targets, its pull requests and its projects' names. The thread list's text filter
//! (`ChatListFilter.title`) matches them in otd, the chat's search document holds them, and a
//! search hit found by one of them says which ([`ChatFindFields::matched`]).

use crate::ChatPullRequest;

/// A pull request as `owner/repo#123`, from its URL; the URL itself when it is not a GitHub one.
#[must_use]
pub fn pull_request_label(url: &str) -> String {
    let parts: Vec<&str> = url
        .strip_prefix("https://github.com/")
        .map(|path| path.trim_end_matches('/').split('/').collect())
        .unwrap_or_default();
    match parts.as_slice() {
        [owner, repo, "pull", number] if !number.is_empty() => format!("{owner}/{repo}#{number}"),
        _ => url.to_owned(),
    }
}

/// A thread's fields besides its title, each list in a stable order without repeats.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatFindFields {
    /// The branches its target checkouts are on.
    pub branches: Vec<String>,
    pub pull_requests: Vec<ChatPullRequest>,
    /// The names of the projects its target checkouts' repositories are in.
    pub projects: Vec<String>,
}

/// How a pull request is named in a hit's detail line: `#123` when its number is known (or in a
/// GitHub URL), else its label.
fn pull_request_short(pull_request: &ChatPullRequest) -> String {
    if let Some(number) = pull_request.number {
        return format!("#{number}");
    }
    let label = pull_request_label(&pull_request.url);
    match label.rsplit_once('#') {
        Some((_, number)) if !number.is_empty() => format!("#{number}"),
        _ => label,
    }
}

impl ChatFindFields {
    /// Whether nothing besides the title is known.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.branches.is_empty() && self.pull_requests.is_empty() && self.projects.is_empty()
    }

    /// The texts a pull request is matched by: its URL, its label and `#<number>`.
    fn pull_request_terms(pull_request: &ChatPullRequest) -> Vec<String> {
        let mut terms = vec![
            pull_request.url.clone(),
            pull_request_label(&pull_request.url),
        ];
        if let Some(number) = pull_request.number {
            terms.push(format!("#{number}"));
        }
        terms
    }

    /// The field `needle` (lower-case) is part of, as a hit's detail line names it: the branch,
    /// `#123` for a pull request, the project's name.
    fn find(&self, needle: &str) -> Option<String> {
        let contains = |text: &str| text.to_lowercase().contains(needle);
        if let Some(branch) = self.branches.iter().find(|branch| contains(branch)) {
            return Some(branch.clone());
        }
        if let Some(pull_request) = self.pull_requests.iter().find(|pull_request| {
            Self::pull_request_terms(pull_request)
                .iter()
                .any(|term| contains(term))
        }) {
            return Some(pull_request_short(pull_request));
        }
        self.projects
            .iter()
            .find(|project| contains(project))
            .cloned()
    }

    /// Which of these fields a search for `query` found a thread titled `title` by, for the
    /// hit's detail line; `None` when the title has it (the title already shows) or no field
    /// does. The whole query is tried first, then each of its words of two characters or more
    /// the title does not hold.
    #[must_use]
    pub fn matched(&self, title: &str, query: &str) -> Option<String> {
        let query = query.trim().to_lowercase();
        let title = title.to_lowercase();
        if query.is_empty() || title.contains(&query) {
            return None;
        }
        if let Some(found) = self.find(&query) {
            return Some(found);
        }
        query
            .split_whitespace()
            .filter(|word| word.chars().count() >= 2 && !title.contains(word))
            .find_map(|word| self.find(word))
    }

    /// Whether the thread list's text filter `needle` (lower-case, trimmed, not blank) keeps a
    /// thread with these fields and `title`: part of the title, a branch, a pull request's URL,
    /// label or `#<number>`, or a project's name, ignoring case. otd's SQL does the same
    /// (`chat_find_terms`, migration 0130); this is for the in-memory daemon and tests.
    #[must_use]
    pub fn keeps(&self, title: &str, needle: &str) -> bool {
        title.to_lowercase().contains(needle) || self.find(needle).is_some()
    }

    /// The lines the chat's search document adds for these fields, or `None` when there are none.
    #[must_use]
    pub fn search_text(&self) -> Option<String> {
        if self.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        for branch in &self.branches {
            lines.push(format!("Branch: {branch}"));
        }
        for pull_request in &self.pull_requests {
            let label = pull_request_label(&pull_request.url);
            let short = pull_request_short(pull_request);
            if label == short || (label.ends_with(&short) && label != pull_request.url) {
                lines.push(format!("Pull request: {label}"));
            } else {
                lines.push(format!("Pull request: {short} {label}"));
            }
        }
        for project in &self.projects {
            lines.push(format!("Project: {project}"));
        }
        Some(lines.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RepositoryId;

    fn fields() -> ChatFindFields {
        ChatFindFields {
            branches: vec!["feat/search-branches".to_owned()],
            pull_requests: vec![ChatPullRequest {
                repository_id: RepositoryId::new_v7(),
                url: "https://github.com/acme/apex/pull/123".to_owned(),
                number: None,
                merged_at: None,
            }],
            projects: vec!["Platform".to_owned()],
        }
    }

    #[test]
    fn labels_a_github_pull_request_and_keeps_other_urls() {
        assert_eq!(
            pull_request_label("https://github.com/acme/apex/pull/12/"),
            "acme/apex#12"
        );
        assert_eq!(
            pull_request_label("https://gitlab.com/a/b/-/merge_requests/3"),
            "https://gitlab.com/a/b/-/merge_requests/3"
        );
    }

    #[test]
    fn the_filter_keeps_a_thread_by_each_field_ignoring_case() {
        let fields = fields();
        for needle in [
            "fix the list",
            "search-br",
            "#123",
            "acme/apex#12",
            "github.com/acme/apex/pull/123",
            "PLATFORM",
        ] {
            assert!(
                fields.keeps("Fix the list", &needle.to_lowercase()),
                "{needle}"
            );
        }
        assert!(!fields.keeps("Fix the list", "#124"));
        assert!(!fields.keeps("Fix the list", "main"));
    }

    #[test]
    fn a_hit_names_the_field_it_was_found_by() {
        let fields = fields();
        assert_eq!(
            fields.matched("Fix the list", "search-branches").as_deref(),
            Some("feat/search-branches")
        );
        assert_eq!(
            fields.matched("Fix the list", "#123").as_deref(),
            Some("#123")
        );
        assert_eq!(
            fields.matched("Fix the list", "PLATFORM").as_deref(),
            Some("Platform")
        );
        assert_eq!(
            fields.matched("Fix the list", "acme").as_deref(),
            Some("#123"),
            "a pull request is found by its URL and named by its number"
        );
        assert_eq!(fields.matched("Fix the list", "list"), None);
        assert_eq!(
            fields.matched("Fix the list", "list 123").as_deref(),
            Some("#123")
        );
        assert_eq!(fields.matched("Fix the list", "unrelated"), None);
    }

    #[test]
    fn the_search_text_lists_every_field() {
        assert_eq!(
            fields().search_text().as_deref(),
            Some("Branch: feat/search-branches\nPull request: acme/apex#123\nProject: Platform")
        );
        assert_eq!(ChatFindFields::default().search_text(), None);
    }
}
