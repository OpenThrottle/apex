//! Issues: the trackers apex reads them from, and the shapes every tracker reports them in.
//!
//! Four trackers ride on a repository's forge (GitHub, GitLab, Azure DevOps, Forgejo) and two are
//! services bound to a repository in settings (Linear, Jira Cloud). They all speak the same shapes,
//! so the browser, the MCP tool and a chat's linked issue never ask which one they are looking at.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::forge::ForgeKind;
use crate::ids::RepositoryId;
use crate::time::UnixMillis;

/// Most issues one listing returns.
pub const ISSUE_LIST_LIMIT_MAX: usize = 100;
/// How many issues a listing returns when the caller does not say.
pub const ISSUE_LIST_LIMIT_DEFAULT: usize = 50;

/// Where a repository's issues live.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IssueTrackerKind {
    GitHub,
    GitLab,
    AzureDevOps,
    Forgejo,
    Linear,
    Jira,
}

/// Text that is not the string form of an [`IssueTrackerKind`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown issue tracker {0:?}")]
pub struct IssueTrackerKindParseError(pub String);

impl IssueTrackerKind {
    /// Every tracker, in a stable order: the forge-backed ones, then the services.
    pub const ALL: [Self; 6] = [
        Self::GitHub,
        Self::GitLab,
        Self::AzureDevOps,
        Self::Forgejo,
        Self::Linear,
        Self::Jira,
    ];

    /// The stored and wire form. The forge-backed ones match [`ForgeKind::as_str`].
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::GitLab => "gitlab",
            Self::AzureDevOps => "azureDevOps",
            Self::Forgejo => "forgejo",
            Self::Linear => "linear",
            Self::Jira => "jira",
        }
    }

    /// The name a person reads.
    #[must_use]
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::GitLab => "GitLab",
            Self::AzureDevOps => "Azure DevOps",
            Self::Forgejo => "Forgejo",
            Self::Linear => "Linear",
            Self::Jira => "Jira",
        }
    }

    /// The tracker built into a forge. Bitbucket has none apex reads: Atlassian points its
    /// projects at Jira, which is bound as a tracker of its own.
    #[must_use]
    pub const fn for_forge(kind: ForgeKind) -> Option<Self> {
        match kind {
            ForgeKind::GitHub => Some(Self::GitHub),
            ForgeKind::GitLab => Some(Self::GitLab),
            ForgeKind::AzureDevOps => Some(Self::AzureDevOps),
            ForgeKind::Forgejo => Some(Self::Forgejo),
            ForgeKind::Bitbucket => None,
        }
    }

    /// The forge this tracker rides on; `None` for Linear and Jira.
    #[must_use]
    pub const fn forge(self) -> Option<ForgeKind> {
        match self {
            Self::GitHub => Some(ForgeKind::GitHub),
            Self::GitLab => Some(ForgeKind::GitLab),
            Self::AzureDevOps => Some(ForgeKind::AzureDevOps),
            Self::Forgejo => Some(ForgeKind::Forgejo),
            Self::Linear | Self::Jira => None,
        }
    }
}

impl fmt::Display for IssueTrackerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for IssueTrackerKind {
    type Err = IssueTrackerKindParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.as_str() == s)
            .ok_or_else(|| IssueTrackerKindParseError(s.to_owned()))
    }
}

impl Serialize for IssueTrackerKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for IssueTrackerKind {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// What a state means, whatever a tracker calls it. Forges know only open and closed; Linear and
/// Jira name their own workflow states, and each falls in one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IssueStateCategory {
    /// Not started: a forge's open issue, Linear's backlog or unstarted, Jira's "To Do".
    Open,
    /// Being worked on.
    Started,
    /// Finished: a forge's closed issue.
    Done,
    /// Closed without being done.
    Cancelled,
}

impl IssueStateCategory {
    /// Whether an issue in this state still needs work.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open | Self::Started)
    }
}

/// An issue's state: the tracker's own name for it, and what it means.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueState {
    pub name: String,
    pub category: IssueStateCategory,
    /// Why it is closed, where the tracker says (GitHub's state reason).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<IssueStateReason>,
}

/// Why an issue was closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IssueStateReason {
    Completed,
    NotPlanned,
    /// A copy of another issue.
    Duplicate,
}

/// Why a comment is hidden.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HideReason {
    Spam,
    Abuse,
    OffTopic,
    Outdated,
    Duplicate,
    Resolved,
}

/// A label, as a tracker reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueLabel {
    pub name: String,
    /// Hex colour without the `#`, where the tracker has one.
    #[serde(default)]
    pub color: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

impl IssueLabel {
    /// A label known only by its name.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            color: None,
            description: None,
        }
    }
}

/// A person on a tracker: an assignee, or someone who can be assigned.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueUser {
    /// What the tracker assigns by: the login on GitHub, the user id on Linear, the account id on
    /// Jira.
    pub id: String,
    /// The handle or display name a person reads and filters by.
    pub login: String,
    /// The full name, where it differs from the login.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
}

impl IssueUser {
    /// A user known only by one string, used as id and login.
    #[must_use]
    pub fn named(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            id: name.clone(),
            login: name,
            name: None,
            avatar_url: None,
        }
    }

    /// Whether `text` names this user: its id, login or name, ignoring case.
    #[must_use]
    pub fn matches(&self, text: &str) -> bool {
        self.id.eq_ignore_ascii_case(text)
            || self.login.eq_ignore_ascii_case(text)
            || self
                .name
                .as_deref()
                .is_some_and(|name| name.eq_ignore_ascii_case(text))
    }
}

/// What the viewer may do with an issue or a comment, and on its repository. A tracker that does
/// not report permissions leaves them all false; clients then offer what the tracker's
/// capabilities allow and surface a refusal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssuePermissions {
    #[serde(default)]
    pub can_update: bool,
    #[serde(default)]
    pub can_delete: bool,
    /// Hide the comment.
    #[serde(default)]
    pub can_minimize: bool,
    /// Repository level: pin or unpin issues.
    #[serde(default)]
    pub can_pin: bool,
    /// Repository level: change an issue's labels.
    #[serde(default)]
    pub can_set_labels: bool,
    /// Repository level: change an issue's assignees.
    #[serde(default)]
    pub can_set_assignees: bool,
}

/// What a tracker can do beyond reading, creating, commenting and moving states. Clients draw a
/// control only when its capability is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueCapabilities {
    #[serde(default)]
    pub edit_issue: bool,
    #[serde(default)]
    pub edit_comment: bool,
    #[serde(default)]
    pub delete_issue: bool,
    #[serde(default)]
    pub delete_comment: bool,
    #[serde(default)]
    pub pin: bool,
    #[serde(default)]
    pub hide_comment: bool,
    #[serde(default)]
    pub set_assignees: bool,
    /// More than one assignee at a time.
    #[serde(default)]
    pub multiple_assignees: bool,
    #[serde(default)]
    pub set_labels: bool,
    /// Closing takes a reason ([`IssueStateReason`]).
    #[serde(default)]
    pub close_reasons: bool,
    #[serde(default)]
    pub issue_types: bool,
    #[serde(default)]
    pub milestones: bool,
}

/// A milestone an issue can belong to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueMilestone {
    /// What `setMilestone` takes: the milestone's number on GitHub.
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    /// Due date, RFC 3339.
    #[serde(default)]
    pub due_on: Option<String>,
}

/// An issue type (GitHub's organisation issue types: Bug, Feature, Task).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueType {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
}

impl IssueState {
    /// A forge's open state.
    #[must_use]
    pub fn open() -> Self {
        Self {
            name: "Open".to_owned(),
            category: IssueStateCategory::Open,
            reason: None,
        }
    }

    /// A forge's closed state.
    #[must_use]
    pub fn closed() -> Self {
        Self {
            name: "Closed".to_owned(),
            category: IssueStateCategory::Done,
            reason: None,
        }
    }
}

/// Which issues a listing wants by state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IssueStateFilter {
    /// Open or started.
    #[default]
    Open,
    /// Done or cancelled.
    Closed,
    All,
}

impl IssueStateFilter {
    /// Whether an issue in `category` passes.
    #[must_use]
    pub const fn admits(self, category: IssueStateCategory) -> bool {
        match self {
            Self::Open => category.is_open(),
            Self::Closed => !category.is_open(),
            Self::All => true,
        }
    }
}

/// What a listing asks a tracker for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueFilter {
    #[serde(default)]
    pub state: IssueStateFilter,
    /// Only issues assigned to this login (a forge username, a Linear or Jira display name or
    /// email). `@me` means the signed-in account, on every tracker.
    #[serde(default)]
    pub assignee: Option<String>,
    /// Only issues carrying every one of these labels.
    #[serde(default)]
    pub labels: Vec<String>,
    /// Free text the title or body must contain; empty matches every issue.
    #[serde(default)]
    pub query: String,
    /// At most this many, capped at [`ISSUE_LIST_LIMIT_MAX`].
    #[serde(default = "default_limit")]
    pub limit: usize,
}

const fn default_limit() -> usize {
    ISSUE_LIST_LIMIT_DEFAULT
}

impl Default for IssueFilter {
    fn default() -> Self {
        Self {
            state: IssueStateFilter::Open,
            assignee: None,
            labels: Vec::new(),
            query: String::new(),
            limit: ISSUE_LIST_LIMIT_DEFAULT,
        }
    }
}

impl IssueFilter {
    /// The limit to ask a tracker for: at least 1, at most [`ISSUE_LIST_LIMIT_MAX`].
    #[must_use]
    pub fn capped_limit(&self) -> usize {
        self.limit.clamp(1, ISSUE_LIST_LIMIT_MAX)
    }

    /// The assignee to filter on, with blank treated as none.
    #[must_use]
    pub fn assignee(&self) -> Option<&str> {
        self.assignee
            .as_deref()
            .map(str::trim)
            .filter(|assignee| !assignee.is_empty())
    }

    /// Whether `issue` passes every condition. Trackers filter on their side where they can; this
    /// is the same test, for the fake and for conditions a tracker cannot express.
    #[must_use]
    pub fn admits(&self, issue: &IssueSummary) -> bool {
        if !self.state.admits(issue.state.category) {
            return false;
        }
        if let Some(assignee) = self.assignee()
            && assignee != "@me"
            && !issue.assignees.iter().any(|user| user.matches(assignee))
        {
            return false;
        }
        if !self.labels.iter().all(|wanted| {
            issue
                .labels
                .iter()
                .any(|label| label.name.eq_ignore_ascii_case(wanted))
        }) {
            return false;
        }
        let query = self.query.trim().to_lowercase();
        query.is_empty()
            || issue.title.to_lowercase().contains(&query)
            || issue.key.to_lowercase().contains(&query)
    }
}

/// One issue in a listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueSummary {
    pub tracker: IssueTrackerKind,
    /// What the tracker calls it: `42` on a forge, `ENG-42` on Linear or Jira.
    pub key: String,
    pub title: String,
    pub state: IssueState,
    #[serde(default)]
    pub assignees: Vec<IssueUser>,
    #[serde(default)]
    pub labels: Vec<IssueLabel>,
    /// The issue's page on the tracker.
    pub url: String,
    /// When it last changed, as the tracker wrote it (RFC 3339).
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl IssueSummary {
    /// The key as a person reads it next to others: `#42` on a forge, `ENG-42` otherwise.
    #[must_use]
    pub fn display_key(&self) -> String {
        if self.tracker.forge().is_some() {
            format!("#{}", self.key)
        } else {
            self.key.clone()
        }
    }
}

/// A comment on an issue.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueComment {
    /// The tracker's id for the comment, which edit, delete and hide take.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    pub body: String,
    #[serde(default)]
    pub created_at: Option<String>,
    /// Why the comment is hidden, when it is.
    #[serde(default)]
    pub minimized: Option<HideReason>,
    #[serde(default)]
    pub permissions: IssuePermissions,
}

/// One issue, read in full.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    #[serde(flatten)]
    pub summary: IssueSummary,
    /// Markdown, as written.
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    /// Oldest first.
    #[serde(default)]
    pub comments: Vec<IssueComment>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub issue_type: Option<IssueType>,
    #[serde(default)]
    pub milestone: Option<IssueMilestone>,
    /// What the viewer may do with the issue and its repository.
    #[serde(default)]
    pub permissions: IssuePermissions,
    /// What the issue's tracker supports.
    #[serde(default)]
    pub capabilities: IssueCapabilities,
}

impl Issue {
    /// An issue with only its summary: no body, comments, permissions or capabilities.
    #[must_use]
    pub fn new(summary: IssueSummary) -> Self {
        Self {
            summary,
            body: String::new(),
            author: None,
            created_at: None,
            comments: Vec::new(),
            pinned: false,
            issue_type: None,
            milestone: None,
            permissions: IssuePermissions::default(),
            capabilities: IssueCapabilities::default(),
        }
    }

    /// The issue as plain text for an agent's context: title, state, labels, body and comments.
    #[must_use]
    pub fn as_context(&self) -> String {
        let summary = &self.summary;
        let mut text = format!(
            "{} {} ({}, {})\n{}\n",
            summary.tracker.display_name(),
            summary.display_key(),
            summary.state.name,
            summary.url,
            summary.title
        );
        if !summary.labels.is_empty() {
            text.push_str(&format!(
                "Labels: {}\n",
                names(summary.labels.iter().map(|label| label.name.as_str()))
            ));
        }
        if !summary.assignees.is_empty() {
            text.push_str(&format!(
                "Assignees: {}\n",
                summary
                    .assignees
                    .iter()
                    .map(|user| if user.id == user.login {
                        user.login.clone()
                    } else {
                        format!("{} (id {})", user.login, user.id)
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let body = self.body.trim();
        if !body.is_empty() {
            text.push('\n');
            text.push_str(body);
            text.push('\n');
        }
        for comment in &self.comments {
            text.push_str(&format!(
                "\n--- {} wrote:\n{}\n",
                comment.author.as_deref().unwrap_or("someone"),
                comment.body.trim()
            ));
        }
        text
    }
}

fn names<'a>(items: impl Iterator<Item = &'a str>) -> String {
    items.collect::<Vec<_>>().join(", ")
}

/// A move an issue can make from its current state: a forge's close or reopen, or one of a Linear
/// team's or a Jira project's workflow transitions. Trackers list them per issue, so nothing is
/// hard-coded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueTransition {
    /// What `transition` takes: `close` or `reopen` on a forge, a state or transition id otherwise.
    pub id: String,
    /// What a person reads ("Close", "Start progress").
    pub name: String,
    /// Where it lands.
    pub to: IssueState,
}

impl IssueTransition {
    /// A forge's close.
    #[must_use]
    pub fn close() -> Self {
        Self {
            id: "close".to_owned(),
            name: "Close".to_owned(),
            to: IssueState::closed(),
        }
    }

    /// A forge's reopen.
    #[must_use]
    pub fn reopen() -> Self {
        Self {
            id: "reopen".to_owned(),
            name: "Reopen".to_owned(),
            to: IssueState::open(),
        }
    }

    /// The forge transitions out of `state`: close an open issue, reopen a closed one.
    #[must_use]
    pub fn forge_transitions(state: &IssueState) -> Vec<Self> {
        if state.category.is_open() {
            vec![Self::close()]
        } else {
            vec![Self::reopen()]
        }
    }
}

/// A Linear team, as the binding picker lists them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LinearTeam {
    pub id: String,
    /// What issue keys start with, and what `issues.linear.team` holds.
    pub key: String,
    pub name: String,
}

/// A Jira project, as the binding picker lists them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JiraProject {
    pub id: String,
    /// What issue keys start with, and what `issues.jira.project` holds.
    pub key: String,
    pub name: String,
}

/// An issue to file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewIssue {
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
}

/// An issue linked to a chat: its text goes to the agent ahead of the chat's next turn.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatIssueLink {
    /// The repository whose tracker the issue is read from.
    pub repository_id: RepositoryId,
    /// What the tracker's adapter takes: `42` on a forge, `ENG-42` on Linear or Jira.
    pub key: String,
    /// The key as a person reads it: `#42`, `ENG-42`.
    pub display_key: String,
    /// The title when it was linked.
    pub title: String,
    /// The issue's page on the tracker.
    pub url: String,
    pub tracker: IssueTrackerKind,
    pub linked_at: UnixMillis,
    /// A turn has carried it to the agent.
    pub sent: bool,
}

/// The issue key a tracker URL names, as the tracker's adapter takes it: `42` for a GitHub (or
/// GitHub Enterprise), GitLab, Forgejo, Gitea or Azure DevOps issue, `ENG-42` for a Linear or Jira
/// one. `None` for anything else, a pull or merge request included.
#[must_use]
pub fn issue_key_from_url(url: &str) -> Option<String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/')?;
    let host = host.to_ascii_lowercase();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    let numeric = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());

    if host == "linear.app" {
        // linear.app/<workspace>/issue/<KEY-42>[/<slug>]
        return match parts.as_slice() {
            [_, "issue", key, ..] => tracker_key(key),
            _ => None,
        };
    }
    // Azure DevOps: …/<project>/_workitems/edit/<n>, on dev.azure.com or <org>.visualstudio.com.
    if let Some(at) = parts.iter().position(|part| *part == "_workitems") {
        return match parts.get(at + 1..) {
            Some(["edit", id, ..]) if at >= 1 && numeric(id) => Some((*id).to_owned()),
            _ => None,
        };
    }
    // Jira: <site>/browse/<KEY-1>.
    if let [.., "browse", key] = parts.as_slice() {
        return tracker_key(key);
    }
    match parts.as_slice() {
        // GitLab: <group>[/<subgroup>…]/<project>/-/issues/<n>.
        [owner, .., "-", "issues", id] if !owner.is_empty() && numeric(id) => {
            Some((*id).to_owned())
        }
        // GitHub, GitHub Enterprise, Forgejo, Gitea: [<prefix>/]<owner>/<repo>/issues/<n>.
        [.., owner, repo, "issues", id] if *owner != "-" && *repo != "-" && numeric(id) => {
            Some((*id).to_owned())
        }
        _ => None,
    }
}

/// `ENG-42` (any case in), upper-cased: letters and digits starting with a letter, a dash, a number.
fn tracker_key(text: &str) -> Option<String> {
    let (project, number) = text.split_once('-')?;
    let project_ok = project
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && project
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_');
    let number_ok = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    (project_ok && number_ok).then(|| format!("{}-{number}", project.to_ascii_uppercase()))
}

/// Jira's site as a bare host (`acme.atlassian.net`), from what a person may paste: a URL, a
/// trailing path, any case. None when nothing host-like is left.
#[must_use]
pub fn jira_site_host(site: &str) -> Option<String> {
    let site = site.trim().trim_end_matches('/').to_lowercase();
    let site = site
        .strip_prefix("https://")
        .or_else(|| site.strip_prefix("http://"))
        .unwrap_or(&site);
    let host = site.split('/').next().unwrap_or_default();
    (!host.is_empty() && !host.contains(|c: char| c.is_whitespace() || c == '@'))
        .then(|| host.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(state: IssueStateCategory, assignees: &[&str], labels: &[&str]) -> IssueSummary {
        IssueSummary {
            tracker: IssueTrackerKind::GitHub,
            key: "7".to_owned(),
            title: "Crash on launch".to_owned(),
            state: IssueState {
                name: "x".to_owned(),
                category: state,
                reason: None,
            },
            assignees: assignees.iter().map(|&s| IssueUser::named(s)).collect(),
            labels: labels.iter().map(|&s| IssueLabel::named(s)).collect(),
            url: "https://github.com/o/r/issues/7".to_owned(),
            updated_at: None,
        }
    }

    #[test]
    fn kinds_round_trip_and_match_forges() -> Result<(), Box<dyn std::error::Error>> {
        for kind in IssueTrackerKind::ALL {
            assert_eq!(kind.as_str().parse::<IssueTrackerKind>()?, kind);
            let json = serde_json::to_string(&kind)?;
            assert_eq!(serde_json::from_str::<IssueTrackerKind>(&json)?, kind);
            if let Some(forge) = kind.forge() {
                assert_eq!(forge.as_str(), kind.as_str());
                assert_eq!(IssueTrackerKind::for_forge(forge), Some(kind));
            }
        }
        assert_eq!(IssueTrackerKind::for_forge(ForgeKind::Bitbucket), None);
        assert!("trello".parse::<IssueTrackerKind>().is_err());
        Ok(())
    }

    #[test]
    fn filter_admits_by_state_assignee_label_and_query() {
        let open = summary(IssueStateCategory::Started, &["Alice"], &["bug", "ui"]);
        let mut filter = IssueFilter::default();
        assert!(filter.admits(&open));
        filter.state = IssueStateFilter::Closed;
        assert!(!filter.admits(&open));
        filter.state = IssueStateFilter::All;
        filter.assignee = Some("alice".to_owned());
        filter.labels = vec!["BUG".to_owned()];
        filter.query = "crash".to_owned();
        assert!(filter.admits(&open));
        filter.labels.push("docs".to_owned());
        assert!(!filter.admits(&open));
        filter.labels.clear();
        filter.assignee = Some("bob".to_owned());
        assert!(!filter.admits(&open));
        filter.assignee = Some("@me".to_owned());
        assert!(filter.admits(&open));
        filter.query = "nothing like it".to_owned();
        assert!(!filter.admits(&open));
    }

    #[test]
    fn filter_matches_users_by_id_login_or_name() {
        let mut issue = summary(IssueStateCategory::Open, &[], &[]);
        issue.assignees = vec![IssueUser {
            id: "u-1".to_owned(),
            login: "alice".to_owned(),
            name: Some("Alice Liddell".to_owned()),
            avatar_url: None,
        }];
        for who in ["u-1", "ALICE", "alice liddell"] {
            let filter = IssueFilter {
                assignee: Some(who.to_owned()),
                ..IssueFilter::default()
            };
            assert!(filter.admits(&issue), "{who}");
        }
        let filter = IssueFilter {
            assignee: Some("bob".to_owned()),
            ..IssueFilter::default()
        };
        assert!(!filter.admits(&issue));
    }

    #[test]
    fn new_shapes_use_camel_case_wire_names() -> Result<(), Box<dyn std::error::Error>> {
        let label = IssueLabel {
            name: "bug".to_owned(),
            color: Some("d73a4a".to_owned()),
            description: None,
        };
        let json = serde_json::to_value(&label)?;
        assert_eq!(json["color"], "d73a4a");
        assert_eq!(serde_json::from_value::<IssueLabel>(json)?, label);

        let user = IssueUser {
            id: "u1".to_owned(),
            login: "alice".to_owned(),
            name: Some("Alice".to_owned()),
            avatar_url: Some("https://a/x.png".to_owned()),
        };
        let json = serde_json::to_value(&user)?;
        assert_eq!(json["avatarUrl"], "https://a/x.png");
        assert_eq!(serde_json::from_value::<IssueUser>(json)?, user);

        assert_eq!(
            serde_json::to_string(&IssueStateReason::NotPlanned)?,
            "\"notPlanned\""
        );
        assert_eq!(
            serde_json::to_string(&HideReason::OffTopic)?,
            "\"offTopic\""
        );
        assert_eq!(
            serde_json::from_str::<HideReason>("\"resolved\"")?,
            HideReason::Resolved
        );

        let permissions = IssuePermissions {
            can_update: true,
            can_set_labels: true,
            ..IssuePermissions::default()
        };
        let json = serde_json::to_value(permissions)?;
        assert_eq!(json["canUpdate"], true);
        assert_eq!(json["canSetLabels"], true);
        assert_eq!(
            serde_json::from_value::<IssuePermissions>(json)?,
            permissions
        );

        let capabilities = IssueCapabilities {
            multiple_assignees: true,
            close_reasons: true,
            ..IssueCapabilities::default()
        };
        let json = serde_json::to_value(capabilities)?;
        assert_eq!(json["multipleAssignees"], true);
        assert_eq!(json["closeReasons"], true);
        assert_eq!(
            serde_json::from_value::<IssueCapabilities>(json)?,
            capabilities
        );

        let state = IssueState {
            reason: Some(IssueStateReason::Duplicate),
            ..IssueState::closed()
        };
        let json = serde_json::to_value(&state)?;
        assert_eq!(json["reason"], "duplicate");
        assert_eq!(serde_json::from_value::<IssueState>(json)?, state);
        // Older payloads carry none of the new fields.
        let old: IssueState = serde_json::from_str(r#"{"name":"Open","category":"open"}"#)?;
        assert_eq!(old, IssueState::open());
        Ok(())
    }

    #[test]
    fn limit_is_capped_and_defaults() -> Result<(), Box<dyn std::error::Error>> {
        let filter: IssueFilter = serde_json::from_str("{}")?;
        assert_eq!(filter.limit, ISSUE_LIST_LIMIT_DEFAULT);
        assert_eq!(filter.state, IssueStateFilter::Open);
        let big = IssueFilter {
            limit: 10_000,
            ..IssueFilter::default()
        };
        assert_eq!(big.capped_limit(), ISSUE_LIST_LIMIT_MAX);
        let zero = IssueFilter {
            limit: 0,
            ..IssueFilter::default()
        };
        assert_eq!(zero.capped_limit(), 1);
        Ok(())
    }

    #[test]
    fn forge_transitions_close_or_reopen() {
        assert_eq!(
            IssueTransition::forge_transitions(&IssueState::open()),
            vec![IssueTransition::close()]
        );
        assert_eq!(
            IssueTransition::forge_transitions(&IssueState::closed()),
            vec![IssueTransition::reopen()]
        );
    }

    #[test]
    fn context_carries_body_and_comments() {
        let issue = Issue {
            summary: summary(IssueStateCategory::Open, &[], &["bug"]),
            body: "It crashes.".to_owned(),
            author: Some("alice".to_owned()),
            created_at: None,
            comments: vec![IssueComment {
                id: "c1".to_owned(),
                url: None,
                author: Some("bob".to_owned()),
                body: "Me too".to_owned(),
                created_at: None,
                minimized: None,
                permissions: IssuePermissions::default(),
            }],
            pinned: false,
            issue_type: None,
            milestone: None,
            permissions: IssuePermissions::default(),
            capabilities: IssueCapabilities::default(),
        };
        let text = issue.as_context();
        assert!(
            text.starts_with("GitHub #7 (x, https://github.com/o/r/issues/7)\nCrash on launch\n")
        );
        assert!(text.contains("Labels: bug"));
        assert!(text.contains("It crashes."));
        assert!(text.contains("bob wrote:\nMe too"));
    }

    #[test]
    fn issue_urls_name_their_key() {
        let cases = [
            ("https://github.com/o/r/issues/42", Some("42")),
            ("https://github.com/o/r/issues/42/", Some("42")),
            (
                "https://github.com/o/r/issues/42#issuecomment-1",
                Some("42"),
            ),
            ("https://ghe.acme.com/o/r/issues/7?x=1", Some("7")),
            ("https://gitlab.com/g/sub/p/-/issues/42", Some("42")),
            ("https://git.acme.dev/o/r/issues/5", Some("5")),
            ("https://codeberg.org/o/r/issues/12", Some("12")),
            (
                "https://dev.azure.com/org/project/_workitems/edit/42",
                Some("42"),
            ),
            (
                "https://acme.visualstudio.com/project/_workitems/edit/9/",
                Some("9"),
            ),
            (
                "https://linear.app/acme/issue/ENG-42/fix-the-crash",
                Some("ENG-42"),
            ),
            ("https://linear.app/acme/issue/eng-42", Some("ENG-42")),
            ("https://acme.atlassian.net/browse/KEY-1", Some("KEY-1")),
            (
                "https://jira.acme.com/browse/PROJ-120?focused=1",
                Some("PROJ-120"),
            ),
            ("https://github.com/o/r/pull/42", None),
            ("https://gitlab.com/g/p/-/merge_requests/42", None),
            ("https://github.com/o/r/issues", None),
            ("https://github.com/o/r/issues/new", None),
            ("https://github.com/issues/42", None),
            ("https://linear.app/acme/project/ENG-42", None),
            ("https://acme.atlassian.net/browse/KEY", None),
            (
                "https://dev.azure.com/org/project/_workitems/recentlyupdated",
                None,
            ),
            ("42", None),
            ("github.com/o/r/issues/42", None),
            ("see https://github.com/o/r/issues/42", None),
        ];
        for (url, key) in cases {
            assert_eq!(issue_key_from_url(url).as_deref(), key, "{url}");
        }
    }
}
