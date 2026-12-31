//! A project's context (plan 3ec070a7, extends ADR-25): the Specs, Designs and Threads its plans'
//! prompts are fed, on the project's page.
//!
//! The model sits inside the project's detail ([`crate::projects::ProjectDetailScreen`]) and its
//! view is that screen's `context`. It holds the items as last listed (without their text), and the
//! sheet that adds or edits one. A feed toggle, a move and a delete show at once and are undone by
//! reading the list again when the daemon refuses; while any is on its way no list answer is taken,
//! so an older one cannot undo what the user just did.
//!
//! **Missing.** A file's item is marked "Missing" when its repository was deleted, is no longer
//! linked to the project or has no folder on disk. Whether the file itself exists depends on the
//! branch a run works on, so only the run knows ("(missing: path)" in its prompt).
//!
//! The picture of a design is never held here once saved: the sheet says whether there is one.

mod attach;

use ot_client::domain::{
    ChatId, Checkout, CheckoutId, CheckoutKind, ContextError, ContextItem, ContextItemId,
    ContextItemPatch, ContextKind, ContextSource, ContextSourceKind, NewContextItem,
    NewContextSource, Patch, ProjectId, RepositoryId, UnixMillis, check_context_image,
};
use ot_client::{ContextItemSummary, ContextSourceSummary};

pub(crate) use attach::ContextAttach;
pub use attach::{ContextAttachInput, ContextAttachProjectView, ContextAttachView};

use crate::Intent;
use crate::automation_worktrees::format_bytes;
use crate::automations::relative_time;
use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, Tone};
use crate::context_media::{ContextMedia, ContextPreviewView, Media, MediaTarget};
use crate::effect::Effect;
use crate::project_folders::missing_repositories;
use crate::projects::RepositoryChoiceView;
use crate::route_toolbar::ToolbarActionView;
use crate::stepper::StepDirection;
use crate::toasts::Toast;

/// How many files the path field suggests.
pub const FILE_MATCHES: u32 = 8;

/// What the user can do with the project's context. A UI sends these through
/// `Intent::ProjectContext`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextInput {
    /// A group's Add button: open the sheet for a new item.
    OpenAdd {
        kind: ContextKind,
    },
    /// Open the sheet on an item; its text is read first.
    OpenEdit {
        item_id: String,
    },
    CloseSheet,
    /// The sheet's fields. `SetBody` is the markdown, or a thread's summary.
    SetTitle {
        text: String,
    },
    /// Where a new Spec or Design comes from.
    SetSource {
        source: ContextSourceKind,
    },
    SetBody {
        text: String,
    },
    SetUrl {
        text: String,
    },
    SetRepository {
        repository_id: String,
    },
    /// Typing the path also searches the repository's files (`path_matches`).
    SetPath {
        text: String,
    },
    /// A suggestion was picked: as `SetPath`, and the field shows it.
    PickPath {
        path: String,
    },
    SetChatFilter {
        text: String,
    },
    PickChat {
        chat_id: String,
    },
    SetFeedsPlans {
        on: bool,
    },
    /// A design's picture, already scaled down.
    SetImage {
        bytes: Vec<u8>,
    },
    RemoveImage,
    Save,
    /// A row's "Feed into plans".
    SetItemFeedsPlans {
        item_id: String,
        on: bool,
    },
    /// Drop an item before another of its kind; last of them with none.
    Move {
        item_id: String,
        before: Option<String>,
    },
    /// One place up or down among its kind.
    MoveBy {
        item_id: String,
        direction: StepDirection,
    },
    /// Fetch the URL again, or summarize the thread again.
    Refresh {
        item_id: String,
    },
    /// Stop the summary being written.
    CancelRefresh {
        item_id: String,
    },
    /// Ask before deleting (`delete_confirm`).
    AskDelete {
        item_id: String,
    },
    ConfirmDelete,
    CancelDelete,
}

/// What a save writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextSave {
    Create(NewContextItem),
    Update {
        id: ContextItemId,
        /// `None` when only the picture changed.
        patch: Option<ContextItemPatch>,
    },
}

/// What a save does to a design's picture.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ContextImageChange {
    #[default]
    Keep,
    Set(Vec<u8>),
    Remove,
}

/// One write made from a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContextWrite {
    SetFeedsPlans { id: ContextItemId, on: bool },
    Reorder { ids: Vec<ContextItemId> },
    Delete { id: ContextItemId },
    Refresh { id: ContextItemId },
    CancelRefresh { id: ContextItemId },
}

impl ContextWrite {
    /// The item a refresh is for. A URL's takes as long as the page does, so it does not hold up
    /// the list as the other writes do.
    const fn refreshing(&self) -> Option<ContextItemId> {
        match self {
            Self::Refresh { id } => Some(*id),
            _ => None,
        }
    }
}

/// What can happen to the project's context. The answers to its effects come wrapped in
/// `projects::Event::Context`, which names the project.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The project came into view, or its context changed: list the items.
    Load,
    Input {
        input: ContextInput,
        /// The project's active repositories by name, for a new file's default.
        repositories: Vec<RepositoryId>,
    },
    Loaded {
        generation: u64,
        outcome: Result<Vec<ContextItemSummary>, ClientFailure>,
    },
    /// The item the sheet `seq` edits; `None` when it is gone.
    ItemLoaded {
        seq: u64,
        outcome: Result<Option<Box<ContextItem>>, ClientFailure>,
    },
    FilesFound {
        generation: u64,
        paths: Vec<String>,
    },
    ChatsFound {
        generation: u64,
        outcome: Result<Vec<(ChatId, String)>, ClientFailure>,
    },
    Saved {
        seq: u64,
        /// The item, and why its picture could not be saved when it could not.
        outcome: Result<(Box<ContextItem>, Option<ClientFailure>), ClientFailure>,
    },
    Wrote {
        write: ContextWrite,
        outcome: Result<(), ClientFailure>,
    },
    /// A chat moved on or was deleted: an item made from it may be stale now.
    ChatChanged {
        chat_id: ChatId,
    },
    /// What an item shows came back (`Effect::LoadContextMedia`).
    MediaLoaded {
        item_id: ContextItemId,
        updated_at: UnixMillis,
        media: Media,
    },
}

/// A badge on a row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextBadgeView {
    pub label: String,
    pub tone: Tone,
}

/// One item, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextRowView {
    pub id: String,
    pub title: String,
    /// "Written here", "File", "Link" or "Thread".
    pub source_label: String,
    /// The file, the address, or when the thread was summarized.
    pub detail: Option<String>,
    /// Image, Stale, Missing, Source deleted, Summarizing…
    pub badges: Vec<ContextBadgeView>,
    /// Why the last summary, or the last fetch of a link, failed.
    pub problem: Option<String>,
    /// "Added by agent" when an agent made the item, not the user (plan 01a26736).
    pub added_by: Option<String>,
    pub feeds_plans: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    pub can_move_up: bool,
    pub can_move_down: bool,
    /// "Refresh snapshot" or "Regenerate summary"; none for a source that keeps no copy.
    pub refresh_label: Option<String>,
    pub can_refresh: bool,
    /// A summary is being written: offer to stop it.
    pub can_cancel_refresh: bool,
    /// "Open thread" or "Open link".
    pub open: Option<ToolbarActionView>,
    /// A visual or an image design, drawn under the title.
    pub preview: Option<ContextPreviewView>,
}

/// The items of one kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextGroupView {
    pub kind: ContextKind,
    /// "Specs", "Designs", "Threads".
    pub label: String,
    pub count: u32,
    /// "Add spec".
    pub add_label: String,
    /// What the group says while it has no item.
    pub empty_label: String,
    pub rows: Vec<ContextRowView>,
}

/// A source a new item could have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextSourceChoiceView {
    pub source: ContextSourceKind,
    pub label: String,
    pub selected: bool,
}

/// A thread that could be attached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextChatChoiceView {
    pub id: String,
    pub title: String,
    pub selected: bool,
}

/// The add and edit sheet. Its fields are uncontrolled: draw `name`, `body`, `url` and `path` as
/// initial values, keyed by `seq` (and `path` by `path_epoch`, which moves when a file is picked).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextSheetView {
    pub seq: u64,
    /// "Add a spec", "Edit design".
    pub heading: String,
    pub kind: ContextKind,
    /// The item being edited is still being read: draw no field.
    pub loading: bool,
    /// What a new Spec or Design may come from; empty when there is nothing to choose.
    pub sources: Vec<ContextSourceChoiceView>,
    /// Which fields to draw.
    pub source: ContextSourceKind,
    pub name: String,
    /// The title it gets when none is typed.
    pub name_placeholder: String,
    /// The markdown, or a thread's summary.
    pub body: String,
    pub url: String,
    /// "Fetching the page…", "Fetched 2 h ago · 12 KB", "Not fetched yet".
    pub url_status: Option<String>,
    pub repositories: Vec<RepositoryChoiceView>,
    pub repository_id: Option<String>,
    pub path: String,
    pub path_epoch: u64,
    pub path_matches: Vec<String>,
    pub chats: Vec<ContextChatChoiceView>,
    /// Said in place of the chats: "Loading threads…", "No thread matches".
    pub chats_label: Option<String>,
    /// Editing a thread that already has a chat: show the summary, not the picker.
    pub shows_summary: bool,
    /// The item can have a picture.
    pub takes_image: bool,
    /// "A picture is attached", and so on.
    pub image_label: Option<String>,
    /// A picture was picked here and not saved yet.
    pub image_pending: bool,
    pub can_remove_image: bool,
    pub feeds_plans: bool,
    pub saving: bool,
    pub save_label: String,
    pub can_save: bool,
    pub save_disabled_reason: Option<String>,
    pub error: Option<String>,
}

/// The question before an item is deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextDeleteConfirmView {
    pub title: String,
    pub message: String,
    pub confirm_label: String,
}

/// The project's context, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectContextView {
    /// Specs, Designs and Threads, always all three.
    pub groups: Vec<ContextGroupView>,
    /// How many items there are, once they were read.
    pub count: Option<u32>,
    pub loading: bool,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub error: Option<String>,
    pub sheet: Option<ContextSheetView>,
    pub delete_confirm: Option<ContextDeleteConfirmView>,
}

#[derive(Clone, Debug)]
struct ChatChoice {
    id: ChatId,
    title: String,
}

/// The add or edit sheet.
#[derive(Debug)]
struct Sheet {
    seq: u64,
    kind: ContextKind,
    source: ContextSourceKind,
    /// The item being edited.
    editing: Option<ContextItemId>,
    /// It, once read.
    original: Option<Box<ContextItem>>,
    title: String,
    body: String,
    url: String,
    repository_id: Option<RepositoryId>,
    path: String,
    path_epoch: u64,
    /// The search whose answer the sheet wants.
    files_wanted: u64,
    matches: Vec<String>,
    chat: Option<ChatChoice>,
    chats_wanted: u64,
    /// `None` until they were first read.
    chats: Option<Vec<ChatChoice>>,
    image: ContextImageChange,
    feeds_plans: bool,
    saving: bool,
    error: Option<String>,
}

impl Sheet {
    fn new(seq: u64, kind: ContextKind) -> Self {
        Self {
            seq,
            kind,
            source: if kind == ContextKind::Thread {
                ContextSourceKind::Thread
            } else {
                ContextSourceKind::Authored
            },
            editing: None,
            original: None,
            title: String::new(),
            body: String::new(),
            url: String::new(),
            repository_id: None,
            path: String::new(),
            path_epoch: 0,
            files_wanted: 0,
            matches: Vec::new(),
            chat: None,
            chats_wanted: 0,
            chats: None,
            image: ContextImageChange::Keep,
            feeds_plans: true,
            saving: false,
            error: None,
        }
    }

    /// Fill the fields from the item being edited.
    fn fill(&mut self, item: Box<ContextItem>) {
        self.title.clone_from(&item.title);
        self.feeds_plans = item.feeds_plans;
        self.source = item.source.kind();
        match &item.source {
            ContextSource::Authored { body, .. } => self.body.clone_from(body),
            ContextSource::RepoFile {
                repository_id,
                path,
            } => {
                self.repository_id = *repository_id;
                self.path.clone_from(path);
            }
            ContextSource::Url { url, .. } => self.url.clone_from(url),
            ContextSource::Thread {
                chat_id, summary, ..
            } => {
                self.chat = Some(ChatChoice {
                    id: *chat_id,
                    title: item.title.clone(),
                });
                self.body = summary.clone().unwrap_or_default();
            }
            // Its HTML is fixed when attached: only the title and `feeds_plans` are edited.
            ContextSource::Visual { .. } => {}
        }
        self.original = Some(item);
    }

    fn loading(&self) -> bool {
        self.editing.is_some() && self.original.is_none()
    }

    /// The title an item gets when none is typed: its file's name, its page's address or its
    /// thread's title.
    fn derived_title(&self) -> String {
        match self.source {
            ContextSourceKind::Authored => String::new(),
            ContextSourceKind::RepoFile => {
                let path = self.path.trim();
                path.rsplit('/').next().unwrap_or(path).to_owned()
            }
            ContextSourceKind::Url => short_url(self.url.trim()).to_owned(),
            ContextSourceKind::Visual => String::new(),
            ContextSourceKind::Thread => self
                .chat
                .as_ref()
                .map(|c| c.title.clone())
                .unwrap_or_default(),
        }
    }

    fn effective_title(&self) -> String {
        let typed = self.title.trim();
        if typed.is_empty() {
            self.derived_title()
        } else {
            typed.to_owned()
        }
    }

    /// The item has a picture, or will once saved.
    fn has_image(&self) -> bool {
        match &self.image {
            ContextImageChange::Set(_) => true,
            ContextImageChange::Remove => false,
            ContextImageChange::Keep => matches!(
                self.original.as_ref().map(|i| &i.source),
                Some(ContextSource::Authored {
                    has_image: true,
                    ..
                })
            ),
        }
    }

    fn takes_image(&self) -> bool {
        self.kind == ContextKind::Design && self.source == ContextSourceKind::Authored
    }

    /// The sheet's item, or what is wrong with it in plain words.
    fn draft(&self, project_id: ProjectId) -> Result<NewContextItem, String> {
        let source = match self.source {
            ContextSourceKind::Authored => {
                if self.body.trim().is_empty() && !(self.takes_image() && self.has_image()) {
                    return Err(if self.takes_image() {
                        "Write something or choose a picture".to_owned()
                    } else {
                        "Write something".to_owned()
                    });
                }
                NewContextSource::Authored {
                    body: self.body.clone(),
                }
            }
            ContextSourceKind::RepoFile => {
                let repository_id = self
                    .repository_id
                    .ok_or_else(|| "Choose a repository".to_owned())?;
                let path = self.path.trim();
                if path.is_empty() {
                    return Err("Choose a file".to_owned());
                }
                NewContextSource::RepoFile {
                    repository_id,
                    path: path.to_owned(),
                }
            }
            ContextSourceKind::Url => {
                let url = self.url.trim();
                if url.is_empty() {
                    return Err("Enter a web address".to_owned());
                }
                NewContextSource::Url {
                    url: url.to_owned(),
                }
            }
            // A visual is attached from the thread that showed it, never typed into this sheet.
            ContextSourceKind::Visual => {
                return Err("Attach a visual from the thread that showed it".to_owned());
            }
            ContextSourceKind::Thread => NewContextSource::Thread {
                chat_id: self
                    .chat
                    .as_ref()
                    .map(|c| c.id)
                    .ok_or_else(|| "Choose a thread".to_owned())?,
            },
        };
        let item = NewContextItem {
            owner: project_id.into(),
            kind: self.kind,
            title: self.effective_title(),
            source,
            feeds_plans: self.feeds_plans,
        };
        item.validate().map_err(|e| plain(&e))?;
        Ok(item)
    }

    /// What changed of the item being edited; `None` when nothing did.
    fn patch(&self, original: &ContextItem, draft: &NewContextItem) -> Option<ContextItemPatch> {
        let mut patch = ContextItemPatch {
            title: (draft.title != original.title).then(|| draft.title.clone()),
            feeds_plans: (draft.feeds_plans != original.feeds_plans).then_some(draft.feeds_plans),
            ..ContextItemPatch::default()
        };
        match (&draft.source, &original.source) {
            (NewContextSource::Authored { body }, ContextSource::Authored { body: before, .. })
                if body != before =>
            {
                patch.body = text_patch(body);
            }
            (
                NewContextSource::RepoFile {
                    repository_id,
                    path,
                },
                ContextSource::RepoFile {
                    repository_id: repository_before,
                    path: path_before,
                },
            ) => {
                patch.repository_id =
                    (*repository_before != Some(*repository_id)).then_some(*repository_id);
                patch.path = (path != path_before).then(|| path.clone());
            }
            (NewContextSource::Url { url }, ContextSource::Url { url: before, .. })
                if url != before =>
            {
                patch.url = Some(url.clone());
            }
            (NewContextSource::Thread { .. }, ContextSource::Thread { summary, .. })
                if summary.as_deref().unwrap_or_default() != self.body =>
            {
                patch.summary = text_patch(&self.body);
            }
            _ => {}
        }
        (patch != ContextItemPatch::default()).then_some(patch)
    }

    /// Why the draft cannot be saved.
    fn block(&self, project_id: ProjectId, online: bool) -> Option<String> {
        if !online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.saving {
            Some("Saving…".to_owned())
        } else if self.loading() {
            Some("Loading…".to_owned())
        } else {
            let draft = match self.draft(project_id) {
                Ok(draft) => draft,
                Err(reason) => return Some(reason),
            };
            let original = self.original.as_ref()?;
            let patch = self.patch(original, &draft)?;
            patch.validate(self.source).err().map(|error| plain(&error))
        }
    }
}

fn text_patch(text: &str) -> Patch<String> {
    if text.trim().is_empty() {
        Patch::Clear
    } else {
        Patch::Set(text.to_owned())
    }
}

/// A rule an item breaks, as the sheet says it.
fn plain(error: &ContextError) -> String {
    match error {
        ContextError::TitleBlank => "Give it a title".to_owned(),
        ContextError::TooLarge { max, .. } => {
            format!("That is too long: at most {} KB", max / 1024)
        }
        ContextError::Path(_) => {
            "Use a path inside the repository, such as docs/spec.md".to_owned()
        }
        ContextError::Url(_) => "Use an http or https address".to_owned(),
        ContextError::ImageType => "Use a PNG, JPEG or WebP picture".to_owned(),
        other => other.to_string(),
    }
}

/// An address without its scheme and trailing slash.
fn short_url(url: &str) -> &str {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    rest.strip_suffix('/').unwrap_or(rest)
}

const fn group_label(kind: ContextKind) -> &'static str {
    match kind {
        ContextKind::Spec => "Specs",
        ContextKind::Design => "Designs",
        ContextKind::Thread => "Threads",
    }
}

const fn noun(kind: ContextKind) -> &'static str {
    match kind {
        ContextKind::Spec => "spec",
        ContextKind::Design => "design",
        ContextKind::Thread => "thread",
    }
}

const KINDS: [ContextKind; 3] = [ContextKind::Spec, ContextKind::Design, ContextKind::Thread];

/// The sources a Spec or Design chooses from.
const SOURCES: [(ContextSourceKind, &str); 3] = [
    (ContextSourceKind::Authored, "Write it here"),
    (ContextSourceKind::RepoFile, "Repository file"),
    (ContextSourceKind::Url, "Web page"),
];

/// The project's context model.
#[derive(Debug)]
pub struct ProjectContext {
    project_id: ProjectId,
    online: bool,
    items: Option<Vec<ContextItemSummary>>,
    /// Counts the reads and sheets, so a late answer is told from the one wanted.
    counter: u64,
    /// The list read whose answer is wanted.
    list_wanted: Option<u64>,
    /// Something changed while a read was out: read again when it lands.
    list_again: bool,
    /// Writes on their way that the list already shows.
    pending: u32,
    /// The URL items being fetched again.
    fetching: Vec<ContextItemId>,
    sheet: Option<Sheet>,
    deleting: Option<ContextItemId>,
    error: Option<String>,
    media: ContextMedia,
}

impl ProjectContext {
    #[must_use]
    pub fn new(project_id: ProjectId) -> Self {
        Self {
            project_id,
            online: false,
            items: None,
            counter: 0,
            list_wanted: None,
            list_again: false,
            pending: 0,
            fetching: Vec::new(),
            sheet: None,
            deleting: None,
            error: None,
            media: ContextMedia::default(),
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.list_wanted = None;
            self.list_again = false;
            self.pending = 0;
            self.fetching.clear();
            self.deleting = None;
            // What was typed stays.
            if let Some(sheet) = &mut self.sheet {
                sheet.saving = false;
            }
        }
    }

    /// How many items there are, once they were read.
    pub(crate) fn count(&self) -> Option<u32> {
        self.items
            .as_ref()
            .map(|items| u32::try_from(items.len()).unwrap_or(u32::MAX))
    }

    const fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    fn item(&self, id: ContextItemId) -> Option<&ContextItemSummary> {
        self.items.iter().flatten().find(|i| i.id == id)
    }

    fn load(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        // The last write to land reads the list.
        if self.pending > 0 {
            return Vec::new();
        }
        if self.list_wanted.is_some() {
            self.list_again = true;
            return Vec::new();
        }
        let generation = self.next();
        self.list_wanted = Some(generation);
        vec![Effect::LoadProjectContext {
            project_id: self.project_id,
            generation,
        }]
    }

    fn write(&mut self, write: ContextWrite) -> Vec<Effect> {
        if let Some(id) = write.refreshing() {
            self.fetching.push(id);
        } else {
            self.pending += 1;
            // An answer read before this write no longer stands.
            self.list_wanted = None;
            self.list_again = false;
        }
        vec![Effect::WriteProjectContext {
            project_id: self.project_id,
            write,
        }]
    }

    pub(crate) fn update(&mut self, event: Event, checkouts: &[Checkout]) -> Vec<Effect> {
        match event {
            Event::Load => self.load(),
            Event::Input {
                input,
                repositories,
            } => self.input(input, &repositories, checkouts),
            Event::Loaded {
                generation,
                outcome,
            } => {
                if self.list_wanted != Some(generation) {
                    return Vec::new();
                }
                self.list_wanted = None;
                match outcome {
                    Ok(items) => {
                        self.error = None;
                        self.items = Some(items);
                    }
                    Err(failure) => self.error = failure.display(),
                }
                let mut effects = self.items.as_ref().map_or_else(Vec::new, |items| {
                    self.media
                        .request(MediaTarget::Project(self.project_id), items)
                });
                if std::mem::take(&mut self.list_again) {
                    effects.extend(self.load());
                }
                effects
            }
            Event::MediaLoaded {
                item_id,
                updated_at,
                media,
            } => {
                self.media.loaded(item_id, updated_at, media);
                Vec::new()
            }
            Event::ItemLoaded { seq, outcome } => {
                let Some(sheet) = self.sheet.as_mut().filter(|s| s.seq == seq) else {
                    return Vec::new();
                };
                match outcome {
                    Ok(Some(item)) => {
                        sheet.fill(item);
                        Vec::new()
                    }
                    Ok(None) => {
                        self.sheet = None;
                        let mut effects =
                            vec![Effect::Toast(Toast::warning("That item was deleted"))];
                        effects.extend(self.load());
                        effects
                    }
                    Err(failure) => {
                        self.sheet = None;
                        Toast::action_failed("Could not open the item", &failure)
                    }
                }
            }
            Event::FilesFound { generation, paths } => {
                if let Some(sheet) = &mut self.sheet
                    && sheet.files_wanted == generation
                {
                    sheet.matches = paths;
                }
                Vec::new()
            }
            Event::ChatsFound {
                generation,
                outcome,
            } => {
                if let Some(sheet) = &mut self.sheet
                    && sheet.chats_wanted == generation
                {
                    match outcome {
                        Ok(chats) => {
                            sheet.chats = Some(
                                chats
                                    .into_iter()
                                    .map(|(id, title)| ChatChoice { id, title })
                                    .collect(),
                            );
                        }
                        Err(failure) => {
                            sheet.chats = Some(Vec::new());
                            sheet.error = failure.display();
                        }
                    }
                }
                Vec::new()
            }
            Event::Saved { seq, outcome } => self.saved(seq, outcome),
            Event::Wrote { write, outcome } => self.wrote(&write, outcome),
            Event::ChatChanged { chat_id } => {
                let uses = |item: &ContextItemSummary| matches!(item.source, ContextSourceSummary::Thread { chat_id: id, .. } if id == chat_id);
                if self.items.iter().flatten().any(uses) {
                    self.load()
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn saved(
        &mut self,
        seq: u64,
        outcome: Result<(Box<ContextItem>, Option<ClientFailure>), ClientFailure>,
    ) -> Vec<Effect> {
        let mine = self.sheet.as_ref().is_some_and(|s| s.seq == seq);
        match outcome {
            Ok((item, image_failure)) => {
                if mine {
                    self.sheet = None;
                }
                let mut effects = self.load();
                if let Some(failure) = image_failure {
                    effects.extend(Toast::action_failed("Saved, but not its picture", &failure));
                } else if matches!(item.source, ContextSource::Url { snapshot: None, .. }) {
                    effects.push(Effect::Toast(
                        Toast::warning("Saved, but the page could not be read")
                            .with_body("Plans get its text once Refresh snapshot works."),
                    ));
                }
                effects
            }
            Err(failure) if mine => {
                if let Some(sheet) = &mut self.sheet {
                    sheet.saving = false;
                    sheet.error = failure.display();
                }
                Vec::new()
            }
            // The sheet was closed meanwhile.
            Err(failure) => Toast::action_failed("Could not save the context item", &failure),
        }
    }

    fn wrote(&mut self, write: &ContextWrite, outcome: Result<(), ClientFailure>) -> Vec<Effect> {
        if let Some(id) = write.refreshing() {
            self.fetching.retain(|f| *f != id);
        } else {
            self.pending = self.pending.saturating_sub(1);
        }
        let mut effects = match outcome {
            Ok(()) => Vec::new(),
            Err(failure) => {
                let title = match write {
                    ContextWrite::SetFeedsPlans { .. } => "Could not change Feed into plans",
                    ContextWrite::Reorder { .. } => "Could not move the item",
                    ContextWrite::Delete { .. } => "Could not delete the item",
                    ContextWrite::Refresh { .. } => "Could not refresh the item",
                    ContextWrite::CancelRefresh { .. } => "Could not stop the summary",
                };
                Toast::action_failed(title, &failure)
            }
        };
        effects.extend(self.load());
        effects
    }

    /// `item_id` as a listed item, while changes can be made.
    fn listed(&self, item_id: &str) -> Option<ContextItemId> {
        let id = item_id.parse().ok()?;
        (self.online && self.item(id).is_some()).then_some(id)
    }

    fn input(
        &mut self,
        input: ContextInput,
        repositories: &[RepositoryId],
        checkouts: &[Checkout],
    ) -> Vec<Effect> {
        match input {
            ContextInput::OpenAdd { kind } => {
                if !self.online {
                    return Vec::new();
                }
                let mut sheet = Sheet::new(self.next(), kind);
                sheet.repository_id = repositories.first().copied();
                self.sheet = Some(sheet);
                if kind == ContextKind::Thread {
                    self.find_chats(String::new())
                } else {
                    Vec::new()
                }
            }
            ContextInput::OpenEdit { item_id } => {
                let Some(id) = self.listed(&item_id) else {
                    return Vec::new();
                };
                let Some(kind) = self.item(id).map(|i| i.kind) else {
                    return Vec::new();
                };
                let seq = self.next();
                let mut sheet = Sheet::new(seq, kind);
                sheet.editing = Some(id);
                self.sheet = Some(sheet);
                vec![Effect::LoadContextItem {
                    project_id: self.project_id,
                    item_id: id,
                    seq,
                }]
            }
            ContextInput::CloseSheet => {
                self.sheet = None;
                Vec::new()
            }
            ContextInput::SetChatFilter { text } => self.find_chats(text),
            ContextInput::Save => self.save(),
            ContextInput::SetTitle { .. }
            | ContextInput::SetSource { .. }
            | ContextInput::SetBody { .. }
            | ContextInput::SetUrl { .. }
            | ContextInput::SetRepository { .. }
            | ContextInput::SetPath { .. }
            | ContextInput::PickPath { .. }
            | ContextInput::PickChat { .. }
            | ContextInput::SetFeedsPlans { .. }
            | ContextInput::SetImage { .. }
            | ContextInput::RemoveImage => self.field(input, checkouts),
            ContextInput::SetItemFeedsPlans { item_id, on } => {
                let Some(id) = self.listed(&item_id) else {
                    return Vec::new();
                };
                for item in self.items.iter_mut().flatten().filter(|i| i.id == id) {
                    item.feeds_plans = on;
                }
                self.write(ContextWrite::SetFeedsPlans { id, on })
            }
            ContextInput::Move { item_id, before } => {
                let before = match before.map(|b| b.parse()) {
                    None => None,
                    Some(Ok(before)) => Some(before),
                    Some(Err(_)) => return Vec::new(),
                };
                match self.listed(&item_id) {
                    Some(id) => self.move_before(id, before),
                    None => Vec::new(),
                }
            }
            ContextInput::MoveBy { item_id, direction } => {
                let Some(id) = self.listed(&item_id) else {
                    return Vec::new();
                };
                let siblings = self.siblings(id);
                let Some(at) = siblings.iter().position(|s| *s == id) else {
                    return Vec::new();
                };
                match direction {
                    StepDirection::Previous if at > 0 => {
                        self.move_before(id, Some(siblings[at - 1]))
                    }
                    StepDirection::Next if at + 1 < siblings.len() => {
                        self.move_before(id, siblings.get(at + 2).copied())
                    }
                    StepDirection::Previous | StepDirection::Next => Vec::new(),
                }
            }
            ContextInput::Refresh { item_id } => match self.listed(&item_id) {
                Some(id) if self.can_refresh(id) => self.write(ContextWrite::Refresh { id }),
                _ => Vec::new(),
            },
            ContextInput::CancelRefresh { item_id } => match self.listed(&item_id) {
                Some(id) => self.write(ContextWrite::CancelRefresh { id }),
                None => Vec::new(),
            },
            ContextInput::AskDelete { item_id } => {
                self.deleting = self.listed(&item_id);
                Vec::new()
            }
            ContextInput::CancelDelete => {
                self.deleting = None;
                Vec::new()
            }
            ContextInput::ConfirmDelete => {
                let Some(id) = self.deleting.take().filter(|_| self.online) else {
                    return Vec::new();
                };
                if let Some(items) = &mut self.items {
                    items.retain(|i| i.id != id);
                }
                self.write(ContextWrite::Delete { id })
            }
        }
    }

    /// A change to one of the open sheet's fields.
    fn field(&mut self, input: ContextInput, checkouts: &[Checkout]) -> Vec<Effect> {
        let Some(sheet) = self.sheet.as_mut().filter(|s| !s.saving) else {
            return Vec::new();
        };
        sheet.error = None;
        match input {
            ContextInput::SetTitle { text } => sheet.title = text,
            ContextInput::SetSource { source } => {
                if sheet.editing.is_none() && sheet.kind.allows(source) {
                    sheet.source = source;
                }
            }
            ContextInput::SetBody { text } => sheet.body = text,
            ContextInput::SetUrl { text } => sheet.url = text,
            ContextInput::SetRepository { repository_id } => {
                sheet.repository_id = repository_id.parse().ok();
                return self.find_files(checkouts);
            }
            ContextInput::SetPath { text } => {
                sheet.path = text;
                return self.find_files(checkouts);
            }
            ContextInput::PickPath { path } => {
                sheet.path = path;
                sheet.path_epoch += 1;
                sheet.matches.clear();
                // An answer still on its way must not open the list again.
                sheet.files_wanted = 0;
            }
            ContextInput::PickChat { chat_id } => {
                if let Some(chat) = sheet
                    .chats
                    .iter()
                    .flatten()
                    .find(|c| c.id.to_string() == chat_id)
                {
                    sheet.chat = Some(chat.clone());
                }
            }
            ContextInput::SetFeedsPlans { on } => sheet.feeds_plans = on,
            ContextInput::SetImage { bytes } => match check_context_image(&bytes) {
                Ok(_) if sheet.takes_image() => sheet.image = ContextImageChange::Set(bytes),
                Ok(_) => {}
                Err(ContextError::TooLarge { .. }) => {
                    sheet.error = Some("That picture is too large: at most 2 MB".to_owned());
                }
                Err(error) => sheet.error = Some(plain(&error)),
            },
            ContextInput::RemoveImage => sheet.image = ContextImageChange::Remove,
            _ => {}
        }
        Vec::new()
    }

    /// Search the sheet's repository for its path.
    fn find_files(&mut self, checkouts: &[Checkout]) -> Vec<Effect> {
        let generation = self.next();
        let project_id = self.project_id;
        let Some(sheet) = &mut self.sheet else {
            return Vec::new();
        };
        sheet.files_wanted = generation;
        let query = sheet.path.trim().to_owned();
        let checkout_id = sheet
            .repository_id
            .filter(|_| self.online && !query.is_empty())
            .and_then(|id| checkout_of(checkouts, id));
        match checkout_id {
            Some(checkout_id) => vec![Effect::SearchContextFiles {
                project_id,
                checkout_id,
                query,
                generation,
            }],
            None => {
                sheet.matches.clear();
                Vec::new()
            }
        }
    }

    /// Search the threads by title.
    fn find_chats(&mut self, title: String) -> Vec<Effect> {
        let generation = self.next();
        let Some(sheet) = self
            .sheet
            .as_mut()
            .filter(|s| s.kind == ContextKind::Thread)
        else {
            return Vec::new();
        };
        sheet.chats_wanted = generation;
        vec![Effect::SearchContextChats {
            project_id: self.project_id,
            title: title.trim().to_owned(),
            generation,
        }]
    }

    fn save(&mut self) -> Vec<Effect> {
        let (project_id, online) = (self.project_id, self.online);
        let Some(sheet) = &mut self.sheet else {
            return Vec::new();
        };
        if sheet.block(project_id, online).is_some() {
            return Vec::new();
        }
        let Ok(draft) = sheet.draft(project_id) else {
            return Vec::new();
        };
        let image = if sheet.takes_image() {
            sheet.image.clone()
        } else {
            ContextImageChange::Keep
        };
        let save = match &sheet.original {
            None => ContextSave::Create(draft),
            Some(original) => {
                let patch = sheet.patch(original, &draft);
                if patch.is_none() && image == ContextImageChange::Keep {
                    self.sheet = None;
                    return Vec::new();
                }
                ContextSave::Update {
                    id: original.id,
                    patch,
                }
            }
        };
        sheet.saving = true;
        sheet.error = None;
        vec![Effect::SaveContextItem {
            project_id,
            seq: sheet.seq,
            save: Box::new(save),
            image,
        }]
    }

    /// The ids of the items of `id`'s kind, in order.
    fn siblings(&self, id: ContextItemId) -> Vec<ContextItemId> {
        let Some(kind) = self.item(id).map(|i| i.kind) else {
            return Vec::new();
        };
        self.items
            .iter()
            .flatten()
            .filter(|i| i.kind == kind)
            .map(|i| i.id)
            .collect()
    }

    /// Move `id` before another item of its kind, or after the last of them.
    fn move_before(&mut self, id: ContextItemId, before: Option<ContextItemId>) -> Vec<Effect> {
        let siblings = self.siblings(id);
        if before == Some(id) || before.is_some_and(|b| !siblings.contains(&b)) {
            return Vec::new();
        }
        let Some(items) = &mut self.items else {
            return Vec::new();
        };
        let old: Vec<ContextItemId> = items.iter().map(|i| i.id).collect();
        let mut ids = old.clone();
        ids.retain(|i| *i != id);
        let at = match before {
            Some(before) => ids.iter().position(|i| *i == before),
            None => ids
                .iter()
                .rposition(|i| siblings.contains(i))
                .map(|last| last + 1),
        };
        // With no other of its kind there is nowhere to move.
        let Some(at) = at else {
            return Vec::new();
        };
        ids.insert(at, id);
        if ids == old {
            return Vec::new();
        }
        items.sort_by_key(|item| ids.iter().position(|i| *i == item.id));
        self.write(ContextWrite::Reorder { ids })
    }

    /// Whether the item's copy of its source can be brought up to date now.
    fn can_refresh(&self, id: ContextItemId) -> bool {
        self.online
            && !self.fetching.contains(&id)
            && self.item(id).is_some_and(|item| match &item.source {
                ContextSourceSummary::Url { .. } => true,
                ContextSourceSummary::Thread {
                    source_deleted,
                    summarizing,
                    ..
                } => !source_deleted && !summarizing,
                ContextSourceSummary::Authored { .. }
                | ContextSourceSummary::RepoFile { .. }
                | ContextSourceSummary::Visual { .. } => false,
            })
    }

    /// `checkouts` say which repositories are gone from disk.
    pub(crate) fn view(
        &self,
        catalog: &Catalog,
        checkouts: &[Checkout],
        now_ms: i64,
    ) -> ProjectContextView {
        let block = (!self.online).then(|| OFFLINE_REASON.to_owned());
        let groups = KINDS
            .into_iter()
            .map(|kind| {
                let items: Vec<&ContextItemSummary> = self
                    .items
                    .iter()
                    .flatten()
                    .filter(|i| i.kind == kind)
                    .collect();
                let last = items.len().saturating_sub(1);
                ContextGroupView {
                    kind,
                    label: group_label(kind).to_owned(),
                    count: u32::try_from(items.len()).unwrap_or(u32::MAX),
                    add_label: format!("Add {}", noun(kind)),
                    empty_label: match kind {
                        ContextKind::Spec => "No specs yet. A spec says what to build.",
                        ContextKind::Design => {
                            "No designs yet. A design says how it should look or work."
                        }
                        ContextKind::Thread => {
                            "No threads yet. A thread is fed to plans as a summary."
                        }
                    }
                    .to_owned(),
                    rows: items
                        .iter()
                        .enumerate()
                        .map(|(at, item)| {
                            let mut row = self.row(item, catalog, checkouts, now_ms);
                            row.can_move_up = self.online && at > 0;
                            row.can_move_down = self.online && at < last;
                            row
                        })
                        .collect(),
                }
            })
            .collect();
        ProjectContextView {
            groups,
            count: self.count(),
            loading: self.items.is_none() && self.list_wanted.is_some(),
            can_add: block.is_none(),
            add_disabled_reason: block,
            error: self.error.clone(),
            sheet: self
                .sheet
                .as_ref()
                .map(|sheet| self.sheet_view(sheet, catalog, now_ms)),
            delete_confirm: self
                .deleting
                .and_then(|id| self.item(id))
                .map(|item| ContextDeleteConfirmView {
                    title: format!("Delete this {}?", noun(item.kind)),
                    message: match item.kind {
                        ContextKind::Thread => format!(
                            "“{}” and its summary are removed from the project. The thread itself stays.",
                            item.title
                        ),
                        _ => format!(
                            "“{}” is removed from the project, and no plan gets it any more.",
                            item.title
                        ),
                    },
                    confirm_label: "Delete".to_owned(),
                }),
        }
    }

    fn row(
        &self,
        item: &ContextItemSummary,
        catalog: &Catalog,
        checkouts: &[Checkout],
        now_ms: i64,
    ) -> ContextRowView {
        let mut badges = Vec::new();
        let mut badge = |label: &str, tone: Tone| {
            badges.push(ContextBadgeView {
                label: label.to_owned(),
                tone,
            });
        };
        let fetching = self.fetching.contains(&item.id);
        let mut problem = None;
        let mut can_cancel_refresh = false;
        let (source_label, detail, refresh_label, open) = match &item.source {
            ContextSourceSummary::Authored {
                body_bytes,
                has_image,
            } => {
                if *has_image {
                    badge("Image", Tone::Neutral);
                }
                let detail = (*body_bytes > 0).then(|| format_bytes(*body_bytes));
                ("Written here", detail, None, None)
            }
            ContextSourceSummary::RepoFile {
                repository_id,
                path,
            } => {
                let repository = repository_id.and_then(|id| {
                    catalog
                        .project_repositories(self.project_id)
                        .into_iter()
                        .find(|r| r.id == id)
                });
                if repository.is_none_or(|r| missing_repositories(checkouts).contains(&r.id)) {
                    badge("Missing", Tone::Warning);
                }
                let detail = match repository {
                    Some(repository) => format!("{} · {path}", repository.name),
                    None => path.clone(),
                };
                ("File", Some(detail), None, None)
            }
            ContextSourceSummary::Url {
                url,
                snapshot_bytes,
                fetched_at,
                fetch_error,
            } => {
                if fetching {
                    badge("Fetching…", Tone::Active);
                } else if fetch_error.is_some() {
                    badge("Fetch failed", Tone::Danger);
                    problem.clone_from(fetch_error);
                } else if snapshot_bytes.is_none() {
                    badge("Not fetched", Tone::Warning);
                }
                let mut detail = short_url(url).to_owned();
                if let Some(at) = fetched_at {
                    detail.push_str(&format!(" · fetched {}", relative_time(now_ms, at.0)));
                }
                let open =
                    ToolbarActionView::new("Open link", Intent::OpenUrl { url: url.clone() });
                ("Link", Some(detail), Some("Refresh snapshot"), Some(open))
            }
            ContextSourceSummary::Visual { .. } => ("Visual", None, None, None),
            ContextSourceSummary::Thread {
                chat_id,
                summary_bytes,
                summarized_at,
                stale,
                source_deleted,
                summarizing,
                summary_error,
            } => {
                let busy = *summarizing || fetching;
                can_cancel_refresh = *summarizing && self.online;
                if *source_deleted {
                    badge("Source deleted", Tone::Danger);
                } else if *stale && !busy {
                    badge("Stale", Tone::Warning);
                }
                if busy {
                    badge("Summarizing…", Tone::Active);
                } else if summary_error.is_some() {
                    badge("Summary failed", Tone::Danger);
                    problem.clone_from(summary_error);
                } else if summary_bytes.is_none() {
                    badge("No summary", Tone::Warning);
                }
                let detail =
                    summarized_at.map(|at| format!("summarized {}", relative_time(now_ms, at.0)));
                let open = (!source_deleted).then(|| {
                    ToolbarActionView::new(
                        "Open thread",
                        Intent::OpenChat {
                            chat_id: Some(chat_id.to_string()),
                        },
                    )
                });
                let refresh = if summary_bytes.is_some() {
                    "Regenerate summary"
                } else {
                    "Write summary"
                };
                ("Thread", detail, Some(refresh), open)
            }
        };
        ContextRowView {
            id: item.id.to_string(),
            title: item.title.clone(),
            source_label: source_label.to_owned(),
            detail,
            badges,
            problem,
            added_by: item
                .created_by
                .is_agent()
                .then(|| "Added by agent".to_owned()),
            feeds_plans: item.feeds_plans,
            can_edit: self.online,
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            can_move_up: false,
            can_move_down: false,
            refresh_label: refresh_label.map(str::to_owned),
            can_refresh: self.can_refresh(item.id),
            can_cancel_refresh,
            open,
            preview: self.media.preview(item),
        }
    }

    fn sheet_view(&self, sheet: &Sheet, catalog: &Catalog, now_ms: i64) -> ContextSheetView {
        let block = sheet.block(self.project_id, self.online);
        let editing = sheet.editing.is_some();
        let attached: Vec<ChatId> = self
            .items
            .iter()
            .flatten()
            .filter_map(|item| match item.source {
                ContextSourceSummary::Thread { chat_id, .. } => Some(chat_id),
                _ => None,
            })
            .collect();
        let chats: Vec<ContextChatChoiceView> = sheet
            .chats
            .iter()
            .flatten()
            .filter(|c| !attached.contains(&c.id))
            .map(|c| ContextChatChoiceView {
                id: c.id.to_string(),
                title: c.title.clone(),
                selected: sheet.chat.as_ref().is_some_and(|picked| picked.id == c.id),
            })
            .collect();
        // Saving a new or changed address fetches it.
        let fetches = sheet.source == ContextSourceKind::Url
            && !matches!(
                sheet.original.as_ref().map(|i| &i.source),
                Some(ContextSource::Url { url, .. }) if *url == sheet.url.trim()
            );
        let url_status = match sheet.original.as_ref().map(|i| &i.source) {
            _ if sheet.source != ContextSourceKind::Url => None,
            _ if sheet.saving && fetches => Some("Fetching the page…".to_owned()),
            _ if fetches => Some("The page is read when you save".to_owned()),
            Some(ContextSource::Url {
                snapshot: Some(snapshot),
                fetched_at: Some(at),
                ..
            }) => Some(format!(
                "Fetched {} · {}",
                relative_time(now_ms, at.0),
                format_bytes(snapshot.len() as u64)
            )),
            _ => Some("Not fetched yet".to_owned()),
        };
        let chosen = sheet.repository_id.filter(|id| {
            catalog
                .project_repositories(self.project_id)
                .iter()
                .any(|r| r.id == *id)
        });
        let derived = sheet.derived_title();
        let image_pending = matches!(sheet.image, ContextImageChange::Set(_));
        ContextSheetView {
            seq: sheet.seq,
            heading: if editing {
                format!("Edit {}", noun(sheet.kind))
            } else {
                format!("Add a {}", noun(sheet.kind))
            },
            kind: sheet.kind,
            loading: sheet.loading(),
            sources: if editing || sheet.kind == ContextKind::Thread {
                Vec::new()
            } else {
                SOURCES
                    .into_iter()
                    .map(|(source, label)| ContextSourceChoiceView {
                        source,
                        label: label.to_owned(),
                        selected: source == sheet.source,
                    })
                    .collect()
            },
            source: sheet.source,
            name: sheet.title.clone(),
            name_placeholder: if derived.is_empty() {
                "Title".to_owned()
            } else {
                derived
            },
            body: sheet.body.clone(),
            url: sheet.url.clone(),
            url_status,
            repositories: catalog
                .project_repositories(self.project_id)
                .into_iter()
                .filter(|r| r.archived_at.is_none() || Some(r.id) == sheet.repository_id)
                .map(RepositoryChoiceView::of)
                .collect(),
            repository_id: chosen.map(|id| id.to_string()),
            path: sheet.path.clone(),
            path_epoch: sheet.path_epoch,
            path_matches: sheet.matches.clone(),
            chats_label: match &sheet.chats {
                None => Some("Loading threads…".to_owned()),
                Some(_) if chats.is_empty() => Some("No thread to add".to_owned()),
                Some(_) => None,
            },
            chats,
            shows_summary: editing && sheet.kind == ContextKind::Thread,
            takes_image: sheet.takes_image(),
            image_label: if image_pending {
                Some("A new picture, saved with the design.".to_owned())
            } else if sheet.image == ContextImageChange::Remove {
                Some("The picture is removed when you save.".to_owned())
            } else {
                sheet
                    .has_image()
                    .then(|| "This design has a picture.".to_owned())
            },
            image_pending,
            can_remove_image: sheet.has_image() && !sheet.saving,
            feeds_plans: sheet.feeds_plans,
            saving: sheet.saving,
            save_label: match (sheet.saving, editing) {
                (true, _) => "Saving…",
                (false, true) => "Save",
                (false, false) => "Add",
            }
            .to_owned(),
            can_save: block.is_none(),
            save_disabled_reason: block,
            error: sheet.error.clone(),
        }
    }
}

/// The checkout of `repository` to search: its primary one when it is on disk.
fn checkout_of(checkouts: &[Checkout], repository: RepositoryId) -> Option<CheckoutId> {
    let mut mine: Vec<&Checkout> = checkouts
        .iter()
        .filter(|c| c.repository_id == repository && c.missing_since.is_none())
        .collect();
    mine.sort_by_key(|c| c.kind != CheckoutKind::Primary);
    mine.first().map(|c| c.id)
}

#[cfg(test)]
mod tests;
