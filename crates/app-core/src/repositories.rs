//! Repositories (ADR-25): the list, grouped by owner with tabs (All, In a project, No project,
//! Archived), and a repository's detail with its tabs (Agent setup, Skills, Plans, Threads,
//! Checkouts), its properties, the projects it is in, rename, archive, unarchive and delete.
//!
//! Both read the repositories from the app's [`Catalog`]; the detail adds the checkouts it loads
//! itself (`checkout.list`), with their busy state, and the Plans and Threads tabs' lists: the
//! plans read when their tab opens (`plan.page` with `repositoryId`), the threads with the page,
//! for their count (`crate::scoped_chats`, `chat.list` with `repositoryId`). The list's model is
//! in `list`.

use ot_client::domain::{
    Checkout, CheckoutId, CheckoutKind, PlanListItem, Repository, RepositoryId, RepositoryPatch,
};

use crate::Tab;
use crate::actions::{self, ActionsSettingsView, ProjectConfigBlock, ProjectConfigView};
use crate::add_repository::{AddActionView, AddRepositoryView};
use crate::app::Intent;
use crate::badge::ProjectRefView;
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone, checkout_kind_label, checkout_kind_rank, count_of};
use crate::effect::Effect;
use crate::loop_validation::{LoopValidation, LoopValidationView};
use crate::mcp_settings::McpRepositoryView;
use crate::plans::{PlanRowView, plan_row};
use crate::publish::{self, Publish, PublishInput, PublishView};
use crate::remote::{github_url_of, host_of, owner_of};
use crate::repository_browser::{RepositoryBrowser, RepositoryBrowserView};
use crate::repository_pull::{self, RepositoryPull, RepositoryPullView};
use crate::repository_skills::{
    RepositorySkillDetailView, RepositorySkillsScreen, RepositorySkillsView, SkillsCardView,
};
use crate::route_toolbar::{
    BreadcrumbView, CrumbView, PrimaryActionView, RouteToolbarView, ToolbarActionView,
    ToolbarStepperView,
};
use crate::scoped_chats::{self, ChatScope, ScopedChats, ScopedChatsView};
use crate::stepper::{StepDirection, StepperView};
use crate::toasts::{RetryTarget, Toast};

mod list;

pub(crate) use list::ordered_ids;
pub use list::{
    RepositoriesGroupBy, RepositoriesGroupChoiceView, RepositoriesInput, RepositoriesList,
    RepositoriesSort, RepositoriesSortChoiceView, RepositoriesTab, RepositoriesTabView,
    RepositoryAddToProjectView, RepositoryColumnsView, RepositoryCompactRowView,
    RepositoryGroupView, RepositoryKeyHintView, RepositoryOpenWorkView,
    RepositoryProjectChoiceView, RepositoryRowView, VISIBLE_PROJECT_BADGES,
};

/// Why a clone cannot become the primary while a run works in it or in the primary.
const MAKE_PRIMARY_IN_USE: &str = "In use by a run";

/// One write to a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepositoryWrite {
    Rename(String),
    Archive,
    Unarchive,
    Delete,
    /// Make the clone `checkout_id` the primary checkout; the old primary becomes a clone
    /// (`checkout.makePrimary`). The checkouts are read again after it.
    MakePrimary {
        checkout_id: CheckoutId,
    },
}

impl RepositoryWrite {
    /// The `repository.update` patch for a rename.
    pub(crate) fn patch(name: &str) -> RepositoryPatch {
        RepositoryPatch {
            name: Some(name.to_owned()),
            ..RepositoryPatch::default()
        }
    }
}

/// The repositories list, ready to draw. Open one with `Intent::OpenRepository`.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoriesView {
    /// The shown rows, flat, in the order the groups draw them.
    pub rows: Vec<RepositoryRowView>,
    pub groups: Vec<RepositoryGroupView>,
    /// All / In a project / No project / Archived, with counts that ignore the filter.
    pub tabs: Vec<RepositoriesTabView>,
    pub tab: RepositoriesTab,
    /// The filter box's text.
    pub filter: String,
    pub group_by: RepositoriesGroupBy,
    pub sort: RepositoriesSort,
    pub group_choices: Vec<RepositoriesGroupChoiceView>,
    pub sort_choices: Vec<RepositoriesSortChoiceView>,
    pub columns: RepositoryColumnsView,
    pub key_hints: Vec<RepositoryKeyHintView>,
    /// The projects "Add to a project" can pick from, by name.
    pub project_choices: Vec<RepositoryProjectChoiceView>,
    /// Why the list is empty: "Loading repositories…", "No repositories match “x”." or "No
    /// repositories yet" (then `empty_actions` says what to do).
    pub empty_message: Option<String>,
    /// The Add menu: Add folder, Clone repository and New project, in order.
    pub add_actions: Vec<AddActionView>,
    /// The split button's main action: Clone repository.
    pub add_primary: AddActionView,
    /// The rest of the Add menu behind the split button's chevron: Add folder, New project.
    pub add_secondary: Vec<AddActionView>,
    /// The same three actions, drawn in place of the empty list; empty while the list is loading
    /// or has no reason to ask.
    pub empty_actions: Vec<AddActionView>,
    /// The flow that is open over the list (`Intent::AddRepository`), if one is.
    pub add: Option<AddRepositoryView>,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// The filter box's accessible name: "Filter repositories".
    pub filter_label: String,
    /// "Filter by owner, name or project".
    pub filter_placeholder: String,
    /// The Group menu's label.
    pub group_label: String,
    /// The Sort menu's label.
    pub sort_label: String,
    /// The tab strip's accessible name: "Repositories".
    pub tabs_label: String,
    /// The pill on an archived row.
    pub archived_label: String,
    /// The split button's chevron: "More ways to add a repository".
    pub more_add_label: String,
    /// What a row's open action is called to assistive tech: "Open".
    pub open_label: String,
}

/// The list's own state: what the user picked.
#[derive(Debug, Default)]
pub struct RepositoriesScreen {
    list: RepositoriesList,
}

impl RepositoriesScreen {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A choice on the list. (`AddToProject` is a write; the app handles it.)
    pub fn update(&mut self, input: RepositoriesInput) -> Vec<Effect> {
        self.list.update(input);
        Vec::new()
    }

    pub(crate) const fn list(&self) -> &RepositoriesList {
        &self.list
    }

    /// `online`: the Add menu works only with the daemon. The open flow (`add`) is the app's to
    /// fill in. `now`: the clock, in ms, for the updated labels.
    pub(crate) fn view(&self, catalog: &Catalog, online: bool, now: i64) -> RepositoriesView {
        list::list_view(catalog, &self.list, online, now)
    }
}

/// What can happen to a repository's detail.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Opened,
    Refresh,
    CheckoutsLoaded {
        repository_id: RepositoryId,
        checkouts: Vec<Checkout>,
    },
    LoadFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    RenameTapped {
        name: String,
    },
    ArchiveTapped,
    UnarchiveTapped,
    DeleteTapped,
    /// A clone's "Make primary".
    MakePrimaryTapped {
        checkout_id: CheckoutId,
    },
    /// Delete was picked: ask first (`RepositoryDetailView::delete_confirm`).
    AskDelete,
    CancelDelete,
    /// A write was refused or failed.
    WriteFailed {
        failure: ClientFailure,
    },
    /// A write went through (the app has already put the answer in the catalog).
    Written,
    /// The first page of the repository's plans, and how many it has in all.
    PlansLoaded {
        repository_id: RepositoryId,
        items: Vec<PlanListItem>,
        total: u32,
    },
    PlansLoadFailed {
        repository_id: RepositoryId,
        failure: ClientFailure,
    },
    /// The Threads tab's list (plan 01a24fee). `repository_id` drops an answer meant for a
    /// repository page that has since closed.
    Threads {
        repository_id: RepositoryId,
        event: scoped_chats::Event,
    },
    /// The Default branch section. `repository_id` drops an answer for a page that has closed.
    Pull {
        repository_id: RepositoryId,
        event: repository_pull::Event,
    },
    /// A plan's task changed status: the Plans tab reads its plans again when it lists that plan.
    PlanChanged {
        plan_id: ot_client::domain::PlanId,
    },
}

/// One checkout, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckoutRowView {
    pub id: String,
    pub name: String,
    pub path: String,
    /// "Primary", "Clone" or "Worktree".
    pub kind_label: String,
    pub branch: Option<String>,
    /// "On main"; `None` without a branch.
    pub branch_label: Option<String>,
    /// The rail's line: "Primary \u{b7} on main \u{b7} in use".
    pub rail_detail: String,
    /// A run that has not settled works in it.
    pub busy: bool,
    /// Its "Make primary" action works (`Intent::MakeCheckoutPrimary`): it is a clone, and no
    /// run works in it or in the primary. Only drawn on a clone (`make_primary_shown`).
    pub can_make_primary: bool,
    /// Whether to draw "Make primary" at all: only a clone has one.
    pub make_primary_shown: bool,
    /// Why "Make primary" does not work, such as "In use by a run"; `None` when it does or the
    /// row is not a clone.
    pub make_primary_disabled_reason: Option<String>,
    /// "Make primary".
    pub make_primary_label: String,
}

/// One of the repository page's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum RepositoryTab {
    /// MCP servers, actions and the (for now) hide-by-name skills.
    #[default]
    AgentSetup,
    /// The skills a run here can load, with each one's override (`RepositoryDetailView::skills`).
    Skills,
    /// The plans whose run repository it is (`RepositoryDetailView::plans`).
    Plans,
    /// The threads working in one of its checkouts (`RepositoryDetailView::threads`).
    Threads,
    Checkouts,
}

impl RepositoryTab {
    /// The tabs in the order they are drawn.
    pub const ALL: [Self; 5] = [
        Self::AgentSetup,
        Self::Skills,
        Self::Plans,
        Self::Threads,
        Self::Checkouts,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::AgentSetup => "Agent setup",
            Self::Skills => "Skills",
            Self::Plans => "Plans",
            Self::Threads => "Threads",
            Self::Checkouts => "Checkouts",
        }
    }
}

/// What the user can do on the repository page besides its existing intents. A UI sends these
/// through `Intent::RepositoryDetail`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepositoryDetailInput {
    SetTab {
        tab: RepositoryTab,
    },
    /// Move to the previous or next repository in the list's current order (wrapping).
    Step {
        direction: StepDirection,
    },
    /// Delete was picked: the view then carries `delete_confirm`, and `Intent::DeleteRepository`
    /// confirms it.
    AskDelete,
    CancelDelete,
    /// The Threads tab's "Show more": the page after the last one.
    ShowMoreThreads,
    /// The Default branch section's "Pull now".
    PullNow,
}

/// The question Delete repository asks before it deletes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryDeleteConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
    pub cancel_label: String,
}

/// One tab of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryTabView {
    /// What `SetTab` takes.
    pub tab: RepositoryTab,
    pub label: String,
    /// A number beside the label (the checkouts); `None` for no number.
    pub count: Option<u32>,
    pub selected: bool,
    /// Always `false` now: every tab is built. Kept for the views that still read it.
    pub placeholder: bool,
    /// Always `None` now (see `placeholder`).
    pub placeholder_message: Option<String>,
}

/// The properties block of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryPropertiesView {
    /// The name, editable through `Intent::RenameRepository`.
    pub name: String,
    pub can_rename: bool,
    pub rename_disabled_reason: Option<String>,
    /// "github.com"; "Local" when there is no remote.
    pub host: String,
    pub default_branch: Option<String>,
    /// "GitHub", "Linear", "Follows the forge"; `None` until the page knows.
    pub issue_tracker: Option<String>,
    /// The remote, to show and to copy; `None` for a local repository.
    pub remote_url: Option<String>,
    pub can_copy_remote: bool,
    /// The remote's copy button: "Copy remote".
    pub copy_remote_label: String,
    /// What assistive tech reads for it: "Copy remote https://…"; empty without a remote.
    pub copy_remote_accessibility: String,
    /// What the copy toast calls the copied text: "remote".
    pub copy_remote_name: String,
}

/// One item of the hero's meta line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryMetaItemView {
    pub text: String,
    /// Drawn in the monospace face (the default branch).
    pub mono: bool,
}

/// Every fixed word of the repository page that no other field carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryDetailLabelsView {
    /// The pill by the title of an archived repository.
    pub archived: String,
    /// The spinner's text beside the title: "Working…".
    pub working: String,
    /// The tab strip's accessible name: "Repository".
    pub tabs: String,
    /// The Checkouts tab's card title (and the rail's heading): "Checkouts".
    pub checkouts_title: String,
    /// The Checkouts tab's text without checkouts: "Loading checkouts…" or "No checkouts".
    pub checkouts_empty: String,
    /// The tag on a checkout a run works in: "In use".
    pub in_use: String,
    /// The Plans tab's text without plans: "Loading plans…", "No plans in this repository yet",
    /// offline, or why they did not load. `None` while there are plans.
    pub plans_empty: Option<String>,
    /// The right rail's accessible name: "Repository properties".
    pub rail: String,
    pub properties_title: String,
    pub name: String,
    pub rename: String,
    /// The rename box's accessible name: "Repository name".
    pub rename_field: String,
    pub save: String,
    pub host: String,
    pub default_branch: String,
    pub issue_tracker: String,
    pub projects_title: String,
    /// "This repository is not in a project".
    pub projects_empty: String,
    /// The rail's checkouts without any: "Loading…" or "None".
    pub rail_checkouts_empty: String,
    pub archive: String,
    pub unarchive: String,
    pub delete: String,
    /// The notes under the rail's buttons, one per disabled button: "Archive is off: …".
    pub action_notes: Vec<String>,
}

/// A repository's detail, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct RepositoryDetailView {
    pub repository_id: String,
    pub name: String,
    /// The owner in the remote (`openthrottle` of `github.com/openthrottle/apex`); `None` without a remote.
    pub owner: Option<String>,
    pub remote_url: Option<String>,
    pub default_branch: Option<String>,
    pub archived: bool,
    pub checkouts: Vec<CheckoutRowView>,
    /// A run is working in at least one checkout.
    pub busy: bool,
    /// e.g. "A run is working in 1 of 3 checkouts"; `None` when idle.
    pub busy_label: Option<String>,
    /// The projects it is linked to.
    pub projects: Vec<ProjectRefView>,
    pub can_rename: bool,
    pub rename_disabled_reason: Option<String>,
    pub can_archive: bool,
    pub archive_disabled_reason: Option<String>,
    pub can_unarchive: bool,
    pub unarchive_disabled_reason: Option<String>,
    /// Only a repository with no history can be deleted.
    pub can_delete: bool,
    pub delete_disabled_reason: Option<String>,
    /// A write is on its way.
    pub working: bool,
    pub loading: bool,
    pub stale: bool,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// The MCP servers effective for this repository, each with its override control (OT plan
    /// c95247a4). The app fills it in from Settings' MCP model; send `Intent::Mcp` with
    /// `McpInput::SetRepository` to change one. Not drawn until `loaded`.
    pub mcp: McpRepositoryView,
    /// The repository's project actions, to edit (plan 69db36ec). The app fills it in; send
    /// `Intent::Actions` to change them.
    pub actions: ActionsSettingsView,
    /// The Loop validation section (decision 12 of the per-repository loop commands plan). The
    /// app fills it in; send `Intent::LoopValidation` to change it.
    pub loop_validation: LoopValidationView,
    /// The Browser sites block (plan 01a2631d). The app fills it in; send
    /// `Intent::RepositoryBrowser` to change it.
    pub browser_sites: RepositoryBrowserView,
    /// The Shared actions block, from `.openthrottle/project.json`; `Intent::ProjectConfig` to
    /// change it.
    pub project_config: ProjectConfigView,
    /// The Hosts card (plan 01a2a1cb, R12): the weight of each environment for new threads. The
    /// app fills it in while it holds more than one environment; send `Intent::SetHostWeight`.
    pub hosts: Option<crate::host_choice::RepositoryHostsView>,
    /// The Default branch section: the last pull and Pull now. `None` until it is read, and on a
    /// daemon that has none.
    pub pull: Option<RepositoryPullView>,
    /// Publishing to a forge: only for a repository with no remote (and not archived).
    pub publish: Option<PublishView>,
    pub tab: RepositoryTab,
    /// Agent setup, Skills, Plans, Threads and Checkouts, in order.
    pub tabs: Vec<RepositoryTabView>,
    /// The Plans tab: the first page of the repository's plans, newest first. A row opens with
    /// `Intent::OpenPlan`. Empty until the tab has opened; `labels.plans_empty` says why.
    pub plans: Vec<PlanRowView>,
    /// The Threads tab: the active threads working in one of its checkouts, newest activity
    /// first, read-only rows that open with `Intent::OpenChat`, paged with "Show more"
    /// (`RepositoryDetailInput::ShowMoreThreads`).
    pub threads: ScopedChatsView,
    pub properties: RepositoryPropertiesView,
    /// Where it sits in the list's order; `None` when the list does not show it.
    pub stepper: Option<StepperView>,
    pub toolbar_stepper: Option<ToolbarStepperView>,
    pub key_hints: Vec<RepositoryKeyHintView>,
    /// The title bar: breadcrumb, stepper, Issues, Open on GitHub (a github.com remote only), the
    /// overflow menu (Archive or Unarchive, Delete) and Start a thread.
    pub toolbar: RouteToolbarView,
    /// Set after Delete was picked.
    pub delete_confirm: Option<RepositoryDeleteConfirmView>,
    /// The Skills tab: what is on disk joined with each skill's override. The app fills it in.
    pub skills: RepositorySkillsView,
    /// The card on Agent setup that leads to the Skills tab. The app fills it in.
    pub skills_card: SkillsCardView,
    /// A skill's screen, drawn over the page while `Route::Skill` is on top (its `toolbar` is
    /// then also this view's `toolbar`). The app fills it in.
    pub skill: Option<RepositorySkillDetailView>,
    /// The hero's meta line: host, default branch, checkouts, projects, issue tracker.
    pub meta: Vec<RepositoryMetaItemView>,
    pub labels: RepositoryDetailLabelsView,
}

#[derive(Debug)]
pub struct RepositoryDetailScreen {
    repository_id: RepositoryId,
    publish: Publish,
    checkouts: Option<Vec<Checkout>>,
    loading: bool,
    /// The write in flight.
    writing: Option<RepositoryWrite>,
    online: bool,
    error: Option<String>,
    tab: RepositoryTab,
    confirming_delete: bool,
    /// The Plans tab's first page; `None` until it has loaded.
    plans: Option<Vec<PlanListItem>>,
    /// How many plans the repository has in all (the tab's count).
    plans_total: u32,
    plans_loading: bool,
    plans_error: Option<String>,
    /// The repository's threads, for the Threads tab and its count.
    threads: ScopedChats,
    pull: RepositoryPull,
}

impl RepositoryDetailScreen {
    #[must_use]
    pub fn new(repository_id: RepositoryId) -> Self {
        Self {
            repository_id,
            publish: Publish::new(repository_id),
            checkouts: None,
            loading: false,
            writing: None,
            online: false,
            error: None,
            tab: RepositoryTab::default(),
            confirming_delete: false,
            plans: None,
            plans_total: 0,
            plans_loading: false,
            plans_error: None,
            threads: ScopedChats::new(ChatScope::Repository(repository_id)),
            pull: RepositoryPull::new(repository_id),
        }
    }

    /// The user picked a tab. Plans reads its list as it opens. Threads was read with the page,
    /// for its count, so it reads again only when that read never landed (offline then, or it
    /// failed).
    pub(crate) fn set_tab(&mut self, tab: RepositoryTab) -> Vec<Effect> {
        let changed = self.tab != tab;
        self.tab = tab;
        match tab {
            RepositoryTab::Plans if changed => self.load_plans(),
            RepositoryTab::Threads if self.threads.needs_load() => {
                self.threads.update(scoped_chats::Event::Refresh)
            }
            _ => Vec::new(),
        }
    }

    #[must_use]
    pub const fn tab(&self) -> RepositoryTab {
        self.tab
    }

    fn load_plans(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.plans_loading = true;
        vec![Effect::LoadRepositoryPlans {
            repository_id: self.repository_id,
        }]
    }

    /// Plans changed somewhere (a project's plans moved, or the app reconnected): the Plans tab
    /// reads them again while it is open, and otherwise when it next opens.
    pub(crate) fn plans_changed(&mut self) -> Vec<Effect> {
        if self.tab == RepositoryTab::Plans {
            self.load_plans()
        } else {
            Vec::new()
        }
    }

    #[must_use]
    pub const fn repository_id(&self) -> RepositoryId {
        self.repository_id
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        self.publish.set_online(online);
        self.threads.set_online(online);
        if !online {
            self.plans_loading = false;
            self.loading = false;
            self.writing = None;
            self.pull.set_offline();
        }
    }

    /// The user did something in the Publish form. `repository` is this screen's catalog entry.
    pub(crate) fn publish_input(
        &mut self,
        input: PublishInput,
        repository: Option<&Repository>,
    ) -> Vec<Effect> {
        self.publish.input(input, repository)
    }

    /// Something came back for the Publish form.
    pub(crate) fn publish_event(&mut self, event: publish::Event) -> Vec<Effect> {
        self.publish.update(event)
    }

    /// The repository a finished publish made, once.
    pub(crate) fn take_published(&mut self) -> Option<ot_client::domain::PublishedRepository> {
        self.publish.take_published()
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.loading = true;
        let mut effects = vec![Effect::LoadCheckouts {
            repository_id: self.repository_id,
        }];
        if self.tab == RepositoryTab::Plans {
            effects.extend(self.load_plans());
        }
        effects.extend(self.threads.update(scoped_chats::Event::Refresh));
        effects.push(self.pull.load());
        effects
    }

    fn write(&mut self, repository: Option<&Repository>, write: RepositoryWrite) -> Vec<Effect> {
        let blocked = match &write {
            RepositoryWrite::Rename(name) => self.rename_block(repository, Some(name)),
            RepositoryWrite::Archive => self.archive_block(repository),
            RepositoryWrite::Unarchive => self.unarchive_block(repository),
            RepositoryWrite::Delete => self.delete_block(repository),
            RepositoryWrite::MakePrimary { checkout_id } => {
                self.make_primary_block(repository, *checkout_id)
            }
        };
        if blocked.is_some() {
            return Vec::new();
        }
        let write = match write {
            RepositoryWrite::Rename(name) => RepositoryWrite::Rename(name.trim().to_owned()),
            other => other,
        };
        self.writing = Some(write.clone());
        vec![Effect::WriteRepository {
            repository_id: self.repository_id,
            write,
        }]
    }

    /// `repository` is this screen's entry in the catalog.
    pub(crate) fn update(&mut self, event: Event, repository: Option<&Repository>) -> Vec<Effect> {
        match event {
            Event::Opened | Event::Refresh => self.load(),
            Event::CheckoutsLoaded {
                repository_id,
                checkouts,
            } if repository_id == self.repository_id => {
                self.loading = false;
                self.error = None;
                self.checkouts = Some(checkouts);
                Vec::new()
            }
            Event::LoadFailed {
                repository_id,
                failure,
            } if repository_id == self.repository_id => {
                self.loading = false;
                self.error = failure.display();
                Vec::new()
            }
            Event::RenameTapped { name } => self.write(repository, RepositoryWrite::Rename(name)),
            Event::ArchiveTapped => self.write(repository, RepositoryWrite::Archive),
            Event::UnarchiveTapped => self.write(repository, RepositoryWrite::Unarchive),
            Event::DeleteTapped => {
                self.confirming_delete = false;
                self.write(repository, RepositoryWrite::Delete)
            }
            Event::MakePrimaryTapped { checkout_id } => {
                self.write(repository, RepositoryWrite::MakePrimary { checkout_id })
            }
            Event::AskDelete => {
                self.confirming_delete = self.delete_block(repository).is_none();
                Vec::new()
            }
            Event::CancelDelete => {
                self.confirming_delete = false;
                Vec::new()
            }
            Event::WriteFailed { failure } => {
                let Some(write) = self.writing.take() else {
                    return Vec::new();
                };
                let (title, retry) = match write {
                    RepositoryWrite::Rename(name) => (
                        "Could not rename the repository",
                        Some(Intent::RenameRepository { name }),
                    ),
                    RepositoryWrite::Archive => (
                        "Could not archive the repository",
                        Some(Intent::ArchiveRepository),
                    ),
                    RepositoryWrite::Unarchive => (
                        "Could not restore the repository",
                        Some(Intent::UnarchiveRepository),
                    ),
                    RepositoryWrite::Delete => ("Could not delete the repository", None),
                    RepositoryWrite::MakePrimary { checkout_id } => (
                        "Could not make the checkout primary",
                        Some(Intent::MakeCheckoutPrimary {
                            checkout_id: checkout_id.to_string(),
                        }),
                    ),
                };
                match retry {
                    Some(intent) => Toast::action_failed_retry(
                        title,
                        &failure,
                        intent,
                        RetryTarget::Repository(self.repository_id),
                    ),
                    None => Toast::action_failed(title, &failure),
                }
            }
            Event::Written => {
                self.writing = None;
                // Archiving or renaming changes what the checkouts' list says too.
                self.load()
            }
            Event::PlansLoaded {
                repository_id,
                items,
                total,
            } if repository_id == self.repository_id => {
                self.plans_loading = false;
                self.plans_error = None;
                self.plans = Some(items);
                self.plans_total = total;
                Vec::new()
            }
            Event::PlansLoadFailed {
                repository_id,
                failure,
            } if repository_id == self.repository_id => {
                self.plans_loading = false;
                self.plans_error = failure.display();
                Vec::new()
            }
            Event::Threads {
                repository_id,
                event,
            } if repository_id == self.repository_id => self.threads.update(event),
            Event::Pull {
                repository_id,
                event,
            } if repository_id == self.repository_id => {
                self.pull.update(event, repository, self.online)
            }
            Event::PlanChanged { plan_id } => {
                let listed = self.plans.iter().flatten().any(|p| p.plan.id == plan_id);
                if listed && !self.plans_loading {
                    self.plans_changed()
                } else {
                    Vec::new()
                }
            }
            Event::CheckoutsLoaded { .. }
            | Event::LoadFailed { .. }
            | Event::PlansLoaded { .. }
            | Event::PlansLoadFailed { .. }
            | Event::Threads { .. }
            | Event::Pull { .. } => Vec::new(),
        }
    }

    /// What the Plans tab says instead of rows; `None` while there are plans.
    fn plans_empty(&self) -> Option<String> {
        match (&self.plans, &self.plans_error) {
            (Some(plans), _) if !plans.is_empty() => None,
            (_, Some(error)) => Some(error.clone()),
            (Some(_), None) => Some("No plans in this repository yet".to_owned()),
            (None, None) if self.online => Some("Loading plans\u{2026}".to_owned()),
            (None, None) => {
                Some("Connect to the daemon to see this repository\u{2019}s plans".to_owned())
            }
        }
    }

    fn write_block(&self, repository: Option<&Repository>) -> Option<String> {
        if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if repository.is_none() {
            Some("The repository has not loaded".to_owned())
        } else if self.writing.is_some() {
            Some("Saving…".to_owned())
        } else {
            None
        }
    }

    /// `name` is the new name; `None` asks only whether renaming is possible at all.
    fn rename_block(&self, repository: Option<&Repository>, name: Option<&str>) -> Option<String> {
        self.write_block(repository).or_else(|| {
            let name = name?.trim();
            if name.is_empty() {
                Some("A repository needs a name".to_owned())
            } else if repository.is_some_and(|r| r.name == name) {
                Some("That is already its name".to_owned())
            } else {
                None
            }
        })
    }

    /// Why the checkout `id` cannot become the primary, if it cannot: only a loaded clone can,
    /// and not while a run works in it or in the primary (the daemon refuses that too).
    fn make_primary_block(
        &self,
        repository: Option<&Repository>,
        id: CheckoutId,
    ) -> Option<String> {
        self.write_block(repository).or_else(|| {
            let checkouts = self.checkouts.as_deref().unwrap_or_default();
            let Some(clone) = checkouts.iter().find(|c| c.id == id) else {
                return Some("The checkout has not loaded".to_owned());
            };
            if clone.kind != CheckoutKind::Clone {
                return Some("Only a clone can become the primary".to_owned());
            }
            let in_use = checkouts
                .iter()
                .any(|c| c.busy && (c.id == id || c.kind == CheckoutKind::Primary));
            in_use.then(|| MAKE_PRIMARY_IN_USE.to_owned())
        })
    }

    fn archive_block(&self, repository: Option<&Repository>) -> Option<String> {
        self.write_block(repository).or_else(|| {
            repository
                .is_some_and(|r| r.archived_at.is_some())
                .then(|| "Already archived".to_owned())
        })
    }

    fn unarchive_block(&self, repository: Option<&Repository>) -> Option<String> {
        self.write_block(repository).or_else(|| {
            repository
                .is_some_and(|r| r.archived_at.is_none())
                .then(|| "Not archived".to_owned())
        })
    }

    fn delete_block(&self, repository: Option<&Repository>) -> Option<String> {
        self.write_block(repository)
            .or_else(|| match &self.checkouts {
                None => Some("Loading its checkouts…".to_owned()),
                Some(checkouts) if !checkouts.is_empty() => Some(format!(
                    "It has history ({}). Archive it instead.",
                    count_of(checkouts.len() as u32, "checkout", "checkouts")
                )),
                Some(_) => None,
            })
    }

    /// `now`: the clock, in ms, for the Threads tab's last-activity labels.
    pub(crate) fn view(
        &self,
        catalog: &Catalog,
        list: &RepositoriesList,
        now: i64,
    ) -> RepositoryDetailView {
        let repository = catalog.repository(self.repository_id);
        let mut ordered: Vec<&Checkout> = self.checkouts.iter().flatten().collect();
        ordered.sort_by_key(|c| (checkout_kind_rank(c.kind), c.path.as_str()));
        let checkouts: Vec<CheckoutRowView> = ordered
            .into_iter()
            .map(|c| {
                let make_primary_shown = c.kind == CheckoutKind::Clone;
                let make_primary_disabled_reason = make_primary_shown
                    .then(|| self.make_primary_block(repository, c.id))
                    .flatten();
                CheckoutRowView {
                    id: c.id.to_string(),
                    name: c.display_name.clone(),
                    path: c.path.clone(),
                    kind_label: checkout_kind_label(c.kind).to_owned(),
                    branch: c.branch.clone(),
                    branch_label: c.branch.as_ref().map(|b| format!("On {b}")),
                    rail_detail: checkout_rail_detail(c),
                    busy: c.busy,
                    can_make_primary: make_primary_shown && make_primary_disabled_reason.is_none(),
                    make_primary_shown,
                    make_primary_disabled_reason,
                    make_primary_label: "Make primary".to_owned(),
                }
            })
            .collect();
        let busy_count = checkouts.iter().filter(|c| c.busy).count();
        let (rename, archive, unarchive, delete) = (
            self.rename_block(repository, None),
            self.archive_block(repository),
            self.unarchive_block(repository),
            self.delete_block(repository),
        );
        let not_found = repository.is_none() && !catalog.is_stale();
        let remote_url = repository.and_then(|r| r.remote_url.clone());
        let stepper = {
            let ids = ordered_ids(catalog, list);
            let id = self.repository_id.to_string();
            ids.iter()
                .position(|i| *i == id)
                .and_then(|at| StepperView::around(&ids, at, "K", "J"))
        };
        let toolbar_stepper = stepper.as_ref().filter(|s| s.can_step()).map(|s| {
            s.toolbar("repository", |direction| Intent::RepositoryDetail {
                input: RepositoryDetailInput::Step { direction },
            })
        });
        let threads = self.threads.view(now);
        let tabs = RepositoryTab::ALL
            .into_iter()
            .map(|tab| RepositoryTabView {
                tab,
                label: tab.label().to_owned(),
                count: match tab {
                    RepositoryTab::Checkouts => {
                        self.checkouts.is_some().then_some(checkouts.len() as u32)
                    }
                    RepositoryTab::Plans => self.plans.is_some().then_some(self.plans_total),
                    RepositoryTab::Threads => threads.count,
                    RepositoryTab::AgentSetup | RepositoryTab::Skills => None,
                },
                selected: tab == self.tab,
                placeholder: false,
                placeholder_message: None,
            })
            .collect();
        let properties = RepositoryPropertiesView {
            name: repository.map_or_else(String::new, |r| r.name.clone()),
            can_rename: rename.is_none(),
            rename_disabled_reason: rename.clone(),
            host: remote_url
                .as_deref()
                .and_then(host_of)
                .unwrap_or("Local")
                .to_owned(),
            default_branch: repository.and_then(|r| r.default_branch.clone()),
            issue_tracker: None,
            can_copy_remote: remote_url.is_some(),
            copy_remote_label: "Copy remote".to_owned(),
            copy_remote_accessibility: remote_url
                .as_deref()
                .map(|url| format!("Copy remote {url}"))
                .unwrap_or_default(),
            copy_remote_name: "remote".to_owned(),
            remote_url: remote_url.clone(),
        };
        let toolbar = {
            let id = self.repository_id.to_string();
            let archived = repository.is_some_and(|r| r.archived_at.is_some());
            let mut more = Vec::new();
            if archived {
                let mut action = ToolbarActionView::new("Unarchive", Intent::UnarchiveRepository);
                if let Some(reason) = &unarchive {
                    action = action.disabled(reason.clone());
                }
                more.push(action);
            } else {
                let mut action = ToolbarActionView::new("Archive", Intent::ArchiveRepository);
                if let Some(reason) = &archive {
                    action = action.disabled(reason.clone());
                }
                more.push(action);
            }
            let mut delete_action = ToolbarActionView::new(
                "Delete repository",
                Intent::RepositoryDetail {
                    input: RepositoryDetailInput::AskDelete,
                },
            );
            if let Some(reason) = &delete {
                delete_action = delete_action.disabled(reason.clone());
            }
            more.push(delete_action);
            let mut secondary = vec![ToolbarActionView::new(
                "Issues",
                Intent::OpenIssues {
                    repository_id: Some(id),
                },
            )];
            if let Some(url) = remote_url.as_deref().and_then(github_url_of) {
                secondary.push(ToolbarActionView::new(
                    "Open on GitHub",
                    Intent::OpenUrl { url },
                ));
            }
            RouteToolbarView {
                breadcrumb: Some(BreadcrumbView::new(
                    vec![CrumbView::new(
                        "Repositories",
                        Intent::OpenTab {
                            tab: Tab::Repositories,
                        },
                    )],
                    repository.map_or_else(|| "Repository".to_owned(), |r| r.name.clone()),
                )),
                stepper: toolbar_stepper.clone(),
                secondary,
                more,
                primary: Some(PrimaryActionView::new(ToolbarActionView::new(
                    "Start a thread",
                    Intent::NewThreadIn {
                        repository_id: Some(self.repository_id.to_string()),
                        project_id: None,
                    },
                ))),
                ..RouteToolbarView::default()
            }
        };
        let delete_confirm = self.confirming_delete.then(|| RepositoryDeleteConfirmView {
            title: "Delete this repository?".to_owned(),
            message: "This cannot be undone.".to_owned(),
            confirm_label: "Delete repository".to_owned(),
            cancel_label: "Cancel".to_owned(),
        });
        let unread = RepositorySkillsScreen::new(self.repository_id);
        let archived = repository.is_some_and(|r| r.archived_at.is_some());
        let labels = RepositoryDetailLabelsView {
            archived: "Archived".to_owned(),
            working: "Working\u{2026}".to_owned(),
            tabs: "Repository".to_owned(),
            checkouts_title: "Checkouts".to_owned(),
            checkouts_empty: if self.loading {
                "Loading checkouts\u{2026}"
            } else {
                "No checkouts"
            }
            .to_owned(),
            in_use: "In use".to_owned(),
            plans_empty: self.plans_empty(),
            rail: "Repository properties".to_owned(),
            properties_title: "Properties".to_owned(),
            name: "Name".to_owned(),
            rename: "Rename".to_owned(),
            rename_field: "Repository name".to_owned(),
            save: "Save".to_owned(),
            host: "Host".to_owned(),
            default_branch: "Default branch".to_owned(),
            issue_tracker: "Issue tracker".to_owned(),
            projects_title: "Projects".to_owned(),
            projects_empty: "This repository is not in a project".to_owned(),
            rail_checkouts_empty: if self.loading {
                "Loading\u{2026}"
            } else {
                "None"
            }
            .to_owned(),
            archive: "Archive".to_owned(),
            unarchive: "Unarchive".to_owned(),
            delete: "Delete".to_owned(),
            action_notes: [
                if archived {
                    unarchive.as_ref().map(|r| format!("Unarchive is off: {r}"))
                } else {
                    archive.as_ref().map(|r| format!("Archive is off: {r}"))
                },
                delete.as_ref().map(|r| format!("Delete is off: {r}")),
            ]
            .into_iter()
            .flatten()
            .collect(),
        };
        let mut view = RepositoryDetailView {
            meta: Vec::new(),
            labels,
            skills: unread.list_view(&[], None, 0),
            skills_card: unread.card_view(&[]),
            skill: None,
            toolbar,
            delete_confirm,
            tab: self.tab,
            tabs,
            plans: self
                .plans
                .iter()
                .flatten()
                .map(|item| plan_row(item, catalog))
                .collect(),
            threads,
            properties,
            stepper,
            toolbar_stepper,
            key_hints: vec![
                RepositoryKeyHintView::new("K", "previous repository"),
                RepositoryKeyHintView::new("J", "next repository"),
                RepositoryKeyHintView::new("Esc", "back"),
            ],
            repository_id: self.repository_id.to_string(),
            name: repository.map_or_else(
                || {
                    if not_found {
                        "Repository".to_owned()
                    } else {
                        "Loading…".to_owned()
                    }
                },
                |r| r.name.clone(),
            ),
            owner: remote_url.as_deref().and_then(owner_of),
            remote_url,
            default_branch: repository.and_then(|r| r.default_branch.clone()),
            archived,
            busy: busy_count > 0,
            busy_label: (busy_count > 0).then(|| {
                format!(
                    "A run is working in {busy_count} of {}",
                    count_of(checkouts.len() as u32, "checkout", "checkouts")
                )
            }),
            checkouts,
            projects: catalog
                .projects_of(self.repository_id)
                .into_iter()
                .map(ProjectRefView::of)
                .collect(),
            can_rename: rename.is_none(),
            rename_disabled_reason: rename,
            can_archive: archive.is_none(),
            archive_disabled_reason: archive,
            can_unarchive: unarchive.is_none(),
            unarchive_disabled_reason: unarchive,
            can_delete: delete.is_none(),
            delete_disabled_reason: delete,
            working: self.writing.is_some(),
            loading: self.loading,
            stale: !self.online,
            banner_tone: if self.error.is_some() || not_found {
                Tone::Danger
            } else {
                Tone::Neutral
            },
            banner: if not_found {
                Some("That repository no longer exists".to_owned())
            } else {
                self.error.clone()
            },
            mcp: McpRepositoryView::default(),
            actions: actions::settings::view(None, self.repository_id, &[], None, false, false),
            loop_validation: LoopValidation::new(self.repository_id).view(&[], false),
            browser_sites: RepositoryBrowser::new(self.repository_id).view(false),
            project_config: ProjectConfigBlock::new(self.repository_id).view(&[], false, None),
            hosts: None,
            pull: self.pull.view(repository, self.online, now),
            publish: self.publish.view(repository),
        };
        view.refresh_meta();
        view
    }
}

impl RepositoryDetailView {
    /// Builds the hero's meta line from the rest of the view. Call it again after changing what it
    /// reads (`properties.issue_tracker`).
    pub(crate) fn refresh_meta(&mut self) {
        let projects = self.projects.len() as u32;
        self.meta = [
            Some((self.properties.host.clone(), false)),
            self.default_branch.clone().map(|b| (b, true)),
            (!self.loading || !self.checkouts.is_empty()).then(|| {
                (
                    count_of(self.checkouts.len() as u32, "checkout", "checkouts"),
                    false,
                )
            }),
            Some((
                if projects == 0 {
                    "In no project".to_owned()
                } else {
                    count_of(projects, "project", "projects")
                },
                false,
            )),
            self.properties
                .issue_tracker
                .as_ref()
                .map(|t| (format!("Issues in {t}"), false)),
        ]
        .into_iter()
        .flatten()
        .map(|(text, mono)| RepositoryMetaItemView { text, mono })
        .collect();
    }
}

/// "Primary \u{b7} on main \u{b7} in use": a checkout in the rail.
fn checkout_rail_detail(checkout: &Checkout) -> String {
    let mut parts = vec![checkout_kind_label(checkout.kind).to_owned()];
    if let Some(branch) = &checkout.branch {
        parts.push(format!("on {branch}"));
    }
    if checkout.busy {
        parts.push("in use".to_owned());
    }
    parts.join(" \u{b7} ")
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{CheckoutId, CheckoutKind, UnixMillis, project_palette};

    use super::*;

    fn repo(name: &str) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: Some(format!("https://github.com/o/{name}")),
            default_branch: Some("main".to_owned()),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
            archived_at: None,
        }
    }

    fn checkout(repository_id: RepositoryId, busy: bool) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id,
            kind: CheckoutKind::Primary,
            path: "/code/x".to_owned(),
            branch: Some("main".to_owned()),
            display_name: "x".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy,
            missing_since: None,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    fn plan_here(repository_id: RepositoryId, title: &str) -> PlanListItem {
        let mut plan = crate::testing::plan(title, ot_client::domain::WorkStatus::Pending, 1);
        plan.repository_id = Some(repository_id.to_string());
        PlanListItem {
            plan,
            tasks: Vec::new(),
            task_titles: Vec::new(),
            in_review: Vec::new(),
            queued: None,
            latest_run: None,
        }
    }

    fn tab_count(view: &RepositoryDetailView, tab: RepositoryTab) -> Option<u32> {
        view.tabs
            .iter()
            .find(|t| t.tab == tab)
            .and_then(|t| t.count)
    }

    #[test]
    fn the_plans_tab_loads_the_repositorys_plans_when_it_opens() {
        let r = repo("apex");
        let catalog = catalog(vec![r.clone()]);
        let list = RepositoriesList::default();
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        assert!(
            tab_count(&screen.view(&catalog, &list, 0), RepositoryTab::Plans).is_none(),
            "no count before the tab has loaded"
        );
        assert_eq!(
            screen.set_tab(RepositoryTab::Plans),
            [Effect::LoadRepositoryPlans {
                repository_id: r.id
            }]
        );
        assert!(
            screen.set_tab(RepositoryTab::Plans).is_empty(),
            "already open"
        );
        assert_eq!(
            screen
                .view(&catalog, &list, 0)
                .labels
                .plans_empty
                .as_deref(),
            Some("Loading plans\u{2026}")
        );

        // Empty: the tab says so.
        screen.update(
            Event::PlansLoaded {
                repository_id: r.id,
                items: Vec::new(),
                total: 0,
            },
            Some(&r),
        );
        let view = screen.view(&catalog, &list, 0);
        assert!(view.plans.is_empty());
        assert_eq!(
            view.labels.plans_empty.as_deref(),
            Some("No plans in this repository yet")
        );
        assert_eq!(tab_count(&view, RepositoryTab::Plans), Some(0));

        // Another repository's answer is not this one's.
        let plan = plan_here(r.id, "Ship tabs");
        screen.update(
            Event::PlansLoaded {
                repository_id: RepositoryId::new_v7(),
                items: vec![plan.clone()],
                total: 1,
            },
            Some(&r),
        );
        assert!(screen.view(&catalog, &list, 0).plans.is_empty());

        // Opening the tab again reads them again; the rows are the Plans list's rows.
        screen.set_tab(RepositoryTab::AgentSetup);
        assert_eq!(screen.set_tab(RepositoryTab::Plans).len(), 1);
        screen.update(
            Event::PlansLoaded {
                repository_id: r.id,
                items: vec![plan.clone()],
                total: 7,
            },
            Some(&r),
        );
        let view = screen.view(&catalog, &list, 0);
        assert_eq!(view.plans.len(), 1);
        assert_eq!(view.plans[0].id, plan.plan.id.to_string());
        assert_eq!(view.plans[0].title, "Ship tabs");
        assert_eq!(view.labels.plans_empty, None);
        assert_eq!(
            tab_count(&view, RepositoryTab::Plans),
            Some(7),
            "the page's total"
        );

        // A listed plan's task moving reads the page again; another plan's does not.
        assert_eq!(
            screen.update(
                Event::PlanChanged {
                    plan_id: plan.plan.id
                },
                Some(&r)
            ),
            [Effect::LoadRepositoryPlans {
                repository_id: r.id
            }]
        );
        screen.update(
            Event::PlansLoaded {
                repository_id: r.id,
                items: vec![plan],
                total: 1,
            },
            Some(&r),
        );
        assert!(
            screen
                .update(
                    Event::PlanChanged {
                        plan_id: ot_client::domain::PlanId::new_v7()
                    },
                    Some(&r)
                )
                .is_empty()
        );

        // A refresh reads the open tab's list with the checkouts, and the threads for their count.
        assert_eq!(
            screen.update(Event::Refresh, Some(&r)),
            [
                Effect::LoadCheckouts {
                    repository_id: r.id
                },
                Effect::LoadRepositoryPlans {
                    repository_id: r.id
                },
                Effect::LoadScopedChats {
                    scope: ChatScope::Repository(r.id),
                    token: 1,
                    after: None
                },
                Effect::LoadRepositoryPull {
                    repository_id: r.id
                }
            ]
        );
    }

    #[test]
    fn the_plans_tab_says_why_it_has_nothing() {
        let r = repo("apex");
        let catalog = catalog(vec![r.clone()]);
        let list = RepositoriesList::default();
        let mut screen = RepositoryDetailScreen::new(r.id);
        assert!(screen.set_tab(RepositoryTab::Plans).is_empty(), "offline");
        assert_eq!(
            screen
                .view(&catalog, &list, 0)
                .labels
                .plans_empty
                .as_deref(),
            Some("Connect to the daemon to see this repository\u{2019}s plans")
        );
        screen.set_online(true);
        screen.set_tab(RepositoryTab::AgentSetup);
        screen.set_tab(RepositoryTab::Plans);
        screen.update(
            Event::PlansLoadFailed {
                repository_id: r.id,
                failure: ClientFailure::new(crate::client::FailureKind::Invalid, "no such column"),
            },
            Some(&r),
        );
        let view = screen.view(&catalog, &list, 0);
        assert!(
            view.labels
                .plans_empty
                .is_some_and(|l| l.contains("no such column"))
        );
    }

    #[test]
    fn the_threads_tab_lists_the_repositorys_threads_with_the_page() {
        use crate::chat_list::tests::item;
        use ot_client::Page;
        let r = repo("apex");
        let catalog = catalog(vec![r.clone()]);
        let list = RepositoriesList::default();
        let mut screen = RepositoryDetailScreen::new(r.id);
        let scope = ChatScope::Repository(r.id);
        assert_eq!(scope.filter().repository_id, Some(r.id));

        // Offline the page reads nothing; opening the tab still reads nothing.
        assert!(screen.set_tab(RepositoryTab::Threads).is_empty());
        screen.set_tab(RepositoryTab::AgentSetup);

        // The page reads the threads with the checkouts, so the tab has its count before it opens.
        screen.set_online(true);
        let effects = screen.update(Event::Refresh, Some(&r));
        let load = Effect::LoadScopedChats {
            scope,
            token: 1,
            after: None,
        };
        assert!(effects.contains(&load), "{effects:?}");
        screen.update(
            Event::Threads {
                repository_id: r.id,
                event: scoped_chats::Event::Loaded {
                    token: 1,
                    more: false,
                    page: Page {
                        items: vec![item("mine", 5, false, false)],
                        next: None,
                    },
                    counts: Some(ot_client::domain::ChatCounts {
                        active: 3,
                        ..ot_client::domain::ChatCounts::default()
                    }),
                },
            },
            Some(&r),
        );
        let view = screen.view(&catalog, &list, 0);
        assert_eq!(tab_count(&view, RepositoryTab::Threads), Some(3));

        // Opening the tab shows what loaded without reading it again.
        assert!(screen.set_tab(RepositoryTab::Threads).is_empty());
        let view = screen.view(&catalog, &list, 0);
        assert_eq!(view.threads.rows.len(), 1);
        assert_eq!(view.threads.rows[0].title, "mine");
        assert!(
            view.threads.rows[0].actions.is_empty(),
            "rows are read-only"
        );
        assert_eq!(view.threads.empty_label, None);

        // Another repository's answer does not land here.
        screen.update(
            Event::Threads {
                repository_id: RepositoryId::new_v7(),
                event: scoped_chats::Event::Loaded {
                    token: 1,
                    more: false,
                    page: Page {
                        items: Vec::new(),
                        next: None,
                    },
                    counts: None,
                },
            },
            Some(&r),
        );
        assert_eq!(screen.view(&catalog, &list, 0).threads.rows.len(), 1);
    }

    #[test]
    fn an_empty_repository_says_so_on_its_threads_tab() {
        use ot_client::Page;
        let r = repo("apex");
        let catalog = catalog(vec![r.clone()]);
        let list = RepositoriesList::default();
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        screen.update(Event::Refresh, Some(&r));
        screen.set_tab(RepositoryTab::Threads);
        screen.update(
            Event::Threads {
                repository_id: r.id,
                event: scoped_chats::Event::Loaded {
                    token: 1,
                    more: false,
                    page: Page {
                        items: Vec::new(),
                        next: None,
                    },
                    counts: None,
                },
            },
            Some(&r),
        );
        assert_eq!(
            screen
                .view(&catalog, &list, 0)
                .threads
                .empty_label
                .as_deref(),
            Some("No threads in this repository yet")
        );
    }

    fn catalog(repositories: Vec<Repository>) -> Catalog {
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories,
        });
        catalog
    }

    fn catalog_with_projects(repository: Repository, projects: usize) -> Catalog {
        let summaries = (0..projects)
            .map(|n| {
                let id = ot_client::domain::ProjectId::new_v7();
                ot_client::ProjectSummary {
                    project: ot_client::domain::Project {
                        id,
                        name: format!("Project {n}"),
                        description: None,
                        abbreviation: None,
                        color: project_palette()[0].clone(),
                        avatar_version: None,
                        title_style: None,
                        commit_instructions: None,
                        created_at: UnixMillis(1),
                        updated_at: UnixMillis(1),
                        pinned_at: None,
                        archived_at: None,
                    },
                    repository_ids: vec![repository.id],
                    plan_count: 0,
                    activity: ot_client::PlanActivity::default(),
                }
            })
            .collect();
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: summaries,
            repositories: vec![repository],
        });
        catalog
    }

    fn row_with(projects: usize) -> RepositoryRowView {
        let catalog = catalog_with_projects(repo("apex"), projects);
        let mut view = RepositoriesScreen::new().view(&catalog, true, 0);
        view.rows.remove(0)
    }

    #[test]
    fn a_row_caps_its_badges_at_three_and_counts_the_rest() {
        for (projects, visible, more, meta) in [
            (0, 0, 0, "github.com · main"),
            (1, 1, 0, "github.com · main · 1 project"),
            (3, 3, 0, "github.com · main · 3 projects"),
            (4, 3, 1, "github.com · main · 4 projects"),
            (10, 3, 7, "github.com · main · 10 projects"),
        ] {
            let row = row_with(projects);
            assert_eq!(row.visible_projects.len(), visible, "{projects} projects");
            assert_eq!(row.more_projects, more, "{projects} projects");
            assert_eq!(row.project_names.len(), projects, "{projects} projects");
            assert_eq!(row.meta, meta, "{projects} projects");
        }
        assert_eq!(
            row_with(4).project_names.last().map(String::as_str),
            Some("Project 3")
        );
    }

    #[test]
    fn the_meta_line_names_the_host_whatever_the_remote_looks_like() {
        for (remote, host) in [
            (Some("https://github.com/o/n"), "github.com"),
            (Some("git@github.com:o/n.git"), "github.com"),
            (
                Some("ssh://git@git.example.com:2222/o/n"),
                "git.example.com",
            ),
            (Some("https://www.gitlab.com/o/n"), "gitlab.com"),
            (None, "Local"),
        ] {
            let mut r = repo("n");
            r.remote_url = remote.map(str::to_owned);
            assert_eq!(list::meta_of(&r, 0), format!("{host} · main"), "{remote:?}");
        }
        let mut r = repo("n");
        r.default_branch = None;
        assert_eq!(list::meta_of(&r, 2), "github.com · 2 projects");
    }

    #[test]
    fn the_title_bar_carries_the_pages_actions_and_deleting_asks_first() {
        let r = repo("apex");
        let list = RepositoriesList::default();
        let catalog = catalog(vec![r.clone()]);
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let view = screen.view(&catalog, &list, 0);
        let toolbar = &view.toolbar;
        assert_eq!(
            toolbar
                .breadcrumb
                .as_ref()
                .map(BreadcrumbView::text)
                .as_deref(),
            Some("Repositories / apex")
        );
        let labels: Vec<&str> = toolbar.secondary.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(labels, ["Issues", "Open on GitHub"]);
        assert_eq!(
            toolbar.secondary[1].intent,
            Intent::OpenUrl {
                url: "https://github.com/o/apex".to_owned()
            }
        );
        let more: Vec<&str> = toolbar.more.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(more, ["Archive", "Delete repository"]);
        assert_eq!(
            toolbar.primary.as_ref().map(|p| &p.action.intent),
            Some(&Intent::NewThreadIn {
                repository_id: Some(r.id.to_string()),
                project_id: None,
            }),
            "a thread starts in this repository"
        );
        // Checkouts have not loaded, so Delete says why; asking does nothing yet.
        assert!(!toolbar.more[1].enabled());
        screen.update(Event::AskDelete, catalog.repository(r.id));
        assert!(screen.view(&catalog, &list, 0).delete_confirm.is_none());
        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: Vec::new(),
            },
            catalog.repository(r.id),
        );
        screen.update(Event::AskDelete, catalog.repository(r.id));
        assert!(screen.view(&catalog, &list, 0).delete_confirm.is_some());
        screen.update(Event::CancelDelete, catalog.repository(r.id));
        assert!(screen.view(&catalog, &list, 0).delete_confirm.is_none());
        // A remote that is not GitHub has no "Open on GitHub".
        let mut other = r.clone();
        other.remote_url = Some("https://gitlab.com/o/apex".to_owned());
        let view = screen.view(&self::catalog(vec![other]), &list, 0);
        assert_eq!(view.toolbar.secondary.len(), 1);
    }

    #[test]
    fn a_second_clone_is_labelled_and_listed_after_the_primary() {
        let r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let at = |path: &str, kind: CheckoutKind| Checkout {
            path: path.to_owned(),
            display_name: path.rsplit('/').next().unwrap_or(path).to_owned(),
            kind,
            ..checkout(r.id, false)
        };
        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: vec![
                    at("/code/a-worktree", CheckoutKind::Worktree),
                    at("/code/b-scratch", CheckoutKind::Clone),
                    at("/code/c-apex", CheckoutKind::Primary),
                ],
            },
            Some(&r),
        );
        let view = screen.view(&catalog(vec![r.clone()]), &RepositoriesList::default(), 0);
        let rows: Vec<_> = view
            .checkouts
            .iter()
            .map(|c| (c.name.as_str(), c.kind_label.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("c-apex", "Primary"),
                ("b-scratch", "Clone"),
                ("a-worktree", "Worktree"),
            ]
        );
    }

    #[test]
    fn make_primary_is_a_clones_and_waits_for_runs_in_it_and_the_primary() {
        let r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let at = |path: &str, kind: CheckoutKind, busy: bool| Checkout {
            path: path.to_owned(),
            kind,
            ..checkout(r.id, busy)
        };
        let primary = at("/code/a", CheckoutKind::Primary, true);
        let clone = at("/code/b", CheckoutKind::Clone, false);
        let worktree = at("/code/c", CheckoutKind::Worktree, false);
        let catalog = catalog(vec![r.clone()]);
        let load = |screen: &mut RepositoryDetailScreen, checkouts: Vec<Checkout>| {
            screen.update(
                Event::CheckoutsLoaded {
                    repository_id: r.id,
                    checkouts,
                },
                Some(&r),
            );
        };
        load(
            &mut screen,
            vec![primary.clone(), clone.clone(), worktree.clone()],
        );
        let view = screen.view(&catalog, &RepositoriesList::default(), 0);
        let shown: Vec<_> = view
            .checkouts
            .iter()
            .map(|c| (c.path.as_str(), c.make_primary_shown, c.can_make_primary))
            .collect();
        assert_eq!(
            shown,
            [
                ("/code/a", false, false),
                ("/code/b", true, false),
                ("/code/c", false, false),
            ]
        );
        // A run in the primary blocks the swap too.
        assert_eq!(
            view.checkouts[1].make_primary_disabled_reason.as_deref(),
            Some("In use by a run")
        );
        let tap = |screen: &mut RepositoryDetailScreen, id: CheckoutId| {
            screen.update(Event::MakePrimaryTapped { checkout_id: id }, Some(&r))
        };
        assert_eq!(tap(&mut screen, clone.id), []);
        assert_eq!(tap(&mut screen, worktree.id), []);

        let idle_primary = Checkout {
            busy: false,
            ..primary
        };
        load(&mut screen, vec![idle_primary, clone.clone(), worktree]);
        let view = screen.view(&catalog, &RepositoriesList::default(), 0);
        assert!(view.checkouts[1].can_make_primary);
        assert_eq!(view.checkouts[1].make_primary_disabled_reason, None);
        let write = RepositoryWrite::MakePrimary {
            checkout_id: clone.id,
        };
        assert_eq!(
            tap(&mut screen, clone.id),
            [Effect::WriteRepository {
                repository_id: r.id,
                write: write.clone(),
            }]
        );
        // While it is in flight the action waits; a refusal offers to try again.
        let view = screen.view(&catalog, &RepositoriesList::default(), 0);
        assert_eq!(
            view.checkouts[1].make_primary_disabled_reason.as_deref(),
            Some("Saving…")
        );
        let effects = screen.update(
            Event::WriteFailed {
                failure: ClientFailure::new(
                    crate::client::FailureKind::Invalid,
                    "SKIPPED_ACTIVE_RUN",
                ),
            },
            Some(&r),
        );
        assert!(!effects.is_empty(), "a toast with a retry");
        assert_eq!(tap(&mut screen, clone.id).len(), 1);
        // Once it went through, the checkouts are read again.
        assert!(
            screen
                .update(Event::Written, Some(&r))
                .contains(&Effect::LoadCheckouts {
                    repository_id: r.id
                })
        );
    }

    #[test]
    fn delete_waits_for_the_checkouts_and_is_refused_while_there_is_history() {
        let r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let catalog = catalog(vec![r.clone()]);
        assert!(
            screen
                .update(Event::Opened, Some(&r))
                .contains(&Effect::LoadCheckouts {
                    repository_id: r.id
                })
        );
        let view = screen.view(&catalog, &RepositoriesList::default(), 0);
        assert!(!view.can_delete);
        assert_eq!(
            view.delete_disabled_reason.as_deref(),
            Some("Loading its checkouts…")
        );

        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: vec![checkout(r.id, true), checkout(r.id, false)],
            },
            Some(&r),
        );
        let view = screen.view(&catalog, &RepositoriesList::default(), 0);
        assert!(!view.can_delete && view.can_archive && view.can_rename);
        assert_eq!(
            view.delete_disabled_reason.as_deref(),
            Some("It has history (2 checkouts). Archive it instead.")
        );
        assert_eq!(
            view.busy_label.as_deref(),
            Some("A run is working in 1 of 2 checkouts")
        );
        assert_eq!(screen.update(Event::DeleteTapped, Some(&r)), []);

        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: Vec::new(),
            },
            Some(&r),
        );
        assert!(
            screen
                .view(&catalog, &RepositoriesList::default(), 0)
                .can_delete
        );
        assert_eq!(
            screen.update(Event::DeleteTapped, Some(&r)),
            [Effect::WriteRepository {
                repository_id: r.id,
                write: RepositoryWrite::Delete
            }]
        );
        assert!(
            screen
                .view(&catalog, &RepositoriesList::default(), 0)
                .working
        );
    }

    #[test]
    fn renaming_needs_a_new_non_empty_name_and_archiving_toggles() {
        let mut r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        assert_eq!(
            screen.update(Event::RenameTapped { name: "  ".into() }, Some(&r)),
            []
        );
        assert_eq!(
            screen.update(
                Event::RenameTapped {
                    name: "apex".into()
                },
                Some(&r)
            ),
            []
        );
        assert_eq!(
            screen.update(
                Event::RenameTapped {
                    name: " rocket ".into()
                },
                Some(&r)
            ),
            [Effect::WriteRepository {
                repository_id: r.id,
                write: RepositoryWrite::Rename("rocket".to_owned())
            }]
        );
        let effects = screen.update(
            Event::WriteFailed {
                failure: ClientFailure::new(crate::client::FailureKind::Conflict, "nope"),
            },
            Some(&r),
        );
        assert_eq!(
            screen
                .view(&catalog(vec![r.clone()]), &RepositoriesList::default(), 0)
                .banner,
            None
        );
        assert_eq!(
            effects,
            [Effect::Toast(
                Toast::error("Could not rename the repository", "nope").with_retry(
                    "Retry",
                    Intent::RenameRepository {
                        name: "rocket".to_owned()
                    },
                    RetryTarget::Repository(screen.repository_id())
                )
            )]
        );

        assert_eq!(screen.update(Event::UnarchiveTapped, Some(&r)), []);
        assert_eq!(screen.update(Event::ArchiveTapped, Some(&r)).len(), 1);
        screen.update(Event::Written, Some(&r));
        r.archived_at = Some(UnixMillis(9));
        assert_eq!(screen.update(Event::ArchiveTapped, Some(&r)), []);
        assert_eq!(screen.update(Event::UnarchiveTapped, Some(&r)).len(), 1);
    }

    #[test]
    fn the_meta_line_counts_checkouts_and_projects_in_words() {
        let r = repo("apex");
        let texts = |view: &RepositoryDetailView| -> Vec<String> {
            view.meta.iter().map(|m| m.text.clone()).collect()
        };
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        // While the checkouts load, the page says nothing about them.
        screen.loading = true;
        let view = screen.view(&catalog(vec![r.clone()]), &RepositoriesList::default(), 0);
        assert_eq!(texts(&view), ["github.com", "main", "In no project"]);
        assert!(view.meta[1].mono && !view.meta[0].mono);
        screen.loading = false;
        for (n, checkouts, projects) in [
            (1, "1 checkout", "1 project"),
            (3, "3 checkouts", "3 projects"),
        ] {
            screen.update(
                Event::CheckoutsLoaded {
                    repository_id: r.id,
                    checkouts: (0..n).map(|_| checkout(r.id, false)).collect(),
                },
                Some(&r),
            );
            let mut view = screen.view(
                &catalog_with_projects(r.clone(), n),
                &RepositoriesList::default(),
                0,
            );
            assert_eq!(
                texts(&view),
                ["github.com", "main", checkouts, projects],
                "{n}"
            );
            view.properties.issue_tracker = Some("Linear".to_owned());
            view.refresh_meta();
            assert_eq!(
                texts(&view).last().map(String::as_str),
                Some("Issues in Linear")
            );
        }
    }

    #[test]
    fn the_page_words_follow_loading_and_what_is_busy() {
        let r = repo("apex");
        let mut screen = RepositoryDetailScreen::new(r.id);
        screen.set_online(true);
        let list = RepositoriesList::default();
        screen.loading = true;
        let view = screen.view(&catalog(vec![r.clone()]), &list, 0);
        assert_eq!(view.labels.checkouts_empty, "Loading checkouts\u{2026}");
        assert_eq!(view.labels.rail_checkouts_empty, "Loading\u{2026}");
        screen.loading = false;
        let view = screen.view(&catalog(vec![r.clone()]), &list, 0);
        assert_eq!(view.labels.checkouts_empty, "No checkouts");
        assert_eq!(view.labels.rail_checkouts_empty, "None");
        screen.update(
            Event::CheckoutsLoaded {
                repository_id: r.id,
                checkouts: vec![checkout(r.id, true)],
            },
            Some(&r),
        );
        let view = screen.view(&catalog(vec![r.clone()]), &list, 0);
        assert_eq!(view.checkouts[0].branch_label.as_deref(), Some("On main"));
        assert_eq!(
            view.checkouts[0].rail_detail,
            "Primary \u{b7} on main \u{b7} in use"
        );
        // Delete is off (it has history) and the rail says why; Archive is on, so says nothing.
        assert_eq!(
            view.labels.action_notes,
            ["Delete is off: It has history (1 checkout). Archive it instead."]
        );
        assert_eq!(
            view.properties.copy_remote_accessibility,
            "Copy remote https://github.com/o/apex"
        );
    }

    #[test]
    fn the_list_carries_its_own_labels() {
        let view = RepositoriesScreen::new().view(&catalog(vec![repo("apex")]), true, 0);
        assert_eq!(view.filter_label, "Filter repositories");
        assert_eq!(view.filter_placeholder, "Filter by owner, name or project");
        assert_eq!(
            (view.group_label.as_str(), view.sort_label.as_str()),
            ("Group", "Sort")
        );
        assert_eq!(view.archived_label, "Archived");
        assert_eq!(view.more_add_label, "More ways to add a repository");
    }

    #[test]
    fn writes_are_disabled_offline() {
        let r = repo("apex");
        let screen = RepositoryDetailScreen::new(r.id);
        let view = screen.view(&catalog(vec![r]), &RepositoriesList::default(), 0);
        assert!(!view.can_rename && !view.can_archive);
        assert_eq!(
            view.archive_disabled_reason.as_deref(),
            Some(OFFLINE_REASON)
        );
        assert!(view.stale);
    }

    // ----- the list: tabs, groups, filter, sort, labels -----

    use ot_client::{PlanActivity, ProjectSummary, RepositoryActivity};

    fn repo_at(name: &str, remote: Option<&str>) -> Repository {
        Repository {
            remote_url: remote.map(str::to_owned),
            ..repo(name)
        }
    }

    fn summary(name: &str, linked: &[&Repository]) -> ProjectSummary {
        ProjectSummary {
            project: ot_client::domain::Project {
                id: ot_client::domain::ProjectId::new_v7(),
                name: name.to_owned(),
                description: None,
                abbreviation: None,
                color: project_palette()[0].clone(),
                avatar_version: None,
                title_style: None,
                commit_instructions: None,
                created_at: UnixMillis(1),
                updated_at: UnixMillis(1),
                pinned_at: None,
                archived_at: None,
            },
            repository_ids: linked.iter().map(|r| r.id).collect(),
            plan_count: 0,
            activity: PlanActivity::default(),
        }
    }

    fn activity(
        r: &Repository,
        checkouts: u32,
        missing: u32,
        plans: PlanActivity,
    ) -> RepositoryActivity {
        RepositoryActivity {
            repository_id: r.id,
            checkout_count: checkouts,
            missing_checkout_count: missing,
            plans,
        }
    }

    fn plans(open: u32, running: u32, blocked: u32, at: i64) -> PlanActivity {
        PlanActivity {
            open,
            running,
            blocked,
            last_activity_at: Some(UnixMillis(at)),
        }
    }

    struct Fixture {
        catalog: Catalog,
        apex: Repository,
        web: Repository,
        tool: Repository,
        scratch: Repository,
        old: Repository,
    }

    /// apex and web (openthrottle) and tool (acme) with remotes, scratch without one, and old
    /// (archived). apex and tool are in a project.
    fn fixture() -> Fixture {
        let apex = repo_at("apex", Some("https://github.com/openthrottle/apex"));
        let web = repo_at("web", Some("https://github.com/openthrottle/web"));
        let tool = repo_at("tool", Some("git@github.com:acme/tool.git"));
        let scratch = repo_at("scratch", None);
        let mut old = repo_at("old", Some("https://github.com/acme/old"));
        old.archived_at = Some(UnixMillis(5));
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects: vec![summary("Apex", &[&apex, &tool])],
            repositories: vec![
                apex.clone(),
                web.clone(),
                tool.clone(),
                scratch.clone(),
                old.clone(),
            ],
        });
        catalog.update(crate::catalog::Event::ActivityLoaded {
            activity: vec![
                activity(&apex, 3, 1, plans(3, 2, 1, 9_000)),
                activity(&web, 1, 0, plans(1, 0, 0, 3_000)),
                activity(&tool, 2, 0, PlanActivity::default()),
                activity(&old, 1, 0, PlanActivity::default()),
            ],
        });
        Fixture {
            catalog,
            apex,
            web,
            tool,
            scratch,
            old,
        }
    }

    fn names(view: &RepositoriesView) -> Vec<&str> {
        view.rows.iter().map(|r| r.name.as_str()).collect()
    }

    fn pick(screen: &mut RepositoriesScreen, input: RepositoriesInput) {
        screen.update(input);
    }

    #[test]
    fn the_tabs_split_repositories_and_the_archived_tab_lists_exactly_the_archived_ones() {
        let f = fixture();
        let mut screen = RepositoriesScreen::new();
        let view = screen.view(&f.catalog, true, 0);
        assert_eq!(
            view.tabs
                .iter()
                .map(|t| (t.label.as_str(), t.count, t.selected))
                .collect::<Vec<_>>(),
            [
                ("All", 4, true),
                ("In a project", 2, false),
                ("No project", 2, false),
                ("Archived", 1, false),
            ]
        );
        assert_eq!(names(&view), ["tool", "apex", "web", "scratch"], "by owner");
        for (tab, expected) in [
            (RepositoriesTab::InAProject, vec!["tool", "apex"]),
            (RepositoriesTab::NoProject, vec!["web", "scratch"]),
            (RepositoriesTab::Archived, vec!["old"]),
        ] {
            pick(&mut screen, RepositoriesInput::SetTab { tab });
            let view = screen.view(&f.catalog, true, 0);
            assert_eq!(names(&view), expected, "{tab:?}");
            assert_eq!(view.tab, tab);
        }
        let view = screen.view(&f.catalog, true, 0);
        assert!(view.rows[0].archived && view.rows[0].id == f.old.id.to_string());
    }

    #[test]
    fn tab_counts_ignore_the_filter_but_the_rows_do_not() {
        let f = fixture();
        let mut screen = RepositoriesScreen::new();
        pick(
            &mut screen,
            RepositoriesInput::SetFilter {
                text: " ACME ".to_owned(),
            },
        );
        let view = screen.view(&f.catalog, true, 0);
        assert_eq!(names(&view), ["tool"], "the owner matches");
        assert_eq!(view.tabs[0].count, 4);
        pick(
            &mut screen,
            RepositoriesInput::SetFilter {
                text: "nothing".to_owned(),
            },
        );
        let view = screen.view(&f.catalog, true, 0);
        assert_eq!(
            view.empty_message.as_deref(),
            Some("No repositories match \u{201c}nothing\u{201d}.")
        );
    }

    #[test]
    fn rows_group_by_owner_with_local_last_and_ungroup_on_request() {
        let f = fixture();
        let mut screen = RepositoriesScreen::new();
        let view = screen.view(&f.catalog, true, 0);
        assert_eq!(
            view.groups
                .iter()
                .map(|g| (g.label.as_str(), g.count, g.show_header))
                .collect::<Vec<_>>(),
            [
                ("acme", 1, true),
                ("openthrottle", 2, true),
                ("Local", 1, true)
            ]
        );
        assert_eq!(
            names(&view),
            ["tool", "apex", "web", "scratch"],
            "flat, in drawn order"
        );
        pick(
            &mut screen,
            RepositoriesInput::SetGroupBy {
                group_by: RepositoriesGroupBy::None,
            },
        );
        let view = screen.view(&f.catalog, true, 0);
        assert_eq!(view.groups.len(), 1);
        assert!(!view.groups[0].show_header);
        assert_eq!(names(&view), ["apex", "scratch", "tool", "web"]);
        assert_eq!(
            view.group_choices
                .iter()
                .map(|c| (c.label.as_str(), c.selected))
                .collect::<Vec<_>>(),
            [("Owner", false), ("No grouping", true)]
        );
    }

    #[test]
    fn sorting_by_updated_uses_activity_then_the_repositorys_own_time() {
        let f = fixture();
        let mut screen = RepositoriesScreen::new();
        pick(
            &mut screen,
            RepositoriesInput::SetGroupBy {
                group_by: RepositoriesGroupBy::None,
            },
        );
        pick(
            &mut screen,
            RepositoriesInput::SetSort {
                sort: RepositoriesSort::Updated,
            },
        );
        let view = screen.view(&f.catalog, true, 0);
        // apex 9000, web 3000, then tool and scratch fall back to updated_at 1 (name order).
        assert_eq!(names(&view), ["apex", "web", "scratch", "tool"]);
        assert_eq!(
            view.sort_choices
                .iter()
                .map(|c| (c.label.as_str(), c.selected))
                .collect::<Vec<_>>(),
            [("Name", false), ("Last updated", true)]
        );
    }

    #[test]
    fn a_row_carries_its_owner_open_work_checkouts_and_updated_labels() {
        let f = fixture();
        let view = RepositoriesScreen::new().view(&f.catalog, true, 9_000 + 3 * 3_600_000);
        let row = |name: &str| view.rows.iter().find(|r| r.name == name).expect(name);
        let apex = row("apex");
        assert_eq!(apex.owner.as_deref(), Some("openthrottle"));
        let work = apex.open_work.as_ref().expect("open work");
        assert_eq!(work.label, "2 running \u{b7} 1 blocked");
        assert_eq!(work.tone, Tone::Warning);
        assert_eq!(
            apex.checkouts_label.as_deref(),
            Some("3 checkouts \u{b7} 1 missing")
        );
        assert_eq!(apex.updated_label.as_deref(), Some("3 h ago"));
        assert_eq!(apex.compact.name, "apex");
        assert_eq!(apex.compact.owner.as_deref(), Some("openthrottle"));
        assert_eq!(apex.compact.checkouts_label, apex.checkouts_label);
        let web = row("web");
        assert_eq!(web.open_work.as_ref().map(|w| w.tone), Some(Tone::Neutral));
        assert_eq!(
            web.open_work.as_ref().map(|w| w.label.as_str()),
            Some("1 up next")
        );
        assert_eq!(web.checkouts_label.as_deref(), Some("1 checkout"));
        let tool = row("tool");
        assert!(tool.open_work.is_none() && tool.updated_label.is_none());
        let scratch = row("scratch");
        assert_eq!(scratch.owner, None);
        assert_eq!(
            scratch.checkouts_label, None,
            "no activity row: nothing is claimed"
        );
        assert!(view.columns.open_work && view.columns.checkouts && view.columns.updated);
        assert_eq!(
            view.key_hints
                .iter()
                .map(|h| h.keys.as_str())
                .collect::<Vec<_>>(),
            ["J K", "\u{21b5}", "N", "/"]
        );
    }

    #[test]
    fn a_repository_in_no_project_offers_add_to_a_project() {
        let f = fixture();
        let view = RepositoriesScreen::new().view(&f.catalog, true, 0);
        let add = |name: &str| {
            view.rows
                .iter()
                .find(|r| r.name == name)
                .and_then(|r| r.add_to_project.clone())
        };
        assert_eq!(add("apex"), None, "already in a project");
        let web = add("web").expect("web is in none");
        assert!(web.enabled && web.label == "Add to a project");
        assert_eq!(view.project_choices.len(), 1);
        assert_eq!(view.project_choices[0].name, "Apex");
        // Offline, and without any project, the action says why.
        let offline = RepositoriesScreen::new().view(&f.catalog, false, 0);
        let reason = offline.rows.iter().find_map(|r| {
            r.add_to_project
                .as_ref()
                .and_then(|a| a.disabled_reason.clone())
        });
        assert_eq!(reason.as_deref(), Some(OFFLINE_REASON));
        let mut bare = Catalog::default();
        bare.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![repo("solo")],
        });
        let view = RepositoriesScreen::new().view(&bare, true, 0);
        let add = view.rows[0].add_to_project.as_ref().expect("in none");
        assert!(!add.enabled);
        assert_eq!(
            add.disabled_reason.as_deref(),
            Some("Create a project first")
        );
    }

    #[test]
    fn the_add_menu_has_clone_as_its_primary_action() {
        let f = fixture();
        let view = RepositoriesScreen::new().view(&f.catalog, true, 0);
        assert_eq!(
            view.add_primary.action,
            crate::add_repository::AddAction::Clone
        );
        assert_eq!(
            view.add_secondary
                .iter()
                .map(|a| a.label.as_str())
                .collect::<Vec<_>>(),
            ["Add folder", "New project"]
        );
        assert_eq!(view.add_actions.len(), 3, "the full menu is still there");
        let offline = RepositoriesScreen::new().view(&f.catalog, false, 0);
        assert!(!offline.add_primary.enabled);
    }

    #[test]
    fn empty_tabs_say_why() {
        let f = fixture();
        let mut screen = RepositoriesScreen::new();
        let mut only_archived = Catalog::default();
        only_archived.update(crate::catalog::Event::Loaded {
            projects: Vec::new(),
            repositories: vec![f.old.clone()],
        });
        let view = screen.view(&only_archived, true, 0);
        assert_eq!(
            view.empty_message.as_deref(),
            Some("Every repository is archived")
        );
        assert!(view.empty_actions.is_empty());
        pick(
            &mut screen,
            RepositoriesInput::SetTab {
                tab: RepositoriesTab::InAProject,
            },
        );
        let view = screen.view(&only_archived, true, 0);
        assert_eq!(
            view.empty_message.as_deref(),
            Some("No repository is in a project.")
        );
        let none = screen.view(&catalog(Vec::new()), true, 0);
        assert_eq!(none.empty_actions.len(), 3);
    }

    // ----- the page: tabs, properties, stepping -----

    #[test]
    fn the_page_has_five_tabs_properties_and_steps_along_the_lists_order() {
        let f = fixture();
        let mut list = RepositoriesList::default();
        list.update(RepositoriesInput::SetGroupBy {
            group_by: RepositoriesGroupBy::None,
        });
        let mut screen = RepositoryDetailScreen::new(f.scratch.id);
        screen.set_online(true);
        let view = screen.view(&f.catalog, &list, 0);
        assert_eq!(
            view.tabs
                .iter()
                .map(|t| (t.label.as_str(), t.selected, t.placeholder))
                .collect::<Vec<_>>(),
            [
                ("Agent setup", true, false),
                ("Skills", false, false),
                ("Plans", false, false),
                ("Threads", false, false),
                ("Checkouts", false, false),
            ]
        );
        assert_eq!(
            RepositoryTab::ALL.map(RepositoryTab::label),
            ["Agent setup", "Skills", "Plans", "Threads", "Checkouts"]
        );
        assert!(screen.set_tab(RepositoryTab::Checkouts).is_empty());
        assert_eq!(
            screen.view(&f.catalog, &list, 0).tab,
            RepositoryTab::Checkouts
        );
        assert_eq!(view.properties.host, "Local");
        assert_eq!(view.properties.remote_url, None);
        assert!(!view.properties.can_copy_remote);
        // Name order: apex, scratch, tool, web; scratch is second.
        let stepper = view.stepper.as_ref().expect("in the list");
        assert_eq!((stepper.position, stepper.total), (2, 4));
        assert_eq!(stepper.prev_id, Some(f.apex.id.to_string()));
        assert_eq!(stepper.next_id, Some(f.tool.id.to_string()));
        assert!(view.toolbar_stepper.is_some());
        assert_eq!(view.key_hints[0].keys, "K");

        let web = RepositoryDetailScreen::new(f.web.id).view(&f.catalog, &list, 0);
        let stepper = web.stepper.expect("in the list");
        assert_eq!(stepper.next_id, Some(f.apex.id.to_string()), "wraps");
        assert_eq!(web.properties.host, "github.com");
        assert_eq!(web.properties.default_branch.as_deref(), Some("main"));
        assert_eq!(
            web.properties.remote_url.as_deref(),
            Some("https://github.com/openthrottle/web")
        );
        assert!(web.properties.can_copy_remote);
        // The archived one is not on the All tab: no stepper.
        let old = RepositoryDetailScreen::new(f.old.id).view(&f.catalog, &list, 0);
        assert!(old.stepper.is_none() && old.toolbar_stepper.is_none());
    }

    #[test]
    fn a_failed_activity_load_leaves_the_catalog_and_lists_without_counts() {
        let f = fixture();
        let mut catalog = f.catalog.clone();
        catalog.update(crate::catalog::Event::ActivityLoaded {
            activity: Vec::new(),
        });
        let view = RepositoriesScreen::new().view(&catalog, true, 0);
        assert_eq!(view.rows.len(), 4);
        assert!(
            view.rows
                .iter()
                .all(|r| r.checkouts_label.is_none() && r.open_work.is_none())
        );
        assert!(!view.columns.checkouts);
    }
}
