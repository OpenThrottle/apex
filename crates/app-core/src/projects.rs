//! Projects (ADR-25): the list, and a project's detail with its badge, description, linked
//! repositories (link and unlink) and the plans in it. Editing is [`crate::project_editor`].
//!
//! Both read the projects from the app's [`Catalog`]; the detail adds the project's plans, which
//! it loads itself (`plan.page` filtered to the project).

use ot_client::domain::{PlanListItem, ProjectId, Repository, RepositoryId};

use crate::Tab;
use crate::app::Intent;
use crate::badge::{ProjectBadge, badge_of};
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, count_of};
use crate::effect::Effect;
use crate::plans::{PlanRowView, plan_row};
use crate::project_context::{self, ProjectContext, ProjectContextView};
use crate::project_folders::{self, ProjectFolders, ProjectFoldersView, missing_repositories};
use crate::properties::PropertyRowView;
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    ToolbarStepperView, UnderlineTabView,
};
use crate::scoped_chats::{self, ChatScope, ScopedChats, ScopedChatsView};
use crate::stepper::StepperView;
use crate::toasts::{RetryTarget, Toast};

mod list;
mod page;

pub(crate) use list::{PIN_PROJECT_KEYS, list_view, needs_setup_note, ordered_ids};
pub use list::{
    ProjectColumnsView, ProjectCompactRowView, ProjectGroupView, ProjectKeyHintView,
    ProjectOpenWorkView, ProjectRowView, ProjectsGroupBy, ProjectsGroupChoiceView, ProjectsInput,
    ProjectsList, ProjectsSort, ProjectsSortChoiceView, ProjectsTab, ProjectsTabView, ProjectsView,
};
pub use page::{
    ProjectDetailInput, ProjectMissingFolderView, ProjectPlanGroupView, ProjectPlanProgressView,
    ProjectPlanRowView, ProjectSetupStepKind, ProjectSetupStepView, ProjectSetupView, ProjectTab,
};

/// One write to a project's repositories, or to the project itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectWrite {
    Link(RepositoryId),
    Unlink(RepositoryId),
    Delete,
    SetPinned(bool),
    SetArchived(bool),
}

/// What can happen to a project's detail.
// Moved into the update once, never stored: boxing the big variant would buy nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    PlansLoaded {
        project_id: ProjectId,
        items: Vec<PlanListItem>,
    },
    LoadFailed {
        project_id: ProjectId,
        failure: ClientFailure,
    },
    LinkTapped {
        repository_id: RepositoryId,
    },
    UnlinkTapped {
        repository_id: RepositoryId,
    },
    DeleteTapped,
    /// Ask before deleting: the overflow menu's Delete project.
    AskDelete,
    /// Close the delete confirmation without deleting.
    CancelDelete,
    /// Pin the project (`true`) or unpin it.
    PinTapped(bool),
    /// Ask before archiving. `automations`: how many enabled ones keep running, when known.
    AskArchive {
        automations: Option<u32>,
    },
    CancelArchive,
    ArchiveTapped,
    UnarchiveTapped,
    WriteFailed {
        failure: ClientFailure,
    },
    /// A write went through (the app has already put the answer in the catalog).
    Written,
    /// The project's folders (OT plan a2a61f62).
    Folders(project_folders::Event),
    /// Expand or collapse the completed plans.
    ToggleCompleted,
    /// Show the Plans, the Threads or the Context tab.
    SetTab(ProjectTab),
    /// The project's threads (plan 01a24fee). `project_id` drops an answer meant for a project
    /// page that has since closed.
    Threads {
        project_id: ProjectId,
        event: scoped_chats::Event,
    },
    /// The project's context (plan 3ec070a7). `project_id` as for its threads.
    Context {
        project_id: ProjectId,
        event: project_context::Event,
    },
}

/// A repository linked to the project, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRepositoryRowView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    pub archived: bool,
    /// The checkout's folder is gone (OT plan a2a61f62): it is not offered in any picker.
    pub missing: bool,
    /// "Missing" when it is.
    pub missing_label: Option<String>,
    pub can_unlink: bool,
    pub unlink_disabled_reason: Option<String>,
}

/// A repository that could be linked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryChoiceView {
    pub id: String,
    pub name: String,
    pub remote_url: Option<String>,
    /// Every checkout of it is gone from disk (only the automation editor can show one, as the
    /// automation's current selection).
    pub missing: bool,
}

impl RepositoryChoiceView {
    pub(crate) fn of(repository: &Repository) -> Self {
        Self {
            id: repository.id.to_string(),
            name: repository.name.clone(),
            remote_url: repository.remote_url.clone(),
            missing: false,
        }
    }
}

/// A project's detail, ready to draw. Edit it with `Intent::OpenProjectEditor`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDetailView {
    pub project_id: String,
    pub name: String,
    pub badge: ProjectBadge,
    pub description: Option<String>,
    /// By name, archived ones included (a link outlives archiving).
    pub repositories: Vec<ProjectRepositoryRowView>,
    /// What the rail's Repositories section says when none is linked ("None linked yet").
    pub repositories_empty_label: Option<String>,
    /// Active repositories not yet linked: what "Link a repository" offers.
    pub linkable_repositories: Vec<RepositoryChoiceView>,
    /// The project's folders and how to change them (OT plan a2a61f62).
    pub folders: ProjectFoldersView,
    pub can_link: bool,
    pub link_disabled_reason: Option<String>,
    /// The project's plans, newest first (the first page).
    pub plans: Vec<PlanRowView>,
    /// The same plans grouped Running, Needs you, Up next and Completed (a collapsed tail), each
    /// with its progress. Empty in the setup state.
    pub plan_groups: Vec<ProjectPlanGroupView>,
    /// The completed plans are expanded.
    pub completed_expanded: bool,
    /// The Settings block: the settings held on the project itself, and the link to the rest
    /// (`Intent::OpenProjectSettings`). `None` until the project has loaded.
    pub settings: Option<ProjectSettingsView>,
    /// The properties block: created, updated, plans, repositories, folders, badge.
    pub properties: Vec<PropertyRowView>,
    /// Where the project sits in the list's current order; `None` when the list does not show it.
    pub stepper: Option<StepperView>,
    /// The title bar's previous / next: they send `Intent::ProjectDetail`.
    pub toolbar_stepper: Option<ToolbarStepperView>,
    /// The footer's keys.
    pub key_hints: Vec<ProjectKeyHintView>,
    /// The plans' multi-select mode and its Queue bar (set by the app, which holds the selection).
    pub selection: crate::loops::PlanSelectionView,
    /// A project with no linked repository shows this in place of its plans (and no tabs).
    pub setup: Option<ProjectSetupView>,
    /// The tab strip, Plans, Threads and Context, each with its count (`ProjectDetailInput::SetTab`).
    /// Empty in the setup state.
    pub tabs: Vec<UnderlineTabView>,
    /// The tab on show. `plan_groups` draw under Plans, `threads` under Threads.
    pub tab: ProjectTab,
    /// The project's threads, while the Threads tab is on show (never in the setup state).
    /// Tapping a row sends `Intent::OpenChat`; back returns here, still on Threads.
    pub threads: Option<ScopedChatsView>,
    /// The project's context: while the Context tab is on show, and under the setup state's card,
    /// since a project needs no repository to have some.
    pub context: Option<ProjectContextView>,
    /// The title bar: breadcrumb, previous / next, Copy id, Edit, the overflow menu (Delete
    /// project) and New plan.
    pub toolbar: RouteToolbarView,
    /// The delete confirmation, while it is open.
    pub delete_confirm: Option<ProjectDeleteConfirmView>,
    /// The archive dialog, while it is open.
    pub archive_confirm: Option<ProjectArchiveConfirmView>,
    /// The project is pinned: a pin beside its name.
    pub pinned: bool,
    /// "Archived", the pill by the name of an archived project.
    pub archived_label: Option<String>,
    /// The header's New plan.
    pub can_new_plan: bool,
    pub new_plan_disabled_reason: Option<String>,
    /// e.g. "5 plans": every plan in the project, not just the loaded rows.
    pub plans_label: String,
    pub can_edit: bool,
    pub edit_disabled_reason: Option<String>,
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
}

/// A project's Settings block (OT plan 01a2bf4f): title style and commit instructions, which its
/// editor changes, next to the link that opens the scoped Settings pages on the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSettingsView {
    pub heading: String,
    /// What the link opens.
    pub note: String,
    pub link_label: String,
    pub title_style: ProjectSettingView,
    pub commit_instructions: ProjectSettingView,
}

/// One setting held on the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSettingView {
    pub label: String,
    /// Its text, or "Not set".
    pub value: String,
    pub is_set: bool,
}

impl ProjectSettingView {
    fn new(label: &str, value: Option<&str>) -> Self {
        Self {
            label: label.to_owned(),
            value: value.unwrap_or("Not set").to_owned(),
            is_set: value.is_some(),
        }
    }
}

/// The question Delete project asks before it deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDeleteConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

/// The dialog Archive project opens: what leaves, what stays, what keeps running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectArchiveConfirmView {
    pub title: String,
    pub message: String,
    /// "2 enabled automations keep running."
    pub automations: String,
    pub confirm_label: String,
}

impl ProjectArchiveConfirmView {
    fn new(automations: Option<u32>) -> Self {
        Self {
            title: "Archive this project?".to_owned(),
            message: "It leaves the project lists, pickers, filters and \u{2318}K. Its threads, \
                      plans, settings, context and repositories stay, and its settings still \
                      apply to its repositories. The Archived tab brings it back."
                .to_owned(),
            automations: match automations {
                None => "Its enabled automations keep running.".to_owned(),
                Some(0) => "It has no enabled automation.".to_owned(),
                Some(1) => "1 enabled automation keeps running.".to_owned(),
                Some(n) => format!("{n} enabled automations keep running."),
            },
            confirm_label: "Archive project".to_owned(),
        }
    }
}

#[derive(Debug)]
pub struct ProjectDetailScreen {
    project_id: ProjectId,
    plans: Option<Vec<PlanListItem>>,
    loading: bool,
    /// The write in flight.
    writing: Option<ProjectWrite>,
    online: bool,
    error: Option<String>,
    folders: ProjectFolders,
    completed_open: bool,
    confirming_delete: bool,
    /// The archive dialog, while it is open.
    archive_confirm: Option<ProjectArchiveConfirmView>,
    tab: ProjectTab,
    /// The project's threads, for the Threads tab and its count.
    threads: ScopedChats,
    /// The project's context, for the Context tab and its count.
    context: ProjectContext,
}

impl ProjectDetailScreen {
    #[must_use]
    pub fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            plans: None,
            loading: false,
            writing: None,
            online: false,
            error: None,
            folders: ProjectFolders::new(project_id),
            completed_open: false,
            confirming_delete: false,
            archive_confirm: None,
            tab: ProjectTab::Plans,
            threads: ScopedChats::new(ChatScope::Project(project_id)),
            context: ProjectContext::new(project_id),
        }
    }

    /// Whether the shell can open a native folder panel on the machine the daemon runs on.
    pub(crate) const fn set_same_host(&mut self, same_host: bool) {
        self.folders.set_same_host(same_host);
    }

    #[must_use]
    pub const fn project_id(&self) -> ProjectId {
        self.project_id
    }

    /// A write of this page's is on its way, and its answer belongs here.
    pub(crate) const fn is_writing(&self) -> bool {
        self.writing.is_some()
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.writing = None;
        }
        self.folders.set_online(online);
        self.threads.set_online(online);
        self.context.set_online(online);
    }

    /// The project's threads (plan 01a24fee).
    #[must_use]
    pub const fn threads(&self) -> &ScopedChats {
        &self.threads
    }

    #[must_use]
    pub const fn tab(&self) -> ProjectTab {
        self.tab
    }

    /// The tab strip: Plans counts every plan in the project, Threads the project's threads that
    /// are not archived (`chat.counts`), Context its items, each once it has answered.
    fn tabs(&self, plan_count: u32, threads: Option<u32>) -> Vec<UnderlineTabView> {
        ProjectTab::ALL
            .into_iter()
            .map(|tab| {
                let count = match tab {
                    ProjectTab::Plans => Some(plan_count),
                    ProjectTab::Threads => threads,
                    ProjectTab::Context => self.context.count(),
                };
                UnderlineTabView::new(tab.label(), count, tab == self.tab)
            })
            .collect()
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        let mut effects = vec![Effect::LoadProjectPlans {
            project_id: self.project_id,
        }];
        effects.extend(self.folders.update(project_folders::Event::Load));
        effects.extend(self.threads.update(scoped_chats::Event::Refresh));
        effects.extend(
            self.context
                .update(project_context::Event::Load, self.folders.checkouts()),
        );
        effects
    }

    fn write_block(&self, exists: bool) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !exists {
            Some("The project has not loaded".to_owned())
        } else if self.writing.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    /// How many of the project's loaded plans run in `repository`.
    fn running_in(&self, repository: RepositoryId) -> u32 {
        let text = repository.to_string();
        self.plans
            .iter()
            .flatten()
            .filter(|item| item.plan.repository_id.as_deref() == Some(text.as_str()))
            .count() as u32
    }

    fn unlink_block(&self, exists: bool, repository: RepositoryId) -> Option<String> {
        self.write_block(exists)
            .or_else(|| match self.running_in(repository) {
                0 => None,
                1 => Some(
                    "A plan in this project runs in it. Change its repository first.".to_owned(),
                ),
                n => Some(format!(
                    "{n} plans in this project run in it. Change their repository first."
                )),
            })
    }

    /// `exists`: the project is in the catalog.
    pub(crate) fn update(&mut self, event: Event, exists: bool) -> Vec<Effect> {
        let write = |this: &mut Self, write: ProjectWrite| {
            this.writing = Some(write.clone());
            vec![Effect::WriteProject {
                project_id: this.project_id,
                write,
            }]
        };
        match event {
            Event::Opened | Event::Refresh => self.load(),
            Event::PlansLoaded { project_id, items } if project_id == self.project_id => {
                self.loading = false;
                self.error = None;
                self.plans = Some(items);
                Vec::new()
            }
            Event::LoadFailed {
                project_id,
                failure,
            } if project_id == self.project_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::LinkTapped { repository_id } => {
                if self.write_block(exists).is_some() {
                    return Vec::new();
                }
                write(self, ProjectWrite::Link(repository_id))
            }
            Event::UnlinkTapped { repository_id } => {
                if self.unlink_block(exists, repository_id).is_some() {
                    return Vec::new();
                }
                write(self, ProjectWrite::Unlink(repository_id))
            }
            Event::DeleteTapped => {
                self.confirming_delete = false;
                if self.write_block(exists).is_some() {
                    return Vec::new();
                }
                write(self, ProjectWrite::Delete)
            }
            Event::AskDelete => {
                self.confirming_delete = self.write_block(exists).is_none();
                Vec::new()
            }
            Event::CancelDelete => {
                self.confirming_delete = false;
                Vec::new()
            }
            Event::AskArchive { automations } => {
                self.archive_confirm = self
                    .write_block(exists)
                    .is_none()
                    .then(|| ProjectArchiveConfirmView::new(automations));
                Vec::new()
            }
            Event::CancelArchive => {
                self.archive_confirm = None;
                Vec::new()
            }
            Event::PinTapped(_) | Event::ArchiveTapped | Event::UnarchiveTapped => {
                self.archive_confirm = None;
                if self.write_block(exists).is_some() {
                    return Vec::new();
                }
                write(
                    self,
                    match event {
                        Event::PinTapped(pinned) => ProjectWrite::SetPinned(pinned),
                        event => ProjectWrite::SetArchived(matches!(event, Event::ArchiveTapped)),
                    },
                )
            }
            Event::WriteFailed { failure } => {
                let Some(write) = self.writing.take() else {
                    return Vec::new();
                };
                let (title, retry) = match write {
                    ProjectWrite::Link(repository_id) => (
                        "Could not link the repository",
                        Some(Intent::LinkRepository {
                            repository_id: repository_id.to_string(),
                        }),
                    ),
                    ProjectWrite::Unlink(repository_id) => (
                        "Could not unlink the repository",
                        Some(Intent::UnlinkRepository {
                            repository_id: repository_id.to_string(),
                        }),
                    ),
                    ProjectWrite::Delete => ("Could not delete the project", None),
                    ProjectWrite::SetPinned(true) => ("Could not pin the project", None),
                    ProjectWrite::SetPinned(false) => ("Could not unpin the project", None),
                    ProjectWrite::SetArchived(true) => ("Could not archive the project", None),
                    ProjectWrite::SetArchived(false) => ("Could not unarchive the project", None),
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::Project(self.project_id),
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
            Event::Written => {
                self.writing = None;
                self.load()
            }
            Event::Folders(event) => self.folders.update(event),
            Event::ToggleCompleted => {
                self.completed_open = !self.completed_open;
                Vec::new()
            }
            Event::SetTab(tab) => {
                self.tab = tab;
                // The page reads the first page with its count when it opens; read it again only
                // when that read never landed (offline then, or it failed).
                if tab == ProjectTab::Threads && self.threads.needs_load() {
                    self.threads.update(scoped_chats::Event::Refresh)
                } else {
                    Vec::new()
                }
            }
            Event::Threads { project_id, event } if project_id == self.project_id => {
                self.threads.update(event)
            }
            Event::Context { project_id, event } if project_id == self.project_id => {
                self.context.update(event, self.folders.checkouts())
            }
            Event::PlansLoaded { .. }
            | Event::LoadFailed { .. }
            | Event::Threads { .. }
            | Event::Context { .. } => Vec::new(),
        }
    }

    /// `list` and `now_ms`: the list's choices (what previous and next step along) and the clock
    /// the thread rows' "5 min ago" reads.
    pub(crate) fn view(
        &self,
        catalog: &Catalog,
        list: &ProjectsList,
        now_ms: i64,
    ) -> ProjectDetailView {
        let summary = catalog.project(self.project_id);
        let exists = summary.is_some();
        let block = self.write_block(exists);
        let not_found = !exists && !catalog.is_stale();
        let linked = catalog.project_repositories(self.project_id);
        let missing = missing_repositories(self.folders.checkouts());
        let repositories: Vec<ProjectRepositoryRowView> = linked
            .iter()
            .map(|r| {
                let reason = self.unlink_block(exists, r.id);
                ProjectRepositoryRowView {
                    id: r.id.to_string(),
                    name: r.name.clone(),
                    remote_url: r.remote_url.clone(),
                    archived: r.archived_at.is_some(),
                    missing: missing.contains(&r.id),
                    missing_label: missing.contains(&r.id).then(|| "Missing".to_owned()),
                    can_unlink: reason.is_none(),
                    unlink_disabled_reason: reason,
                }
            })
            .collect();
        let linkable_repositories: Vec<RepositoryChoiceView> = catalog
            .repositories()
            .iter()
            .filter(|r| {
                r.archived_at.is_none()
                    && !missing.contains(&r.id)
                    && !linked.iter().any(|l| l.id == r.id)
            })
            .map(RepositoryChoiceView::of)
            .collect();
        let link_block = block.clone().or_else(|| {
            linkable_repositories
                .is_empty()
                .then(|| "Every repository is already linked".to_owned())
        });
        let folders_view = self.folders.view(catalog);
        let plan_rows: Vec<PlanRowView> = self
            .plans
            .iter()
            .flatten()
            .map(|item| plan_row(item, catalog))
            .collect();
        let linked_any = summary.is_some_and(|s| !s.repository_ids.is_empty());
        let plan_count = summary.map_or(0, |s| s.plan_count);
        let setup = summary.filter(|s| s.repository_ids.is_empty()).map(|_| {
            page::setup_view(&page::SetupInput {
                linked: false,
                link_block: link_block.as_deref(),
                folders: self.folders.folder_list(),
                add_block: folders_view.add_disabled_reason.as_deref(),
                plan_count,
                delete_block: block.as_deref(),
            })
        });
        let new_plan_block = block
            .clone()
            .or_else(|| (!linked_any).then(|| "Link a repository first".to_owned()));
        let stepper = {
            let ids = ordered_ids(catalog, list);
            let id = self.project_id.to_string();
            ids.iter()
                .position(|i| *i == id)
                .and_then(|at| StepperView::around(&ids, at, "K", "J"))
        };
        let toolbar_stepper = stepper.as_ref().filter(|s| s.can_step()).map(|s| {
            s.toolbar("project", |direction| Intent::ProjectDetail {
                input: ProjectDetailInput::Step { direction },
            })
        });
        let settings = summary.map(|s| ProjectSettingsView {
            heading: "Settings".to_owned(),
            note: "Worktrees, source control, issues and permissions for this project's \
                   repositories."
                .to_owned(),
            link_label: "Open settings".to_owned(),
            title_style: ProjectSettingView::new("Title style", s.project.title_style.as_deref()),
            commit_instructions: ProjectSettingView::new(
                "Commit instructions",
                s.project.commit_instructions.as_deref(),
            ),
        });
        let properties = summary.map_or_else(Vec::new, |s| {
            let badge = badge_of(&s.project);
            let mut rows = vec![
                PropertyRowView::at("Created", s.project.created_at.0),
                PropertyRowView::at("Updated", s.project.updated_at.0),
                PropertyRowView::new("Plans", s.plan_count.to_string()),
                PropertyRowView::new("Repositories", s.repository_ids.len().to_string()),
            ];
            if let Some(folders) = self.folders.folder_list() {
                rows.push(PropertyRowView::new("Folders", folders.len().to_string()));
            }
            if let Some(at) = s.activity.last_activity_at {
                rows.push(PropertyRowView::at("Last activity", at.0));
            }
            rows.push(PropertyRowView::new("Abbreviation", badge.abbreviation));
            rows.push(PropertyRowView::new("Color", badge.color_hex));
            rows
        });
        let project_name = summary.map_or_else(|| "Project".to_owned(), |s| s.project.name.clone());
        let pinned = summary.is_some_and(|s| s.project.pinned_at.is_some());
        let archived = summary.is_some_and(|s| s.project.archived_at.is_some());
        let toolbar = {
            let page_action = |label: &str, input: ProjectDetailInput| {
                let action = ToolbarActionView::new(label, Intent::ProjectDetail { input });
                match &block {
                    Some(reason) => action.disabled(reason.clone()),
                    None => action,
                }
            };
            let mut delete = ToolbarActionView::new(
                "Delete project",
                Intent::ProjectDetail {
                    input: ProjectDetailInput::AskDelete,
                },
            );
            if let Some(reason) = &block {
                delete = delete.disabled(reason.clone());
            }
            let mut edit = ToolbarActionView::new(
                "Edit",
                Intent::OpenProjectEditor {
                    project_id: Some(self.project_id.to_string()),
                    seed: 0,
                },
            );
            if let Some(reason) = &block {
                edit = edit.disabled(reason.clone());
            }
            let mut new_plan = ToolbarActionView::new(
                "New plan",
                Intent::NewThreadIn {
                    repository_id: None,
                    project_id: Some(self.project_id.to_string()),
                },
            );
            if let Some(reason) = &new_plan_block {
                new_plan = new_plan.disabled(reason.clone());
            }
            RouteToolbarView {
                breadcrumb: Some(BreadcrumbView::new(
                    vec![CrumbView::new(
                        "Projects",
                        Intent::OpenTab { tab: Tab::Projects },
                    )],
                    project_name,
                )),
                stepper: toolbar_stepper.clone(),
                secondary: archived
                    .then(|| page_action("Unarchive", ProjectDetailInput::Unarchive))
                    .into_iter()
                    .chain([ToolbarActionView::new(
                        "Copy id",
                        Intent::CopyText {
                            text: self.project_id.to_string(),
                            label: "project id".to_owned(),
                        },
                    )])
                    .chain([edit])
                    .collect(),
                more: if archived {
                    vec![delete]
                } else {
                    let pin = if pinned {
                        "Unpin project"
                    } else {
                        "Pin project"
                    };
                    vec![
                        page_action(pin, ProjectDetailInput::TogglePin),
                        page_action("Archive project", ProjectDetailInput::AskArchive),
                        delete,
                    ]
                },
                primary: Some(PrimaryActionView::new(new_plan)),
                ..RouteToolbarView::default()
            }
        };
        let delete_confirm = self.confirming_delete.then(|| ProjectDeleteConfirmView {
            title: "Delete this project?".to_owned(),
            message: "Its plans stay, without a project.".to_owned(),
            confirm_label: "Delete project".to_owned(),
        });
        let (tabs, threads) = if setup.is_some() || !linked_any {
            (Vec::new(), None)
        } else {
            let threads = self.threads.view(now_ms);
            (
                self.tabs(plan_count, threads.count),
                (self.tab == ProjectTab::Threads).then_some(threads),
            )
        };
        let setup_state = setup.is_some();
        ProjectDetailView {
            project_id: self.project_id.to_string(),
            name: summary.map_or_else(
                || {
                    if not_found {
                        "Project".to_owned()
                    } else {
                        "Loading…".to_owned()
                    }
                },
                |s| s.project.name.clone(),
            ),
            badge: summary.map_or_else(
                || ProjectBadge {
                    abbreviation: String::new(),
                    color_hex: "#9E9E9E".to_owned(),
                    text_color_hex: "#FFFFFF".to_owned(),
                    avatar: None,
                },
                |s| badge_of(&s.project),
            ),
            description: summary.and_then(|s| s.project.description.clone()),
            repositories_empty_label: repositories
                .is_empty()
                .then(|| "None linked yet".to_owned()),
            repositories,
            can_link: link_block.is_none(),
            link_disabled_reason: link_block,
            linkable_repositories,
            folders: folders_view,
            plan_groups: if setup.is_some() {
                Vec::new()
            } else {
                page::plan_groups(&plan_rows, self.completed_open)
            },
            completed_expanded: self.completed_open,
            settings,
            properties,
            stepper,
            toolbar_stepper,
            key_hints: vec![
                ProjectKeyHintView::new("K", "previous project"),
                ProjectKeyHintView::new("J", "next project"),
                ProjectKeyHintView::new("N", "new plan"),
                ProjectKeyHintView::new("Esc", "back"),
            ],
            selection: crate::loops::PlanSelectionView::default(),
            setup,
            tab: if tabs.is_empty() {
                ProjectTab::Plans
            } else {
                self.tab
            },
            context: (setup_state || (!tabs.is_empty() && self.tab == ProjectTab::Context))
                .then(|| self.context.view(catalog, self.folders.checkouts(), now_ms)),
            tabs,
            threads,
            toolbar,
            delete_confirm,
            archive_confirm: self.archive_confirm.clone(),
            pinned: pinned && !archived,
            archived_label: archived.then(|| "Archived".to_owned()),
            can_new_plan: new_plan_block.is_none(),
            new_plan_disabled_reason: new_plan_block,
            plans: plan_rows,
            plans_label: count_of(plan_count, "plan", "plans"),
            can_edit: block.is_none(),
            edit_disabled_reason: block.clone(),
            can_delete: block.is_none(),
            delete_disabled_reason: block,
            working: self.writing.is_some(),
            loading: self.loading,
            stale: !self.online,
            banner_tone: if self.error.is_some() || not_found {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: if not_found {
                Some("That project no longer exists".to_owned())
            } else {
                self.error.clone()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::ProjectSummary;
    use ot_client::domain::{Plan, UnixMillis};

    use super::*;
    use crate::testing::plan;

    fn repo(name: &str, archived: bool) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: None,
            default_branch: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: archived.then_some(UnixMillis(2)),
        }
    }

    fn summary(name: &str, repositories: &[&Repository], plans: u32) -> ProjectSummary {
        ProjectSummary {
            project: ot_client::domain::Project {
                id: ProjectId::new_v7(),
                name: name.to_owned(),
                description: Some("About".to_owned()),
                abbreviation: None,
                color: ot_client::domain::project_color_for(name),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: repositories.iter().map(|r| r.id).collect(),
            plan_count: plans,
            activity: ot_client::PlanActivity::default(),
        }
    }

    fn catalog(projects: Vec<ProjectSummary>, repositories: Vec<Repository>) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects,
            repositories,
        });
        catalog
    }

    fn plan_in(project: ProjectId, repository: Option<RepositoryId>) -> PlanListItem {
        let mut p: Plan = plan("p", ot_client::domain::WorkStatus::Pending, 1);
        p.project_id = Some(project);
        p.repository_id = repository.map(|r| r.to_string());
        PlanListItem {
            plan: p,
            tasks: Vec::new(),
            task_titles: Vec::new(),
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        }
    }

    #[test]
    fn the_list_has_a_badge_and_counts_per_project() {
        let apex = repo("apex", false);
        let p = summary("OpenThrottle Apex", &[&apex], 3);
        let view = list_view(
            &catalog(vec![p], vec![apex]),
            &ProjectsList::default(),
            true,
            0,
        );
        let row = &view.rows[0];
        assert_eq!(row.badge.abbreviation, "OA");
        assert_eq!(row.repositories_label, "1 repository");
        assert_eq!(row.plans_label, "3 plans");
        assert!(view.can_create);
        assert!(!list_view(&Catalog::default(), &ProjectsList::default(), false, 0).can_create);
    }

    #[test]
    fn the_detail_offers_unlinked_active_repositories_and_blocks_unlinking_a_repository_in_use() {
        let (apex, other, old) = (repo("apex", false), repo("other", false), repo("old", true));
        let p = summary("P", &[&apex], 2);
        let id = p.project.id;
        let catalog = catalog(vec![p], vec![apex.clone(), other.clone(), old]);
        let mut screen = ProjectDetailScreen::new(id);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::Opened, true),
            [
                Effect::LoadProjectPlans { project_id: id },
                Effect::LoadProjectFolders { project_id: id },
                Effect::LoadScopedChats {
                    scope: ChatScope::Project(id),
                    token: 1,
                    after: None
                },
                Effect::LoadProjectContext {
                    project_id: id,
                    generation: 1
                }
            ]
        );
        screen.update(
            Event::PlansLoaded {
                project_id: id,
                items: vec![plan_in(id, Some(apex.id)), plan_in(id, Some(apex.id))],
            },
            true,
        );
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert_eq!(view.plans.len(), 2);
        assert_eq!(
            view.linkable_repositories
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            ["other"],
            "archived repositories are not offered"
        );
        assert!(view.can_link);
        let row = &view.repositories[0];
        assert!(!row.can_unlink);
        assert_eq!(
            row.unlink_disabled_reason.as_deref(),
            Some("2 plans in this project run in it. Change their repository first.")
        );
        assert_eq!(
            screen.update(
                Event::UnlinkTapped {
                    repository_id: apex.id
                },
                true
            ),
            []
        );
        assert_eq!(
            screen.update(
                Event::LinkTapped {
                    repository_id: other.id
                },
                true
            ),
            [Effect::WriteProject {
                project_id: id,
                write: ProjectWrite::Link(other.id)
            }]
        );
        assert!(screen.view(&catalog, &ProjectsList::default(), 0).working);
        let effects = screen.update(
            Event::WriteFailed {
                failure: ClientFailure::new(crate::client::FailureKind::Conflict, "refused"),
            },
            true,
        );
        assert_eq!(
            screen.view(&catalog, &ProjectsList::default(), 0).banner,
            None
        );
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not link the repository", "refused").with_retry(
                    "Retry",
                    Intent::LinkRepository {
                        repository_id: other.id.to_string()
                    },
                    RetryTarget::Project(screen.project_id())
                )
            )]
        );
    }

    fn plan_with(
        id: ProjectId,
        status: ot_client::domain::WorkStatus,
        done: usize,
        total: usize,
    ) -> PlanListItem {
        use ot_client::domain::{TaskId, WorkStatus};
        let mut item = plan_in(id, None);
        item.plan.status = status;
        item.tasks = (0..total)
            .map(|i| {
                (
                    TaskId::new_v7(),
                    if i < done {
                        WorkStatus::Completed
                    } else {
                        WorkStatus::Pending
                    },
                )
            })
            .collect();
        item
    }

    fn loaded_screen(p: &ProjectSummary, items: Vec<PlanListItem>) -> ProjectDetailScreen {
        let mut screen = ProjectDetailScreen::new(p.project.id);
        screen.set_online(true);
        screen.update(Event::Opened, true);
        screen.update(
            Event::PlansLoaded {
                project_id: p.project.id,
                items,
            },
            true,
        );
        screen
    }

    #[test]
    fn plans_group_running_needs_you_up_next_and_a_collapsed_completed_tail() {
        use ot_client::domain::WorkStatus::{Blocked, Completed, InProgress, Pending};
        let apex = repo("apex", false);
        let p = summary("P", &[&apex], 5);
        let id = p.project.id;
        let catalog = catalog(vec![p.clone()], vec![apex]);
        let mut screen = loaded_screen(
            &p,
            vec![
                plan_with(id, Completed, 2, 2),
                plan_with(id, InProgress, 1, 4),
                plan_with(id, Blocked, 0, 2),
                plan_with(id, Pending, 0, 0),
                plan_with(id, Completed, 1, 1),
            ],
        );
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        let labels: Vec<(&str, u32, bool)> = view
            .plan_groups
            .iter()
            .map(|g| (g.label.as_str(), g.count, g.collapsed))
            .collect();
        assert_eq!(
            labels,
            [
                ("Running", 1, false),
                ("Needs you", 1, false),
                ("Up next", 1, false),
                ("Completed", 2, true)
            ]
        );
        let running = &view.plan_groups[0].rows[0];
        let progress = running.progress.as_ref().expect("has tasks");
        assert_eq!(
            (progress.done, progress.total, progress.tone),
            (1, 4, Tone::Active)
        );
        assert_eq!(
            view.plan_groups[1].rows[0]
                .progress
                .as_ref()
                .map(|p| p.tone),
            Some(Tone::Warning)
        );
        assert_eq!(
            view.plan_groups[2].rows[0].progress, None,
            "no tasks, no progress"
        );
        let tail = &view.plan_groups[3];
        assert!(tail.rows.is_empty() && tail.can_toggle);
        assert!(!view.plan_groups[0].can_toggle);

        screen.update(Event::ToggleCompleted, true);
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        let tail = &view.plan_groups[3];
        assert!(!tail.collapsed && view.completed_expanded);
        assert_eq!(tail.rows.len(), 2);
        assert_eq!(
            tail.rows[0].progress.as_ref().map(|p| p.tone),
            Some(Tone::Success)
        );
    }

    #[test]
    fn a_project_with_no_repository_shows_the_setup_steps() {
        let p = summary("P", &[], 0);
        let id = p.project.id;
        let catalog = catalog(vec![p.clone()], Vec::new());
        let mut screen = loaded_screen(&p, Vec::new());
        screen.update(
            Event::Folders(project_folders::Event::Loaded {
                project_id: id,
                folders: Vec::new(),
                checkouts: Vec::new(),
            }),
            true,
        );
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        let setup = view.setup.as_ref().expect("setup state");
        assert!(view.plan_groups.is_empty());
        let steps: Vec<(&str, bool, bool)> = setup
            .steps
            .iter()
            .map(|s| (s.title.as_str(), s.done, s.available))
            .collect();
        assert_eq!(
            steps,
            [
                ("Link a repository", false, false),
                ("Add a folder", false, true),
                ("Write the first plan", false, false)
            ],
            "nothing to link yet, so linking is unavailable too"
        );
        assert_eq!(
            setup.steps[0].disabled_reason.as_deref(),
            Some("Every repository is already linked")
        );
        assert_eq!(
            setup.steps[2].disabled_reason.as_deref(),
            Some("Link a repository first")
        );
        assert_eq!(setup.suggested_repository, None);
        assert_eq!(setup.missing_folder, None);
        assert!(!view.can_new_plan);
        assert_eq!(
            view.new_plan_disabled_reason.as_deref(),
            Some("Link a repository first")
        );
    }

    #[test]
    fn setup_marks_a_folder_done_and_names_a_missing_one_beside_delete() {
        use ot_client::domain::{ProjectFolder, ProjectFolderId, ProjectFolderKind};
        let other = repo("other", false);
        let p = summary("P", &[], 0);
        let id = p.project.id;
        let catalog = catalog(vec![p.clone()], vec![other]);
        let mut screen = loaded_screen(&p, Vec::new());
        let folder = |path: &str, missing: bool| ProjectFolder {
            id: ProjectFolderId::new_v7(),
            project_id: id,
            path: path.to_owned(),
            kind: ProjectFolderKind::Root,
            created_at: ot_client::domain::UnixMillis(1),
            missing,
        };
        screen.update(
            Event::Folders(project_folders::Event::Loaded {
                project_id: id,
                folders: vec![folder("/gone", true), folder("/here", false)],
                checkouts: Vec::new(),
            }),
            true,
        );
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        let setup = view.setup.expect("setup state");
        assert!(setup.steps[1].done && !setup.steps[1].available);
        assert!(setup.steps[0].available, "a repository can be linked");
        let notice = setup.missing_folder.expect("a folder is missing");
        assert_eq!(notice.path, "/gone");
        assert_eq!(notice.message, "The folder /gone is no longer on disk.");
        assert!(notice.can_delete);
        assert_eq!(notice.delete_disabled_reason, None);
        assert_eq!(
            screen.update(Event::DeleteTapped, true),
            [Effect::WriteProject {
                project_id: id,
                write: ProjectWrite::Delete
            }],
            "the existing delete event still works"
        );
    }

    #[test]
    fn a_folder_gone_from_disk_does_not_complete_the_folder_step() {
        use ot_client::domain::{ProjectFolder, ProjectFolderId, ProjectFolderKind};
        let p = summary("P", &[], 0);
        let id = p.project.id;
        let catalog = catalog(vec![p.clone()], Vec::new());
        let mut screen = loaded_screen(&p, Vec::new());
        screen.update(
            Event::Folders(project_folders::Event::Loaded {
                project_id: id,
                folders: vec![ProjectFolder {
                    id: ProjectFolderId::new_v7(),
                    project_id: id,
                    path: "/gone".to_owned(),
                    kind: ProjectFolderKind::Root,
                    created_at: ot_client::domain::UnixMillis(1),
                    missing: true,
                }],
                checkouts: Vec::new(),
            }),
            true,
        );
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        let setup = view.setup.expect("setup state");
        assert!(!setup.steps[1].done, "only a folder on disk counts");
        assert!(setup.missing_folder.is_some());
        let new_plan = view.toolbar.primary.expect("new plan").action;
        assert_eq!(
            new_plan.intent,
            Intent::NewThreadIn {
                repository_id: None,
                project_id: Some(id.to_string()),
            },
            "plans are drafted in a new thread in the project"
        );
    }

    #[test]
    fn a_project_with_a_repository_has_no_setup_state_and_a_first_plan_step_is_not_offered() {
        let apex = repo("apex", false);
        let p = summary("P", &[&apex], 1);
        let catalog = catalog(vec![p.clone()], vec![apex]);
        let screen = loaded_screen(&p, Vec::new());
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert!(view.setup.is_none());
        assert!(view.can_new_plan);
    }

    #[test]
    fn previous_and_next_step_along_the_lists_order_and_wrap() {
        let apex = repo("apex", false);
        let (a, b, c) = (
            summary("Alpha", &[&apex], 0),
            summary("Beta", &[&apex], 0),
            summary("Gamma", &[], 0),
        );
        let ids = [a.project.id, b.project.id, c.project.id];
        let catalog = catalog(vec![a, b, c.clone()], vec![apex]);
        let list = ProjectsList::default();
        // Grouped: "Needs setup" (Gamma) first, then the owner-less "Local" group (Alpha, Beta).
        let step = |id: ProjectId| {
            let view = ProjectDetailScreen::new(id).view(&catalog, &list, 0);
            let s = view.stepper.expect("in the list");
            (
                s.position,
                s.prev_id,
                s.next_id,
                view.toolbar_stepper.is_some(),
            )
        };
        assert_eq!(
            step(ids[2]),
            (1, Some(ids[1].to_string()), Some(ids[0].to_string()), true)
        );
        assert_eq!(
            step(ids[0]),
            (2, Some(ids[2].to_string()), Some(ids[1].to_string()), true)
        );
        // A filter that hides the project leaves it without a stepper.
        let mut narrowed = ProjectsList::default();
        narrowed.update(ProjectsInput::SetTab {
            tab: ProjectsTab::NeedsSetup,
        });
        assert!(
            ProjectDetailScreen::new(ids[0])
                .view(&catalog, &narrowed, 0)
                .stepper
                .is_none()
        );
        let only = ProjectDetailScreen::new(c.project.id).view(&catalog, &narrowed, 0);
        assert!(only.toolbar_stepper.is_none(), "nowhere to step to");
    }

    #[test]
    fn properties_list_the_projects_facts() {
        let apex = repo("apex", false);
        let p = summary("Apex", &[&apex], 3);
        let catalog = catalog(vec![p.clone()], vec![apex]);
        let screen = loaded_screen(&p, Vec::new());
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        let labels: Vec<&str> = view.properties.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Created",
                "Updated",
                "Plans",
                "Repositories",
                "Abbreviation",
                "Color"
            ]
        );
        assert_eq!(view.properties[2].value, "3");
        assert_eq!(view.key_hints[0].keys, "K");
    }

    #[test]
    fn a_project_that_is_gone_says_so_once_the_catalog_is_current() {
        let mut catalog = catalog(Vec::new(), Vec::new());
        let screen = ProjectDetailScreen::new(ProjectId::new_v7());
        assert_eq!(
            screen
                .view(&catalog, &ProjectsList::default(), 0)
                .banner
                .as_deref(),
            Some("That project no longer exists")
        );
        catalog.mark_stale();
        assert_eq!(
            screen.view(&catalog, &ProjectsList::default(), 0).name,
            "Loading…"
        );
    }

    fn threads_loaded(screen: &mut ProjectDetailScreen, token: u64, titles: &[&str], active: u32) {
        let project_id = screen.project_id();
        let items = titles
            .iter()
            .map(|t| crate::chat_list::tests::item(t, 1, false, false))
            .collect();
        screen.update(
            Event::Threads {
                project_id,
                event: scoped_chats::Event::Loaded {
                    token,
                    more: false,
                    page: ot_client::Page { items, next: None },
                    counts: Some(ot_client::domain::ChatCounts {
                        active,
                        ..Default::default()
                    }),
                },
            },
            true,
        );
    }

    fn tab_strip(view: &ProjectDetailView) -> Vec<(&str, Option<u32>, bool)> {
        view.tabs
            .iter()
            .map(|t| (t.label.as_str(), t.count, t.selected))
            .collect()
    }

    #[test]
    fn plans_is_the_default_tab_and_the_tabs_count_plans_and_threads() {
        let apex = repo("apex", false);
        let p = summary("P", &[&apex], 5);
        let catalog = catalog(vec![p.clone()], vec![apex]);
        let mut screen = loaded_screen(&p, vec![plan_in(p.project.id, None)]);
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert_eq!(view.tab, ProjectTab::Plans);
        assert_eq!(
            tab_strip(&view),
            [
                ("Plans", Some(5), true),
                ("Threads", None, false),
                ("Context", None, false)
            ],
            "no thread count until chat.counts answers"
        );
        assert!(view.threads.is_none(), "the list draws only under Threads");
        assert_eq!(view.plan_groups.len(), 1);

        threads_loaded(&mut screen, 1, &["one", "two"], 3);
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert_eq!(
            tab_strip(&view),
            [
                ("Plans", Some(5), true),
                ("Threads", Some(3), false),
                ("Context", None, false)
            ],
            "settled threads count too"
        );
    }

    #[test]
    fn switching_to_threads_shows_the_list_without_reading_it_again() {
        let apex = repo("apex", false);
        let p = summary("P", &[&apex], 1);
        let catalog = catalog(vec![p.clone()], vec![apex]);
        let mut screen = loaded_screen(&p, Vec::new());
        threads_loaded(&mut screen, 1, &["one"], 1);
        assert_eq!(screen.update(Event::SetTab(ProjectTab::Threads), true), []);
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert_eq!(view.tab, ProjectTab::Threads);
        assert_eq!(
            tab_strip(&view),
            [
                ("Plans", Some(1), false),
                ("Threads", Some(1), true),
                ("Context", None, false)
            ]
        );
        let threads = view.threads.expect("the Threads tab's list");
        let titles: Vec<&str> = threads.rows.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["one"]);
        assert!(threads.rows[0].actions.is_empty(), "rows are read-only");

        screen.update(Event::SetTab(ProjectTab::Plans), true);
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert_eq!(view.tab, ProjectTab::Plans);
        assert!(view.threads.is_none());
    }

    #[test]
    fn the_threads_tab_reads_its_list_when_the_page_could_not() {
        let apex = repo("apex", false);
        let p = summary("P", &[&apex], 0);
        let id = p.project.id;
        let mut screen = ProjectDetailScreen::new(id);
        // Opened offline: nothing is read.
        assert_eq!(screen.update(Event::Opened, true), []);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::SetTab(ProjectTab::Threads), true),
            [Effect::LoadScopedChats {
                scope: ChatScope::Project(id),
                token: 1,
                after: None
            }]
        );
        // In flight already: switching away and back does not read it twice.
        screen.update(Event::SetTab(ProjectTab::Plans), true);
        assert_eq!(screen.update(Event::SetTab(ProjectTab::Threads), true), []);
    }

    #[test]
    fn the_setup_state_shows_no_tabs() {
        let p = summary("P", &[], 0);
        let catalog = catalog(vec![p.clone()], Vec::new());
        let mut screen = loaded_screen(&p, Vec::new());
        screen.update(Event::SetTab(ProjectTab::Threads), true);
        let view = screen.view(&catalog, &ProjectsList::default(), 0);
        assert!(view.setup.is_some());
        assert!(view.tabs.is_empty());
        assert!(view.threads.is_none());
        assert_eq!(view.tab, ProjectTab::Plans);
    }
}
