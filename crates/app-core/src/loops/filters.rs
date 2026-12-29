//! The Loops list's sidebar: how many stacks are in each state, and the filters that narrow the
//! list by state, by project or repository, and by text. A stack must pass all of them.

use ot_client::domain::{ProjectId, RepositoryId};

use super::stacks::Built;
use super::{LoopsModel, id};
use crate::catalog::Catalog;
use crate::common::Tone;
use crate::composer::ChoiceView;

/// A state the list can be narrowed to. They overlap: a stack with a failed plan is under
/// `Failed` and usually under `NeedsYou` too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackFilterState {
    NeedsYou,
    Running,
    NotStarted,
    /// A plan of it failed.
    Failed,
    /// Every plan settled, and nobody stopped it.
    Done,
}

impl StackFilterState {
    const ALL: [Self; 5] = [
        Self::Running,
        Self::NeedsYou,
        Self::Failed,
        Self::NotStarted,
        Self::Done,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Running => "Running",
            Self::NotStarted => "Not started",
            Self::Failed => "Failed",
            Self::Done => "Done",
        }
    }

    const fn tone(self) -> Tone {
        match self {
            Self::NeedsYou => Tone::Warning,
            Self::Running => Tone::Active,
            Self::NotStarted => Tone::Neutral,
            Self::Failed => Tone::Danger,
            Self::Done => Tone::Success,
        }
    }
}

/// How many stacks are in a state, whatever the filters hide. Pressing it filters by that state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackStatView {
    pub state: StackFilterState,
    pub label: String,
    pub count: u32,
    pub tone: Tone,
    /// The list is narrowed to it.
    pub selected: bool,
}

/// One group of the project and repository filter.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopsScopeGroupView {
    /// "Projects" or "Repositories"; none for the "all" choice.
    pub heading: Option<String>,
    /// Each one's id is what [`super::LoopsInput::SetFilterScope`] takes.
    pub choices: Vec<ChoiceView>,
}

/// The Loops list's stats and filters.
#[derive(Clone, Debug, PartialEq)]
pub struct LoopsFilterView {
    pub stats: Vec<StackStatView>,
    pub text: String,
    pub scopes: Vec<LoopsScopeGroupView>,
    /// Any filter is on.
    pub active: bool,
    /// Shown when there are stacks but the filters hide them all.
    pub no_match: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scope {
    Project(ProjectId),
    Repository(RepositoryId),
}

impl Scope {
    fn id(self) -> String {
        match self {
            Self::Project(id) => format!("project:{id}"),
            Self::Repository(id) => format!("repository:{id}"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (kind, rest) = text.split_once(':')?;
        match kind {
            "project" => id(rest).map(Self::Project),
            "repository" => id(rest).map(Self::Repository),
            _ => None,
        }
    }
}

/// The filters set.
#[derive(Clone, Debug, Default)]
pub(super) struct StackFilter {
    text: String,
    state: Option<StackFilterState>,
    scope: Option<Scope>,
}

impl StackFilter {
    pub(super) fn set_text(&mut self, text: &str) {
        text.trim().clone_into(&mut self.text);
    }

    pub(super) const fn set_state(&mut self, state: Option<StackFilterState>) {
        self.state = state;
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    pub(super) const fn active(&self) -> bool {
        !self.text.is_empty() || self.state.is_some() || self.scope.is_some()
    }
}

/// The projects and repositories a stack can be filtered by, by name.
#[derive(Debug, Default)]
pub(super) struct Scopes {
    /// Archived ones left out of both; pinned projects first.
    projects: Vec<(ProjectId, String, Vec<RepositoryId>)>,
    repositories: Vec<(RepositoryId, String)>,
}

impl Scopes {
    fn has(&self, scope: Scope) -> bool {
        match scope {
            Scope::Project(id) => self.projects.iter().any(|(p, ..)| *p == id),
            Scope::Repository(id) => self.repositories.iter().any(|(r, _)| *r == id),
        }
    }
}

impl LoopsModel {
    pub(super) fn set_scopes(&mut self, catalog: &Catalog) {
        self.scopes = Scopes {
            projects: catalog
                .projects()
                .iter()
                .map(|p| {
                    (
                        p.project.id,
                        p.project.name.clone(),
                        p.repository_ids.clone(),
                    )
                })
                .collect(),
            repositories: catalog
                .repositories()
                .iter()
                .filter(|r| r.archived_at.is_none())
                .map(|r| (r.id, r.name.clone()))
                .collect(),
        };
        // A project or repository that is gone must not go on hiding stacks.
        self.filter.scope = self.filter.scope.filter(|s| self.scopes.has(*s));
    }

    pub(super) fn set_filter_scope(&mut self, id: &str) {
        self.filter.scope = Scope::parse(id).filter(|s| self.scopes.has(*s));
    }

    /// Whether the filters let a stack show.
    pub(super) fn filter_shows(&self, stack: &Built) -> bool {
        let filter = &self.filter;
        filter.state.is_none_or(|state| stack.is_in(state))
            && filter.scope.is_none_or(|scope| match scope {
                Scope::Repository(id) => stack.repositories.contains(&id),
                Scope::Project(id) => self
                    .scopes
                    .projects
                    .iter()
                    .find(|(p, ..)| *p == id)
                    .is_some_and(|(.., linked)| {
                        linked.iter().any(|r| stack.repositories.contains(r))
                    }),
            })
            && (filter.text.is_empty() || stack.mentions(&filter.text.to_lowercase()))
    }

    pub(super) fn filter_view(&self, built: &[Built]) -> LoopsFilterView {
        let choice = |scope: Scope, name: &str| ChoiceView {
            id: scope.id(),
            label: name.to_owned(),
            selected: self.filter.scope == Some(scope),
        };
        let mut scopes = vec![LoopsScopeGroupView {
            heading: None,
            choices: vec![ChoiceView {
                id: String::new(),
                label: "All projects and repositories".to_owned(),
                selected: self.filter.scope.is_none(),
            }],
        }];
        let projects = self.scopes.projects.iter();
        let repositories = self.scopes.repositories.iter();
        for (heading, choices) in [
            (
                "Projects",
                projects
                    .map(|(id, name, _)| choice(Scope::Project(*id), name))
                    .collect::<Vec<_>>(),
            ),
            (
                "Repositories",
                repositories
                    .map(|(id, name)| choice(Scope::Repository(*id), name))
                    .collect(),
            ),
        ] {
            if !choices.is_empty() {
                scopes.push(LoopsScopeGroupView {
                    heading: Some(heading.to_owned()),
                    choices,
                });
            }
        }
        LoopsFilterView {
            stats: StackFilterState::ALL
                .into_iter()
                .map(|state| StackStatView {
                    state,
                    label: state.label().to_owned(),
                    count: built.iter().filter(|b| b.is_in(state)).count() as u32,
                    tone: state.tone(),
                    selected: self.filter.state == Some(state),
                })
                .collect(),
            text: self.filter.text.clone(),
            scopes,
            active: self.filter.active(),
            no_match: (!built.is_empty() && !built.iter().any(|b| self.filter_shows(b)))
                .then(|| "No stacks match these filters.".to_owned()),
        }
    }
}
