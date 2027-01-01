//! Run now on an automation that issues or pull requests start (plan a499dbeb, A8): which one the
//! run is for. It lists the repository's open ones, finds others by their text, and takes a number
//! or a key as it is typed, which also reaches a closed one.

use std::time::Duration;

use ot_client::domain::{
    AutomationId, AutomationSpec, IssueFilter, RepositoryId, RepositoryPullRequest,
    RepositoryPullRequestState, issue_key, issue_key_from_url, pull_request_url_number,
};
use ot_client::{AutomationListItem, IssueList};

use crate::client::ClientFailure;
use crate::common::OFFLINE_REASON;
use crate::effect::Effect;

/// How long the search waits for the next letter.
const SEARCH_DELAY: Duration = Duration::from_millis(250);

/// What an automation's runs are for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomationItemKind {
    Issue,
    PullRequest,
}

impl AutomationItemKind {
    /// What starts `spec`'s runs; `None` for a clock or a webhook.
    pub(crate) const fn of(spec: &AutomationSpec) -> Option<Self> {
        match spec {
            AutomationSpec::IssueOpened { .. } => Some(Self::Issue),
            AutomationSpec::PullRequestOpened { .. } => Some(Self::PullRequest),
            _ => None,
        }
    }

    /// "issue", "pull request".
    pub(crate) const fn noun(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::PullRequest => "pull request",
        }
    }
}

/// An issue or a pull request the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationItemRowView {
    /// What `AutomationItemInput::Pick` takes: `42`, `ENG-42`.
    pub key: String,
    /// "#42 Fix the login".
    pub title: String,
    /// "octocat", "Merged · octocat".
    pub detail: Option<String>,
}

/// The picker, ready to draw over the automation or the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationItemPickerView {
    /// "Run Triage now".
    pub title: String,
    /// "Pick the issue in apex to run it on. This does not count as its one automatic run."
    pub intro: String,
    pub placeholder: String,
    /// The rows to search by title: what was typed as a key first, then the repository's.
    pub rows: Vec<AutomationItemRowView>,
    pub loading: bool,
    /// "apex has no open issue.", while there is nothing to pick.
    pub empty_message: Option<String>,
    /// Why the issues or pull requests could not be read; a typed key still works.
    pub error: Option<String>,
    /// Why nothing can be picked now.
    pub disabled_reason: Option<String>,
}

/// What the user can do in the picker. A UI sends these through `Intent::AutomationItem`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutomationItemInput {
    /// The search field's text.
    SetQuery {
        text: String,
    },
    /// Start the run on this one.
    Pick {
        key: String,
    },
    Cancel,
}

/// The issues or pull requests a repository answered with.
#[derive(Clone, Debug, PartialEq)]
pub enum AutomationItemsFound {
    Issues(IssueList),
    PullRequests(Vec<RepositoryPullRequest>),
}

impl AutomationItemsFound {
    fn rows(self) -> Vec<AutomationItemRowView> {
        match self {
            Self::Issues(list) => list
                .issues
                .into_iter()
                .map(|issue| AutomationItemRowView {
                    title: format!("{} {}", issue.display_key(), issue.title),
                    detail: issue.opened_by.map(|user| user.login),
                    key: issue.key,
                })
                .collect(),
            Self::PullRequests(mut found) => {
                found.sort_by_key(|pr| pr.state != RepositoryPullRequestState::Open);
                found
                    .into_iter()
                    .map(|pr| {
                        let state = match pr.state {
                            RepositoryPullRequestState::Open => None,
                            RepositoryPullRequestState::Merged => Some("Merged".to_owned()),
                            RepositoryPullRequestState::Closed => Some("Closed".to_owned()),
                        };
                        let detail: Vec<String> =
                            [state, pr.author].into_iter().flatten().collect();
                        AutomationItemRowView {
                            key: pr.number.to_string(),
                            title: format!("#{} {}", pr.number, pr.title),
                            detail: (!detail.is_empty()).then(|| detail.join(" \u{b7} ")),
                        }
                    })
                    .collect()
            }
        }
    }
}

/// What the picker asks the repository's service for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutomationItemsQuery {
    pub repository_id: RepositoryId,
    pub kind: AutomationItemKind,
    pub text: String,
}

impl AutomationItemsQuery {
    pub(crate) fn issue_filter(&self) -> IssueFilter {
        IssueFilter {
            query: self.text.clone(),
            ..IssueFilter::default()
        }
    }
}

/// The open picker.
#[derive(Debug)]
pub(crate) struct ItemPicker {
    automation_id: AutomationId,
    automation: String,
    repository: String,
    asked: AutomationItemsQuery,
    /// In the service's order, the searches' finds after the first page's.
    rows: Vec<AutomationItemRowView>,
    loading: bool,
    loaded: bool,
    error: Option<String>,
}

impl ItemPicker {
    /// The picker for `item`, whose repository is called `repository`; `None` when its runs are
    /// for nothing in particular.
    pub(crate) fn open(
        item: &AutomationListItem,
        repository: String,
    ) -> Option<(Self, Vec<Effect>)> {
        let draft = &item.automation.draft;
        let asked = AutomationItemsQuery {
            repository_id: draft.workspace.repository_id(),
            kind: AutomationItemKind::of(&draft.spec)?,
            text: String::new(),
        };
        let picker = Self {
            automation_id: item.automation.id,
            automation: draft.name.clone(),
            repository,
            asked: asked.clone(),
            rows: Vec::new(),
            loading: true,
            loaded: false,
            error: None,
        };
        let load = Effect::LoadAutomationItems {
            automation_id: picker.automation_id,
            query: asked,
            delay: Duration::ZERO,
        };
        Some((picker, vec![load]))
    }

    pub(crate) const fn automation_id(&self) -> AutomationId {
        self.automation_id
    }

    /// The search field changed: ask for what matches, which the first page may not hold.
    pub(crate) fn set_query(&mut self, text: &str) -> Vec<Effect> {
        let text = text.trim();
        if text == self.asked.text {
            return Vec::new();
        }
        text.clone_into(&mut self.asked.text);
        // What is picked by its key needs no search.
        if text.is_empty() || self.typed().is_some() {
            self.loading = false;
            return Vec::new();
        }
        self.loading = true;
        vec![Effect::LoadAutomationItems {
            automation_id: self.automation_id,
            query: self.asked.clone(),
            delay: SEARCH_DELAY,
        }]
    }

    /// `automation_id` and `query` echo [`Effect::LoadAutomationItems`].
    pub(crate) fn found(
        &mut self,
        automation_id: AutomationId,
        query: &AutomationItemsQuery,
        outcome: Result<AutomationItemsFound, ClientFailure>,
    ) {
        // The first page counts whatever was typed meanwhile.
        if automation_id != self.automation_id || !(query.text.is_empty() || *query == self.asked) {
            return;
        }
        if *query == self.asked {
            self.loading = false;
        }
        match outcome {
            Ok(found) => {
                self.loaded = true;
                self.error = None;
                for row in found.rows() {
                    if self.rows.iter().all(|r| r.key != row.key) {
                        self.rows.push(row);
                    }
                }
            }
            Err(failure) => self.error = failure.display(),
        }
    }

    /// The key that was typed or pasted as a link, when it is one.
    fn typed(&self) -> Option<String> {
        let text = self.asked.text.as_str();
        match self.asked.kind {
            AutomationItemKind::Issue => issue_key(text).or_else(|| issue_key_from_url(text)),
            AutomationItemKind::PullRequest => text
                .strip_prefix('#')
                .unwrap_or(text)
                .parse::<u64>()
                .ok()
                .or_else(|| pull_request_url_number(text))
                .map(|number| number.to_string()),
        }
    }

    pub(crate) fn view(&self, online: bool) -> AutomationItemPickerView {
        let noun = self.asked.kind.noun();
        let mut rows = self.rows.clone();
        if let Some(key) = self.typed() {
            let listed = rows.iter().position(|row| row.key == key);
            let row = match listed {
                Some(at) => rows.remove(at),
                None => AutomationItemRowView {
                    title: format!("Run on {noun} {}", self.asked.text),
                    detail: None,
                    key,
                },
            };
            rows.insert(0, row);
        }
        AutomationItemPickerView {
            title: format!("Run \u{201c}{}\u{201d} now", self.automation),
            intro: format!(
                "Pick the {noun} in {} to run it on. The {noun} keeps its one automatic run.",
                self.repository
            ),
            placeholder: match self.asked.kind {
                AutomationItemKind::Issue => "Search, or type an issue's key",
                AutomationItemKind::PullRequest => "Search, or type a number",
            }
            .to_owned(),
            empty_message: (rows.is_empty() && self.loaded && !self.loading)
                .then(|| format!("{} has no open {noun}. Type one's number.", self.repository)),
            rows,
            loading: self.loading,
            error: self.error.clone(),
            disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests;
