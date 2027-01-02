//! The demo daemon's issue trackers (OT plan 01a2344c): a repository's tracker resolved from the
//! same typed settings Source control writes (`issues.tracker`, else the repository's forge), a
//! seeded board of issues per repository and tracker, workflow transitions, comments, filing, and
//! the Linear and Jira logins, kept as a masked hint only.

use ot_client::domain::secret_reference::credential_hint;
use ot_client::domain::{
    ChatId, ChatIssueLink, ForgeKind, HideReason, Issue, IssueActivity, IssueCapabilities,
    IssueChange, IssueComment, IssueCount, IssueCounts, IssueCycle, IssueEstimate, IssueFilter,
    IssueLabel, IssueMilestone, IssueParent, IssuePermissions, IssuePriority, IssuePriorityRank,
    IssueSort, IssueState, IssueStateCategory, IssueStateFilter, IssueStateReason, IssueSummary,
    IssueTrackerKind, IssueTransition, IssueType, IssueUser, JiraProject, LINKED_WORK_KEYS_MAX,
    LinearTeam, LinkedThreadPullRequest, LinkedThreadPullRequestState, LinkedWork, LinkedWorkEntry,
    NewIssue, PlanId, PlanIssueLink, Repository, RepositoryId, SettingKey, SettingsScope,
    UnixMillis, clone_url_host, forge_kind_for_host, host_mappings, issue_key_from_url,
    jira_site_host,
};
use ot_client::{IssueCredentialStatus, IssueCredentialUpdate, IssueList, IssuesStatus, Resolved};

use super::{MemoryDaemon, State};
use crate::client::{ClientFailure, FailureKind, Fallible};

/// Who the demo's trackers say is signed in: what `@me` means.
pub const DEMO_ISSUE_LOGIN: &str = "octo";

/// A saved tracker login. The secret itself is dropped once its hint is made.
#[derive(Debug, Clone)]
struct Login {
    kind: IssueTrackerKind,
    /// Jira's site; empty for Linear.
    site: String,
    repository: Option<RepositoryId>,
    username: String,
    hint: String,
}

/// One repository's issues on one tracker (and team or project).
#[derive(Debug)]
struct Board {
    repository: RepositoryId,
    tracker: IssueTrackerKind,
    /// The Linear team's or the Jira project's key; empty on a forge.
    prefix: String,
    /// Newest change last.
    issues: Vec<Issue>,
    next: u32,
}

/// What the demo daemon holds of issues.
#[derive(Debug, Default)]
pub(super) struct IssuesState {
    boards: Vec<Board>,
    logins: Vec<Login>,
    /// `issues.list` calls answered, for tests that count round trips.
    lists: usize,
    /// Each chat's linked issues, in the order they were linked.
    links: Vec<(ChatId, ChatIssueLink)>,
    /// Each plan's linked issues, in the order they were linked.
    pub(crate) plan_links: Vec<(PlanId, PlanIssueLink)>,
}

/// What the viewer may do on a tracker that supports it all: the demo's GitHub boards.
const FULL_PERMISSIONS: IssuePermissions = IssuePermissions {
    can_update: true,
    can_delete: true,
    can_minimize: true,
    can_pin: true,
    can_set_labels: true,
    can_set_assignees: true,
};

/// The demo's GitHub boards support every action; the other trackers report none of them.
const FULL_CAPABILITIES: IssueCapabilities = IssueCapabilities {
    edit_issue: true,
    edit_comment: true,
    delete_issue: true,
    delete_comment: true,
    pin: true,
    hide_comment: true,
    set_assignees: true,
    multiple_assignees: true,
    set_labels: true,
    close_reasons: true,
    issue_types: true,
    milestones: true,
    priority: false,
    set_priority: false,
    project: false,
    cycle: false,
    estimate: false,
    parent: true,
    activity: true,
    counts: true,
};

/// Linear and Jira offer the two pickers, one assignee at most, and report no permissions: the
/// demo's boards say the viewer may set both.
const PICKER_CAPABILITIES: IssueCapabilities = IssueCapabilities {
    edit_issue: false,
    edit_comment: false,
    delete_issue: false,
    delete_comment: false,
    pin: false,
    hide_comment: false,
    set_assignees: true,
    multiple_assignees: false,
    set_labels: true,
    close_reasons: false,
    issue_types: false,
    milestones: false,
    priority: true,
    set_priority: true,
    project: true,
    cycle: true,
    estimate: true,
    parent: true,
    activity: true,
    counts: true,
};

const PICKER_PERMISSIONS: IssuePermissions = IssuePermissions {
    can_update: false,
    can_delete: false,
    can_minimize: false,
    can_pin: false,
    can_set_labels: true,
    can_set_assignees: true,
};

/// The labels the demo's trackers offer: name, colour, description.
const DEMO_LABELS: &[(&str, &str, &str)] = &[
    ("bug", "d73a4a", "Something is broken"),
    ("performance", "fbca04", "Slow or heavy"),
    ("design", "0e1b5c", "Look and feel"),
    ("good first issue", "7057ff", "Good for newcomers"),
    ("enhancement", "a2eeef", "New feature or request"),
    ("docs", "0075ca", "Documentation"),
    ("ci", "ededed", ""),
];

/// The people the demo's trackers can assign: login, full name.
const DEMO_USERS: &[(&str, &str)] = &[
    (DEMO_ISSUE_LOGIN, "Octo Cat"),
    ("mona", "Mona Lisa"),
    ("hubot", "Hu Bot"),
];

fn demo_user(login: &str) -> IssueUser {
    let name = DEMO_USERS
        .iter()
        .find(|(known, _)| *known == login)
        .map(|(_, name)| (*name).to_owned());
    IssueUser {
        id: login.to_owned(),
        login: login.to_owned(),
        name,
        avatar_url: None,
    }
}

fn demo_label(name: &str) -> IssueLabel {
    DEMO_LABELS
        .iter()
        .find(|(known, ..)| known.eq_ignore_ascii_case(name))
        .map_or_else(
            || IssueLabel::named(name),
            |(known, color, description)| IssueLabel {
                name: (*known).to_owned(),
                color: Some((*color).to_owned()),
                description: (!description.is_empty()).then(|| (*description).to_owned()),
            },
        )
}

fn demo_milestones() -> Vec<IssueMilestone> {
    vec![
        IssueMilestone {
            id: "1".to_owned(),
            title: "v1.0".to_owned(),
            description: Some("The first release".to_owned()),
            due_on: Some("2027-01-31T00:00:00Z".to_owned()),
        },
        IssueMilestone {
            id: "2".to_owned(),
            title: "v1.1".to_owned(),
            description: None,
            due_on: None,
        },
    ]
}

/// The priorities the demo's Linear and Jira boards offer.
fn demo_priorities() -> Vec<IssuePriority> {
    [
        ("1", "Urgent", IssuePriorityRank::Urgent),
        ("2", "High", IssuePriorityRank::High),
        ("3", "Medium", IssuePriorityRank::Medium),
        ("4", "Low", IssuePriorityRank::Low),
    ]
    .into_iter()
    .map(|(id, name, rank)| IssuePriority {
        id: id.to_owned(),
        name: name.to_owned(),
        rank,
    })
    .collect()
}

fn demo_types() -> Vec<IssueType> {
    [
        ("T1", "Bug", "An unexpected problem", "d73a4a"),
        ("T2", "Feature", "A request or idea", "0e8a16"),
        ("T3", "Task", "A specific piece of work", "fbca04"),
    ]
    .into_iter()
    .map(|(id, name, description, color)| IssueType {
        id: id.to_owned(),
        name: name.to_owned(),
        description: Some(description.to_owned()),
        color: Some(color.to_owned()),
    })
    .collect()
}

/// The type of the demo Jira board's issue `index`: Jira's own Story, Bug and Task, uncoloured.
fn jira_demo_type(index: usize) -> IssueType {
    let (id, name) = [("10001", "Story"), ("10004", "Bug"), ("10002", "Task")][index % 3];
    IssueType {
        id: id.to_owned(),
        name: name.to_owned(),
        description: None,
        color: None,
    }
}

fn comment_mut<'a>(issue: &'a mut Issue, comment_id: &str) -> Fallible<&'a mut IssueComment> {
    issue
        .comments
        .iter_mut()
        .find(|c| c.id == comment_id)
        .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, format!("comment {comment_id}")))
}

fn invalid(message: impl Into<String>) -> ClientFailure {
    ClientFailure::new(FailureKind::Invalid, message)
}

/// The states a tracker's workflow moves an issue through.
fn workflow(kind: IssueTrackerKind) -> Vec<IssueState> {
    let state = |name: &str, category| IssueState {
        name: name.to_owned(),
        category,
        reason: None,
    };
    match kind {
        IssueTrackerKind::Linear => vec![
            state("Todo", IssueStateCategory::Open),
            state("In Progress", IssueStateCategory::Started),
            state("Done", IssueStateCategory::Done),
            state("Canceled", IssueStateCategory::Cancelled),
        ],
        IssueTrackerKind::Jira => vec![
            state("To Do", IssueStateCategory::Open),
            state("In Progress", IssueStateCategory::Started),
            state("Done", IssueStateCategory::Done),
        ],
        _ => vec![IssueState::open(), IssueState::closed()],
    }
}

/// The state of `kind`'s workflow closest to `category`.
fn state_for(kind: IssueTrackerKind, category: IssueStateCategory) -> IssueState {
    let states = workflow(kind);
    states
        .iter()
        .find(|s| s.category == category)
        .or_else(|| {
            states
                .iter()
                .find(|s| s.category.is_open() == category.is_open())
        })
        .cloned()
        .unwrap_or_else(IssueState::open)
}

fn slug(name: &str) -> String {
    name.to_lowercase().replace(' ', "-")
}

/// The moves out of `state`: close or reopen on a forge, every other workflow state elsewhere.
fn transitions_from(kind: IssueTrackerKind, state: &IssueState) -> Vec<IssueTransition> {
    if kind.forge().is_some() {
        return IssueTransition::forge_transitions(state);
    }
    workflow(kind)
        .into_iter()
        .filter(|to| to.name != state.name)
        .map(|to| IssueTransition {
            id: slug(&to.name),
            name: to.name.clone(),
            to,
        })
        .collect()
}

struct Seed {
    title: &'static str,
    body: &'static str,
    category: IssueStateCategory,
    assignees: &'static [&'static str],
    labels: &'static [&'static str],
    comments: &'static [(&'static str, &'static str)],
    /// How long ago it last changed, in hours.
    hours: i64,
}

const SEEDS: &[Seed] = &[
    Seed {
        title: "Crash when opening a repository with no remote",
        body: "Opening a repository that has **no remote** crashes the app.\n\n\
               Steps:\n\n1. Add a local folder with `git init`\n2. Open it from Repositories\n\n\
               ```\nthread 'main' panicked at 'remote_url'\n```",
        category: IssueStateCategory::Open,
        assignees: &[DEMO_ISSUE_LOGIN],
        labels: &["bug"],
        comments: &[
            ("mona", "I can reproduce this on the latest build."),
            (
                DEMO_ISSUE_LOGIN,
                "Looking into it: the remote is unwrapped too early.",
            ),
        ],
        hours: 2,
    },
    Seed {
        title: "Speed up the plan list on large workspaces",
        body: "The plans list takes a second to appear with a few thousand plans. Page it \
               and keep the first page cached.",
        category: IssueStateCategory::Started,
        assignees: &[DEMO_ISSUE_LOGIN, "mona"],
        labels: &["performance"],
        comments: &[],
        hours: 20,
    },
    Seed {
        title: "Add a dark app icon",
        body: "macOS can tint icons now; ship a dark variant of the app icon.",
        category: IssueStateCategory::Open,
        assignees: &[],
        labels: &["design", "good first issue"],
        comments: &[("hubot", "The asset catalog already has a slot for it.")],
        hours: 50,
    },
    Seed {
        title: "Support Jujutsu repositories",
        body: "Read `jj` repositories the way git ones are read: status, branches and worktrees.",
        category: IssueStateCategory::Open,
        assignees: &[],
        labels: &["enhancement"],
        comments: &[],
        hours: 120,
    },
    Seed {
        title: "Document the pairing flow",
        body: "Explain how a phone pairs with the Mac, with screenshots.",
        category: IssueStateCategory::Done,
        assignees: &["mona"],
        labels: &["docs"],
        comments: &[("mona", "Done in the README.")],
        hours: 300,
    },
    Seed {
        title: "Flaky clone test on CI",
        body: "The clone progress test times out now and then.",
        category: IssueStateCategory::Cancelled,
        assignees: &[],
        labels: &["bug", "ci"],
        comments: &[],
        hours: 700,
    },
];

impl Board {
    fn key(&self, n: u32) -> String {
        if self.prefix.is_empty() {
            n.to_string()
        } else {
            format!("{}-{n}", self.prefix)
        }
    }

    /// A GitHub board reports full permissions, Linear and Jira the two pickers' (they do not
    /// report permissions), the other forges none.
    fn permissions(&self) -> IssuePermissions {
        match self.tracker {
            IssueTrackerKind::GitHub => FULL_PERMISSIONS,
            IssueTrackerKind::Linear | IssueTrackerKind::Jira => PICKER_PERMISSIONS,
            _ => IssuePermissions::default(),
        }
    }

    fn capabilities(&self) -> IssueCapabilities {
        match self.tracker {
            IssueTrackerKind::GitHub => FULL_CAPABILITIES,
            IssueTrackerKind::Linear | IssueTrackerKind::Jira => PICKER_CAPABILITIES,
            _ => IssueCapabilities::default(),
        }
    }

    fn url(&self, repository: &Repository, key: &str) -> String {
        match self.tracker {
            IssueTrackerKind::Linear => format!("https://linear.app/demo/issue/{key}"),
            IssueTrackerKind::Jira => format!("https://demo.atlassian.net/browse/{key}"),
            _ => {
                let base = repository
                    .remote_url
                    .as_deref()
                    .unwrap_or("https://example.com/demo")
                    .trim_end_matches(".git")
                    .to_owned();
                format!("{base}/issues/{key}")
            }
        }
    }

    fn seeded(
        repository: &Repository,
        tracker: IssueTrackerKind,
        prefix: String,
        now: i64,
    ) -> Self {
        let mut board = Self {
            repository: repository.id,
            tracker,
            prefix,
            issues: Vec::new(),
            next: if tracker.forge().is_some() { 101 } else { 1 },
        };
        for (index, seed) in SEEDS.iter().rev().enumerate() {
            let key = board.key(board.next);
            board.next += 1;
            let at = UnixMillis(now - seed.hours * 3_600_000).to_iso();
            board.issues.push(Issue {
                summary: IssueSummary {
                    tracker,
                    key: key.clone(),
                    title: seed.title.to_owned(),
                    state: state_for(tracker, seed.category),
                    assignees: seed.assignees.iter().map(|&a| demo_user(a)).collect(),
                    labels: seed.labels.iter().map(|&l| demo_label(l)).collect(),
                    url: board.url(repository, &key),
                    updated_at: Some(at.clone()),
                    created_at: Some(at.clone()),
                    opened_by: Some(IssueUser::named("mona")),
                    priority: None,
                    project: None,
                    cycle: None,
                    estimate: None,
                    parent: None,
                },
                body: seed.body.to_owned(),
                author: Some("mona".to_owned()),
                comments: seed
                    .comments
                    .iter()
                    .enumerate()
                    .map(|(index, &(author, body))| IssueComment {
                        id: format!("c{}", index + 1),
                        url: None,
                        author: Some(author.to_owned()),
                        body: body.to_owned(),
                        created_at: Some(at.clone()),
                        minimized: None,
                        permissions: board.permissions(),
                    })
                    .collect(),
                pinned: false,
                issue_type: None,
                milestone: None,
                permissions: board.permissions(),
                capabilities: board.capabilities(),
                reporter: None,
                branch_name: None,
                linked_pull_requests: Vec::new(),
                activity: Vec::new(),
            });
            board.decorate(index, seed, &at);
        }
        board
    }

    /// Give the issue just seeded (number `index`) the fields a tracker adds beyond the basics,
    /// as far as this board's capabilities say it has them.
    fn decorate(&mut self, index: usize, seed: &Seed, at: &str) {
        let caps = self.capabilities();
        let tracker = self.tracker;
        let priorities = demo_priorities();
        let Some(issue) = self.issues.last_mut() else {
            return;
        };
        if caps.priority && index % 5 != 4 {
            issue.summary.priority = priorities.get(index % 5).cloned();
        }
        if caps.project {
            issue.summary.project = Some("Apex".to_owned());
        }
        if caps.cycle && index % 3 != 2 {
            issue.summary.cycle = Some(IssueCycle {
                name: if tracker == IssueTrackerKind::Jira {
                    "Sprint 12".to_owned()
                } else {
                    "Cycle 4".to_owned()
                },
                ends_at: Some("2027-01-15T00:00:00Z".to_owned()),
            });
        }
        if caps.estimate && index.is_multiple_of(2) {
            issue.summary.estimate = Some(IssueEstimate {
                value: [1.0, 2.0, 3.0, 5.0][index % 4],
                unit: Some("points".to_owned()),
            });
        }
        if caps.parent && index % 4 == 1 {
            issue.summary.parent = Some(IssueParent {
                key: if self.prefix.is_empty() {
                    "100".to_owned()
                } else {
                    format!("{}-100", self.prefix)
                },
                title: "Release 1.0".to_owned(),
                url: String::new(),
            });
        }
        if tracker.forge().is_none() {
            issue.reporter = Some("mona".to_owned());
        }
        if tracker == IssueTrackerKind::Jira {
            // Jira reads every issue's type but cannot change it here, so it has types without
            // the `issue_types` capability (the picker's).
            issue.issue_type = Some(jira_demo_type(index));
        }
        if tracker == IssueTrackerKind::Linear {
            issue.branch_name = Some(format!("octo/{}", issue.summary.key.to_lowercase()));
        }
        if caps.activity {
            issue.activity.push(IssueActivity {
                actor: Some("mona".to_owned()),
                at: Some(at.to_owned()),
                change: IssueChange::Opened,
            });
            if !seed.category.is_open() || seed.category == IssueStateCategory::Started {
                issue.activity.push(IssueActivity {
                    actor: Some(DEMO_ISSUE_LOGIN.to_owned()),
                    at: Some(at.to_owned()),
                    change: IssueChange::StateChanged {
                        from: Some(workflow(tracker)[0].name.clone()),
                        to: issue.summary.state.name.clone(),
                    },
                });
            }
            for label in &issue.summary.labels {
                issue.activity.push(IssueActivity {
                    actor: Some("mona".to_owned()),
                    at: Some(at.to_owned()),
                    change: IssueChange::LabelAdded {
                        label: label.name.clone(),
                    },
                });
            }
        }
    }

    fn find(&mut self, key: &str) -> Fallible<&mut Issue> {
        let key = key.trim().trim_start_matches('#');
        self.issues
            .iter_mut()
            .find(|issue| issue.summary.key.eq_ignore_ascii_case(key))
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, format!("issue {key}")))
    }

    /// Move `key` to the end: it changed last.
    fn touch(&mut self, key: &str, now: i64) -> Option<IssueSummary> {
        let at = self.issues.iter().position(|i| i.summary.key == key)?;
        let mut issue = self.issues.remove(at);
        issue.summary.updated_at = Some(UnixMillis(now).to_iso());
        let summary = issue.summary.clone();
        self.issues.push(issue);
        Some(summary)
    }
}

/// A setting's text as `repository` resolves it.
fn text(state: &State, key: SettingKey, repository: RepositoryId) -> Option<String> {
    let (value, _) = super::source_control::resolved(state, key, Some(repository));
    value
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
}

impl IssuesState {
    /// The login `repository` uses: its own, else the account's (the site's for Jira).
    fn login_for(
        &self,
        kind: IssueTrackerKind,
        site: &str,
        repository: Option<RepositoryId>,
    ) -> Option<&Login> {
        let matches = |l: &&Login, r: Option<RepositoryId>| {
            l.kind == kind && l.site == site && l.repository == r
        };
        repository
            .and_then(|id| self.logins.iter().find(|l| matches(l, Some(id))))
            .or_else(|| self.logins.iter().find(|l| matches(l, None)))
    }

    fn exact_status(
        &self,
        kind: IssueTrackerKind,
        site: &str,
        repository: Option<RepositoryId>,
    ) -> IssueCredentialStatus {
        let saved = self
            .logins
            .iter()
            .find(|l| l.kind == kind && l.site == site && l.repository == repository);
        IssueCredentialStatus {
            kind,
            site: (!site.is_empty()).then(|| site.to_owned()),
            repository_id: repository,
            is_set: saved.is_some(),
            username: saved
                .map(|l| l.username.clone())
                .filter(|name| !name.is_empty()),
            hint: saved.map(|l| l.hint.clone()),
        }
    }
}

/// The tracker kind `repository`'s issues live in: its `issues.tracker`, else its forge's.
fn kind_of(state: &State, repository: &Repository) -> Fallible<IssueTrackerKind> {
    if let Some(chosen) = text(state, SettingKey::IssuesTracker, repository.id) {
        return chosen.parse().map_err(|_| {
            invalid(format!(
                "The issue tracker {chosen:?} is not one apex knows: fix it in Issues settings"
            ))
        });
    }
    let forced = text(state, SettingKey::ForgeKind, repository.id)
        .and_then(|kind| kind.parse::<ForgeKind>().ok());
    let forge = forced.or_else(|| {
        let (hosts, _) = super::source_control::resolved(
            state,
            SettingKey::ForgeHostMappings,
            Some(repository.id),
        );
        let host = repository.remote_url.as_deref().and_then(clone_url_host)?;
        forge_kind_for_host(&host, &host_mappings(&hosts))
    });
    let Some(forge) = forge else {
        return Err(invalid(format!(
            "Repository {} has no remote apex can tell the forge of: add a remote, or bind \
             Linear or Jira in Issues settings",
            repository.name
        )));
    };
    IssueTrackerKind::for_forge(forge).ok_or_else(|| {
        invalid(format!(
            "{} has no issue tracker apex reads: bind Linear or Jira to this repository in \
             Issues settings",
            forge.display_name()
        ))
    })
}

/// The tracker and its team or project for `repository`, or why its issues cannot be read.
fn resolve(state: &State, repository: &Repository) -> Fallible<(IssueTrackerKind, String)> {
    let kind = kind_of(state, repository)?;
    match kind {
        IssueTrackerKind::Linear => {
            let team =
                text(state, SettingKey::IssuesLinearTeam, repository.id).ok_or_else(|| {
                    invalid(format!(
                        "Choose the Linear team for {} in Issues settings",
                        repository.name
                    ))
                })?;
            if state
                .issues
                .login_for(kind, "", Some(repository.id))
                .is_none()
            {
                return Err(invalid(
                    "Linear is not connected: add an API key in Issues settings",
                ));
            }
            Ok((kind, team.to_uppercase()))
        }
        IssueTrackerKind::Jira => {
            let site = text(state, SettingKey::IssuesJiraSite, repository.id)
                .and_then(|s| jira_site_host(&s));
            let project = text(state, SettingKey::IssuesJiraProject, repository.id);
            let (Some(site), Some(project)) = (site, project) else {
                return Err(invalid(format!(
                    "Choose the Jira site and project for {} in Issues settings",
                    repository.name
                )));
            };
            if state
                .issues
                .login_for(kind, &site, Some(repository.id))
                .is_none()
            {
                return Err(invalid(
                    "Jira is not connected: add your email and API token in Issues settings",
                ));
            }
            Ok((kind, project.to_uppercase()))
        }
        forge_backed => {
            if let Some(forge) = forge_backed.forge()
                && let Some(problem) = state.source_control.forge_problem(forge)
            {
                return Err(invalid(problem));
            }
            Ok((forge_backed, String::new()))
        }
    }
}

fn repository(state: &State, id: RepositoryId) -> Fallible<Repository> {
    state
        .repositories
        .iter()
        .find(|r| r.id == id)
        .cloned()
        .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, format!("repository {id}")))
}

fn check_repository(state: &State, id: Option<RepositoryId>) -> Fallible<()> {
    match id {
        Some(id) => repository(state, id).map(|_| ()),
        None => Ok(()),
    }
}

/// A chat's links, oldest first.
fn plan_links_of(state: &State, plan_id: PlanId) -> Vec<PlanIssueLink> {
    state
        .issues
        .plan_links
        .iter()
        .filter(|(plan, _)| *plan == plan_id)
        .map(|(_, link)| link.clone())
        .collect()
}

/// The tracker key a link names: `reference` is a key (`42`, `#42`, `ENG-42`) or an issue's URL.
fn reference_key(reference: &str) -> Fallible<String> {
    let reference = reference.trim();
    match issue_key_from_url(reference) {
        Some(key) => Ok(key),
        None if reference.contains("://") => {
            Err(invalid(format!("{reference} is not an issue's URL")))
        }
        None if reference.is_empty() => Err(invalid(
            "name an issue: its key (42, #42, ENG-42) or its URL",
        )),
        None => Ok(reference.to_owned()),
    }
}

fn links_of(state: &State, chat_id: ChatId) -> Vec<ChatIssueLink> {
    state
        .issues
        .links
        .iter()
        .filter(|(chat, _)| *chat == chat_id)
        .map(|(_, link)| link.clone())
        .collect()
}

/// The repository a scope names: a project's logins are the account's.
const fn repository_in(scope: SettingsScope) -> Option<RepositoryId> {
    match scope {
        SettingsScope::Global | SettingsScope::Project(_) => None,
        SettingsScope::Repository(id) => Some(id),
    }
}

impl MemoryDaemon {
    /// The board `repository_id`'s issues are on, seeded the first time it is read.
    fn with_board<T>(
        &self,
        repository_id: RepositoryId,
        f: impl FnOnce(&mut Board, &Repository) -> Fallible<T>,
    ) -> Fallible<T> {
        let mut state = self.state();
        let repository = repository(&state, repository_id)?;
        let (tracker, prefix) = resolve(&state, &repository)?;
        let boards = &mut state.issues.boards;
        let at = match boards.iter().position(|b| {
            b.repository == repository_id && b.tracker == tracker && b.prefix == prefix
        }) {
            Some(at) => at,
            None => {
                boards.push(Board::seeded(
                    &repository,
                    tracker,
                    prefix,
                    UnixMillis::now().0,
                ));
                boards.len() - 1
            }
        };
        f(&mut boards[at], &repository)
    }

    /// `issues.list`, most recently changed first.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown repository, `Invalid` with what to do when its tracker cannot
    /// be read.
    pub fn issues_list_now(
        &self,
        repository_id: RepositoryId,
        filter: &IssueFilter,
    ) -> Fallible<IssueList> {
        let mut filter = filter.clone();
        if filter.assignee() == Some("@me") {
            filter.assignee = Some(DEMO_ISSUE_LOGIN.to_owned());
        }
        let mut list = self.with_board(repository_id, |board, _| {
            // The board keeps the newest change last, so the reverse is "updated" order.
            let mut found: Vec<&Issue> = board
                .issues
                .iter()
                .rev()
                .filter(|i| filter.admits(&i.summary))
                .collect();
            match filter.sort {
                IssueSort::Updated => {}
                IssueSort::Created => {
                    found.sort_by(|a, b| b.summary.created_at.cmp(&a.summary.created_at))
                }
                IssueSort::Priority => found.sort_by_key(|i| {
                    i.summary
                        .priority
                        .as_ref()
                        .map_or(IssuePriorityRank::None, |p| p.rank)
                }),
            }
            Ok(IssueList {
                tracker: board.tracker,
                issues: found
                    .into_iter()
                    .take(filter.capped_limit())
                    .map(|i| i.summary.clone())
                    .collect(),
            })
        })?;
        if let Some(wanted) = filter.has_thread {
            // As the daemon does: narrow the page the tracker returned.
            let keys: Vec<String> = list.issues.iter().map(|i| i.key.clone()).collect();
            let linked = self.issues_linked_work_now(repository_id, &keys)?;
            list.issues.retain(|issue| {
                linked
                    .iter()
                    .any(|work| work.key == issue.key && !work.entries.is_empty())
                    == wanted
            });
        }
        self.state().issues.lists += 1;
        Ok(list)
    }

    /// `issues.linkedWork`: the demo's threads linked to each of `keys`, oldest link first. A
    /// demo thread is never mid-turn, so every one reads idle.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown repository, `Invalid` for more than 100 keys.
    pub fn issues_linked_work_now(
        &self,
        repository_id: RepositoryId,
        keys: &[String],
    ) -> Fallible<Vec<LinkedWork>> {
        if keys.len() > LINKED_WORK_KEYS_MAX {
            return Err(ClientFailure::new(
                FailureKind::Invalid,
                format!("ask for at most {LINKED_WORK_KEYS_MAX} issues at a time"),
            ));
        }
        let state = self.state();
        repository(&state, repository_id)?;
        let mut found: Vec<LinkedWork> = Vec::new();
        for key in keys {
            if found.iter().any(|work| &work.key == key) {
                continue;
            }
            let plans = state
                .issues
                .plan_links
                .iter()
                .filter(|(_, link)| link.repository_id == repository_id && &link.key == key)
                .filter_map(|(plan_id, link)| {
                    let plan = state.plans.iter().find(|p| p.id == *plan_id)?;
                    let tasks = || state.tasks.iter().filter(|t| t.plan_id == plan.id);
                    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
                    Some(LinkedWorkEntry::Plan {
                        plan_id: plan.id,
                        title: plan.title.clone(),
                        status: plan.status,
                        completed_tasks: count(tasks().filter(|t| t.status.is_resolved()).count()),
                        total_tasks: count(tasks().count()),
                        linked_at: Some(link.linked_at),
                    })
                });
            let threads = state
                .issues
                .links
                .iter()
                .filter(|(_, link)| link.repository_id == repository_id && &link.key == key)
                .filter_map(|(chat_id, link)| {
                    let chat = state.chat.chats().iter().find(|c| c.id == *chat_id)?;
                    Some(LinkedWorkEntry::Thread {
                        chat_id: chat.id,
                        title: chat.title.clone(),
                        state: ot_client::domain::ChatState::Idle,
                        pull_request: chat.pull_requests.first().map(|pr| {
                            LinkedThreadPullRequest {
                                url: pr.url.clone(),
                                state: if pr.merged_at.is_some() {
                                    LinkedThreadPullRequestState::Merged
                                } else {
                                    LinkedThreadPullRequestState::Open
                                },
                                opened_at: None,
                            }
                        }),
                        linked_at: Some(link.linked_at),
                    })
                });
            let entries = plans.chain(threads).collect();
            found.push(LinkedWork {
                key: key.clone(),
                entries,
            });
        }
        Ok(found)
    }

    /// `issues.get`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_list_now`], or `NotFound` for an unknown key.
    pub fn issues_get_now(&self, repository_id: RepositoryId, key: &str) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| board.find(key).map(|i| i.clone()))
    }

    /// `chat.linkIssue`: read the issue from the tracker of the repository behind the chat's
    /// first target, and link it (again: its title and URL are refreshed).
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown chat or issue, `Invalid` for a chat with no target or a URL that
    /// names no issue.
    pub fn chat_link_issue_now(
        &self,
        chat_id: ChatId,
        reference: &str,
    ) -> Fallible<Vec<ChatIssueLink>> {
        let key = reference_key(reference)?;
        let repository_id = {
            let state = self.state();
            let chat = state
                .chat
                .chats()
                .iter()
                .find(|c| c.id == chat_id)
                .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "chat not found"))?;
            let first = chat.targets.first().ok_or_else(|| {
                invalid(
                    "this chat has no working folder, so it has no repository to read issues \
                     from; pick a folder first",
                )
            })?;
            state
                .chat
                .checkouts()
                .iter()
                .chain(&state.checkouts)
                .find(|c| c.id == *first)
                .map(|c| c.repository_id)
                .ok_or_else(|| invalid(format!("the chat's checkout {first} is gone")))?
        };
        let issue = self.issues_get_now(repository_id, &key)?;
        let summary = issue.summary;
        let mut state = self.state();
        let links = &mut state.issues.links;
        match links.iter_mut().find(|(chat, link)| {
            *chat == chat_id && link.repository_id == repository_id && link.key == summary.key
        }) {
            Some((_, link)) => {
                link.display_key = summary.display_key();
                link.title.clone_from(&summary.title);
                link.url.clone_from(&summary.url);
            }
            None => links.push((
                chat_id,
                ChatIssueLink {
                    repository_id,
                    display_key: summary.display_key(),
                    key: summary.key,
                    title: summary.title,
                    url: summary.url,
                    tracker: summary.tracker,
                    linked_at: UnixMillis::now(),
                    sent: false,
                },
            )),
        }
        state.chat.touch(chat_id);
        Ok(links_of(&state, chat_id))
    }

    /// The repository a plan's issues are read from, as `plan.runTarget` picks it: the plan's
    /// own, else its project's only one.
    fn plan_repository(&self, plan_id: PlanId) -> Fallible<RepositoryId> {
        let state = self.state();
        let plan = state
            .plans
            .iter()
            .find(|p| p.id == plan_id)
            .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, "plan not found"))?;
        if let Some(repository) = plan.repository_id.as_deref().and_then(|r| r.parse().ok()) {
            return Ok(repository);
        }
        let mut candidates = state
            .links
            .iter()
            .filter(|(project, _)| Some(*project) == plan.project_id)
            .map(|(_, repository)| *repository);
        match (candidates.next(), candidates.next()) {
            (Some(only), None) => Ok(only),
            (None, _) => Err(invalid(
                "this plan has no repository, so it has no tracker to read issues from; give it \
                 a repository first",
            )),
            (Some(_), Some(_)) => Err(invalid(
                "this plan's project has several repositories; give the plan one first",
            )),
        }
    }

    /// `plan.linkIssue`: read the issue from the tracker of the plan's repository and link it
    /// (again: its title and URL are refreshed).
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown plan or issue, `Invalid` for a plan with no repository or a URL
    /// that names no issue.
    pub fn plan_link_issue_now(
        &self,
        plan_id: PlanId,
        reference: &str,
    ) -> Fallible<Vec<PlanIssueLink>> {
        let key = reference_key(reference)?;
        let repository_id = self.plan_repository(plan_id)?;
        let summary = self.issues_get_now(repository_id, &key)?.summary;
        let mut state = self.state();
        let links = &mut state.issues.plan_links;
        match links.iter_mut().find(|(plan, link)| {
            *plan == plan_id && link.repository_id == repository_id && link.key == summary.key
        }) {
            Some((_, link)) => {
                link.display_key = summary.display_key();
                link.title.clone_from(&summary.title);
                link.url.clone_from(&summary.url);
            }
            None => links.push((
                plan_id,
                PlanIssueLink {
                    repository_id,
                    display_key: summary.display_key(),
                    key: summary.key,
                    title: summary.title,
                    url: summary.url,
                    tracker: summary.tracker,
                    linked_at: UnixMillis::now(),
                },
            )),
        }
        Ok(plan_links_of(&state, plan_id))
    }

    /// `plan.unlinkIssue` (a no-op when it is not linked).
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown plan.
    pub fn plan_unlink_issue_now(
        &self,
        plan_id: PlanId,
        repository_id: RepositoryId,
        key: &str,
    ) -> Fallible<Vec<PlanIssueLink>> {
        let mut state = self.state();
        if !state.plans.iter().any(|p| p.id == plan_id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "plan not found"));
        }
        state.issues.plan_links.retain(|(plan, link)| {
            !(*plan == plan_id && link.repository_id == repository_id && link.key == key)
        });
        Ok(plan_links_of(&state, plan_id))
    }

    /// `plan.issueLinks`.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown plan.
    pub fn plan_issue_links_now(&self, plan_id: PlanId) -> Fallible<Vec<PlanIssueLink>> {
        let state = self.state();
        if !state.plans.iter().any(|p| p.id == plan_id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "plan not found"));
        }
        Ok(plan_links_of(&state, plan_id))
    }

    /// `chat.unlinkIssue` (a no-op when it is not linked).
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown chat.
    pub fn chat_unlink_issue_now(
        &self,
        chat_id: ChatId,
        repository_id: RepositoryId,
        key: &str,
    ) -> Fallible<Vec<ChatIssueLink>> {
        let mut state = self.state();
        if !state.chat.chats().iter().any(|c| c.id == chat_id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "chat not found"));
        }
        state.issues.links.retain(|(chat, link)| {
            !(*chat == chat_id && link.repository_id == repository_id && link.key == key)
        });
        state.chat.touch(chat_id);
        Ok(links_of(&state, chat_id))
    }

    /// `chat.issueLinks`.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown chat.
    pub fn chat_issue_links_now(&self, chat_id: ChatId) -> Fallible<Vec<ChatIssueLink>> {
        let state = self.state();
        if !state.chat.chats().iter().any(|c| c.id == chat_id) {
            return Err(ClientFailure::new(FailureKind::NotFound, "chat not found"));
        }
        Ok(links_of(&state, chat_id))
    }

    /// The demo's turn carried a chat's linked issues to the agent: mark them sent.
    pub fn mark_chat_issue_links_sent(&self, chat_id: ChatId) {
        let mut state = self.state();
        for (_, link) in state.issues.links.iter_mut().filter(|(c, _)| *c == chat_id) {
            link.sent = true;
        }
        state.chat.touch(chat_id);
    }

    /// `issues.comment`, as the signed-in account.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for an empty body.
    pub fn issues_comment_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        body: &str,
    ) -> Fallible<IssueComment> {
        let body = body.trim();
        if body.is_empty() {
            return Err(invalid("a comment needs some text"));
        }
        self.with_board(repository_id, |board, _| {
            let now = UnixMillis::now().0;
            let board_permissions = board.permissions();
            let issue = board.find(key)?;
            let comment = IssueComment {
                id: format!("c{}", issue.comments.len() + 1),
                url: None,
                author: Some(DEMO_ISSUE_LOGIN.to_owned()),
                body: body.to_owned(),
                created_at: Some(UnixMillis(now).to_iso()),
                minimized: None,
                permissions: board_permissions,
            };
            issue.comments.push(comment.clone());
            let key = issue.summary.key.clone();
            board.touch(&key, now);
            Ok(comment)
        })
    }

    /// `issues.update`: change the title and/or the body.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for nothing to change or a blank title.
    pub fn issues_update_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        title: Option<&str>,
        body: Option<&str>,
    ) -> Fallible<Issue> {
        if title.is_none() && body.is_none() {
            return Err(invalid("name a title or a body to change"));
        }
        if title.is_some_and(|t| t.trim().is_empty()) {
            return Err(invalid("an issue needs a title"));
        }
        self.with_board(repository_id, |board, _| {
            let now = UnixMillis::now().0;
            let issue = board.find(key)?;
            if let Some(title) = title {
                title.trim().clone_into(&mut issue.summary.title);
            }
            if let Some(body) = body {
                body.clone_into(&mut issue.body);
            }
            let key = issue.summary.key.clone();
            board.touch(&key, now);
            board.find(&key).map(|i| i.clone())
        })
    }

    /// `issues.updateComment`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], `NotFound` for an unknown comment, `Invalid` for an empty
    /// body.
    pub fn issues_update_comment_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
        body: &str,
    ) -> Fallible<IssueComment> {
        if body.trim().is_empty() {
            return Err(invalid("a comment needs some text"));
        }
        self.with_board(repository_id, |board, _| {
            let comment = comment_mut(board.find(key)?, comment_id)?;
            body.clone_into(&mut comment.body);
            Ok(comment.clone())
        })
    }

    /// `issues.deleteComment`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `NotFound` for an unknown comment.
    pub fn issues_delete_comment_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
    ) -> Fallible<()> {
        self.with_board(repository_id, |board, _| {
            let issue = board.find(key)?;
            let before = issue.comments.len();
            issue.comments.retain(|c| c.id != comment_id);
            if issue.comments.len() == before {
                return Err(ClientFailure::new(
                    FailureKind::NotFound,
                    format!("comment {comment_id}"),
                ));
            }
            Ok(())
        })
    }

    /// `issues.hideComment` (a `reason`) and `issues.unhideComment` (`None`).
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `NotFound` for an unknown comment.
    pub fn issues_hide_comment_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        comment_id: &str,
        reason: Option<HideReason>,
    ) -> Fallible<IssueComment> {
        self.with_board(repository_id, |board, _| {
            let comment = comment_mut(board.find(key)?, comment_id)?;
            comment.minimized = reason;
            Ok(comment.clone())
        })
    }

    /// `issues.pin` and `issues.unpin`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`].
    pub fn issues_pin_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        pinned: bool,
    ) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| {
            let issue = board.find(key)?;
            issue.pinned = pinned;
            Ok(issue.clone())
        })
    }

    /// `issues.delete`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`].
    pub fn issues_delete_now(&self, repository_id: RepositoryId, key: &str) -> Fallible<()> {
        self.with_board(repository_id, |board, _| {
            let key = board.find(key)?.summary.key.clone();
            board.issues.retain(|i| i.summary.key != key);
            Ok(())
        })
    }

    /// `issues.transitions`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`].
    pub fn issues_transitions_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
    ) -> Fallible<Vec<IssueTransition>> {
        self.with_board(repository_id, |board, _| {
            let tracker = board.tracker;
            let issue = board.find(key)?;
            Ok(transitions_from(tracker, &issue.summary.state))
        })
    }

    /// `issues.transition`. A close on a tracker with close reasons may carry one, and a duplicate
    /// names the original (a number, `#number` or key).
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for a move that is not on offer, a reason the
    /// tracker does not take, a duplicate with no original or one that names the issue itself.
    pub fn issues_transition_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        transition: &str,
        reason: Option<IssueStateReason>,
        duplicate_of: Option<&str>,
    ) -> Fallible<IssueSummary> {
        self.with_board(repository_id, |board, _| {
            let tracker = board.tracker;
            let reasons = board.capabilities().close_reasons;
            let issue = board.find(key)?;
            let Some(mut to) = transitions_from(tracker, &issue.summary.state)
                .into_iter()
                .find(|t| t.id == transition)
                .map(|t| t.to)
            else {
                return Err(invalid(format!(
                    "{transition:?} is not a move issue {} can make now",
                    issue.summary.key
                )));
            };
            if reason.is_some() || duplicate_of.is_some() {
                if !reasons {
                    return Err(invalid(format!("{tracker} does not support close reasons")));
                }
                if transition != "close" {
                    return Err(invalid("only a close takes a reason"));
                }
                if duplicate_of.is_some() && reason != Some(IssueStateReason::Duplicate) {
                    return Err(invalid("a duplicate-of issue needs the duplicate reason"));
                }
                if let Some(original) = duplicate_of {
                    let original = original.trim().trim_start_matches('#');
                    if original.is_empty() || !original.bytes().all(|b| b.is_ascii_digit()) {
                        return Err(invalid(format!("{original:?} is not an issue number")));
                    }
                    if original == issue.summary.key {
                        return Err(invalid("an issue cannot duplicate itself"));
                    }
                }
                to.reason = reason;
            }
            issue.summary.state = to;
            let key = issue.summary.key.clone();
            board
                .touch(&key, UnixMillis::now().0)
                .ok_or_else(|| ClientFailure::new(FailureKind::NotFound, format!("issue {key}")))
        })
    }

    /// `issues.labels`.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown repository, `Invalid` when the tracker has no label picker.
    pub fn issues_labels_now(&self, repository_id: RepositoryId) -> Fallible<Vec<IssueLabel>> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().set_labels {
                return Err(invalid(format!(
                    "{} does not support labels",
                    board.tracker
                )));
            }
            Ok(DEMO_LABELS
                .iter()
                .map(|(name, ..)| demo_label(name))
                .collect())
        })
    }

    /// `issues.assignableUsers`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_labels_now`].
    pub fn issues_assignable_users_now(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<IssueUser>> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().set_assignees {
                return Err(invalid(format!(
                    "{} does not support assigning issues",
                    board.tracker
                )));
            }
            Ok(DEMO_USERS
                .iter()
                .map(|(login, _)| demo_user(login))
                .collect())
        })
    }

    /// `issues.milestones`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_labels_now`].
    pub fn issues_milestones_now(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<IssueMilestone>> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().milestones {
                return Err(invalid(format!(
                    "{} does not support milestones",
                    board.tracker
                )));
            }
            Ok(demo_milestones())
        })
    }

    /// `issues.types`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_labels_now`].
    pub fn issues_types_now(&self, repository_id: RepositoryId) -> Fallible<Vec<IssueType>> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().issue_types {
                return Err(invalid(format!(
                    "{} does not support issue types",
                    board.tracker
                )));
            }
            Ok(demo_types())
        })
    }

    /// `issues.setAssignees`: the whole set, by login (`@me` is the demo's signed-in login).
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for an unknown person, or more than one on a
    /// tracker that takes one.
    pub fn issues_set_assignees_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        assignees: &[String],
    ) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| {
            let caps = board.capabilities();
            if !caps.set_assignees {
                return Err(invalid(format!(
                    "{} does not support assigning issues",
                    board.tracker
                )));
            }
            let mut users: Vec<IssueUser> = Vec::new();
            for id in assignees {
                let id = id.trim();
                let login = if id == "@me" { DEMO_ISSUE_LOGIN } else { id };
                if !DEMO_USERS.iter().any(|(known, _)| *known == login) {
                    return Err(invalid(format!("{id:?} cannot be assigned here")));
                }
                if !users.iter().any(|u| u.id == login) {
                    users.push(demo_user(login));
                }
            }
            if users.len() > 1 && !caps.multiple_assignees {
                return Err(invalid(format!(
                    "{} takes one assignee at most",
                    board.tracker
                )));
            }
            let now = UnixMillis::now().0;
            let issue = board.find(key)?;
            issue.summary.assignees = users;
            let key = issue.summary.key.clone();
            board.touch(&key, now);
            board.find(&key).map(|i| i.clone())
        })
    }

    /// `issues.setLabels`: the whole set, by name.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for a label the tracker does not have.
    pub fn issues_set_labels_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        labels: &[String],
    ) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().set_labels {
                return Err(invalid(format!(
                    "{} does not support labels",
                    board.tracker
                )));
            }
            let mut set: Vec<IssueLabel> = Vec::new();
            for name in labels {
                let name = name.trim();
                let Some((known, ..)) = DEMO_LABELS
                    .iter()
                    .find(|(known, ..)| known.eq_ignore_ascii_case(name))
                else {
                    return Err(invalid(format!("there is no label {name:?}")));
                };
                if !set.iter().any(|l| l.name == *known) {
                    set.push(demo_label(known));
                }
            }
            let now = UnixMillis::now().0;
            let issue = board.find(key)?;
            issue.summary.labels = set;
            let key = issue.summary.key.clone();
            board.touch(&key, now);
            board.find(&key).map(|i| i.clone())
        })
    }

    /// `issues.setType`; `None` clears it.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for an unknown type.
    pub fn issues_set_type_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        type_id: Option<&str>,
    ) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().issue_types {
                return Err(invalid(format!(
                    "{} does not support issue types",
                    board.tracker
                )));
            }
            let chosen = match type_id {
                Some(id) => Some(
                    demo_types()
                        .into_iter()
                        .find(|t| t.id == id)
                        .ok_or_else(|| invalid(format!("there is no issue type {id:?}")))?,
                ),
                None => None,
            };
            let issue = board.find(key)?;
            issue.issue_type = chosen;
            Ok(issue.clone())
        })
    }

    /// `issues.setMilestone`; `None` clears it.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for an unknown milestone.
    pub fn issues_set_milestone_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        milestone_id: Option<&str>,
    ) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().milestones {
                return Err(invalid(format!(
                    "{} does not support milestones",
                    board.tracker
                )));
            }
            let chosen = match milestone_id {
                Some(id) => Some(
                    demo_milestones()
                        .into_iter()
                        .find(|m| m.id == id)
                        .ok_or_else(|| invalid(format!("there is no milestone {id:?}")))?,
                ),
                None => None,
            };
            let issue = board.find(key)?;
            issue.milestone = chosen;
            Ok(issue.clone())
        })
    }

    /// `issues.priorities`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_labels_now`].
    pub fn issues_priorities_now(
        &self,
        repository_id: RepositoryId,
    ) -> Fallible<Vec<IssuePriority>> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().priority {
                return Err(invalid(format!(
                    "{} does not support priorities",
                    board.tracker
                )));
            }
            Ok(demo_priorities())
        })
    }

    /// `issues.setPriority`; `None` clears it.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`], or `Invalid` for an unknown priority.
    pub fn issues_set_priority_now(
        &self,
        repository_id: RepositoryId,
        key: &str,
        priority_id: Option<&str>,
    ) -> Fallible<Issue> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().set_priority {
                return Err(invalid(format!(
                    "{} does not support setting priorities",
                    board.tracker
                )));
            }
            let chosen = match priority_id {
                Some(id) => Some(
                    demo_priorities()
                        .into_iter()
                        .find(|p| p.id == id)
                        .ok_or_else(|| invalid(format!("there is no priority {id:?}")))?,
                ),
                None => None,
            };
            let now = UnixMillis::now();
            let issue = board.find(key)?;
            let name = chosen.as_ref().map_or("No priority", |p| p.name.as_str());
            issue.activity.push(IssueActivity {
                actor: Some(DEMO_ISSUE_LOGIN.to_owned()),
                at: Some(now.to_iso()),
                change: IssueChange::Other {
                    text: format!("set the priority to {name}"),
                },
            });
            issue.summary.priority = chosen;
            let key = issue.summary.key.clone();
            board.touch(&key, now.0);
            board.find(&key).map(|i| i.clone())
        })
    }

    /// `issues.counts`: Linear counts only Open and Assigned (the demo answers exactly); the
    /// forges and Jira count every tab.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_get_now`].
    pub fn issues_counts_now(&self, repository_id: RepositoryId) -> Fallible<IssueCounts> {
        self.with_board(repository_id, |board, _| {
            if !board.capabilities().counts {
                return Ok(IssueCounts::default());
            }
            let count = |keep: &dyn Fn(&Issue) -> bool| {
                Some(IssueCount::exact(
                    board.issues.iter().filter(|i| keep(i)).count() as u64,
                ))
            };
            let open = |i: &Issue| IssueStateFilter::Open.admits(i.summary.state.category);
            let mut counts = IssueCounts {
                open: count(&open),
                assigned: count(&|i| {
                    open(i)
                        && i.summary
                            .assignees
                            .iter()
                            .any(|u| u.login == DEMO_ISSUE_LOGIN)
                }),
                closed: count(&|i| !open(i)),
                all: count(&|_| true),
            };
            if board.tracker == IssueTrackerKind::Linear {
                counts.closed = None;
                counts.all = None;
            }
            Ok(counts)
        })
    }

    /// `issues.create`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_list_now`], or `Invalid` for an empty title.
    pub fn issues_create_now(
        &self,
        repository_id: RepositoryId,
        new: NewIssue,
    ) -> Fallible<IssueSummary> {
        let title = new.title.trim().to_owned();
        if title.is_empty() {
            return Err(invalid("an issue needs a title"));
        }
        self.with_board(repository_id, |board, repository| {
            let key = board.key(board.next);
            board.next += 1;
            let at = UnixMillis::now().to_iso();
            let summary = IssueSummary {
                tracker: board.tracker,
                key: key.clone(),
                title,
                state: state_for(board.tracker, IssueStateCategory::Open),
                assignees: new.assignees.into_iter().map(IssueUser::named).collect(),
                labels: new
                    .labels
                    .into_iter()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .map(IssueLabel::named)
                    .collect(),
                url: board.url(repository, &key),
                updated_at: Some(at.clone()),
                created_at: Some(at),
                opened_by: Some(IssueUser::named(DEMO_ISSUE_LOGIN)),
                priority: None,
                project: None,
                cycle: None,
                estimate: None,
                parent: None,
            };
            board.issues.push(Issue {
                summary: summary.clone(),
                body: new.body,
                author: Some(DEMO_ISSUE_LOGIN.to_owned()),
                comments: Vec::new(),
                pinned: false,
                issue_type: None,
                milestone: None,
                permissions: board.permissions(),
                capabilities: board.capabilities(),
                reporter: None,
                branch_name: None,
                linked_pull_requests: Vec::new(),
                activity: Vec::new(),
            });
            Ok(summary)
        })
    }

    /// `issues.status`: the settings resolved for a scope, and at a repository's scope the
    /// tracker its issues come from or why they cannot be read.
    ///
    /// # Errors
    ///
    /// `NotFound` for an unknown project or repository.
    pub fn issues_status_now(&self, scope: SettingsScope) -> Fallible<IssuesStatus> {
        let state = self.state();
        super::source_control::check_scope(&state, scope)?;
        let repository_id = repository_in(scope);
        let resolved = |key: SettingKey| {
            let (value, source) = super::source_control::resolved_at(&state, key, scope);
            Resolved {
                value: value.as_str().map(str::to_owned),
                source,
            }
        };
        let tracker = resolved(SettingKey::IssuesTracker);
        let jira_site = resolved(SettingKey::IssuesJiraSite);
        let site = jira_site.value.as_deref().and_then(jira_site_host);
        let (mut resolved_kind, mut reason) = (None, None);
        if let Some(id) = repository_id {
            let repository = repository(&state, id)?;
            match resolve(&state, &repository) {
                Ok((kind, _)) => resolved_kind = Some(kind),
                Err(failure) => {
                    resolved_kind = kind_of(&state, &repository).ok();
                    reason = Some(failure.message);
                }
            }
        }
        Ok(IssuesStatus {
            scope,
            tracker: Resolved {
                value: tracker.value.as_deref().and_then(|t| t.parse().ok()),
                source: tracker.source,
            },
            resolved_kind,
            reason,
            linear_team: resolved(SettingKey::IssuesLinearTeam),
            linear_credential: state.issues.exact_status(
                IssueTrackerKind::Linear,
                "",
                repository_id,
            ),
            jira_site,
            jira_project: resolved(SettingKey::IssuesJiraProject),
            jira_credential: site.map(|site| {
                state
                    .issues
                    .exact_status(IssueTrackerKind::Jira, &site, repository_id)
            }),
        })
    }

    /// `issues.setCredential`: the secret is dropped once a hint is made of it.
    ///
    /// # Errors
    ///
    /// `Invalid` for a forge's tracker, an empty secret, a Jira login without a site or email;
    /// `NotFound` for an unknown repository.
    pub fn issues_set_credential_now(
        &self,
        update: IssueCredentialUpdate,
    ) -> Fallible<IssueCredentialStatus> {
        let mut state = self.state();
        let IssueCredentialUpdate {
            kind,
            site,
            repository_id,
            username,
            secret,
        } = update;
        let site = credential_site(kind, site.as_deref())?;
        check_repository(&state, repository_id)?;
        let secret = secret.trim();
        if secret.is_empty() {
            return Err(invalid(format!(
                "a {} login needs an API token",
                kind.display_name()
            )));
        }
        let username = username.unwrap_or_default().trim().to_owned();
        if kind == IssueTrackerKind::Jira && username.is_empty() {
            return Err(invalid(
                "a Jira login needs the email its API token belongs to",
            ));
        }
        let logins = &mut state.issues.logins;
        logins.retain(|l| !(l.kind == kind && l.site == site && l.repository == repository_id));
        logins.push(Login {
            kind,
            site: site.clone(),
            repository: repository_id,
            username,
            hint: credential_hint(secret),
        });
        Ok(state.issues.exact_status(kind, &site, repository_id))
    }

    /// `issues.clearCredential`.
    ///
    /// # Errors
    ///
    /// As [`Self::issues_set_credential_now`] for the kind and site.
    pub fn issues_clear_credential_now(
        &self,
        kind: IssueTrackerKind,
        site: Option<&str>,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<IssueCredentialStatus> {
        let mut state = self.state();
        let site = credential_site(kind, site)?;
        check_repository(&state, repository_id)?;
        state
            .issues
            .logins
            .retain(|l| !(l.kind == kind && l.site == site && l.repository == repository_id));
        Ok(state.issues.exact_status(kind, &site, repository_id))
    }

    /// `issues.linearTeams`.
    ///
    /// # Errors
    ///
    /// `Invalid` while no API key is saved for the scope or the account.
    pub fn issues_linear_teams_now(
        &self,
        repository_id: Option<RepositoryId>,
    ) -> Fallible<Vec<LinearTeam>> {
        let state = self.state();
        check_repository(&state, repository_id)?;
        if state
            .issues
            .login_for(IssueTrackerKind::Linear, "", repository_id)
            .is_none()
        {
            return Err(invalid(
                "Linear is not connected: add an API key in Issues settings",
            ));
        }
        Ok([
            ("t-des", "DES", "Design"),
            ("t-eng", "ENG", "Engineering"),
            ("t-ops", "OPS", "Operations"),
        ]
        .into_iter()
        .map(|(id, key, name)| LinearTeam {
            id: id.to_owned(),
            key: key.to_owned(),
            name: name.to_owned(),
        })
        .collect())
    }

    /// `issues.jiraProjects`.
    ///
    /// # Errors
    ///
    /// `Invalid` while no site is set, or no login is saved for it.
    pub fn issues_jira_projects_now(&self, scope: SettingsScope) -> Fallible<Vec<JiraProject>> {
        let state = self.state();
        super::source_control::check_scope(&state, scope)?;
        let repository_id = repository_in(scope);
        let (site, _) =
            super::source_control::resolved_at(&state, SettingKey::IssuesJiraSite, scope);
        let Some(site) = site.as_str().and_then(jira_site_host) else {
            return Err(invalid("Set the Jira site in Issues settings first"));
        };
        if state
            .issues
            .login_for(IssueTrackerKind::Jira, &site, repository_id)
            .is_none()
        {
            return Err(invalid(
                "Jira is not connected: add your email and API token in Issues settings",
            ));
        }
        Ok(
            [("10001", "OPS", "Operations"), ("10002", "WEB", "Website")]
                .into_iter()
                .map(|(id, key, name)| JiraProject {
                    id: id.to_owned(),
                    key: key.to_owned(),
                    name: name.to_owned(),
                })
                .collect(),
        )
    }

    /// How many `issues.list` calls the demo daemon has answered.
    #[must_use]
    pub fn issue_lists(&self) -> usize {
        self.state().issues.lists
    }
}

/// The site a login is filed under: Jira's normalized site, nothing for Linear.
fn credential_site(kind: IssueTrackerKind, site: Option<&str>) -> Fallible<String> {
    match kind {
        IssueTrackerKind::Linear => Ok(String::new()),
        IssueTrackerKind::Jira => site
            .and_then(jira_site_host)
            .ok_or_else(|| invalid("a Jira login needs its site (acme.atlassian.net)")),
        other => Err(invalid(format!(
            "{} does not take a saved login: it signs in through its CLI",
            other.display_name()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn daemon() -> (MemoryDaemon, RepositoryId) {
        let daemon = MemoryDaemon::empty();
        let id = daemon.add_repository("apex", Some("git@github.com:OpenThrottle/apex.git"));
        (daemon, id)
    }

    #[test]
    fn a_github_repository_lists_seeded_issues_newest_first() -> Result<(), ClientFailure> {
        let (daemon, id) = daemon();
        let list = daemon.issues_list_now(id, &IssueFilter::default())?;
        assert_eq!(list.tracker, IssueTrackerKind::GitHub);
        assert_eq!(list.issues.len(), 4, "open and started only");
        assert_eq!(
            list.issues[0].title,
            "Crash when opening a repository with no remote"
        );
        assert_eq!(list.issues[0].key, "106");
        let mine = IssueFilter {
            assignee: Some("@me".to_owned()),
            state: ot_client::domain::IssueStateFilter::All,
            ..IssueFilter::default()
        };
        assert_eq!(daemon.issues_list_now(id, &mine)?.issues.len(), 2);
        Ok(())
    }

    #[test]
    fn transitions_comments_and_new_issues_change_the_board() -> Result<(), ClientFailure> {
        let (daemon, id) = daemon();
        let moves = daemon.issues_transitions_now(id, "#106")?;
        assert_eq!(moves, vec![IssueTransition::close()]);
        let closed = daemon.issues_transition_now(id, "106", "close", None, None)?;
        assert_eq!(closed.state, IssueState::closed());
        assert!(
            daemon
                .issues_transition_now(id, "106", "close", None, None)
                .is_err()
        );
        assert!(daemon.issues_comment_now(id, "106", "  ").is_err());
        daemon.issues_comment_now(id, "106", "Fixed")?;
        assert_eq!(daemon.issues_get_now(id, "106")?.comments.len(), 3);
        let filed = daemon.issues_create_now(
            id,
            NewIssue {
                title: "New one".to_owned(),
                ..NewIssue::default()
            },
        )?;
        assert_eq!(filed.key, "107");
        let list = daemon.issues_list_now(id, &IssueFilter::default())?;
        assert_eq!(list.issues[0].key, "107");
        Ok(())
    }

    #[test]
    fn linear_needs_a_team_and_a_key() -> Result<(), ClientFailure> {
        let (daemon, id) = daemon();
        let scope = SettingsScope::Repository(id);
        daemon.set_setting_now(scope, SettingKey::IssuesTracker, &json!("linear"))?;
        let why = daemon
            .issues_list_now(id, &IssueFilter::default())
            .err()
            .map(|f| f.message);
        assert_eq!(
            why.as_deref(),
            Some("Choose the Linear team for apex in Issues settings")
        );
        daemon.set_setting_now(scope, SettingKey::IssuesLinearTeam, &json!("ENG"))?;
        let status = daemon.issues_status_now(SettingsScope::Repository(id))?;
        assert_eq!(status.resolved_kind, Some(IssueTrackerKind::Linear));
        assert!(
            status
                .reason
                .is_some_and(|r| r.starts_with("Linear is not connected"))
        );
        assert!(daemon.issues_linear_teams_now(Some(id)).is_err());
        let saved = daemon.issues_set_credential_now(IssueCredentialUpdate {
            kind: IssueTrackerKind::Linear,
            site: None,
            repository_id: None,
            username: None,
            secret: "lin_api_0123456789abcdef".to_owned(),
        })?;
        assert_eq!(saved.hint.as_deref(), Some("lin_…cdef"));
        assert_eq!(daemon.issues_linear_teams_now(Some(id))?.len(), 3);
        let list = daemon.issues_list_now(id, &IssueFilter::default())?;
        assert_eq!(list.tracker, IssueTrackerKind::Linear);
        assert!(list.issues.iter().all(|i| i.key.starts_with("ENG-")));
        Ok(())
    }
}
