//! Adding a repository to the daemon: the Add menu and its three flows, Add folder, Clone and New
//! project (plan 9be2c046).
//!
//! The flows are a sheet over the repositories list ([`crate::repositories::RepositoriesView::add`]).
//! Open one with [`AddRepositoryInput::Open`]; every other input changes it; a flow that ends well
//! closes the sheet and the app opens the repository it made. Everything that changes anything is
//! done by the daemon (`repository.addFolder`, `.clone`, `.create`); this model only holds what the
//! user typed and shows what came back.
//!
//! - **Add folder** on the machine the daemon runs on asks the shell for its native folder panel
//!   ([`AddFolderView::panel_request`]) and takes the answer as [`AddRepositoryInput::FolderChosen`].
//!   From another machine it browses the daemon's own folders (`fs.listDirectories`). A folder
//!   that is not a git repository asks first ([`InitialiseView`]), then adds with `initialise`.
//! - **Clone** lists the repositories of a forge account (a debounced search) or takes a pasted
//!   URL, which wins. The clone runs as a daemon job whose events stream in; it can be cancelled.
//!   A repository that is cloned already is not cloned again: the view says where it is and offers
//!   to open it. A destination typed by hand that is another folder makes a second clone, which
//!   otd registers as a clone checkout of the same repository.
//! - **New project** makes a folder with a first commit, and may publish it to a forge too; when
//!   publishing fails the local project stays and the view offers a retry.

use std::time::Duration;

use ot_client::domain::{
    AddedFolder, CloneEvent, CloneStart, CloneState, CloneStatus, CreatedRepository, ForgeKind,
    JobId, NewProjectRemote, PublishedRepository, RemoteRepository, Repository, RepositoryId,
    clone_owner_and_name,
};
use ot_client::{Conflict, DirectoryListing};

use crate::client::{ClientFailure, CloneSource, PublishTarget};
use crate::common::{OFFLINE_REASON, count_of};
use crate::effect::Effect;
use crate::forge_picker::{ForgeEvent, ForgeFlow, ForgePicker, ForgeTabView, OwnerChoiceView};
use crate::publish::{Incomplete, PublishIncompleteView};

/// How many lines of a clone's output are kept.
const OUTPUT_LINES: usize = 200;

/// What can be added. The three entries of the Add menu, and of the empty repositories list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddAction {
    AddFolder,
    Clone,
    NewProject,
}

impl AddAction {
    const ALL: [Self; 3] = [Self::AddFolder, Self::Clone, Self::NewProject];

    const fn label(self) -> &'static str {
        match self {
            Self::AddFolder => "Add folder",
            Self::Clone => "Clone repository",
            Self::NewProject => "New project",
        }
    }
}

/// One entry of the Add menu (or one action of the empty state).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddActionView {
    pub action: AddAction,
    /// "Add folder", "Clone repository" or "New project".
    pub label: String,
    pub enabled: bool,
    pub disabled_reason: Option<String>,
}

/// The Add menu's entries, in order. They all need the daemon.
#[must_use]
pub fn add_actions(online: bool) -> Vec<AddActionView> {
    AddAction::ALL
        .into_iter()
        .map(|action| AddActionView {
            action,
            label: action.label().to_owned(),
            enabled: online,
            disabled_reason: (!online).then(|| OFFLINE_REASON.to_owned()),
        })
        .collect()
}

/// What the user does in an add flow. Inputs that do not apply to the open flow are ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddRepositoryInput {
    /// Open a flow's sheet (from the Add menu or the empty state).
    Open {
        action: AddAction,
    },
    /// Dismiss the sheet. A clone that is running is cancelled.
    Close,
    // ----- Add folder -----
    /// The folder to add: what the native panel returned, or the browser's current folder.
    FolderChosen {
        path: String,
    },
    /// The native panel was dismissed without a choice.
    FolderPanelCancelled,
    /// Show a folder of the daemon's host in the browser; `None` is its home folder.
    BrowseTo {
        path: Option<String>,
    },
    /// Run `git init` and make a first commit in the folder that is not a repository.
    ConfirmInitialise,
    CancelInitialise,
    // ----- Clone and New project -----
    /// Pick a forge by `ForgeTabView::id`. `None` is New project's "no remote".
    SelectForge {
        forge: Option<String>,
    },
    /// Pick an owner by `OwnerChoiceView::id`; `None` is Clone's "All owners" and New project's
    /// default (the first).
    SelectOwner {
        owner: Option<String>,
    },
    /// Where it goes. Empty goes back to the default.
    SetDestination {
        text: String,
    },
    // ----- Clone -----
    /// The search box. The list follows after a pause.
    SetQuery {
        text: String,
    },
    /// Choose a repository of the list.
    PickRepository {
        owner: String,
        name: String,
    },
    /// The URL box. A URL, when there is one, is what is cloned.
    SetUrl {
        text: String,
    },
    StartClone,
    CancelClone,
    /// "Open it" on a repository that is cloned already, or on a project made but not published.
    OpenExisting,
    // ----- New project -----
    SetName {
        text: String,
    },
    SetPrivate {
        private: bool,
    },
    CreateProject,
    /// Publish the project that was made locally when publishing failed.
    RetryPublish,
}

/// What came back.
// One event is alive at a time, and boxing the answers would only add indirection.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Forges and owners, for Clone or New project.
    Forge {
        flow: ForgeFlow,
        event: ForgeEvent,
    },
    RemotesLoaded {
        token: u64,
        result: Result<Vec<RemoteRepository>, ClientFailure>,
    },
    QueryDebounced {
        token: u64,
    },
    DirectoryLoaded {
        token: u64,
        result: Result<DirectoryListing, ClientFailure>,
    },
    FolderAdded {
        token: u64,
        result: Result<AddedFolder, ClientFailure>,
    },
    CloneStarted {
        token: u64,
        result: Result<CloneStart, ClientFailure>,
    },
    /// One event of the clone job's stream.
    CloneEvent {
        job_id: JobId,
        event: CloneEvent,
    },
    /// The job's stream closed.
    CloneStreamEnded {
        job_id: JobId,
    },
    CloneStreamFailed {
        job_id: JobId,
        failure: ClientFailure,
    },
    CloneStatusLoaded {
        job_id: JobId,
        result: Result<CloneStatus, ClientFailure>,
    },
    CloneCancelled {
        job_id: JobId,
        result: Result<CloneStatus, ClientFailure>,
    },
    ProjectCreated {
        token: u64,
        result: Result<CreatedRepository, ClientFailure>,
    },
    ProjectPublished {
        token: u64,
        result: Result<PublishedRepository, ClientFailure>,
    },
}

// ----- views -----

/// The open sheet, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub enum AddRepositoryView {
    AddFolder { view: AddFolderView },
    Clone { view: CloneView },
    NewProject { view: NewProjectView },
}

/// Add folder.
#[derive(Clone, Debug, PartialEq)]
pub struct AddFolderView {
    /// "Add folder".
    pub title: String,
    /// The client is on the daemon's machine: no browser, the shell opens its folder panel.
    pub uses_panel: bool,
    /// Counts the times the shell should open its native folder panel: open it whenever this
    /// changes (0 means never), and answer with `FolderChosen` or `FolderPanelCancelled`.
    pub panel_request: u64,
    /// The daemon's folders, when the client is not on its machine.
    pub browser: Option<FolderBrowserView>,
    /// The folder is not a git repository: ask before initialising it.
    pub initialise: Option<InitialiseView>,
    /// `repository.addFolder` is running.
    pub adding: bool,
    /// What went wrong, inline.
    pub error: Option<String>,
}

/// A folder of the daemon's host, listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderBrowserView {
    /// The folder shown; empty until the first listing arrives.
    pub path: String,
    /// Go up with `BrowseTo { path: parent }`; none at the top.
    pub parent: Option<String>,
    pub entries: Vec<FolderEntryView>,
    /// "No folders here", when the folder has no sub-folders.
    pub empty_label: Option<String>,
    /// The folder held more than the list shows.
    pub truncated: bool,
    /// "Showing the first 1000 folders".
    pub truncated_label: Option<String>,
    pub loading: bool,
    /// "Add this folder": `FolderChosen { path }` for the folder shown.
    pub choose_label: String,
    pub can_choose: bool,
    /// The folder could not be read.
    pub error: Option<String>,
}

/// One child folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderEntryView {
    pub name: String,
    /// Browse into it with `BrowseTo`, or add it with `FolderChosen`.
    pub path: String,
    pub hidden: bool,
    pub is_git_repository: bool,
    pub is_symlink: bool,
    /// The repository registered at this folder.
    pub registered_repository_id: Option<String>,
    /// "Git repository" or "Already added": the mark beside the name.
    pub note: Option<String>,
    /// The daemon could not look into it.
    pub error: Option<String>,
    /// It can be browsed into (no error).
    pub can_open: bool,
}

/// The question before `git init`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitialiseView {
    pub path: String,
    pub file_count: u32,
    /// "Not a git repository. Initialise it and commit its 12 files?"
    pub message: String,
    /// "Initialise": `ConfirmInitialise`.
    pub confirm_label: String,
    /// "Cancel": `CancelInitialise`.
    pub cancel_label: String,
}

/// Clone.
#[derive(Clone, Debug, PartialEq)]
pub struct CloneView {
    /// "Clone repository".
    pub title: String,
    /// One tab per forge; only an `enabled` one can be picked.
    pub forges: Vec<ForgeTabView>,
    pub forges_loading: bool,
    pub forge: Option<String>,
    /// "All owners": the entry before `owners`, for `SelectOwner { owner: None }`.
    pub all_owners_label: String,
    pub owners: Vec<OwnerChoiceView>,
    /// The picked owner; none is all of them.
    pub owner: Option<String>,
    pub query: String,
    pub results: Vec<RemoteRepositoryRowView>,
    pub results_loading: bool,
    /// "No repositories found", or why the list could not be read.
    pub results_message: Option<String>,
    /// The pasted URL; when it is not empty it is what is cloned.
    pub url: String,
    /// Where it will go: the typed folder, or the default (`<repositories root>/<owner>/<name>`).
    pub destination: String,
    pub destination_is_default: bool,
    /// "Clone".
    pub clone_label: String,
    pub can_clone: bool,
    pub clone_disabled_reason: Option<String>,
    pub progress: Option<CloneProgressView>,
    pub already: Option<AlreadyClonedView>,
    pub error: Option<String>,
}

/// One repository of a forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepositoryRowView {
    pub owner: String,
    pub name: String,
    /// `owner/name`.
    pub full_name: String,
    pub private: bool,
    /// "Private" or "Public".
    pub visibility_label: String,
    pub selected: bool,
}

/// A clone job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneProgressView {
    /// "Cloning…", or git's phase ("Receiving objects").
    pub phase: String,
    pub percent: Option<u8>,
    /// The newest output lines, oldest first.
    pub output: Vec<String>,
    /// The job can be cancelled (it has started and has not ended).
    pub can_cancel: bool,
    pub cancelling: bool,
    /// The job ended without a repository (failed): the output stays for reading.
    pub failed: bool,
}

/// The repository is cloned already.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlreadyClonedView {
    pub repository_id: String,
    pub path: String,
    /// "Already cloned at /path".
    pub message: String,
    /// "Open it": `OpenExisting`.
    pub open_label: String,
}

/// New project.
#[derive(Clone, Debug, PartialEq)]
pub struct NewProjectView {
    /// "New project".
    pub title: String,
    pub name: String,
    pub destination: String,
    pub destination_is_default: bool,
    /// One tab per forge for the optional remote.
    pub forges: Vec<ForgeTabView>,
    pub forges_loading: bool,
    /// The forge the project is published to; none is "No remote".
    pub forge: Option<String>,
    /// "No remote": the entry for `SelectForge { forge: None }`.
    pub no_remote_label: String,
    pub owners: Vec<OwnerChoiceView>,
    pub owners_loading: bool,
    /// The owner shown: the picked one, else the first.
    pub owner: Option<String>,
    /// Private is the default.
    pub private: bool,
    /// "Private".
    pub private_label: String,
    /// "Create project".
    pub create_label: String,
    pub can_create: bool,
    pub create_disabled_reason: Option<String>,
    pub creating: bool,
    /// The project was made locally but publishing it failed.
    pub incomplete: Option<PublishIncompleteView>,
    pub error: Option<String>,
}

// ----- state -----

/// A repository the app should open, and put in its catalog when it is whole.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Arrival {
    pub id: RepositoryId,
    pub repository: Option<Repository>,
}

#[derive(Debug)]
struct Browser {
    listing: Option<DirectoryListing>,
    loading: bool,
    error: Option<String>,
    token: u64,
}

#[derive(Debug)]
struct FolderFlow {
    panel: bool,
    browser: Browser,
    adding: bool,
    add_token: u64,
    initialise: Option<(String, u32)>,
    error: Option<String>,
}

#[derive(Debug)]
struct Job {
    /// None while the clone is being started.
    job_id: Option<JobId>,
    phase: Option<String>,
    percent: Option<u8>,
    output: Vec<String>,
    cancelling: bool,
    /// Ended without a repository.
    ended: bool,
}

#[derive(Debug)]
struct CloneFlow {
    picker: ForgePicker,
    query: String,
    query_token: u64,
    list_token: u64,
    loading: bool,
    results: Option<Result<Vec<RemoteRepository>, String>>,
    picked: Option<(String, String)>,
    url: String,
    destination: Option<String>,
    start_token: u64,
    starting: bool,
    job: Option<Job>,
    already: Option<(AddedFolder, String)>,
    error: Option<String>,
}

#[derive(Debug)]
struct ProjectFlow {
    picker: ForgePicker,
    name: String,
    destination: Option<String>,
    private: bool,
    create_token: u64,
    creating: bool,
    /// The project was made at this path and these steps of publishing failed.
    incomplete: Option<(Incomplete, String)>,
    publish_token: u64,
    publishing: bool,
    error: Option<String>,
}

#[derive(Debug)]
enum Flow {
    Folder(Box<FolderFlow>),
    Clone(Box<CloneFlow>),
    Project(Box<ProjectFlow>),
}

/// The add flows' model.
#[derive(Debug)]
pub(crate) struct AddRepository {
    online: bool,
    same_host: bool,
    debounce: Duration,
    flow: Option<Flow>,
    token: u64,
    panel_request: u64,
    arrival: Option<Arrival>,
    /// Where new clones and projects go (the repositories location), for default destinations.
    root: Option<String>,
    /// The root was asked for while this flow is open (see [`Self::wants_root`]).
    root_requested: bool,
}

fn join(root: Option<&str>, tail: &str) -> Option<String> {
    root.map(|root| format!("{}/{tail}", root.trim_end_matches('/')))
}

fn nonempty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

impl CloneFlow {
    fn new() -> Self {
        Self {
            picker: ForgePicker::new(ForgeFlow::Clone, true),
            query: String::new(),
            query_token: 0,
            list_token: 0,
            loading: false,
            results: None,
            picked: None,
            url: String::new(),
            destination: None,
            start_token: 0,
            starting: false,
            job: None,
            already: None,
            error: None,
        }
    }

    /// `owner` and `name` of what will be cloned.
    fn owner_and_name(&self) -> Option<(String, String)> {
        match nonempty(&self.url) {
            Some(url) => clone_owner_and_name(&url),
            None => self.picked.clone(),
        }
    }

    fn source(&self) -> Option<CloneSource> {
        if let Some(url) = nonempty(&self.url) {
            return Some(CloneSource::Url(url));
        }
        let (owner, name) = self.picked.clone()?;
        Some(CloneSource::Forge {
            kind: self.picker.selected()?,
            host: None,
            owner,
            name,
        })
    }

    fn default_destination(&self, root: Option<&str>) -> Option<String> {
        let (owner, name) = self.owner_and_name()?;
        join(root, &format!("{}/{name}", owner.to_lowercase()))
    }

    fn running(&self) -> bool {
        self.starting || self.job.as_ref().is_some_and(|job| !job.ended)
    }

    fn clone_block(&self, online: bool) -> Option<String> {
        if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.running() {
            Some("Cloning…".to_owned())
        } else if self.source().is_none() {
            Some("Enter a URL or pick a repository".to_owned())
        } else {
            None
        }
    }

    fn search(&mut self, token: u64) -> Vec<Effect> {
        let Some(kind) = self.picker.selected() else {
            return Vec::new();
        };
        self.list_token = token;
        self.loading = true;
        vec![Effect::ListRemoteRepositories {
            token,
            kind,
            owner: self.picker.chosen_owner().map(str::to_owned),
            query: nonempty(&self.query),
        }]
    }

    /// Apply a job's state. Returns the repository when the clone finished.
    fn apply_status(&mut self, status: CloneStatus) -> Option<AddedFolder> {
        match status.state {
            CloneState::Queued | CloneState::Running => {
                if let Some(job) = self.job.as_mut() {
                    if status.phase.is_some() {
                        job.phase = status.phase;
                    }
                    if status.percent.is_some() {
                        job.percent = status.percent;
                    }
                    job.output = status.output;
                    trim_output(&mut job.output);
                }
                None
            }
            CloneState::Completed => status.result,
            CloneState::Failed => {
                self.fail(
                    status
                        .error
                        .unwrap_or_else(|| "The clone failed".to_owned()),
                    Some(status.output),
                );
                None
            }
            CloneState::Cancelled => {
                self.job = None;
                None
            }
        }
    }

    fn fail(&mut self, message: String, output: Option<Vec<String>>) {
        if let Some(job) = self.job.as_mut() {
            job.ended = true;
            job.cancelling = false;
            if let Some(output) = output {
                job.output = output;
                trim_output(&mut job.output);
            }
        }
        self.error = Some(message);
    }
}

fn trim_output(lines: &mut Vec<String>) {
    if lines.len() > OUTPUT_LINES {
        lines.drain(..lines.len() - OUTPUT_LINES);
    }
}

impl ProjectFlow {
    fn new() -> Self {
        Self {
            picker: ForgePicker::new(ForgeFlow::NewProject, false),
            name: String::new(),
            destination: None,
            private: true,
            create_token: 0,
            creating: false,
            incomplete: None,
            publish_token: 0,
            publishing: false,
            error: None,
        }
    }

    fn default_destination(&self, root: Option<&str>) -> Option<String> {
        let name = nonempty(&self.name)?;
        join(root, &name)
    }

    fn create_block(&self, online: bool) -> Option<String> {
        let name = self.name.trim();
        if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.creating || self.publishing {
            Some("Creating…".to_owned())
        } else if self.incomplete.is_some() {
            Some("The project is made: retry publishing".to_owned())
        } else if name.is_empty() {
            Some("Enter a name".to_owned())
        } else if name.contains('/') {
            Some("A name cannot contain /".to_owned())
        } else {
            None
        }
    }

    fn remote(&self) -> Option<NewProjectRemote> {
        Some(NewProjectRemote {
            kind: self.picker.selected()?,
            host: None,
            owner: self.picker.chosen_owner().map(str::to_owned),
            private: Some(self.private),
        })
    }
}

impl AddRepository {
    pub(crate) const fn new(same_host: bool, debounce: Duration) -> Self {
        Self {
            online: false,
            same_host,
            debounce,
            flow: None,
            token: 0,
            panel_request: 0,
            arrival: None,
            root: None,
            root_requested: false,
        }
    }

    /// The repositories location, as settings last read it.
    pub(crate) fn set_root(&mut self, root: Option<String>) {
        self.root = root;
    }

    /// Whether to load the repositories location now: a clone or new-project flow is open, so its
    /// default destination is on screen, and the location has not been read (Settings was never
    /// opened, as on a fresh install). Asks once per open flow, so a failed load is not retried in
    /// a loop; closing the flow allows the next one to ask again.
    pub(crate) fn wants_root(&mut self) -> bool {
        let shows_destination = matches!(self.flow, Some(Flow::Clone(_) | Flow::Project(_)));
        if !shows_destination {
            self.root_requested = false;
            return false;
        }
        if self.root.is_some() || !self.online || self.root_requested {
            return false;
        }
        self.root_requested = true;
        true
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online && let Some(Flow::Folder(folder)) = self.flow.as_mut() {
            folder.adding = false;
            folder.browser.loading = false;
        }
        if !online && let Some(Flow::Clone(clone)) = self.flow.as_mut() {
            clone.starting = false;
            clone.loading = false;
        }
        if !online && let Some(Flow::Project(project)) = self.flow.as_mut() {
            project.creating = false;
            project.publishing = false;
        }
    }

    /// The connection is back: follow a clone that was running when it dropped.
    pub(crate) fn reconnected(&self) -> Vec<Effect> {
        match self.flow.as_ref() {
            Some(Flow::Clone(clone)) => clone
                .job
                .as_ref()
                .filter(|job| !job.ended)
                .and_then(|job| job.job_id)
                .map(|job_id| vec![Effect::SubscribeClone { job_id }])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// The repository the finished flow made, once, for the app to show.
    pub(crate) fn take_arrival(&mut self) -> Option<Arrival> {
        self.arrival.take()
    }

    fn next_token(&mut self) -> u64 {
        self.token += 1;
        self.token
    }

    /// The effects that put a flow away: a running clone is stopped.
    fn close(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(Flow::Clone(clone)) = self.flow.take()
            && let Some(job) = &clone.job
        {
            if let Some(job_id) = job.job_id
                && !job.ended
            {
                effects.push(Effect::CancelClone { job_id });
            }
            effects.push(Effect::UnsubscribeClone);
        }
        self.flow = None;
        effects
    }

    fn arrive(&mut self, repository: Repository) {
        self.flow = None;
        self.arrival = Some(Arrival {
            id: repository.id,
            repository: Some(repository),
        });
    }

    pub(crate) fn input(&mut self, input: AddRepositoryInput) -> Vec<Effect> {
        match input {
            AddRepositoryInput::Open { action } => self.open(action),
            AddRepositoryInput::Close => self.close(),
            AddRepositoryInput::FolderChosen { path } => self.folder_chosen(&path),
            AddRepositoryInput::FolderPanelCancelled => {
                if matches!(&self.flow, Some(Flow::Folder(folder)) if folder.panel) {
                    self.flow = None;
                }
                Vec::new()
            }
            AddRepositoryInput::BrowseTo { path } => self.browse(path),
            AddRepositoryInput::ConfirmInitialise => self.confirm_initialise(),
            AddRepositoryInput::CancelInitialise => {
                if let Some(Flow::Folder(folder)) = self.flow.as_mut() {
                    folder.initialise = None;
                }
                Vec::new()
            }
            AddRepositoryInput::SelectForge { forge } => self.select_forge(forge.as_deref()),
            AddRepositoryInput::SelectOwner { owner } => self.select_owner(owner),
            AddRepositoryInput::SetDestination { text } => {
                let text = nonempty(&text);
                match self.flow.as_mut() {
                    Some(Flow::Clone(clone)) => clone.destination = text,
                    Some(Flow::Project(project)) => project.destination = text,
                    _ => {}
                }
                Vec::new()
            }
            AddRepositoryInput::SetQuery { text } => self.set_query(text),
            AddRepositoryInput::PickRepository { owner, name } => {
                if let Some(Flow::Clone(clone)) = self.flow.as_mut()
                    && !clone.running()
                {
                    clone.picked = Some((owner, name));
                    clone.url.clear();
                    clone.already = None;
                    clone.error = None;
                }
                Vec::new()
            }
            AddRepositoryInput::SetUrl { text } => {
                if let Some(Flow::Clone(clone)) = self.flow.as_mut()
                    && !clone.running()
                {
                    clone.url = text;
                    clone.already = None;
                    clone.error = None;
                }
                Vec::new()
            }
            AddRepositoryInput::StartClone => self.start_clone(),
            AddRepositoryInput::CancelClone => self.cancel_clone(),
            AddRepositoryInput::OpenExisting => self.open_existing(),
            AddRepositoryInput::SetName { text } => {
                if let Some(Flow::Project(project)) = self.flow.as_mut()
                    && project.incomplete.is_none()
                {
                    project.name = text;
                    project.error = None;
                }
                Vec::new()
            }
            AddRepositoryInput::SetPrivate { private } => {
                if let Some(Flow::Project(project)) = self.flow.as_mut() {
                    project.private = private;
                }
                Vec::new()
            }
            AddRepositoryInput::CreateProject => self.create_project(),
            AddRepositoryInput::RetryPublish => self.retry_publish(),
        }
    }

    fn open(&mut self, action: AddAction) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        let mut effects = self.close();
        match action {
            AddAction::AddFolder => {
                let mut folder = FolderFlow {
                    panel: self.same_host,
                    browser: Browser {
                        listing: None,
                        loading: false,
                        error: None,
                        token: 0,
                    },
                    adding: false,
                    add_token: 0,
                    initialise: None,
                    error: None,
                };
                if self.same_host {
                    self.panel_request += 1;
                } else {
                    let token = self.next_token();
                    folder.browser.token = token;
                    folder.browser.loading = true;
                    effects.push(Effect::ListDirectories { token, path: None });
                }
                self.flow = Some(Flow::Folder(Box::new(folder)));
            }
            AddAction::Clone => {
                let mut clone = CloneFlow::new();
                effects.extend(clone.picker.load());
                effects.push(Effect::LoadWorktreeSettings {
                    scope: ot_client::domain::SettingsScope::Global,
                });
                self.flow = Some(Flow::Clone(Box::new(clone)));
            }
            AddAction::NewProject => {
                let mut project = ProjectFlow::new();
                effects.extend(project.picker.load());
                effects.push(Effect::LoadWorktreeSettings {
                    scope: ot_client::domain::SettingsScope::Global,
                });
                self.flow = Some(Flow::Project(Box::new(project)));
            }
        }
        effects
    }

    // ----- Add folder -----

    fn folder_chosen(&mut self, path: &str) -> Vec<Effect> {
        let Some(path) = nonempty(path) else {
            return Vec::new();
        };
        if !self.online {
            return Vec::new();
        }
        let token = self.next_token();
        let Some(Flow::Folder(folder)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if folder.adding {
            return Vec::new();
        }
        folder.adding = true;
        folder.add_token = token;
        folder.error = None;
        folder.initialise = None;
        vec![Effect::AddFolder {
            token,
            path,
            initialise: false,
        }]
    }

    fn confirm_initialise(&mut self) -> Vec<Effect> {
        let token = self.next_token();
        let Some(Flow::Folder(folder)) = self.flow.as_mut() else {
            return Vec::new();
        };
        let Some((path, _)) = folder.initialise.take() else {
            return Vec::new();
        };
        if !self.online || folder.adding {
            return Vec::new();
        }
        folder.adding = true;
        folder.add_token = token;
        folder.error = None;
        vec![Effect::AddFolder {
            token,
            path,
            initialise: true,
        }]
    }

    fn browse(&mut self, path: Option<String>) -> Vec<Effect> {
        let token = self.next_token();
        let Some(Flow::Folder(folder)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if folder.panel || !self.online {
            return Vec::new();
        }
        folder.browser.token = token;
        folder.browser.loading = true;
        folder.browser.error = None;
        vec![Effect::ListDirectories {
            token,
            path: path.and_then(|p| nonempty(&p)),
        }]
    }

    // ----- Clone and New project -----

    fn select_forge(&mut self, forge: Option<&str>) -> Vec<Effect> {
        let kind = match forge.map(str::parse::<ForgeKind>) {
            None => None,
            Some(Ok(kind)) => Some(kind),
            Some(Err(_)) => return Vec::new(),
        };
        let token = self.next_token();
        match self.flow.as_mut() {
            Some(Flow::Clone(clone)) => {
                let Some(kind) = kind else {
                    return Vec::new();
                };
                if clone.running() || !clone.picker.usable(kind) {
                    return Vec::new();
                }
                let changed = clone.picker.selected() != Some(kind);
                let mut effects = clone.picker.select(Some(kind));
                if changed {
                    clone.picked = None;
                    clone.results = None;
                    effects.extend(clone.search(token));
                }
                effects
            }
            Some(Flow::Project(project)) => {
                if project.incomplete.is_some() {
                    return Vec::new();
                }
                project.picker.select(kind)
            }
            _ => Vec::new(),
        }
    }

    fn select_owner(&mut self, owner: Option<String>) -> Vec<Effect> {
        let token = self.next_token();
        match self.flow.as_mut() {
            Some(Flow::Clone(clone)) => {
                if clone.running() {
                    return Vec::new();
                }
                let before = clone.picker.chosen_owner().map(str::to_owned);
                clone.picker.select_owner(owner);
                if clone.picker.chosen_owner().map(str::to_owned) == before {
                    return Vec::new();
                }
                clone.picked = None;
                clone.search(token)
            }
            Some(Flow::Project(project)) => {
                if project.incomplete.is_none() {
                    project.picker.select_owner(owner);
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn set_query(&mut self, text: String) -> Vec<Effect> {
        let token = self.next_token();
        let delay = self.debounce;
        let Some(Flow::Clone(clone)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if clone.query == text {
            return Vec::new();
        }
        clone.query = text;
        clone.query_token = token;
        vec![Effect::RepositoryDebounce { token, delay }]
    }

    fn start_clone(&mut self) -> Vec<Effect> {
        let token = self.next_token();
        let online = self.online;
        let Some(Flow::Clone(clone)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if clone.clone_block(online).is_some() {
            return Vec::new();
        }
        let Some(source) = clone.source() else {
            return Vec::new();
        };
        clone.start_token = token;
        clone.starting = true;
        clone.already = None;
        clone.error = None;
        clone.job = Some(Job {
            job_id: None,
            phase: None,
            percent: None,
            output: Vec::new(),
            cancelling: false,
            ended: false,
        });
        vec![Effect::StartClone {
            token,
            source,
            destination: clone.destination.clone(),
        }]
    }

    fn cancel_clone(&mut self) -> Vec<Effect> {
        let Some(Flow::Clone(clone)) = self.flow.as_mut() else {
            return Vec::new();
        };
        let Some(job) = clone.job.as_mut() else {
            return Vec::new();
        };
        match job.job_id {
            Some(job_id) if !job.ended && !job.cancelling => {
                job.cancelling = true;
                vec![Effect::CancelClone { job_id }]
            }
            _ => Vec::new(),
        }
    }

    fn open_existing(&mut self) -> Vec<Effect> {
        match self.flow.take() {
            Some(Flow::Clone(clone)) => match clone.already {
                Some((added, _)) => self.arrive(added.repository),
                None => self.flow = Some(Flow::Clone(clone)),
            },
            Some(Flow::Project(project)) => match &project.incomplete {
                Some((incomplete, _)) => {
                    self.arrival = Some(Arrival {
                        id: incomplete.repository_id,
                        repository: None,
                    });
                }
                None => self.flow = Some(Flow::Project(project)),
            },
            other => self.flow = other,
        }
        Vec::new()
    }

    // ----- New project -----

    fn create_project(&mut self) -> Vec<Effect> {
        let token = self.next_token();
        let online = self.online;
        let Some(Flow::Project(project)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if project.create_block(online).is_some() {
            return Vec::new();
        }
        project.create_token = token;
        project.creating = true;
        project.error = None;
        vec![Effect::CreateRepository {
            token,
            name: project.name.trim().to_owned(),
            destination: project.destination.clone(),
            remote: project.remote(),
        }]
    }

    fn retry_publish(&mut self) -> Vec<Effect> {
        let token = self.next_token();
        let online = self.online;
        let Some(Flow::Project(project)) = self.flow.as_mut() else {
            return Vec::new();
        };
        let (Some((incomplete, _)), Some(kind)) = (&project.incomplete, project.picker.selected())
        else {
            return Vec::new();
        };
        if !online || project.publishing {
            return Vec::new();
        }
        let repository_id = incomplete.repository_id;
        project.publishing = true;
        project.publish_token = token;
        project.error = None;
        vec![Effect::PublishRepository {
            flow: ForgeFlow::NewProject,
            token,
            repository_id,
            target: PublishTarget {
                kind,
                host: None,
                owner: project.picker.chosen_owner().map(str::to_owned),
                name: None,
                private: Some(project.private),
            },
        }]
    }

    // ----- results -----

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Forge { flow, event } => self.forge_event(flow, event),
            Event::RemotesLoaded { token, result } => {
                if let Some(Flow::Clone(clone)) = self.flow.as_mut()
                    && token == clone.list_token
                {
                    clone.loading = false;
                    clone.results = Some(result.map_err(|failure| failure.message));
                }
                Vec::new()
            }
            Event::QueryDebounced { token } => {
                let search_token = self.next_token();
                match self.flow.as_mut() {
                    Some(Flow::Clone(clone)) if token == clone.query_token => {
                        clone.search(search_token)
                    }
                    _ => Vec::new(),
                }
            }
            Event::DirectoryLoaded { token, result } => {
                if let Some(Flow::Folder(folder)) = self.flow.as_mut()
                    && token == folder.browser.token
                {
                    folder.browser.loading = false;
                    match result {
                        Ok(listing) => {
                            folder.browser.error = None;
                            folder.browser.listing = Some(listing);
                        }
                        Err(failure) => folder.browser.error = failure.display(),
                    }
                }
                Vec::new()
            }
            Event::FolderAdded { token, result } => self.folder_added(token, result),
            Event::CloneStarted { token, result } => self.clone_started(token, result),
            Event::CloneEvent { job_id, event } => self.clone_event(job_id, event),
            Event::CloneStreamEnded { job_id } => {
                match self.flow.as_ref() {
                    Some(Flow::Clone(clone))
                        if clone
                            .job
                            .as_ref()
                            .is_some_and(|job| job.job_id == Some(job_id) && !job.ended) =>
                    {
                        // The stream closed before the job's last event: ask how it stands.
                        vec![Effect::LoadCloneStatus { job_id }]
                    }
                    _ => Vec::new(),
                }
            }
            Event::CloneStreamFailed { job_id, failure } => {
                if let Some(Flow::Clone(clone)) = self.flow.as_mut()
                    && clone.job.as_ref().and_then(|job| job.job_id) == Some(job_id)
                    && let Some(message) = failure.display()
                {
                    clone.fail(message, None);
                }
                Vec::new()
            }
            Event::CloneStatusLoaded { job_id, result } => match result {
                Ok(status) => self.clone_event(job_id, CloneEvent::Snapshot { status }),
                Err(failure) => {
                    if let Some(Flow::Clone(clone)) = self.flow.as_mut()
                        && clone.job.as_ref().and_then(|job| job.job_id) == Some(job_id)
                        && let Some(message) = failure.display()
                    {
                        clone.fail(message, None);
                    }
                    Vec::new()
                }
            },
            Event::CloneCancelled { job_id, result } => {
                if let Some(Flow::Clone(clone)) = self.flow.as_mut()
                    && clone.job.as_ref().and_then(|job| job.job_id) == Some(job_id)
                {
                    match result {
                        Ok(_) => clone.job = None,
                        Err(failure) => {
                            if let Some(job) = clone.job.as_mut() {
                                job.cancelling = false;
                            }
                            clone.error = failure.display();
                        }
                    }
                }
                Vec::new()
            }
            Event::ProjectCreated { token, result } => self.project_created(token, result),
            Event::ProjectPublished { token, result } => self.project_published(token, result),
        }
    }

    fn forge_event(&mut self, flow: ForgeFlow, event: ForgeEvent) -> Vec<Effect> {
        let token = self.next_token();
        match (self.flow.as_mut(), flow) {
            (Some(Flow::Clone(clone)), ForgeFlow::Clone) => {
                let before = clone.picker.selected();
                let mut effects = clone.picker.update(event);
                // The first forge to be picked (or a forge dropped) refreshes the list.
                if clone.picker.selected() != before {
                    clone.picked = None;
                    effects.extend(clone.search(token));
                }
                effects
            }
            (Some(Flow::Project(project)), ForgeFlow::NewProject) => project.picker.update(event),
            _ => Vec::new(),
        }
    }

    fn folder_added(
        &mut self,
        token: u64,
        result: Result<AddedFolder, ClientFailure>,
    ) -> Vec<Effect> {
        let Some(Flow::Folder(folder)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if token != folder.add_token {
            return Vec::new();
        }
        folder.adding = false;
        match result {
            Ok(added) => self.arrive(added.repository),
            Err(failure) => match failure.conflict.as_deref() {
                Some(Conflict::NotARepository { path, file_count }) => {
                    folder.initialise = Some((path.clone(), *file_count));
                    folder.error = None;
                }
                _ => folder.error = failure.display(),
            },
        }
        Vec::new()
    }

    fn clone_started(
        &mut self,
        token: u64,
        result: Result<CloneStart, ClientFailure>,
    ) -> Vec<Effect> {
        let Some(Flow::Clone(clone)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if token != clone.start_token || !clone.starting {
            return Vec::new();
        }
        clone.starting = false;
        match result {
            Ok(CloneStart::Started { job_id, .. }) => {
                if let Some(job) = clone.job.as_mut() {
                    job.job_id = Some(job_id);
                }
                vec![Effect::SubscribeClone { job_id }]
            }
            Ok(CloneStart::Already { result, path }) => {
                clone.job = None;
                clone.already = Some((result, path));
                Vec::new()
            }
            Err(failure) => {
                clone.job = None;
                clone.error = failure.display();
                Vec::new()
            }
        }
    }

    fn clone_event(&mut self, job_id: JobId, event: CloneEvent) -> Vec<Effect> {
        let Some(Flow::Clone(clone)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if clone.job.as_ref().and_then(|job| job.job_id) != Some(job_id) {
            return Vec::new();
        }
        let finished = match event {
            CloneEvent::Snapshot { status } => clone.apply_status(status),
            CloneEvent::Progress { phase, percent } => {
                if let Some(job) = clone.job.as_mut() {
                    job.phase = Some(phase);
                    if percent.is_some() {
                        job.percent = percent;
                    }
                }
                None
            }
            CloneEvent::Output { line } => {
                if let Some(job) = clone.job.as_mut() {
                    job.output.push(line);
                    trim_output(&mut job.output);
                }
                None
            }
            CloneEvent::Finished { result } => Some(result),
            CloneEvent::Failed { message } => {
                clone.fail(message, None);
                None
            }
            CloneEvent::Cancelled => {
                clone.job = None;
                None
            }
        };
        match finished {
            Some(added) => {
                self.arrive(added.repository);
                vec![Effect::UnsubscribeClone]
            }
            None => Vec::new(),
        }
    }

    fn project_created(
        &mut self,
        token: u64,
        result: Result<CreatedRepository, ClientFailure>,
    ) -> Vec<Effect> {
        let root = self.root.clone();
        let Some(Flow::Project(project)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if token != project.create_token {
            return Vec::new();
        }
        project.creating = false;
        match result {
            Ok(created) => {
                let repository = created
                    .published
                    .map_or(created.repository, |published| published.repository);
                self.arrive(repository);
                Vec::new()
            }
            Err(failure) => match Incomplete::from_failure(&failure) {
                Some(incomplete) => {
                    // The project exists on disk and in the daemon: the list should show it.
                    let path = project
                        .destination
                        .clone()
                        .or_else(|| project.default_destination(root.as_deref()))
                        .unwrap_or_default();
                    project.incomplete = Some((incomplete, path));
                    project.error = None;
                    vec![Effect::LoadCatalog]
                }
                None => {
                    project.error = failure.display();
                    Vec::new()
                }
            },
        }
    }

    fn project_published(
        &mut self,
        token: u64,
        result: Result<PublishedRepository, ClientFailure>,
    ) -> Vec<Effect> {
        let Some(Flow::Project(project)) = self.flow.as_mut() else {
            return Vec::new();
        };
        if token != project.publish_token {
            return Vec::new();
        }
        project.publishing = false;
        match result {
            Ok(published) => {
                self.arrive(published.repository);
                Vec::new()
            }
            Err(failure) => {
                match Incomplete::from_failure(&failure) {
                    Some(incomplete) => {
                        let path = project
                            .incomplete
                            .take()
                            .map(|(_, path)| path)
                            .unwrap_or_default();
                        project.incomplete = Some((incomplete, path));
                    }
                    None => project.error = failure.display(),
                }
                Vec::new()
            }
        }
    }

    // ----- view -----

    /// The open sheet.
    pub(crate) fn view(&self) -> Option<AddRepositoryView> {
        let root = self.root.as_deref();
        match self.flow.as_ref()? {
            Flow::Folder(folder) => Some(AddRepositoryView::AddFolder {
                view: self.folder_view(folder),
            }),
            Flow::Clone(clone) => Some(AddRepositoryView::Clone {
                view: self.clone_view(clone, root),
            }),
            Flow::Project(project) => Some(AddRepositoryView::NewProject {
                view: self.project_view(project, root),
            }),
        }
    }

    fn folder_view(&self, folder: &FolderFlow) -> AddFolderView {
        let browser = (!folder.panel).then(|| {
            let listing = folder.browser.listing.as_ref();
            let entries: Vec<FolderEntryView> = listing
                .into_iter()
                .flat_map(|l| &l.entries)
                .map(|entry| FolderEntryView {
                    name: entry.name.clone(),
                    path: entry.path.clone(),
                    hidden: entry.hidden,
                    is_git_repository: entry.is_git_repository,
                    is_symlink: entry.is_symlink,
                    registered_repository_id: entry
                        .registered_repository_id
                        .map(|id| id.to_string()),
                    note: if entry.registered_repository_id.is_some() {
                        Some("Already added".to_owned())
                    } else if entry.is_git_repository {
                        Some("Git repository".to_owned())
                    } else {
                        None
                    },
                    error: entry.error.clone(),
                    can_open: entry.error.is_none(),
                })
                .collect();
            let truncated = listing.is_some_and(|l| l.truncated);
            let shown = entries.len() as u32;
            FolderBrowserView {
                path: listing.map(|l| l.path.clone()).unwrap_or_default(),
                parent: listing.and_then(|l| l.parent.clone()),
                empty_label: (listing.is_some() && entries.is_empty() && !folder.browser.loading)
                    .then(|| "No folders here".to_owned()),
                entries,
                truncated,
                truncated_label: truncated
                    .then(|| format!("Showing the first {}", count_of(shown, "folder", "folders"))),
                loading: folder.browser.loading,
                choose_label: "Add this folder".to_owned(),
                can_choose: self.online && listing.is_some() && !folder.adding,
                error: folder.browser.error.clone(),
            }
        });
        AddFolderView {
            title: AddAction::AddFolder.label().to_owned(),
            uses_panel: folder.panel,
            panel_request: self.panel_request,
            browser,
            initialise: folder
                .initialise
                .as_ref()
                .map(|(path, file_count)| InitialiseView {
                    path: path.clone(),
                    file_count: *file_count,
                    message: format!(
                        "Not a git repository. Initialise it and commit its {}?",
                        count_of(*file_count, "file", "files")
                    ),
                    confirm_label: "Initialise".to_owned(),
                    cancel_label: "Cancel".to_owned(),
                }),
            adding: folder.adding,
            error: folder.error.clone(),
        }
    }

    fn clone_view(&self, clone: &CloneFlow, root: Option<&str>) -> CloneView {
        let url_set = nonempty(&clone.url).is_some();
        let default = clone.default_destination(root);
        let block = clone.clone_block(self.online);
        let results = clone
            .results
            .iter()
            .flat_map(|r| r.as_ref().ok())
            .flatten()
            .map(|repo| RemoteRepositoryRowView {
                owner: repo.owner.clone(),
                name: repo.name.clone(),
                full_name: format!("{}/{}", repo.owner, repo.name),
                private: repo.private,
                visibility_label: if repo.private { "Private" } else { "Public" }.to_owned(),
                selected: !url_set
                    && clone
                        .picked
                        .as_ref()
                        .is_some_and(|(o, n)| *o == repo.owner && *n == repo.name),
            })
            .collect::<Vec<_>>();
        let results_message = match &clone.results {
            Some(Err(message)) => Some(message.clone()),
            Some(Ok(list)) if list.is_empty() && !clone.loading => {
                Some("No repositories found".to_owned())
            }
            _ => clone.picker.error(),
        };
        CloneView {
            title: AddAction::Clone.label().to_owned(),
            forges: clone.picker.tabs(),
            forges_loading: clone.picker.probing(),
            forge: clone.picker.selected().map(|k| k.as_str().to_owned()),
            all_owners_label: "All owners".to_owned(),
            owners: clone.picker.owner_views(false),
            owner: clone.picker.chosen_owner().map(str::to_owned),
            query: clone.query.clone(),
            results,
            results_loading: clone.loading,
            results_message,
            url: clone.url.clone(),
            destination: clone.destination.clone().or(default).unwrap_or_default(),
            destination_is_default: clone.destination.is_none(),
            clone_label: "Clone".to_owned(),
            can_clone: block.is_none(),
            clone_disabled_reason: block,
            progress: clone.job.as_ref().map(|job| CloneProgressView {
                phase: job.phase.clone().unwrap_or_else(|| "Cloning…".to_owned()),
                percent: job.percent,
                output: job.output.clone(),
                can_cancel: job.job_id.is_some() && !job.ended && !job.cancelling,
                cancelling: job.cancelling,
                failed: job.ended,
            }),
            already: clone
                .already
                .as_ref()
                .map(|(added, path)| AlreadyClonedView {
                    repository_id: added.repository.id.to_string(),
                    path: path.clone(),
                    message: format!("Already cloned at {path}"),
                    open_label: "Open it".to_owned(),
                }),
            error: clone.error.clone(),
        }
    }

    fn project_view(&self, project: &ProjectFlow, root: Option<&str>) -> NewProjectView {
        let block = project.create_block(self.online);
        let default = project.default_destination(root);
        NewProjectView {
            title: AddAction::NewProject.label().to_owned(),
            name: project.name.clone(),
            destination: project.destination.clone().or(default).unwrap_or_default(),
            destination_is_default: project.destination.is_none(),
            forges: project.picker.tabs(),
            forges_loading: project.picker.probing(),
            forge: project.picker.selected().map(|k| k.as_str().to_owned()),
            no_remote_label: "No remote".to_owned(),
            owners: project.picker.owner_views(true),
            owners_loading: project.picker.owners_loading(),
            owner: project.picker.shown_owner().map(str::to_owned),
            private: project.private,
            private_label: "Private".to_owned(),
            create_label: "Create project".to_owned(),
            can_create: block.is_none(),
            create_disabled_reason: block,
            creating: project.creating,
            incomplete: project.incomplete.as_ref().map(|(incomplete, path)| {
                incomplete.view(
                    Some(path),
                    self.online && !project.publishing && project.picker.selected().is_some(),
                    project.publishing,
                )
            }),
            error: project.error.clone().or_else(|| project.picker.error()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(same_host: bool) -> AddRepository {
        let mut add = AddRepository::new(same_host, Duration::from_millis(5));
        add.set_online(true);
        add.set_root(Some("~/Development/".to_owned()));
        add
    }

    fn clone_view(add: &AddRepository) -> Option<CloneView> {
        match add.view()? {
            AddRepositoryView::Clone { view } => Some(view),
            _ => None,
        }
    }

    #[test]
    fn nothing_opens_offline_and_the_native_panel_is_asked_for_each_time() {
        let mut add = AddRepository::new(true, Duration::ZERO);
        let open = AddRepositoryInput::Open {
            action: AddAction::AddFolder,
        };
        assert_eq!(add.input(open.clone()), []);
        assert!(add.view().is_none());

        add.set_online(true);
        assert_eq!(add.input(open.clone()), []);
        for expected in [1, 2] {
            let Some(AddRepositoryView::AddFolder { view }) = add.view() else {
                panic!("no folder sheet");
            };
            assert_eq!((view.uses_panel, view.panel_request), (true, expected));
            assert!(view.browser.is_none());
            add.input(AddRepositoryInput::Close);
            add.input(open.clone());
        }
    }

    #[test]
    fn an_unread_repositories_location_is_asked_for_once_per_destination_sheet() {
        let mut add = AddRepository::new(true, Duration::ZERO);
        add.set_online(true);
        assert!(!add.wants_root(), "no sheet, nothing to show");
        add.input(AddRepositoryInput::Open {
            action: AddAction::AddFolder,
        });
        assert!(
            !add.wants_root(),
            "adding a folder shows no default destination"
        );
        add.input(AddRepositoryInput::Close);

        add.input(AddRepositoryInput::Open {
            action: AddAction::Clone,
        });
        assert!(add.wants_root());
        assert!(!add.wants_root(), "asked already while this sheet is open");
        add.input(AddRepositoryInput::Close);
        assert!(!add.wants_root());

        add.input(AddRepositoryInput::Open {
            action: AddAction::NewProject,
        });
        assert!(add.wants_root(), "a new sheet asks again");
        add.set_root(Some("~/.openthrottle/repositories".to_owned()));
        add.input(AddRepositoryInput::Close);
        assert!(!add.wants_root());
        add.input(AddRepositoryInput::Open {
            action: AddAction::Clone,
        });
        assert!(!add.wants_root(), "a known location is not read again");
    }

    #[test]
    fn the_destination_follows_the_source_until_it_is_typed_and_empty_goes_back() {
        let mut add = model(true);
        add.input(AddRepositoryInput::Open {
            action: AddAction::Clone,
        });
        add.input(AddRepositoryInput::PickRepository {
            owner: "OpenThrottle".to_owned(),
            name: "apex".to_owned(),
        });
        let view = clone_view(&add).expect("clone sheet");
        // The owner is lower-cased in the default, and the root's trailing slash is not doubled.
        assert_eq!(view.destination, "~/Development/openthrottle/apex");
        assert!(view.destination_is_default);

        add.input(AddRepositoryInput::SetDestination {
            text: " /tmp/mine ".to_owned(),
        });
        let view = clone_view(&add).expect("clone sheet");
        assert_eq!(view.destination, "/tmp/mine");
        assert!(!view.destination_is_default);

        add.input(AddRepositoryInput::SetDestination {
            text: "  ".to_owned(),
        });
        let view = clone_view(&add).expect("clone sheet");
        assert!(view.destination_is_default);
    }

    #[test]
    fn a_pasted_url_wins_and_picking_again_clears_it() {
        let mut add = model(true);
        add.input(AddRepositoryInput::Open {
            action: AddAction::Clone,
        });
        assert_eq!(
            clone_view(&add).and_then(|v| v.clone_disabled_reason),
            Some("Enter a URL or pick a repository".to_owned())
        );
        add.input(AddRepositoryInput::PickRepository {
            owner: "octo".to_owned(),
            name: "rig".to_owned(),
        });
        add.input(AddRepositoryInput::SetUrl {
            text: "https://gitlab.com/group/proj".to_owned(),
        });
        let view = clone_view(&add).expect("clone sheet");
        assert_eq!(view.destination, "~/Development/group/proj");
        add.input(AddRepositoryInput::PickRepository {
            owner: "octo".to_owned(),
            name: "rig".to_owned(),
        });
        let view = clone_view(&add).expect("clone sheet");
        assert_eq!(view.url, "");
        assert_eq!(view.destination, "~/Development/octo/rig");
    }

    #[test]
    fn a_search_pause_that_was_superseded_asks_for_nothing() {
        let mut add = model(true);
        add.input(AddRepositoryInput::Open {
            action: AddAction::Clone,
        });
        let first = add.input(AddRepositoryInput::SetQuery { text: "a".into() });
        let second = add.input(AddRepositoryInput::SetQuery { text: "ab".into() });
        let token = |effects: &[Effect]| match effects {
            [Effect::RepositoryDebounce { token, .. }] => *token,
            other => panic!("not a debounce: {other:?}"),
        };
        // No forge is picked yet (the probe has not answered), so even the current pause has
        // nothing to search; the superseded one certainly does not.
        assert_eq!(
            add.update(Event::QueryDebounced {
                token: token(&first)
            }),
            []
        );
        assert_eq!(
            add.update(Event::QueryDebounced {
                token: token(&second)
            }),
            []
        );
    }

    #[test]
    fn a_new_project_needs_a_plain_name() {
        let mut add = model(true);
        add.input(AddRepositoryInput::Open {
            action: AddAction::NewProject,
        });
        let reason = |add: &AddRepository| match add.view() {
            Some(AddRepositoryView::NewProject { view }) => view.create_disabled_reason,
            _ => None,
        };
        assert_eq!(reason(&add).as_deref(), Some("Enter a name"));
        add.input(AddRepositoryInput::SetName {
            text: "a/b".to_owned(),
        });
        assert_eq!(reason(&add).as_deref(), Some("A name cannot contain /"));
        assert_eq!(add.input(AddRepositoryInput::CreateProject), []);
        add.input(AddRepositoryInput::SetName {
            text: " scratch ".to_owned(),
        });
        assert_eq!(reason(&add), None);
        let effects = add.input(AddRepositoryInput::CreateProject);
        assert!(matches!(
            effects.as_slice(),
            [Effect::CreateRepository { name, destination: None, remote: None, .. }] if name == "scratch"
        ));
    }
}
