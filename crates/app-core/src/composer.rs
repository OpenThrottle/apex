//! The chat composer (ADR-24): the draft, and the model, effort, access and target pickers that
//! the driver's `chat.capabilities` fill in. It remembers the last choices per driver through
//! [`Effect::SaveChatPrefs`], drops elevated access back to supervised in a new app session unless
//! "remember" is ticked, warns about full access on a primary checkout, and is disabled offline.

use std::collections::{HashMap, HashSet};

use ot_client::domain::GoalRequest;
use ot_client::domain::{
    AccessDefaultSource, AccessDefaults, AgentCommand, AgentDefaults, AgentStatus, AgentsOff,
    Attachment, BrowserProfileId, Chat, ChatAccess, ChatId, ChatSubject, ChatTurnId, Checkout,
    CheckoutId, CheckoutKind, DriverCapabilities, MAX_TURN_ATTACHMENTS, PlanId, ProjectActionId,
    Repository, RepositoryAgentDefault, RepositoryId, RepositoryPullRequest, SettingSource,
    ThreadModeDefaults, WorktreeRepository,
};
use ot_client::{
    BrowserProfile, BrowserStatus, ComposerDraft, ComposerDraftItem, ComposerDraftTarget,
    FileSearchResult, NewWorktree, SkillEntry, TurnSettings,
};

use crate::agents::{self, DriverChoiceView};
use crate::app::Intent;
use crate::attachments::{self, ComposerAttachmentView, DraftAttachment, FileInput, Upload};
use crate::catalog::Catalog;
use crate::chat_prefs::{ChatPrefs, DriverPrefs, ModelChoice, WidthClass};
use crate::chat_ref::ChatRefView;
use crate::client::ClientFailure;
use crate::commander::HighlightRange;
use crate::common::{Clock, OFFLINE_REASON};
use crate::composer_editor::{self};
use crate::composer_popover::{Popover, PopoverAction, PopoverSlot};
use crate::context_chips::{
    self, ContextChip, ContextChipView, PageChipInput, PageContext, ReplyQuote, ReviewNote,
    TerminalExcerpt,
};
use crate::conversation::{ActivityVisibility, AnnouncementLevel};
use crate::dictation::{self, DictationScreen, DictationView};
use crate::dictation_usage::{DictationOutcome, DictationRecord, FIELD_CHAT_COMPOSER, count_words};
use crate::drawer::{self, DrawerView};
use crate::effect::Effect;
use crate::file_icon::FileIconKind;
use crate::model_picker::{self, ModelPickerState, ModelPickerView};
use crate::picker::{self, Picker};
use crate::project_folders::missing_repositories;
use crate::session_commands::{SessionCommand, driver_label};
use crate::slash_commands::{self, SlashCommandView, SlashEntry, SlashSection, SlashToken};
use crate::target_picker::{self, CutTextView, cut_text};
use drafts::{DraftContent, DraftSync, NewSlot};
pub(crate) use prompt_link::{LinkAppended, LinkChoice, LinkDraft};
use prompt_link::{LinkPull, NoticeKey};
pub use prompt_link::{LinkPullTone, LinkPullView};
pub use skill_text::SkillInsertView;
use skill_text::SkillText;
use stash::Stashes;

mod add_to_chat;
mod answer_files;
mod context;
mod default_agent;
mod drafts;
mod edit;
mod follow_ups;
pub(crate) mod goal;
mod limits_card;
mod long_prompt;
pub(crate) mod markup;
mod mentions;
mod pasted_keys;
mod prepare;
mod prompt_link;
mod pull_requests;
mod recall;
mod secret_sheet;
mod side_chat;
mod skill_text;
mod stash;
mod suggest;
mod thread_mode;
mod window_chip;

pub use mentions::{LinkedThreads, MentionSection, MentionThread};
use mentions::{Mention, MentionEntry, MentionSources};

pub use limits_card::LimitsCardView;
pub use markup::{MarkColorView, MarkPointer, MarkTextView, MarkTool, MarkupInput, MarkupView};
pub use pasted_keys::{PastedKeyView, PastedKeysInput, PastedKeysView};
use recall::Recall;
pub(crate) use recall::without_repeats;
pub use recall::{RecallSource, RecalledPromptView};
pub use secret_sheet::{SecretSheetFieldsView, SecretSheetView, secret_sheet_fields};
pub use stash::StashRowView;

pub use drafts::SAVE_DEBOUNCE as DRAFT_SAVE_DEBOUNCE;

/// The driver a new chat uses when nothing says otherwise.
pub const DEFAULT_DRIVER: &str = "claude";

/// How long the `@` menu waits after the last keystroke before it searches.
pub const MENTION_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(120);

/// The most entries the `@` menu asks `files.search` for.
pub const MENTION_LIMIT: u32 = 50;

/// What can happen to the composer.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Ask for the capabilities and checkouts, unless they are loaded (again after a failure).
    LoadSetup,
    /// Read the composer's setup again even when it is loaded: after reconnecting, and when the
    /// threads list opens, so a repository added meanwhile shows up.
    ReloadSetup,
    /// The default permission modes of new threads (`chat.accessDefaults`).
    AccessDefaultsLoaded(AccessDefaults),
    /// The default agents of new threads (`chat.agentDefaults`).
    AgentDefaultsLoaded(AgentDefaults),
    /// The agents that are switched off, and where (`chat.agentsOff`).
    AgentsOffLoaded(AgentsOff),
    /// Where new threads start, by setting and by each repository's `project.json`
    /// (`chat.threadModeDefaults`).
    ThreadModesLoaded(ThreadModeDefaults),
    SetupLoaded {
        capabilities: Vec<DriverCapabilities>,
        checkouts: Vec<Checkout>,
        /// Every repository, archived ones included (their checkouts go in the "Other" group).
        repositories: Vec<Repository>,
    },
    SetupFailed {
        failure: ClientFailure,
    },
    /// The agent CLIs and their login state (`agents.list`) arrived or were refreshed.
    AgentsLoaded(Vec<AgentStatus>),
    /// The driver picker: a new chat starts on this driver. Ignored on a chat that has begun.
    DriverSelected(String),
    /// The conversation on screen changed: `None` for a new chat. `chat` is its row, when known.
    /// `plan_id` is the plan whose chat dock opened it (none on the Chats tab): a new chat is
    /// created as that plan's chat, and keeps a draft of its own.
    Opened {
        chat_id: Option<ChatId>,
        chat: Option<Chat>,
        plan_id: Option<PlanId>,
    },
    /// The row of the chat on screen arrived after it opened.
    ChatLoaded(Chat),
    /// The draft was edited. The caret is taken to follow the edit until [`Event::CaretMoved`].
    DraftChanged(String),
    /// The caret moved to this UTF-16 offset of the draft (the selection's end).
    CaretMoved(u32),
    /// A paste too long for the draft, over this selection (UTF-16 offsets): attach it as a file.
    TextPasted {
        text: String,
        selection_start: u32,
        selection_end: u32,
    },
    /// Undo on the last such file: its text goes in the draft instead.
    PasteUndone,
    /// Pasted API keys (see [`PastedKeysInput`]).
    PastedKeys(PastedKeysInput),
    /// `chat.secrets.add` answered for the keys `locals`.
    KeysSecured {
        locals: Vec<u64>,
        result: Result<Vec<ot_client::domain::ChatSecretFile>, ClientFailure>,
    },
    /// Whether this app's own daemon can take secrets.
    TakesSecrets(bool),
    /// A key the open `/` or `@` menu takes (see [`ComposerView::slash_commands`] and
    /// [`ComposerView::file_mentions`]). Accept on a session command of the `/` menu is the app's
    /// to run ([`ComposerScreen::slash_session_command`]); here it does nothing.
    MentionKey(MentionKey),
    /// The user picked this entry of the `/` menu (by click or tap). A skill writes `/slug ` in
    /// place of the `/word`; a session command is the app's to run.
    SlashPicked(usize),
    /// `skills.read` answered for a `:skill-name` pick (see [`Effect::LoadSkillText`]).
    SkillTextLoaded {
        request: u64,
        result: Result<String, ClientFailure>,
    },
    /// `commands.available` answered for these checkouts and driver (see
    /// [`Effect::LoadAgentCommands`]).
    AgentCommandsLoaded {
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        result: Result<Vec<AgentCommand>, ClientFailure>,
    },
    /// `skills.available` answered for these checkouts and driver (see
    /// [`Effect::LoadSlashSkills`]).
    SkillsLoaded {
        checkout_ids: Vec<CheckoutId>,
        driver: String,
        result: Result<Vec<SkillEntry>, ClientFailure>,
    },
    /// The user picked this entry of the `@` menu (by click or tap).
    MentionPicked(usize),
    /// The threads the `@` menu offers arrived (see [`Effect::LoadMentionThreads`]).
    MentionThreadsLoaded(Result<Vec<MentionThread>, ClientFailure>),
    /// Each linked machine's threads arrived (see [`Effect::LoadLinkedThreads`]).
    LinkedThreadsLoaded(Vec<LinkedThreads>),
    /// A folder picked in the system panel or dropped on the composer: its path is mentioned at
    /// the caret, and nothing is uploaded.
    FolderMentioned(String),
    /// The `@` menu's debounce timer for `token` fired.
    MentionDebounceElapsed {
        token: u64,
    },
    /// `files.search` answered the search with `seq` (see [`Effect::SearchFiles`]).
    FilesFound {
        seq: u64,
        result: Result<FileSearchResult, ClientFailure>,
    },
    /// A pull request's URL pasted over this selection (UTF-16 offsets): a chip for it.
    PullRequestPasted {
        url: String,
        selection_start: u32,
        selection_end: u32,
    },
    /// The `#` menu's debounce timer for `token` fired.
    PullRequestDebounceElapsed {
        token: u64,
    },
    /// `pullRequests.list` answered (see [`Effect::LoadPullRequests`]).
    PullRequestsFound {
        repository_id: RepositoryId,
        query: String,
        result: Result<Vec<RepositoryPullRequest>, ClientFailure>,
    },
    /// The user set the new chat to start in a fresh worktree of this repository, or (`None`) in
    /// the folders of the target picker, whatever the default thread mode says.
    NewWorktreeChanged(Option<RepositoryId>),
    /// Add the repository to the new chat's worktree, or take it out (OT plan a2a61f62). The
    /// first one chosen is the primary: the thread's working directory; the rest are added to
    /// the same branch. Ignored on a chat that has started (see `chat.addRepositories`) and for a
    /// repository whose checkout is missing.
    WorktreeRepositoryToggled(RepositoryId),
    /// Make this repository, already in the new worktree, the primary (first).
    WorktreeRepositoryMadeFirst(RepositoryId),
    ModelSelected(String),
    EffortSelected(String),
    /// The model picker opened (from the model chip): its search is empty and its rail shows the
    /// composer's agent.
    ModelPickerOpened,
    ModelPickerClosed,
    /// The model picker's search changed: it lists every agent's models that match.
    ModelPickerQueryChanged(String),
    /// The rail: list this agent's models. It changes nothing until a model is picked.
    ModelPickerAgentBrowsed(String),
    /// A model in the picker: another agent's switches the new thread to that agent first (a
    /// thread that has started keeps its agent).
    ModelPicked {
        driver: String,
        model: String,
    },
    /// The effort slider's arrow keys: this many stops up (or down, negative), kept on the track.
    EffortStepped(i32),
    /// "Use this for new threads": start every new thread on the agent, model and effort on
    /// screen (true), or on the last choices again (false). Saved with the preferences.
    UseForNewThreadsChanged(bool),
    AccessSelected(ChatAccess),
    /// The Browser toggle: give the thread the browser toolset, or take it away. A new thread keeps
    /// it as composer state until its first send; an existing one saves it (`chat.setBrowser`).
    BrowserToggled(bool),
    /// The Devices switch: let the thread's agent use devices, or stop it (plan 01a2a1bd). A new thread
    /// keeps it until its first send; an existing one saves it (`chat.setDevices`).
    DevicesToggled(bool),
    /// `chat.setDevices` went through; this is the chat as it stands.
    DevicesSaved(Chat),
    /// `chat.setDevices` failed: the switch goes back to the chat's setting.
    DevicesSaveFailed {
        chat_id: ChatId,
        failure: ClientFailure,
    },
    /// `browser.status` arrived: whether a browser is installed and a site could be signed in.
    BrowserStatusLoaded(BrowserStatus),
    /// `browserProfiles.list` arrived: the profiles a thread may pick beside its Browser switch.
    BrowserProfilesLoaded(Vec<BrowserProfile>),
    /// A profile was picked beside the Browser switch (`None`: the default one). A new thread
    /// keeps it until its first send; an existing one saves it (`chat.setBrowserProfile`), and it
    /// applies from the thread's next turn.
    BrowserProfileSelected(Option<BrowserProfileId>),
    /// `chat.setBrowserProfile` went through; this is the chat as it stands.
    BrowserProfileSaved(Chat),
    /// `chat.setBrowserProfile` failed: the pick goes back to the chat's.
    BrowserProfileSaveFailed {
        chat_id: ChatId,
        failure: ClientFailure,
    },
    /// `chat.setBrowser` went through; this is the chat as it stands.
    BrowserSaved(Chat),
    /// `chat.setBrowser` failed: the toggle goes back to the chat's setting.
    BrowserSaveFailed {
        chat_id: ChatId,
        failure: ClientFailure,
    },
    TargetToggled(CheckoutId),
    /// Make this selected target the working directory (first).
    TargetMadeFirst(CheckoutId),
    /// The picker's search box changed. While it is not empty, groups with a match are open and
    /// the others hidden.
    TargetFilterChanged(String),
    /// Open or close a repository's group by hand (`None` is the "Other" group). The choice is
    /// kept until the app restarts.
    TargetGroupToggled(Option<RepositoryId>),
    RememberChanged(bool),
    /// Turn the live Markdown editor on or off (Settings), and remember it.
    LiveMarkdownChanged(bool),
    SendTapped,
    /// Settings › Composer: whether a message sent while the agent works steers.
    FollowUpsChanged(bool),
    /// Settings › Composer: suggest the next message, or not.
    SuggestPromptsChanged(bool),
    /// The answer to `composer.suggest` for a turn; none when there is nothing to suggest.
    Suggested {
        turn_id: ot_client::domain::ChatTurnId,
        text: Option<String>,
    },
    /// Tab on a shown suggestion.
    SuggestionAccepted,
    /// Esc on a shown suggestion.
    SuggestionDismissed,
    /// The send with `token` went through; `chat` is the chat it went to.
    /// `chat.editFrom` answered; `result` is `None` when nothing was hidden.
    EditFinished {
        chat_id: ChatId,
        result: Option<ot_client::EditFromResult>,
    },
    /// `chat.undoEdit` went through.
    EditUndone {
        chat_id: ChatId,
    },
    Sent {
        token: u64,
        chat: Chat,
    },
    SendFailed {
        token: u64,
        failure: ClientFailure,
    },
    /// Up (`older`) or Down in an empty composer or on a recalled prompt.
    Recall {
        older: bool,
        source: RecallSource,
    },
    /// The earlier turns a recall waited for are loaded.
    RecallResumed {
        source: RecallSource,
    },
    /// The earlier turns a recall waited for could not be loaded.
    RecallFailed,
    /// `composer.prompts.recent` answered (see [`Effect::LoadRecentPrompts`]).
    RecentPromptsLoaded(Result<Vec<String>, ClientFailure>),
    /// Cmd+S: stash the draft, or open the list of stashes when it is empty.
    StashKey,
    StashesClosed,
    /// Put this stash into the composer (the draft there is stashed first).
    StashPicked(ot_client::domain::ComposerStashId),
    StashDeleted(ot_client::domain::ComposerStashId),
    /// `composer.stash.list` answered (see [`Effect::ListStashes`]).
    StashesListed(Result<Vec<ot_client::ComposerStash>, ClientFailure>),
    /// `composer.stash.add` answered.
    StashAdded(Result<(), ClientFailure>),
    /// `composer.stash.take` answered.
    StashTaken(Result<ot_client::ComposerStash, ClientFailure>),
    StashDeleteFailed(ClientFailure),
    /// Mark up (see [`markup`]).
    Markup(MarkupInput),
    /// [`Effect::LoadMarkupImage`] answered.
    MarkupImageLoaded {
        id: ot_client::domain::AttachmentId,
        result: Result<(), ClientFailure>,
    },
    /// Start dictating into the draft.
    DictationStart,
    /// Stop dictating and insert the final transcript.
    DictationStop,
    /// Stop dictating and insert nothing.
    DictationCancel,
    /// The dictation shortcut: start, or stop.
    DictationToggle,
    /// What the dictation engine reported.
    Dictation(dictation::Event),
    /// Files picked, pasted or dropped onto the composer (plans b8f7f54e, 01a27582): images, and
    /// UTF-8 text files for any driver. Each one the limits
    /// allow becomes a chip and starts uploading; the first refusal is shown as
    /// [`ComposerView::attachment_error`]. `paste_has_text`: they came with a paste that also
    /// carried text, so the paste is text and the images are ignored. Ignored when attaching is
    /// not possible (see [`ComposerView::can_attach`]).
    FilesAttached {
        files: Vec<FileInput>,
        paste_has_text: bool,
    },
    /// Files picked, pasted or dropped onto a question of a question card: checked and uploaded
    /// as [`Event::FilesAttached`]'s are, whatever the draft holds.
    AnswerFilesAttached {
        turn_id: ChatTurnId,
        request_id: String,
        question: String,
        files: Vec<FileInput>,
    },
    AnswerFileRemoved {
        turn_id: ChatTurnId,
        request_id: String,
        local: u64,
    },
    /// Files dropped on a thread's row, after the thread was opened (`Intent::AttachFilesToChat`).
    /// They wait until the thread's own settings and the agents are known, so the checks run
    /// against that thread and not the one open before, then are attached as
    /// [`Event::FilesAttached`] does, to the draft the thread already has.
    FilesDropped {
        files: Vec<FileInput>,
    },
    /// A page element or page region the user pointed at in a browser tab (plan 01a27bad): a
    /// chip whose crop, if any, uploads as an image does. It is added whatever the driver, and
    /// its crop goes as a file to one that cannot take images. Ignored while sending or read-only.
    PageChipAdded(PageChipInput),
    /// A comment on a line of the diff: a chip, with its token at the caret.
    ReviewCommentAdded(ReviewNote),
    /// A terminal selection: a chip, with its token at the caret.
    TerminalExcerptAdded(TerminalExcerpt),
    /// Part of a reply: a quote chip, with its token at the caret and its comment field focused.
    ReplyQuoted(ReplyQuote),
    /// The comment typed on the quote chip `local`.
    QuoteCommentChanged {
        local: u64,
        comment: String,
    },
    /// The quote chip `local`'s comment field took the keyboard.
    QuoteCommentFocused(u64),
    /// A file to point the agent at (a Browser pane recording, plan 01a27bad): `@path` at the end
    /// of the draft, as an `@` mention picked from the menu writes it. The composer takes images
    /// only, so other files go in this way. Ignored while sending or read-only.
    PathMentioned(String),
    /// Take the chip with this id ([`ComposerAttachmentView::id`], [`ContextChipView::id`]) out of
    /// the draft.
    AttachmentRemoved(u64),
    /// `sent` bytes of the chip `local`'s chunked upload have arrived.
    AttachmentProgress {
        local: u64,
        sent: u64,
    },
    /// `attachment.upload` answered for the chip `local`.
    AttachmentUploaded {
        local: u64,
        result: Result<Attachment, ClientFailure>,
    },
    /// The debounce before saving changed drafts is over (see [`Effect::DraftDebounce`]).
    DraftDebounceElapsed {
        token: u64,
    },
    /// Typing paused (see [`Effect::PrepareDebounce`]).
    PrepareDebounceElapsed {
        token: u64,
    },
    /// `chat.worktree.prepare` answered for the unsent message `draft`.
    WorktreePrepared {
        draft: String,
        token: Option<ot_client::domain::PreparedWorktreeId>,
        environment: Option<String>,
    },
    /// `composer.draft.get` answered (see [`Effect::LoadDraft`]).
    DraftLoaded {
        target: ComposerDraftTarget,
        result: Result<Option<ComposerDraft>, ClientFailure>,
    },
    /// A [`Effect::SaveDraft`] did not reach the daemon: the draft is still to be saved.
    DraftSaveFailed {
        target: ComposerDraftTarget,
        text: String,
        items: Vec<ComposerDraftItem>,
        worktree: Option<Vec<RepositoryId>>,
    },
    /// Linking a pasted issue failed (`Some`, shown as the composer's error) or went through
    /// (`None`, which clears an earlier one).
    IssueLinkFailed {
        message: Option<String>,
    },
}

/// A key the open `@` menu takes over; the UI sends it instead of the key's usual effect. The
/// composer's shared popover key ([`crate::composer_popover`]).
pub use crate::composer_popover::PopoverKey as MentionKey;

/// Whether a menu entry is a file or a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileMentionKind {
    File,
    Dir,
}

/// One entry of the `@` menu.
#[derive(Clone, Debug, PartialEq)]
pub struct FileMentionView {
    pub section: MentionSection,
    /// The heading drawn above it: the first row of its section.
    pub heading: Option<String>,
    /// The path inside its checkout, `/`-separated; a folder ends with `/`.
    pub label: String,
    /// The checkout it is in: its display name.
    pub detail: String,
    pub kind: FileMentionKind,
    /// The icon the row draws ([`crate::file_icon()`]).
    pub icon: FileIconKind,
    /// Half-open `char` ranges of `label` the query matched.
    pub highlights: Vec<HighlightRange>,
    pub selected: bool,
}

/// One option of a picker.
#[derive(Clone, Debug, PartialEq)]
pub struct ChoiceView {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// One access mode.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessChoiceView {
    pub access: ChatAccess,
    pub label: String,
    pub description: String,
    pub selected: bool,
    /// More than supervised: it drops back to supervised next session unless remembered.
    pub elevated: bool,
}

/// The Browser toggle: the thread's switch for the browser toolset (`ot-mcp --browser`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserToggleView {
    pub label: String,
    /// What the toggle does, for a tooltip.
    pub description: String,
    /// The thread has the browser tools (a new thread: it will on its first send).
    pub enabled: bool,
    pub can_toggle: bool,
    /// Why it cannot be turned on: offline, or no browser installed.
    pub disabled_reason: Option<String>,
    /// A note beside the toggle that does not disable it: no site is signed in yet.
    pub hint: Option<String>,
}

/// The Devices switch: whether the thread's agent may use simulators, emulators and phones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DevicesToggleView {
    pub label: String,
    /// What the switch does, for a tooltip.
    pub description: String,
    /// The thread's agent may use devices (a new thread: once it is sent).
    pub enabled: bool,
    pub can_toggle: bool,
    /// Why it cannot be turned on: offline, or agents may not use devices at all.
    pub disabled_reason: Option<String>,
    /// A note that does not disable it: how an agent that takes no MCP servers reaches them.
    pub hint: Option<String>,
}

/// The browser profile picker beside the Browser switch (plan 01a27bad-f70c). Drawn only when
/// there is more than one profile to pick from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserProfilePickerView {
    pub visible: bool,
    /// The profile the thread uses.
    pub label: String,
    /// For a tooltip: what the picker does and when a change applies.
    pub description: String,
    pub options: Vec<BrowserProfileChoiceView>,
    pub can_change: bool,
}

/// One profile in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrowserProfileChoiceView {
    pub id: String,
    pub label: String,
    /// "Default profile", or empty.
    pub detail: String,
    pub selected: bool,
}

/// One checkout the agent may work in.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetChoiceView {
    pub id: String,
    /// The checkout's display name.
    pub label: String,
    /// "primary · main", "worktree · ot/chat".
    pub detail: String,
    /// The checked-out branch, if any.
    pub branch: Option<String>,
    /// "primary" or "worktree".
    pub kind: String,
    /// The folder, truncated in the middle to fit a subtitle.
    pub path_label: String,
    /// The full folder, for a tooltip.
    pub path: String,
    pub is_primary_checkout: bool,
    pub selected: bool,
    /// 1 for the working directory, 2 and up for the extra folders; none when not selected.
    pub position: Option<u32>,
    pub can_toggle: bool,
    pub disabled_reason: Option<String>,
    /// The name the row shows: the branch when the folder is named after it, else the folder.
    pub name: CutTextView,
    /// The row's second line, when it adds something. On the first picked folder it follows "Starts
    /// here".
    pub line: Option<CutTextView>,
    /// The second line says what is wrong with the folder: it is gone.
    pub missing: bool,
}

/// The checkouts of one repository in the target picker.
#[derive(Clone, Debug, PartialEq)]
pub struct TargetGroupView {
    /// The repository's id; `None` for the "Other" group (checkouts whose repository is missing
    /// or archived), which comes last.
    pub repository_id: Option<String>,
    pub name: String,
    /// `owner/repo` from the normalized remote; none for a local-only repository and when it is the
    /// name.
    pub remote_label: Option<String>,
    /// The ones that are not picked (`ComposerView::picked_targets`): the primary first, then by the
    /// name shown; only the ones matching the filter. Never empty.
    pub choices: Vec<TargetChoiceView>,
    /// How many of the group's checkouts are selected (whatever the filter hides).
    pub selected_count: u32,
    /// Draw the choices (a filter opens every group it leaves).
    pub expanded: bool,
}

/// Where the composer is drawn, and so which chat Send goes to and how much of it shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComposerStyle {
    /// Under a thread, or on the new thread page: everything.
    #[default]
    Thread,
    /// Under a thread beside the changes review: the compact one-line form.
    ThreadRow,
    /// The expanded plan chat dock: everything.
    Dock,
    /// The collapsed plan chat dock, under the plan's tabs: the compact one-line form.
    DockRow,
}

impl ComposerStyle {
    /// The compact form: the field on one line inside the control row (plus, model chip, access
    /// shield, browser, dictate, send), without the attachment chips or the dictation strip.
    #[must_use]
    pub const fn is_row(self) -> bool {
        matches!(self, Self::ThreadRow | Self::DockRow)
    }

    /// The intent that sends the draft: the plan chat dock has its own.
    #[must_use]
    pub const fn send_intent(self) -> Intent {
        match self {
            Self::Thread | Self::ThreadRow => Intent::SendChat,
            Self::Dock | Self::DockRow => Intent::SendDockChat,
        }
    }

    /// The intent for ⌘↵: while a turn runs it does what Enter does not (queue or steer).
    #[must_use]
    pub const fn other_send_intent(self) -> Intent {
        match self {
            Self::Thread | Self::ThreadRow => Intent::SendChatOther,
            Self::Dock | Self::DockRow => Intent::SendDockChatOther,
        }
    }
}

/// The model chip in the composer's control row: the model's name and the effort as bars. It
/// opens the agent, model and effort picker.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelChipView {
    /// "Opus": the chosen model (else the agent's default), else the agent, else "Agent".
    pub label: String,
    /// The tooltip: "Claude Code · Opus · medium".
    pub title: String,
    /// The bars lit: the chosen effort's place in the agent's list, from 1; 0 with none chosen.
    pub effort_level: u32,
    /// The bars drawn: how many efforts the agent has; 0 draws none.
    pub effort_steps: u32,
    /// The agent cannot run now (`ComposerView::driver_warning`).
    pub warn: bool,
}

/// The access shield in the composer's control row. It opens the access popover: the levels,
/// where the thread runs and "Move to a worktree".
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AccessShieldView {
    /// The chosen access level's name: "Ask first", "Full access"; "Access" before it loads.
    pub label: String,
    /// The tooltip: the level and what it means, then the warning when there is one.
    pub title: String,
    /// The shield's accessible name: the level and where the thread runs, "Access: Full access,
    /// on the primary checkout apex · main".
    pub accessible_name: String,
    /// Full access on a primary checkout: the only pairing drawn in the warning tone, and the
    /// only one whose popover shows the warning line.
    pub risky: bool,
    /// Where the thread runs: "apex · main", "New worktree of apex", "No folder chosen".
    pub place: String,
    /// What kind of place it is: "Primary checkout", "Worktree", "Clone"; none without one.
    pub place_kind: Option<String>,
    /// "Move to a worktree" is drawn: the thread runs on a primary checkout.
    pub can_offer_move: bool,
    /// The repository "Move to a worktree" starts a new worktree of
    /// (`Intent::ToggleWorktreeRepository`, the worktree picker's own action). None while the
    /// move cannot be made; `move_disabled_reason` says why.
    pub move_repository_id: Option<String>,
    pub move_disabled_reason: Option<String>,
}

/// Where a thread runs, as the access popover says it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct AccessPlace {
    place: String,
    kind: Option<&'static str>,
    on_primary: bool,
    move_repository: Option<RepositoryId>,
    move_disabled_reason: Option<String>,
}

/// How long the draft is, once that is worth saying.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptLengthView {
    /// "118,000 / 120,000 characters".
    pub label: String,
    /// Why it cannot be sent, when it is over the limit (also the send button's reason).
    pub refusal: Option<String>,
}

/// The composer, ready to draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComposerView {
    pub driver_name: String,
    /// The composer's driver id (`claude`).
    pub driver_id: String,
    /// Every registered driver, the selected one marked; unusable ones carry their fix.
    pub drivers: Vec<DriverChoiceView>,
    /// The picker works: a new chat, online. Otherwise show `driver_name` as a fixed label.
    pub can_pick_driver: bool,
    /// Why the picker is fixed: no agent change while a turn runs, or offline.
    pub driver_disabled_reason: Option<String>,
    /// What changing this thread's agent will do, shown beside the picker: the session ends,
    /// the new agent starts from the thread's history, and what it cannot carry over.
    pub switch_notice: Option<String>,
    /// Where a new thread's agent came from, when its repository or project has a default one
    /// ("Default for this repository's project"); none once the user picks.
    pub agent_note: Option<String>,
    /// That default cannot be used here: why, and what the thread starts on instead.
    pub agent_fallback: Option<String>,
    /// The new agent offers no access at or below the thread's: pick one of `access_modes` to
    /// send. Sending is blocked until then.
    pub access_pick_needed: bool,
    /// The composer is for a thread not started yet.
    pub new_thread: bool,
    /// The chat's driver cannot run now, with the fix (also why send is disabled).
    pub driver_warning: Option<String>,
    /// The agent is switched off here: the label of a button under the warning that opens the
    /// model picker (`Intent::OpenModelPicker`) on the other agents.
    pub agent_off_action: Option<String>,
    pub draft: String,
    pub models: Vec<ChoiceView>,
    pub efforts: Vec<ChoiceView>,
    pub access_modes: Vec<AccessChoiceView>,
    /// The thread's browser switch, beside access. Off for a new thread.
    pub browser: BrowserToggleView,
    /// The thread's Devices switch, beside the browser's. Off for a new thread.
    pub devices: DevicesToggleView,
    /// The browser profile the thread uses, beside the switch.
    pub browser_profile: BrowserProfilePickerView,
    /// The target picker's picked folders, in the order they were picked and across repositories. The
    /// search does not filter them.
    pub picked_targets: Vec<TargetChoiceView>,
    /// "Up to 4", or "2 of 4" once some are picked.
    pub target_count_label: String,
    /// Why the other folders cannot be picked: offline, or the limit is reached.
    pub target_note: Option<String>,
    /// Shown in place of the groups when there is none.
    pub target_empty: Option<String>,
    /// The target picker's other checkouts, grouped by repository.
    pub target_groups: Vec<TargetGroupView>,
    /// The search box's text.
    pub target_filter: String,
    /// The closed picker's label: "apex · main", "apex · main +1", or a prompt when none is set.
    pub target_summary: String,
    pub max_targets: u32,
    pub target_required: bool,
    /// The thread works in a folder of its own, so the targets cannot be changed.
    pub target_fixed: bool,
    pub remember_access: bool,
    /// The "remember" box matters: the chosen access is elevated and no default overrides it.
    pub can_remember_access: bool,
    /// For a new thread: "Default for this repository", or why a mode must be picked.
    pub access_note: Option<String>,
    /// The draft holds images and the agent takes no picture: it gets them as files.
    pub image_note: Option<String>,
    /// One line, e.g. full access on a primary checkout.
    pub warning: Option<String>,
    /// The capabilities have loaded.
    pub ready: bool,
    pub setup_error: Option<String>,
    /// The pickers and the draft can be changed.
    pub can_edit: bool,
    pub can_send: bool,
    /// "Discard draft" is offered: there is text or an attachment to throw away.
    pub can_discard_draft: bool,
    pub send_disabled_reason: Option<String>,
    /// "Send", or "Queue" while a turn runs.
    pub send_label: String,
    /// The send button's tooltip: "Send", or, while a send would queue, that it queues and when
    /// the message goes.
    pub send_hint: String,
    pub will_queue: bool,
    /// Enter and the button hand the message to the running turn (`chat.steer`).
    pub will_steer: bool,
    /// Why this chat's agent takes no message while it works; `None` when it does.
    pub steer_refusal: Option<String>,
    /// The text field's hint: it changes while a turn runs or waits on a request, so it says
    /// what a send will do.
    pub placeholder: String,
    /// The closed agent picker's label: "Claude Code · Opus · medium" (the agent, then the model
    /// and effort that are set, when there are any).
    pub agent_summary: String,
    /// The control row's model chip.
    pub model_chip: ModelChipView,
    /// The popover the model chip opens.
    pub model_picker: ModelPickerView,
    /// The control row's access shield.
    pub access_shield: AccessShieldView,
    pub sending: bool,
    pub error: Option<String>,
    /// The dictation control: speak into the draft.
    pub dictation: DictationView,
    /// The `/` menu, open while the caret is in a `/word` at the start of a line: the skills the
    /// chat's agent can run and, when the draft is only that word on a chat that has started, its
    /// session commands, best match first, one selected. Picking a skill writes `/slug ` into the
    /// draft (sent as text); picking a session command runs it (`Intent::PickSlashCommand`).
    /// While it is not empty, the UI sends Up, Down, Enter, Tab and Esc as [`Event::MentionKey`].
    pub slash_commands: Vec<SlashCommandView>,
    /// The `@` menu: the files and folders the draft's `@word` at the caret matches, best first,
    /// one selected. Empty when there is no `@word`, no checkout to search, or the menu was
    /// dismissed. While it is not empty, the UI sends Up, Down, Enter, Tab and Esc as
    /// [`Event::MentionKey`] instead of acting on them.
    pub file_mentions: Vec<FileMentionView>,
    /// The menu is open and a checkout's file index is still being built, so it may be incomplete.
    pub mention_indexing: bool,
    /// Said under the `@` menu: the linked machines that did not answer.
    pub mention_hint: Option<String>,
    /// A new number asks the view to open the system folder picker (`Intent::MentionFolder`).
    pub folder_request: u64,
    /// The draft mentions something the agent cannot act on.
    pub mention_note: Option<String>,
    /// Where the open menu is anchored: the UTF-16 offset in `draft` of the `@` or `/` of the word
    /// at the caret, for a UI to place the menu at. `None` while no menu is open.
    pub popover_anchor: Option<u32>,
    /// Where the caret belongs in `draft`, as a UTF-16 offset: just after the text a menu pick
    /// inserted, else the end of the draft or the last [`Event::CaretMoved`].
    /// Changes when app-core edits the draft itself (a chip's token put in or taken out): the
    /// text field then takes the draft and `draft_caret`.
    pub draft_revision: u64,
    /// A prompt link opened this draft (plan 01a29e9e): "Opened from a link: check it before
    /// sending", then the hidden characters removed and the parameters ignored, one per line.
    /// Shown above the composer until `Intent::DismissLinkNotice`, a send or a discard; empty
    /// without one.
    pub link_notice: Vec<String>,
    /// The pull request a prompt link's `pr` named, as a chip above the composer: its head
    /// branch, which the thread starts on, or why it starts on the default target. Removed with
    /// `Intent::RemoveLinkPullRequest`.
    pub link_pull: Option<LinkPullView>,
    /// Changes when app-core opens the target picker (a link's `repo` matched several).
    pub targets_open: u64,
    /// A skill's text picked with `:`, for the field to type in (so its undo takes it out).
    pub skill_insert: Option<SkillInsertView>,
    pub draft_caret: u32,
    /// The chats a pasted chat link can be named after (see `composer_editor::paste`).
    pub chat_refs: Vec<ChatRefView>,
    /// Draw the draft with the live Markdown editor (`composer_editor`); when false, a plain text
    /// field where Enter sends. The text sent is the same either way.
    pub live_markdown: bool,
    /// A pasted issue URL links the issue to the chat instead of going into the draft: the chat
    /// has started, works in a repository, and the daemon is reachable. Pass it to
    /// A pasted pull request URL becomes a chip.
    pub can_chip_pasted_pull_requests: bool,
    /// `composer_editor::paste_action`, and send `LinkPastedIssue` when that says `LinkIssue`.
    pub can_link_pasted_issues: bool,
    /// The new chat's worktree picker (OT plan a2a61f62): choose the repositories to start the
    /// thread in. The app fills in the project's repositories first.
    pub worktree: WorktreePickerView,
    /// The draft's images, in the order attached: chips above the draft with a preview, a
    /// remove button and their upload state.
    pub attachments: Vec<ComposerAttachmentView>,
    /// The draft's page element and page region chips (plan 01a27bad), in the order added. Drawn
    /// whatever the driver: one that cannot take images gets their crops as files.
    pub context_chips: Vec<ContextChipView>,
    /// The open list of stashed drafts, newest first; `None` while it is closed.
    pub stashes: Option<Vec<StashRowView>>,
    /// The sent prompt Up or Down put in the composer, while it is still there as recalled.
    pub recalled: Option<RecalledPromptView>,
    /// The likely next message, drawn grey in the empty field; Tab puts it in the draft.
    pub suggestion: Option<String>,
    /// The character count, once the draft is near the prompt limit.
    pub prompt_length: Option<PromptLengthView>,
    /// The file the last long paste became, while Undo can still put its text in the draft
    /// (`Intent::UndoPastedText`).
    pub pasted_file: Option<String>,
    /// The API keys pasted here, which are not in the draft (`Intent::ComposerKeys`).
    pub pasted_keys: PastedKeysView,
    /// The sheet that adds a secret, while it is open.
    pub secret_sheet: Option<SecretSheetView>,
    /// What `/usage-limits` shows above the composer.
    pub limits_card: Option<LimitsCardView>,
    /// A pasted key becomes a chip: `composer_editor::PasteAllows::secure_keys`.
    pub can_secure_keys: bool,
    /// The driver can take images: draw the attach button and accept pasted or dropped images.
    /// Hide them when false.
    pub attach_visible: bool,
    /// Images can be attached now (online, under the limit, not sending).
    pub can_attach: bool,
    /// Why the attach button is disabled, when it is visible but cannot be used.
    pub attach_disabled_reason: Option<String>,
    /// Why images just picked, pasted or dropped were refused: a type, size or count limit.
    pub attachment_error: Option<String>,
}

impl ComposerView {
    /// The agent is waiting on the user's answer to a permission request or a question: a send
    /// still queues, for after, and the hint says so. The conversation calls this, as it alone
    /// knows a request is pending.
    pub fn mark_waiting_on_request(&mut self) {
        self.send_label = "Queue for after".to_owned();
        self.send_hint = QUEUE_AFTER_REQUEST_HINT.to_owned();
        self.will_queue = true;
        self.will_steer = false;
        self.placeholder = placeholder(&self.driver_name, true, true);
    }
}

/// The send button's tooltip while the agent waits on a request: a send still queues.
const QUEUE_AFTER_REQUEST_HINT: &str = "Queue: sends after you answer and this turn ends";

/// The text field's hint. While the agent waits on a request the message queues; it is not the
/// answer.
fn placeholder(driver_name: &str, busy: bool, waiting_on_request: bool) -> String {
    match (busy, waiting_on_request) {
        (_, true) => "Answer the request above, or queue a message for after".to_owned(),
        (true, false) => {
            "Queue a message for after this turn, or type @ to mention a file".to_owned()
        }
        (false, false) if driver_name.is_empty() => {
            "Message, or type @ to mention a file".to_owned()
        }
        (false, false) => format!("Message {driver_name}, or type @ to mention a file"),
    }
}

/// "Claude Code · Opus · medium": the agent, then the chosen model and effort.
fn agent_summary(driver_name: &str, models: &[ChoiceView], efforts: &[ChoiceView]) -> String {
    let chosen = |choices: &[ChoiceView]| {
        choices
            .iter()
            .find(|c| c.selected)
            .map(|c| c.label.clone())
            .filter(|label| !label.is_empty())
    };
    std::iter::once((!driver_name.is_empty()).then(|| driver_name.to_owned()))
        .chain([chosen(models), chosen(efforts)])
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The model chip: the model's name (the chosen one, else `default_model`), the agent's name
/// without one, and the chosen effort's place among the efforts.
fn model_chip(
    driver_name: &str,
    default_model: Option<&str>,
    models: &[ChoiceView],
    efforts: &[ChoiceView],
    warn: bool,
) -> ModelChipView {
    let label = models
        .iter()
        .find(|m| m.selected)
        .map(|m| m.label.as_str())
        .or(default_model)
        .filter(|label| !label.is_empty())
        .or_else(|| (!driver_name.is_empty()).then_some(driver_name))
        .unwrap_or("Agent")
        .to_owned();
    let level = efforts
        .iter()
        .position(|e| e.selected)
        .map_or(0, |at| at + 1);
    let summary = agent_summary(driver_name, models, efforts);
    ModelChipView {
        label,
        title: if summary.is_empty() {
            "Agent, model and effort".to_owned()
        } else {
            summary
        },
        effort_level: u32::try_from(level).unwrap_or(u32::MAX),
        effort_steps: u32::try_from(efforts.len()).unwrap_or(u32::MAX),
        warn,
    }
}

/// The access shield: the chosen level, what it means, the warning that makes it risky, and
/// where the thread runs.
fn access_shield(
    modes: &[AccessChoiceView],
    warning: Option<&str>,
    note: Option<&str>,
    place: AccessPlace,
) -> AccessShieldView {
    let chosen = modes.iter().find(|mode| mode.selected);
    let label = chosen.map_or_else(|| "Access".to_owned(), |mode| mode.label.clone());
    let mut title = chosen.map_or_else(
        || "Access".to_owned(),
        |mode| format!("{}: {}", mode.label, mode.description),
    );
    if let Some(note) = note {
        title.push('\n');
        title.push_str(note);
    }
    if let Some(warning) = warning {
        title.push('\n');
        title.push_str(warning);
    }
    let accessible_name = match place.kind {
        Some(kind) => format!(
            "Access: {label}, on the {} {}",
            kind.to_lowercase(),
            place.place
        ),
        None => format!("Access: {label}, {}", place.place),
    };
    AccessShieldView {
        label,
        title,
        accessible_name,
        risky: warning.is_some(),
        place: place.place,
        place_kind: place.kind.map(str::to_owned),
        can_offer_move: place.on_primary,
        move_repository_id: place.move_repository.map(|id| id.to_string()),
        move_disabled_reason: place.move_disabled_reason,
    }
}

/// A repository of the worktree picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRepositoryView {
    pub id: String,
    pub name: String,
    pub remote_label: Option<String>,
    pub selected: bool,
    /// The first one chosen: the thread's working directory.
    pub is_primary: bool,
    /// Its project is the thread's project: these are listed first.
    pub in_project: bool,
    /// "Primary" for the first, "Also" for the others: the chip's small label.
    pub role_label: Option<String>,
}

/// The new chat's worktree picker: which repositories the thread works in. Nothing chosen starts
/// the thread in the folders of the target picker instead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreePickerView {
    /// A new chat, with repositories to pick: otherwise draw nothing.
    pub visible: bool,
    pub can_edit: bool,
    pub disabled_reason: Option<String>,
    /// "No worktree", "New worktree of apex", "New worktree of apex +1".
    pub summary: String,
    /// The chosen repositories in order, the first is the primary.
    pub selected: Vec<WorktreeRepositoryView>,
    /// Everything that can be chosen: the project's repositories first, then the rest by name.
    /// Repositories whose checkout is missing are left out.
    pub options: Vec<WorktreeRepositoryView>,
    /// Which default chose the worktree, "Default from .openthrottle/project.json"; none once the
    /// user has.
    pub note: Option<String>,
    /// "Use the checkout": one press back to the folders of the target picker
    /// (`Intent::UseCheckout`). None while no worktree is set, or it cannot change.
    pub clear_label: Option<String>,
}

impl Default for WorktreePickerView {
    fn default() -> Self {
        Self {
            visible: false,
            can_edit: false,
            disabled_reason: None,
            summary: "No worktree".to_owned(),
            selected: Vec::new(),
            options: Vec::new(),
            note: None,
            clear_label: None,
        }
    }
}

/// Merge ascending character indices into half-open ranges: `[0, 1, 2, 7]` is `0..3` and `7..8`.
fn highlight_ranges(indices: &[u32]) -> Vec<HighlightRange> {
    let mut ranges: Vec<HighlightRange> = Vec::new();
    for &at in indices {
        match ranges.last_mut() {
            Some(last) if last.end == at => last.end = at + 1,
            Some(last) if last.end > at => {}
            _ => ranges.push(HighlightRange {
                start: at,
                end: at + 1,
            }),
        }
    }
    ranges
}

/// How many characters of a folder the picker shows before cutting the middle out.
const PATH_LABEL_CHARS: usize = 44;

/// `text` cut to at most `max` characters, with the middle replaced by an ellipsis so both the
/// start and the folder name at the end stay readable.
fn truncate_middle(text: &str, max: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max || max < 3 {
        return text.to_owned();
    }
    let keep = max - 1;
    let head = keep / 3;
    let tail = keep - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// `owner/repo` from a normalized remote (its last two path segments).
fn remote_label(remote: &str) -> Option<String> {
    let rest = remote.split_once("://").map_or(remote, |(_, rest)| rest);
    let path = rest.split_once('/')?.1.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match segments.as_slice() {
        [] => None,
        [only] => Some((*only).to_owned()),
        [.., owner, repo] => Some(format!("{owner}/{repo}")),
    }
}

enum Blocker {
    /// Nothing to send yet: no reason to show.
    Empty,
    Reason(String),
}

/// A dictated transcript in the draft whose record waits for what happens to the draft.
#[derive(Debug)]
struct PendingInsert {
    /// The record, with `sent` and `edited_before_send` still unknown.
    record: DictationRecord,
    /// The draft right after the transcript went in.
    draft_after: String,
}

/// Which rule chose a new chat's targets before the user picked any.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TargetDefault {
    /// The plan's own checkout, for a plan or task chat.
    Plan,
    /// The primary checkout of the repository the new thread was started from.
    Repository,
    /// The driver's last-used targets.
    Remembered,
    /// The primary checkout of the only active repository.
    OnlyRepository,
    /// No rule matched: the user chooses.
    None,
}

/// The composer's model.
///
/// Dictation usage (see [`crate::dictation_usage`]): one [`Effect::RecordDictation`] per session.
/// A session that ends cancelled, failed or empty is recorded at once. An inserted one is held in
/// `pending_insert` with the draft as the insert left it, and recorded when the draft's fate is
/// known: sent (`sent: true`, `edited_before_send` is whether the trimmed prompt differs from the
/// trimmed post-insert draft); the user opens a different conversation (`sent: false`, with the
/// same edit comparison against the draft being left); or another dictation is inserted first
/// (`sent: None`, with the edit comparison against the draft as it stood before that insert).
/// A send that later fails is still recorded as sent. Only counts and flags are kept, never text.
#[derive(Debug)]
pub struct ComposerScreen {
    suggestion: Option<suggest::Suggestion>,
    capabilities: Vec<DriverCapabilities>,
    agents: Vec<AgentStatus>,
    checkouts: Vec<Checkout>,
    repositories: Vec<Repository>,
    /// The target picker's shared model (query; the folders stay in `targets`, which is ordered).
    target_picker: Picker,
    /// Groups the user opened or closed by hand (`None` is "Other").
    group_open: HashMap<Option<RepositoryId>, bool>,
    setup_loaded: bool,
    setup_loading: bool,
    setup_error: Option<String>,
    prefs: ChatPrefs,
    chat_id: Option<ChatId>,
    /// The settings came from the chat's own row (or there is no row to wait for).
    synced: bool,
    /// Files dropped on the row of the open thread, waiting for it to be synced.
    pending_drop: Vec<FileInput>,
    /// The pictures of captured windows not uploaded yet, by chip, to upload again: a window
    /// cannot be captured a second time.
    window_pictures: HashMap<u64, Vec<u8>>,
    driver: String,
    /// The existing chat as the daemon last said it: what switching its agent starts from and
    /// what picking the same agent again restores.
    origin: Option<Chat>,
    /// After a switch to an agent that offers no access at or below the thread's: what it offers.
    /// The thread's access never goes up by itself, so sending waits until a mode is picked.
    access_pick: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    access: ChatAccess,
    /// The default permission modes, as `chat.accessDefaults` last said.
    access_defaults: AccessDefaults,
    /// The mode the user picked for a thread not started yet, kept like `new_drafts`.
    new_access: HashMap<NewSlot, ChatAccess>,
    /// The setting that chose `access` for a new thread; `None` when the user or memory did.
    access_from: Option<AccessDefaultSource>,
    /// A new thread's wanted mode that the agent offers neither itself nor anything below: the
    /// user must pick before sending.
    access_unmet: Option<ChatAccess>,
    /// The default agents of new threads, as `chat.agentDefaults` last said.
    agent_defaults: AgentDefaults,
    /// The agents switched off, and where.
    agents_off: AgentsOff,
    /// The agent the user picked for a thread not started yet, kept like `new_drafts`.
    new_agent: HashMap<NewSlot, ModelChoice>,
    /// The setting that chose a new thread's agent; `None` when the user or the device did.
    agent_from: Option<RepositoryAgentDefault>,
    /// The driver whose remembered folders the new thread started in ([`Self::folders_driver`]).
    folders_of: String,
    /// Why the default agent was passed over, and what the thread starts on instead.
    agent_fallback: Option<String>,
    /// The thread has the browser toolset. Never remembered: a new thread starts with it off.
    browser: bool,
    /// The thread's agent may use devices.
    devices: bool,
    /// The browser as `browser.status` last said; `None` until it has.
    browser_status: Option<BrowserStatus>,
    /// The browser profiles, as `browserProfiles.list` last said.
    browser_profiles: Vec<BrowserProfile>,
    /// The profile the thread picked; `None` uses the default. Never remembered across threads.
    browser_profile: Option<BrowserProfileId>,
    /// The thread's pick as the daemon last said, to go back to when a change is refused.
    browser_profile_saved: Option<BrowserProfileId>,
    targets: Vec<CheckoutId>,
    /// Where a new chat's targets came from while the user has not picked any (see
    /// [`Self::default_targets`]); `None` once they pick, and for an existing chat.
    targets_default: Option<TargetDefault>,
    remember: bool,
    draft: String,
    drafts: HashMap<ChatId, String>,
    /// The draft of a chat not started yet, per plan whose dock it is in (`None`: the Chats tab).
    new_drafts: HashMap<NewSlot, String>,
    /// The prompt link draft on show (`NewSlot::Link`), for a new thread on the Chats tab.
    link: Option<u32>,
    /// The link draft the next `Event::Opened` of a new thread opens ([`Self::open_link_slot`]).
    next_link: Option<u32>,
    /// What each link draft's link set (plan 01a29e9e), applied whenever it opens.
    link_choices: HashMap<u32, LinkChoice>,
    /// The notices of drafts prompt links opened, until dismissed, sent or discarded.
    link_notices: HashMap<NoticeKey, Vec<String>>,
    /// Each link draft's pull request, until removed, sent or discarded.
    link_pulls: HashMap<u32, LinkPull>,
    /// A thread link's prompt waiting for that thread's draft to be read, with its notice.
    link_append: Option<(ChatId, String, Vec<String>)>,
    /// A link draft whose `repo` matched several: open the target picker on it, with this query.
    pick_targets: Option<(u32, String)>,
    /// Bumped to open the target picker (`ComposerView::targets_open`).
    targets_open: u64,
    /// The plan whose chat dock the conversation is in: a new chat is created as its chat.
    plan_id: Option<PlanId>,
    /// What the next turn is about (the plan dock's chip); set by the app before each send.
    subject: Option<ChatSubject>,
    /// The plan's own checkout (its `run_config` `workspace.checkoutId`): the dock's new chat
    /// works in it when no target is chosen. Set by the app after every event.
    plan_checkout: Option<CheckoutId>,
    /// The repository a new thread was started from (a Repository or Project page): its primary
    /// checkout is a default, never a choice. Set by the app.
    seeded_repository: Option<RepositoryId>,
    sending: Option<u64>,
    /// What the send on its way held, when its prompt is not the whole of it.
    composed: Option<ot_client::ComposerStashContent>,
    /// What Edit from here last put in the composer, for its Undo to take out again.
    edited: Option<edit::Edited>,
    /// The send to steer into the running turn once it is stored, by its token.
    steer_send: Option<u64>,
    token: u64,
    error: Option<String>,
    online: bool,
    /// Dictation lives here because its transcript lands in the draft.
    dictation: DictationScreen,
    clock: Clock,
    utc_offset_secs: i32,
    /// `/usage-limits` was asked for.
    limits_card: Option<limits_card::LimitsCard>,
    /// When the live dictation session started, in Unix milliseconds.
    dictation_started_ms: Option<i64>,
    pending_insert: Option<PendingInsert>,
    /// Counts the edits made to the draft here, for the field to take.
    draft_revision: u64,
    /// The caret in the draft (UTF-16); `None` is the end.
    caret: Option<u32>,
    /// The repositories a new chat will start a fresh worktree of, if it is set to (OT plan
    /// a2a61f62): the first is the primary, the rest are added to its branch.
    worktree_repositories: Vec<RepositoryId>,
    /// What the user chose in the worktree picker for each thread not started yet, empty for the
    /// checkout. Saved with its draft; without one, [`Self::default_worktree`] decides.
    worktree_picks: HashMap<NewSlot, Vec<RepositoryId>>,
    /// What chose `worktree_repositories`; `None` when the user did, or nothing is chosen.
    worktree_from: Option<SettingSource>,
    /// The default thread modes, as `chat.threadModeDefaults` last said.
    thread_modes: ThreadModeDefaults,
    /// The `@` menu, anchored at the `@` of the word at the caret (and kept closed on a word the
    /// user dismissed).
    mention: PopoverSlot<MentionEntry, Mention>,
    mention_sources: MentionSources,
    mention_token: u64,
    mention_seq: u64,
    /// The `#` menu, and what the forges have answered for it.
    pulls: pull_requests::Pulls,
    /// The `/` menu, anchored at the `/` that starts the caret's word; its extra is the query.
    slash: PopoverSlot<SlashEntry, String>,
    /// The project actions of the thread's repository the `/` menu offers, and that repository;
    /// the app sets them ([`Self::set_slash_actions`]).
    slash_actions: Vec<SlashEntry>,
    slash_actions_repository: Option<RepositoryId>,
    /// The `:` menu.
    skill_text: SkillText,
    /// `skills.available` per checkouts and driver, kept until the setup is read again.
    skills: HashMap<(Vec<CheckoutId>, String), SkillsState>,
    /// The agent's own commands per checkouts and driver, as last read.
    agent_commands: HashMap<(Vec<CheckoutId>, String), Vec<AgentCommand>>,
    /// The keys read since the `/` menu opened: a run may have reported more, so each opening
    /// reads again, showing the last list meanwhile.
    agent_commands_asked: HashSet<(Vec<CheckoutId>, String)>,
    /// The draft's images, in the order attached (plan b8f7f54e).
    attachments: Vec<DraftAttachment>,
    /// The images of other chats' drafts, kept like `drafts`.
    stored_attachments: HashMap<ChatId, Vec<DraftAttachment>>,
    /// The images of drafts of chats not started yet, kept like `new_drafts`.
    new_attachments: HashMap<NewSlot, Vec<DraftAttachment>>,
    /// The last chip id handed out.
    attachment_seq: u64,
    /// The percent sent of each chip uploading in chunks, by chip id.
    upload_progress: HashMap<u64, u8>,
    /// The files picked for the answers of question cards.
    answer_files: answer_files::AnswerFiles,
    /// The open Mark up editor.
    markup: Option<markup::Editor>,
    /// Why the last images attached were refused.
    attachment_error: Option<String>,
    model_picker: ModelPickerState,
    /// What `otd` holds of the drafts, and what is still to be saved.
    draft_sync: DraftSync,
    /// The worktree `otd` makes while the first message is typed.
    preparing: prepare::Preparing,
    stashes: Stashes,
    recall: Recall,
    pasted: Option<long_prompt::PastedText>,
    /// The API keys pasted into every draft.
    keys: pasted_keys::PastedKeys,
    /// The quote chip whose comment field has yet to take the keyboard.
    quote_focus: Option<u64>,
}

/// Where a caret (UTF-16) at `caret` in `old` lands in `new` after an edit: moved by the length
/// change when the edit is at or before it, else left; always inside `new`.
fn edited_caret(old: &str, new: &str, caret: u32) -> u32 {
    let prefix: u32 = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| u32::try_from(c.len_utf16()).unwrap_or(1))
        .sum();
    let (old_len, new_len) = (utf16_len(old), utf16_len(new));
    let moved = if prefix <= caret {
        caret.saturating_add(new_len).saturating_sub(old_len)
    } else {
        caret
    };
    moved.min(new_len)
}

fn utf16_len(text: &str) -> u32 {
    u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX)
}

/// Where one `skills.available` stands.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SkillsState {
    Loading,
    Loaded(Vec<SkillEntry>),
    /// The `/` menu offers no skills until it closes; the next one asks again.
    Failed,
}

/// What the `@` menu keeps about the word it searches for, beside its entries.
/// Why the Browser toggle is off on a driver that cannot take MCP servers (the browser is one).
pub(crate) const BROWSER_NO_MCP_REASON: &str = "This agent cannot use the browser";

/// The note on the Devices switch for a driver that cannot take MCP servers.
pub(crate) const DEVICES_NO_MCP_REASON: &str =
    "This agent takes no MCP servers: it uses devices with the `ot device` command";

/// Why the Devices switch cannot be turned on while the setting for all agents is off.
pub(crate) const DEVICES_OFF_REASON: &str =
    "Agents may not use devices: turn on Agents can use devices in Settings › Devices";

/// The note on the Browser toggle while the profile was never opened.
pub(crate) const BROWSER_UNSIGNED_HINT: &str =
    "No sites signed in yet: open the browser from Settings › Browser";

/// The one-line warning for full access on a primary checkout.
pub(crate) const FULL_ACCESS_WARNING: &str =
    "Full access on a primary checkout can change your working tree with no isolation";

const fn is_elevated(access: ChatAccess) -> bool {
    !matches!(access, ChatAccess::Supervised)
}

pub(crate) const fn access_text(access: ChatAccess) -> (&'static str, &'static str) {
    match access {
        ChatAccess::Supervised => (
            "Supervised",
            "Asks before editing files or running commands",
        ),
        ChatAccess::AutoAcceptEdits => ("Auto-accept edits", "Edits files without asking"),
        ChatAccess::Auto => (
            "Auto",
            "The agent's own review approves routine actions and blocks risky ones",
        ),
        ChatAccess::FullAccess => (
            "Full access",
            "Edits files and runs commands without asking",
        ),
    }
}

/// [`access_text`] for one agent: Auto is that agent's own review, so the line names what it does
/// there (OT plan 01a29438's live tests); every other mode reads the same everywhere.
pub(crate) fn access_text_for(access: ChatAccess, driver_id: &str) -> (&'static str, &'static str) {
    let (label, description) = access_text(access);
    if access != ChatAccess::Auto {
        return (label, description);
    }
    let description = match driver_id {
        "claude" => "Claude's classifier approves routine actions and blocks risky ones",
        "codex" => "Codex's automatic review decides what leaves its sandbox",
        "cursor" => "Cursor's Smart Auto runs safe calls and refuses the rest",
        "grok" => "Grok's classifier approves routine actions and refuses risky ones",
        "copilot" => "Copilot's safety judge approves what it judges safe and denies the rest",
        _ => description,
    };
    (label, description)
}

impl ComposerScreen {
    /// The thread the draft is for; `None` for a new one.
    #[must_use]
    pub const fn chat_id(&self) -> Option<ChatId> {
        self.chat_id
    }

    /// A composer starting from `prefs` (already with the new session's access applied, see
    /// [`ChatPrefs::for_new_session`]).
    #[must_use]
    pub fn new(prefs: ChatPrefs) -> Self {
        let mut screen = Self {
            suggestion: None,
            capabilities: Vec::new(),
            agents: Vec::new(),
            checkouts: Vec::new(),
            repositories: Vec::new(),
            target_picker: Picker::multi(),
            group_open: HashMap::new(),
            setup_loaded: false,
            setup_loading: false,
            setup_error: None,
            driver: prefs
                .new_thread_default
                .as_ref()
                .map(|d| d.driver.clone())
                .or_else(|| prefs.last_driver.clone())
                .unwrap_or_else(|| DEFAULT_DRIVER.to_owned()),
            prefs,
            chat_id: None,
            synced: true,
            pending_drop: Vec::new(),
            window_pictures: HashMap::new(),
            origin: None,
            access_pick: None,
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            access_defaults: AccessDefaults::default(),
            new_access: HashMap::new(),
            access_from: None,
            access_unmet: None,
            agent_defaults: AgentDefaults::default(),
            agents_off: AgentsOff::default(),
            new_agent: HashMap::new(),
            agent_from: None,
            folders_of: String::new(),
            agent_fallback: None,
            browser: false,
            devices: false,
            browser_status: None,
            browser_profiles: Vec::new(),
            browser_profile: None,
            browser_profile_saved: None,
            targets: Vec::new(),
            targets_default: None,
            remember: false,
            draft: String::new(),
            drafts: HashMap::new(),
            new_drafts: HashMap::new(),
            link: None,
            next_link: None,
            link_choices: HashMap::new(),
            link_notices: HashMap::new(),
            link_pulls: HashMap::new(),
            link_append: None,
            pick_targets: None,
            targets_open: 0,
            plan_id: None,
            subject: None,
            plan_checkout: None,
            seeded_repository: None,
            sending: None,
            composed: None,
            edited: None,
            steer_send: None,
            token: 0,
            error: None,
            online: false,
            dictation: DictationScreen::new(),
            clock: Clock::system(),
            utc_offset_secs: 0,
            limits_card: None,
            dictation_started_ms: None,
            pending_insert: None,
            draft_revision: 0,
            caret: None,
            worktree_repositories: Vec::new(),
            worktree_picks: HashMap::new(),
            worktree_from: None,
            thread_modes: ThreadModeDefaults::default(),
            mention: PopoverSlot::default(),
            mention_sources: MentionSources::default(),
            mention_token: 0,
            mention_seq: 0,
            pulls: pull_requests::Pulls::default(),
            slash: PopoverSlot::default(),
            slash_actions: Vec::new(),
            slash_actions_repository: None,
            skill_text: SkillText::default(),
            skills: HashMap::new(),
            agent_commands: HashMap::new(),
            agent_commands_asked: HashSet::new(),
            attachments: Vec::new(),
            stored_attachments: HashMap::new(),
            model_picker: ModelPickerState::default(),
            new_attachments: HashMap::new(),
            attachment_seq: 0,
            upload_progress: HashMap::new(),
            answer_files: answer_files::AnswerFiles::default(),
            markup: None,
            attachment_error: None,
            stashes: Stashes::default(),
            recall: Recall::default(),
            pasted: None,
            keys: pasted_keys::PastedKeys::default(),
            quote_focus: None,
            draft_sync: DraftSync::default(),
            preparing: prepare::Preparing::default(),
        };
        screen.apply_prefs();
        screen
    }

    /// Another window saved its composer preferences (plan 01a2785b): take them, keeping this
    /// window's layout. The next new thread starts on them; what is on screen stays as it is.
    pub(crate) fn adopt_prefs(&mut self, shared: &ChatPrefs) {
        self.prefs = self.prefs.adopt(shared);
    }

    /// Remember the thread list's grouping and collapsed projects: the effect saves the file.
    pub(crate) fn remember_chat_list(
        &mut self,
        grouping: &str,
        collapsed_projects: Vec<String>,
    ) -> Vec<Effect> {
        self.prefs.set_chat_list(grouping, collapsed_projects);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// The details thread rows show on this device.
    pub(crate) fn row_details(&self) -> crate::chat_list::RowDetails {
        self.prefs.row_details()
    }

    /// Remember the details thread rows show; the effect saves the file.
    pub(crate) fn remember_row_details(
        &mut self,
        details: crate::chat_list::RowDetails,
    ) -> Vec<Effect> {
        let saved = (details != crate::chat_list::RowDetails::default()).then_some(details);
        self.prefs.set_row_details(saved);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// The rows the thread details column shows on this device.
    pub(crate) fn thread_details(&self) -> crate::thread_details::ThreadDetails {
        self.prefs.thread_details()
    }

    /// Remember the rows the thread details column shows; the effect saves the file.
    pub(crate) fn remember_thread_details(
        &mut self,
        details: crate::thread_details::ThreadDetails,
    ) -> Vec<Effect> {
        let saved = (details != crate::thread_details::ThreadDetails::default()).then_some(details);
        self.prefs.set_thread_details(saved);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// How much of a turn's work threads show.
    pub(crate) fn activity_visibility(&self) -> ActivityVisibility {
        self.prefs.activity_visibility
    }

    /// Remember the choice; the effect saves the file.
    pub(crate) fn remember_activity_visibility(
        &mut self,
        visibility: ActivityVisibility,
    ) -> Vec<Effect> {
        self.prefs.set_activity_visibility(visibility);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// How diffs are drawn on this device.
    pub(crate) const fn diff_options(&self) -> crate::diff_options::DiffOptions {
        self.prefs.diff_options()
    }

    /// Remember the diff display options; the effect saves the file.
    pub(crate) fn remember_diff_options(
        &mut self,
        options: crate::diff_options::DiffOptions,
    ) -> Vec<Effect> {
        self.prefs.set_diff_options(options);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// The Files view lists gitignored files on this device.
    pub(crate) const fn files_show_ignored(&self) -> bool {
        self.prefs.files_show_ignored
    }

    /// Remember the Files view's "Show ignored files"; the effect saves the file.
    pub(crate) fn remember_files_show_ignored(&mut self, show: bool) -> Vec<Effect> {
        self.prefs.set_files_show_ignored(show);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// A finished turn that edited files opens the Changes view on this device.
    pub(crate) const fn auto_open_changes(&self) -> bool {
        self.prefs.auto_open_changes
    }

    /// Remember the auto-open choice; the effect saves the file.
    pub(crate) fn remember_auto_open_changes(&mut self, on: bool) -> Vec<Effect> {
        if self.prefs.auto_open_changes == on {
            return Vec::new();
        }
        self.prefs.set_auto_open_changes(on);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// A merge message keeps credits to an agent, on this device.
    pub(crate) const fn keep_agent_credits(&self) -> bool {
        self.prefs.keep_agent_credits
    }

    /// Remember the choice; the effect saves the file.
    pub(crate) fn remember_keep_agent_credits(&mut self, keep: bool) -> Vec<Effect> {
        if self.prefs.keep_agent_credits == keep {
            return Vec::new();
        }
        self.prefs.set_keep_agent_credits(keep);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// The version of otd this device last saw running.
    pub(crate) fn last_version(&self) -> Option<&str> {
        self.prefs.last_version.as_deref()
    }

    /// Remember it; the effect saves the file.
    pub(crate) fn remember_last_version(&mut self, version: &str) -> Vec<Effect> {
        if self.prefs.last_version.as_deref() == Some(version) {
            return Vec::new();
        }
        self.prefs.set_last_version(version);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// What the updater left to do, as last saved.
    pub(crate) fn update_prefs(&self) -> &crate::updates::UpdatesPrefs {
        &self.prefs.updates
    }

    /// Remember it; the effect saves the file.
    pub(crate) fn remember_update_prefs(
        &mut self,
        updates: crate::updates::UpdatesPrefs,
    ) -> Vec<Effect> {
        if self.prefs.updates == updates {
            return Vec::new();
        }
        self.prefs.set_updates(updates);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// This device's SnapShots settings.
    pub(crate) const fn snap_shots(&self) -> &crate::snap_shot::SnapShotPrefs {
        &self.prefs.snap_shots
    }

    /// Remember them; the effect saves the file.
    pub(crate) fn remember_snap_shots(
        &mut self,
        prefs: crate::snap_shot::SnapShotPrefs,
    ) -> Vec<Effect> {
        if self.prefs.snap_shots == prefs {
            return Vec::new();
        }
        self.prefs.set_snap_shots(prefs);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// How much of a thread a screen reader is told.
    pub(crate) fn announcements(&self) -> AnnouncementLevel {
        self.prefs.announcements
    }

    /// Remember the choice; the effect saves the file.
    pub(crate) fn remember_announcements(&mut self, level: AnnouncementLevel) -> Vec<Effect> {
        self.prefs.set_announcements(level);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.draft_sync.offline();
            self.setup_loading = false;
        }
    }

    /// Whether a dictation engine is configured: the control is hidden when not.
    pub(crate) fn set_dictation_available(&mut self, available: bool) {
        self.dictation.set_available(available);
    }

    /// The mic should open Settings › Dictation rather than start a session.
    pub(crate) fn dictation_needs_model(&self) -> bool {
        self.dictation.needs_model()
    }

    /// Where the dictation engine's speech model stands.
    pub(crate) fn set_dictation_model(
        &mut self,
        model: crate::dictation_model::DictationModelView,
    ) {
        self.dictation.set_model(model);
    }

    /// Where dictation sessions read the time from.
    pub(crate) fn set_clock(&mut self, clock: Clock) {
        self.clock = clock;
    }

    pub(crate) const fn set_utc_offset(&mut self, seconds: i32) {
        self.utc_offset_secs = seconds;
    }

    /// Remember when a session started, if `effects` started one.
    fn note_dictation_started(&mut self, effects: &[Effect]) {
        if effects
            .iter()
            .any(|e| matches!(e, Effect::StartDictation { .. }))
        {
            self.dictation_started_ms = Some(self.clock.now_ms());
        }
    }

    /// The record of the session that just ended with `outcome`.
    fn session_record(&mut self, outcome: DictationOutcome, words: u32) -> DictationRecord {
        let now = self.clock.now_ms();
        let at_ms = self.dictation_started_ms.take().unwrap_or(now);
        DictationRecord {
            at_ms,
            field: FIELD_CHAT_COMPOSER.to_owned(),
            duration_ms: u64::try_from(now.saturating_sub(at_ms)).unwrap_or(0),
            words,
            outcome,
            sent: None,
            edited_before_send: None,
        }
    }

    /// `effects` cancelled a session: record it as cancelled.
    fn note_dictation_cancelled(&mut self, effects: &mut Vec<Effect>) {
        if !effects.is_empty() {
            let record = self.session_record(DictationOutcome::Cancelled, 0);
            effects.push(Effect::RecordDictation { record });
        }
    }

    /// Settle the held insert, if any, with what is known now (see [`ComposerScreen`]).
    fn settle_pending(&mut self, sent: Option<bool>) -> Option<Effect> {
        let pending = self.pending_insert.take()?;
        let edited = self.draft.trim() != pending.draft_after.trim();
        Some(Effect::RecordDictation {
            record: DictationRecord {
                sent,
                edited_before_send: Some(edited),
                ..pending.record
            },
        })
    }

    /// Whether `token` is the send this composer is waiting on.
    pub(crate) fn owns(&self, token: u64) -> bool {
        self.sending == Some(token)
    }

    /// What the drivers offer; empty until the setup has loaded.
    /// The checkouts the chat works in, or will, the working directory first.
    pub(crate) fn targets(&self) -> &[CheckoutId] {
        &self.targets
    }

    /// The driver a new thread opened by hand starts on.
    pub(crate) fn new_thread_driver(&self) -> String {
        self.default_driver()
    }

    /// The setup was read, or reading it failed: what a prompt link is matched against is known.
    pub(crate) const fn setup_settled(&self) -> bool {
        self.setup_loaded || self.setup_error.is_some()
    }

    pub(crate) fn capabilities(&self) -> &[DriverCapabilities] {
        &self.capabilities
    }

    /// The driver a new chat starts on: the one picked last, else Claude.
    pub(crate) fn default_driver(&self) -> String {
        self.prefs
            .new_thread_default
            .as_ref()
            .map(|d| d.driver.clone())
            .or_else(|| self.prefs.last_driver.clone())
            .unwrap_or_else(|| DEFAULT_DRIVER.to_owned())
    }

    /// The capabilities of the composer's driver. A chat not started yet falls back to Claude, then
    /// the first driver, when its driver is not registered; an existing chat never does (its
    /// driver is its own, see [`Self::read_only`]).
    fn caps(&self) -> Option<&DriverCapabilities> {
        let found = self.capabilities.iter().find(|c| c.id == self.driver);
        if self.chat_id.is_some() {
            found
        } else {
            found
                .or_else(|| self.capabilities.iter().find(|c| c.id == DEFAULT_DRIVER))
                .or_else(|| self.capabilities.first())
        }
    }

    /// Why the composer's driver cannot run now (it is switched off here, or its CLI is missing or
    /// logged out), with the fix.
    fn driver_warning(&self) -> Option<String> {
        let id = self.caps().map_or(self.driver.as_str(), |c| c.id.as_str());
        self.driver_block(id)
    }

    /// Why this thread cannot run on the agent `id`.
    fn driver_block(&self, id: &str) -> Option<String> {
        agents::blocked_reason(
            &self.agents,
            &self.agents_off,
            &self.thread_repositories(),
            &self.capabilities,
            id,
        )
    }

    /// The agents that are switched off where this thread works.
    fn is_off(&self, id: &str) -> bool {
        self.agents_off
            .of(&self.thread_repositories(), id)
            .is_some()
    }

    /// The button under the reason that the thread's agent is switched off: it opens the model
    /// picker, whose pick hands the thread over.
    fn off_action(&self) -> Option<String> {
        let id = self.caps().map_or(self.driver.as_str(), |c| c.id.as_str());
        self.is_off(id).then(|| {
            if self.chat_id.is_some() {
                "Continue with another agent"
            } else {
                "Choose another agent"
            }
            .to_owned()
        })
    }

    /// The chat's driver is not registered in this daemon (a still-deferred one such as cursor,
    /// imported from v1): the chat can be read but no turn can be sent on it.
    fn read_only(&self) -> bool {
        self.chat_id.is_some()
            && self.setup_loaded
            && !self.capabilities.iter().any(|c| c.id == self.driver)
    }

    fn read_only_reason(&self) -> String {
        let mut name = self.driver.chars();
        let name = name
            .next()
            .map(|first| first.to_uppercase().chain(name).collect::<String>())
            .unwrap_or_default();
        format!("{name} threads are read-only in this version")
    }

    fn max_targets(&self) -> usize {
        self.caps().map_or(1, |c| (c.max_targets as usize).max(1))
    }

    fn apply_prefs(&mut self) {
        let prefs = self.prefs.driver(&self.driver).cloned();
        let prefs = prefs.unwrap_or_else(|| DriverPrefs::new(&self.driver));
        // A default agent applies again from here (`resolve_default_targets`).
        self.agent_from = None;
        (self.model, self.effort) = if self.chat_id.is_none() {
            self.device_model(&self.driver)
        } else {
            (prefs.model, prefs.effort)
        };
        self.access = prefs.access;
        self.targets = prefs.targets;
        self.remember = prefs.remember_access;
        self.normalize();
        self.folders_of.clone_from(&self.driver);
        self.targets_default = self.chat_id.is_none().then_some(TargetDefault::Remembered);
        self.resolve_default_targets();
    }

    /// A checkout a default may pick: registered and its folder there. Before the setup has
    /// loaded nothing is known, so any is taken (the send waits for the setup anyway).
    fn usable(&self, id: CheckoutId) -> bool {
        !self.setup_loaded
            || self
                .checkouts
                .iter()
                .any(|c| c.id == id && c.missing_since.is_none())
    }

    /// A new chat's targets until the user picks some, first match wins (OT plan 01a239ed): a plan
    /// chat's own checkout, then the seeded repository's primary checkout, then the driver's
    /// remembered targets that still exist, then the primary checkout of the only active
    /// repository, then none.
    fn default_targets(&self) -> (TargetDefault, Vec<CheckoutId>) {
        if self.plan_id.is_some()
            && let Some(id) = self.plan_checkout.filter(|id| self.usable(*id))
        {
            return (TargetDefault::Plan, vec![id]);
        }
        if let Some(repository) = self.seeded_repository
            && let Some(primary) = self.usable_primary(repository)
        {
            return (TargetDefault::Repository, vec![primary]);
        }
        let mut remembered: Vec<CheckoutId> = self
            .prefs
            .driver(self.folders_driver())
            .map(|p| p.targets.clone())
            .unwrap_or_default();
        remembered.retain(|id| self.usable(*id));
        remembered.dedup();
        remembered.truncate(self.max_targets());
        if !remembered.is_empty() {
            return (TargetDefault::Remembered, remembered);
        }
        let mut active = self.repositories.iter().filter(|r| r.archived_at.is_none());
        if let (Some(only), None) = (active.next(), active.next())
            && let Some(primary) = self.usable_primary(only.id)
        {
            return (TargetDefault::OnlyRepository, vec![primary]);
        }
        (TargetDefault::None, Vec::new())
    }

    /// A repository's primary checkout, if it is registered and its folder is there.
    fn usable_primary(&self, repository: RepositoryId) -> Option<CheckoutId> {
        self.checkouts
            .iter()
            .find(|c| {
                c.repository_id == repository
                    && c.kind == CheckoutKind::Primary
                    && c.missing_since.is_none()
            })
            .map(|c| c.id)
    }

    /// Put the default targets in place while a new chat's are still the default.
    fn resolve_default_targets(&mut self) {
        if self.chat_id.is_some() || self.targets_default.is_none() {
            return;
        }
        let (from, targets) = self.default_targets();
        self.targets = targets;
        self.targets_default = Some(from);
        self.sync_worktree();
        self.sync_agent();
        self.sync_access();
    }

    /// The repositories a new thread works in.
    fn thread_repositories(&self) -> Vec<RepositoryId> {
        if !self.worktree_repositories.is_empty() {
            return self.worktree_repositories.clone();
        }
        self.targets
            .iter()
            .filter_map(|id| self.checkouts.iter().find(|c| c.id == *id))
            .map(|c| c.repository_id)
            .collect()
    }

    /// Set a new thread's mode where a default permission mode applies (plan 01a29438): what the
    /// user picked for it, else the default, never above what the agent offers. Without a
    /// default, the remembered mode stands; an existing thread keeps its own.
    fn sync_access(&mut self) {
        let was_default = self.access_from.take().is_some() | self.access_unmet.take().is_some();
        if self.chat_id.is_some() {
            return;
        }
        let Some(caps) = self.caps() else {
            return;
        };
        let remembered = self
            .prefs
            .driver(&caps.id)
            .map_or(ChatAccess::Supervised, |p| p.access);
        let picked = self.new_access.get(&self.new_slot()).copied();
        let (wanted, from) = match self.access_defaults.resolve(&self.thread_repositories()) {
            Some((default, source)) => {
                picked.map_or((default, Some(source)), |picked| (picked, None))
            }
            None if was_default => (picked.unwrap_or(remembered), None),
            None => return,
        };
        match caps.access_for(wanted) {
            Some(access) => {
                self.access = access;
                self.access_from = from;
            }
            None => self.access_unmet = Some(wanted),
        }
    }

    /// Where the mode came from, or why one must be picked.
    fn access_note(&self) -> Option<String> {
        if let Some(wanted) = self.access_unmet {
            let agent = self.caps().map_or("This agent", |c| c.name.as_str());
            return Some(format!(
                "{agent} does not offer {} or anything below it: pick an access level",
                access_text(wanted).0
            ));
        }
        self.access_from.map(|source| {
            match source {
                AccessDefaultSource::Repository if self.thread_repositories().len() > 1 => {
                    "Lowest default of these repositories"
                }
                AccessDefaultSource::Repository => "Default for this repository",
                AccessDefaultSource::Project if self.thread_repositories().len() > 1 => {
                    "Lowest default of these repositories"
                }
                AccessDefaultSource::Project => "Default for this repository's project",
                AccessDefaultSource::Global => "Default for all repositories",
            }
            .to_owned()
        })
    }

    fn apply_chat(&mut self, chat: &Chat) {
        self.driver.clone_from(&chat.driver);
        let remember = self
            .prefs
            .driver(&chat.driver)
            .is_some_and(|p| p.remember_access);
        self.model.clone_from(&chat.model);
        self.effort.clone_from(&chat.effort);
        self.access = if is_elevated(chat.access) && !remember {
            ChatAccess::Supervised
        } else {
            chat.access
        };
        self.browser = chat.browser;
        self.devices = chat.devices;
        self.browser_profile = chat.browser_profile_id;
        self.browser_profile_saved = chat.browser_profile_id;
        self.targets.clone_from(&chat.targets);
        self.targets_default = None;
        self.remember = remember;
        self.origin = Some(chat.clone());
        self.access_pick = None;
        self.normalize();
    }

    /// Move an existing thread's pickers to another agent. The model and effort fall back to the
    /// new agent's defaults when it lacks them; access is the most it offers that does not exceed
    /// the thread's, or must be picked when it offers nothing at or below.
    fn switch_agent(&mut self, id: &str) {
        let Some(origin) = self.origin.clone() else {
            return;
        };
        if id == origin.driver {
            self.apply_chat(&origin);
            return;
        }
        let limit = if is_elevated(origin.access) && !self.remember {
            ChatAccess::Supervised
        } else {
            origin.access
        };
        self.driver = id.to_owned();
        self.model = None;
        self.effort = origin.effort.clone();
        self.normalize();
        let Some(caps) = self.caps().cloned() else {
            return;
        };
        match caps.most_access_within(limit) {
            Some(access) => {
                self.access = access;
                self.access_pick = None;
            }
            None => {
                self.access = caps.least_access();
                let offered = caps
                    .access_modes
                    .iter()
                    .map(|mode| access_text(*mode).0)
                    .collect::<Vec<_>>()
                    .join(", ");
                self.access_pick = Some(format!(
                    "{} offers only {offered}, which allows more than this thread has now. \
                     Pick the access to switch.",
                    caps.name
                ));
            }
        }
    }

    /// What switching this thread to the picked agent does, when it is not the one it is on.
    fn switch_notice(&self) -> Option<String> {
        let origin = self.origin.as_ref()?;
        let caps = self.caps()?;
        if self.chat_id.is_none() || origin.driver == caps.id {
            return None;
        }
        let mut notice = format!(
            "Switching to {}: it starts a new session from this thread's history.",
            caps.name
        );
        if origin
            .effort
            .as_ref()
            .is_some_and(|e| !caps.efforts.contains(e))
        {
            notice.push_str(" Its effort levels differ, so it uses its default.");
        }
        if origin.browser && self.browser_unsupported() {
            notice.push_str(" It cannot use the browser: the browser goes off.");
        }
        if self.access != origin.access && self.access_pick.is_none() {
            notice.push_str(&format!(
                " It has no {} mode, so it runs in {}.",
                access_text(origin.access).0,
                access_text(self.access).0
            ));
        }
        let had_subagent_threads = self
            .capabilities
            .iter()
            .any(|c| c.id == origin.driver && c.native_subagents);
        if had_subagent_threads && !caps.native_subagents {
            notice.push_str(
                " Its own subagents get no threads: their work shows in this thread's timeline.",
            );
        }
        if self
            .attachments
            .iter()
            .any(|a| a.has_image() && a.mime.is_image())
            && !caps.images
        {
            notice.push_str(" It gets the attached images as files, not pictures.");
        }
        Some(notice)
    }

    /// Make every choice one the driver offers, filling in its defaults.
    fn normalize(&mut self) {
        let known: Vec<CheckoutId> = self.checkouts.iter().map(|c| c.id).collect();
        let max = self.max_targets();
        if self.setup_loaded {
            self.targets.retain(|id| known.contains(id));
        }
        self.targets.dedup();
        self.targets.truncate(max);
        let Some(caps) = self.caps().cloned() else {
            return;
        };
        self.driver = caps.id.clone();
        // A thread keeps a model the user removed from the list; a new one starts elsewhere.
        let new_thread = self.chat_id.is_none();
        if !self.model.as_ref().is_some_and(|m| {
            caps.models
                .iter()
                .any(|o| &o.id == m && !(new_thread && o.removed))
        }) {
            self.model = caps.default_model().map(|o| o.id.clone());
        }
        if !self
            .effort
            .as_ref()
            .is_some_and(|e| caps.efforts.contains(e))
        {
            self.effort = caps.preselected_effort();
        }
        if !caps.access_modes.contains(&self.access) {
            // A saved Auto on an agent without it drops to the highest mode it offers below it.
            self.access = caps
                .access_for(self.access)
                .unwrap_or_else(|| caps.least_access());
        }
    }

    fn remember_choices(&mut self) -> Vec<Effect> {
        // Default targets are not a choice: remembering them would make a plan's checkout the
        // Chats tab's last-used folder.
        // Nor is a default permission mode: it must not become the agent's remembered one.
        let access = if self.access_from.is_some() || self.access_unmet.is_some() {
            self.prefs
                .driver(&self.driver)
                .map_or(ChatAccess::Supervised, |p| p.access)
        } else {
            self.access
        };
        let mut own = self
            .prefs
            .driver(&self.driver)
            .cloned()
            .unwrap_or_else(|| DriverPrefs::new(&self.driver));
        own.access = access;
        own.remember_access = self.remember;
        // Nor is a default agent: its model and effort stay as remembered.
        if self.agent_from.is_none() {
            own.model.clone_from(&self.model);
            own.effort.clone_from(&self.effort);
        }
        self.prefs.set(own);
        if self.targets_default.is_none() {
            let driver = self.folders_driver();
            let mut folders = self
                .prefs
                .driver(driver)
                .cloned()
                .unwrap_or_else(|| DriverPrefs::new(driver));
            folders.targets.clone_from(&self.targets);
            self.prefs.set(folders);
        }
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// `/fork` made `fork`: the fork opens with `draft` (saved in `otd`), and the `typed` command
    /// leaves the thread it was written in.
    pub(crate) fn forked(&mut self, source: ChatId, typed: &str, fork: ChatId, draft: String) {
        if self.chat_id == Some(source) {
            if self.draft == typed {
                self.draft.clear();
                self.caret = None;
            }
        } else if self.drafts.get(&source).is_some_and(|held| held == typed) {
            self.drafts.remove(&source);
            self.draft_sync
                .sent(ComposerDraftTarget::Chat { chat_id: source });
        }
        if !draft.is_empty() {
            self.draft_sync
                .start(ComposerDraftTarget::Chat { chat_id: fork }, &draft);
            self.drafts.insert(fork, draft);
        }
    }

    fn store_draft(&mut self) {
        let attachments = std::mem::take(&mut self.attachments);
        match self.chat_id {
            Some(id) if attachments.is_empty() => {
                self.stored_attachments.remove(&id);
            }
            Some(id) => {
                self.stored_attachments.insert(id, attachments);
            }
            None if attachments.is_empty() => {
                self.new_attachments.remove(&self.new_slot());
            }
            None => {
                self.new_attachments.insert(self.new_slot(), attachments);
            }
        }
        match self.chat_id {
            Some(id) => {
                if self.draft.is_empty() {
                    self.drafts.remove(&id);
                } else {
                    self.drafts.insert(id, self.draft.clone());
                }
            }
            None => {
                if self.draft.is_empty() {
                    self.new_drafts.remove(&self.new_slot());
                } else {
                    self.new_drafts.insert(self.new_slot(), self.draft.clone());
                }
            }
        }
    }

    /// Set what the next turn is about: the plan and task on screen when the plan chat dock sends,
    /// none from the Chats tab. The app sets it before every send.
    pub(crate) const fn set_subject(&mut self, subject: Option<ChatSubject>) {
        self.subject = subject;
    }

    /// Set the plan's own checkout: a dock's new chat starts in it until the user picks targets.
    pub(crate) fn set_plan_checkout(&mut self, checkout: Option<CheckoutId>) {
        if self.plan_checkout != checkout {
            self.plan_checkout = checkout;
            self.resolve_default_targets();
        }
    }

    /// Seed the repository a new thread starts in (its primary checkout) until the user picks
    /// targets. A default, not a choice: it is never remembered. `None` clears it.
    pub(crate) fn seed_repository(&mut self, repository: Option<RepositoryId>) {
        if self.seeded_repository != repository {
            self.seeded_repository = repository;
            // "New thread" on a repository's page is about that repository, not the one a
            // worktree was picked of before.
            if let Some(repository) = repository
                && self.targets_default.is_some()
                && self
                    .worktree_pick()
                    .is_some_and(|pick| !pick.is_empty() && !pick.contains(&repository))
            {
                self.set_worktree_pick(None);
            }
            self.resolve_default_targets();
        }
    }

    /// Whether a new thread can start in `repository`: its primary checkout is there. Anything can
    /// until the setup has loaded.
    pub(crate) fn can_start_in(&self, repository: RepositoryId) -> bool {
        !self.setup_loaded || self.usable_primary(repository).is_some()
    }

    /// Open the new thread being written with `/slug ` in `repository`, also when another one was
    /// picked for it. What is typed already follows the command; a lone `/command` gives way to
    /// it. Nothing is sent.
    pub(crate) fn start_with_command(
        &mut self,
        slug: &str,
        repository: RepositoryId,
    ) -> Vec<Effect> {
        if self.chat_id.is_some() {
            return Vec::new();
        }
        if self.start_repository() != Some(repository) {
            // Choosing the checkout still holds; a worktree of another repository does not.
            if self.worktree_pick().is_some_and(|pick| !pick.is_empty()) {
                self.set_worktree_pick(None);
            }
            self.targets_default = Some(TargetDefault::None);
        }
        self.seeded_repository = Some(repository);
        self.resolve_default_targets();
        let command = format!("/{slug} ");
        let typed = self.draft.trim_start();
        let draft = if typed.is_empty() || slash_commands::whole_draft_word(typed).is_some() {
            command.clone()
        } else if typed.starts_with(&command) {
            typed.to_owned()
        } else {
            format!("{command}{typed}")
        };
        let caret = utf16_len(&command);
        let mut effects = self.update(Event::DraftChanged(draft));
        effects.extend(self.update(Event::CaretMoved(caret)));
        effects
    }

    /// The thread works in a folder of its own, a triage's, so it takes no targets.
    fn own_folder(&self) -> bool {
        self.chat_id.is_some()
            && self
                .origin
                .as_ref()
                .is_some_and(|chat| chat.own_folder().is_some())
    }

    /// The targets a send uses.
    fn send_targets(&self) -> Vec<CheckoutId> {
        self.targets.clone()
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        let mut effects = self.apply(event);
        self.sync_worktree();
        self.sync_agent();
        self.sync_access();
        effects.extend(self.sync_slash());
        effects.extend(self.sync_skill_text());
        effects.extend(self.sync_mention());
        effects.extend(self.sync_pulls());
        self.sync_suggestion();
        self.sync_limits_card();
        effects
    }

    /// The checkouts the `@` menu searches, the working directory first: an existing chat's
    /// targets, a new chat's picked targets (or its plan's checkout), a new-worktree chat's
    /// repository primary checkout. Empty means no menu.
    fn mention_checkouts(&self) -> Vec<CheckoutId> {
        if self.chat_id.is_none()
            && let Some(repository) = self.worktree_repositories.first().copied()
        {
            return self
                .checkouts
                .iter()
                .find(|c| c.repository_id == repository && c.kind == CheckoutKind::Primary)
                .map(|c| c.id)
                .into_iter()
                .collect();
        }
        self.send_targets()
            .into_iter()
            .filter(|id| self.checkouts.iter().any(|c| c.id == *id))
            .collect()
    }

    /// The `/word` at the caret, when a `/` menu is wanted.
    fn wanted_slash(&self) -> Option<SlashToken> {
        if !self.online || self.read_only() {
            return None;
        }
        slash_commands::detect(&self.draft, self.caret.unwrap_or(u32::MAX))
    }

    /// The checkouts and driver whose skills the `/` menu offers.
    fn skills_key(&self) -> (Vec<CheckoutId>, String) {
        (self.mention_checkouts(), self.driver.clone())
    }

    /// What the `/` menu can offer for the draft: the session commands while the draft is only the
    /// `/word` on a chat that has started, then the skills loaded for the chat's checkouts.
    fn slash_candidates(&self) -> Vec<SlashEntry> {
        let mut candidates = Vec::new();
        if self.chat_id.is_some() && slash_commands::whole_draft_word(&self.draft).is_some() {
            candidates.extend(SessionCommand::ALL.into_iter().map(SlashEntry::session));
            // A side chat forks this thread, so it needs one that has started.
            candidates.extend(crate::side_chat::NAMES.into_iter().map(SlashEntry::side));
        }
        // A new thread can start with a goal.
        if slash_commands::whole_draft_word(&self.draft).is_some() {
            candidates.push(SlashEntry::goal());
        }
        candidates.push(SlashEntry::secret());
        candidates.push(SlashEntry::usage_limits());
        if let Some(SkillsState::Loaded(skills)) = self.skills.get(&self.skills_key()) {
            candidates.extend(skills.iter().map(SlashEntry::skill));
        }
        candidates.extend(self.agent_command_candidates());
        candidates.extend(self.slash_actions.iter().cloned());
        candidates
    }

    /// The agent's own commands, offered only where the CLI would run one: at the start of the
    /// message. One the app has itself (`/clear`, `/compact`) or lists as a skill is left out.
    fn agent_command_candidates(&self) -> Vec<SlashEntry> {
        let leading = &self.draft[..self.draft.len() - self.draft.trim_start().len()];
        let first = self
            .wanted_slash()
            .is_some_and(|token| token.anchor == utf16_len(leading));
        let key = self.skills_key();
        let Some(commands) = self.agent_commands.get(&key).filter(|_| first) else {
            return Vec::new();
        };
        let mut taken: HashSet<String> = SessionCommand::ALL
            .iter()
            .map(|command| command.slash_name().to_owned())
            // The app's `/goal`, `/side`, `/btw`, `/secret` and `/usage-limits` work on every agent, so
            // they take the name over.
            .chain(["goal", secret_sheet::NAME, limits_card::NAME].map(str::to_owned))
            .chain(crate::side_chat::NAMES.map(str::to_owned))
            .collect();
        if let Some(SkillsState::Loaded(skills)) = self.skills.get(&key) {
            taken.extend(skills.iter().map(|skill| skill.slug.to_lowercase()));
        }
        commands
            .iter()
            .filter(|command| !taken.contains(&command.name.to_lowercase()))
            .map(SlashEntry::agent)
            .collect()
    }

    /// The project actions of `repository` the `/` menu offers, in their order: the app sets them
    /// from the thread's repository. An open menu ranks them in at once.
    pub fn set_slash_actions(
        &mut self,
        repository: Option<RepositoryId>,
        actions: Vec<SlashEntry>,
    ) -> Vec<Effect> {
        if self.slash_actions == actions && self.slash_actions_repository == repository {
            return Vec::new();
        }
        self.slash_actions = actions;
        self.slash_actions_repository = repository;
        self.sync_slash()
    }

    /// The heading of the `/` menu's actions: "Actions · owner/repo", or "Actions".
    fn slash_actions_heading(&self) -> String {
        self.slash_actions_repository
            .and_then(|id| self.repositories.iter().find(|r| r.id == id))
            .map_or_else(|| "Actions".to_owned(), |r| format!("Actions · {}", r.name))
    }

    /// The project action the `/` menu's entry at `index` runs (the highlighted one for `None`),
    /// if that entry is one: the app runs it, then [`Self::take_slash_word`].
    #[must_use]
    pub fn slash_action(&self, index: Option<usize>) -> Option<ProjectActionId> {
        let open = self.slash.get()?;
        open.entries()
            .get(index.unwrap_or_else(|| open.highlighted()))?
            .action
    }

    /// Take the caret's `/word` out of the draft and close the menu, keeping the rest of the
    /// message: what picking an action leaves.
    pub fn take_slash_word(&mut self) -> Vec<Effect> {
        let Some(token) = self.wanted_slash() else {
            return Vec::new();
        };
        let (draft, caret) = slash_commands::remove(&self.draft, &token);
        self.slash.take();
        let mut effects = self.update(Event::DraftChanged(draft));
        effects.extend(self.update(Event::CaretMoved(caret)));
        effects
    }

    /// Bring the `/` menu in line with the draft, caret and skills: drop it when the caret is in
    /// no `/word`, rank its entries again when they would change, and ask for the skills when
    /// they are not known (once the setup has loaded; the session commands need nothing).
    fn sync_slash(&mut self) -> Vec<Effect> {
        let Some(token) = self.wanted_slash().filter(|_| !self.cycling()) else {
            if self.slash.clear().is_some() {
                self.skills.retain(|_, state| *state != SkillsState::Failed);
            }
            // However the menu closed (a pick takes it without clearing), the next one reads again.
            self.agent_commands_asked.clear();
            return Vec::new();
        };
        if !self.slash.allows(token.anchor) {
            self.slash.take();
            return Vec::new();
        }
        let key = self.skills_key();
        let mut effects = Vec::new();
        // The checkouts are known once the setup is: asking before would ask twice.
        if self.setup_loaded && !self.skills.contains_key(&key) {
            self.skills.insert(key.clone(), SkillsState::Loading);
            effects.push(Effect::LoadSlashSkills {
                checkout_ids: key.0.clone(),
                driver: key.1.clone(),
            });
        }
        if self.setup_loaded && self.agent_commands_asked.insert(key.clone()) {
            effects.push(Effect::LoadAgentCommands {
                checkout_ids: key.0,
                driver: key.1,
            });
        }
        let entries = slash_commands::rank(&token.query, self.slash_candidates());
        match self.slash.get_mut() {
            Some(open) if open.anchor() == token.anchor && open.extra == token.query => {
                // Same word: keep the highlight unless the entries changed (the skills arrived).
                if open.entries() != entries.as_slice() {
                    open.set_entries(entries);
                }
            }
            _ => {
                let mut popover = Popover::new(token.anchor, token.query);
                popover.set_entries(entries);
                self.slash.open(popover);
            }
        }
        effects
    }

    /// The session command the `/` menu's entry at `index` runs (the highlighted one for `None`),
    /// if that entry is one: the app runs it on the conversation instead of picking it here.
    #[must_use]
    pub fn slash_session_command(&self, index: Option<usize>) -> Option<SessionCommand> {
        let open = self.slash.get()?;
        open.entries()
            .get(index.unwrap_or_else(|| open.highlighted()))?
            .command
    }

    /// The open `/` menu offers `command`.
    #[must_use]
    pub fn slash_offers(&self, command: SessionCommand) -> bool {
        self.slash
            .get()
            .is_some_and(|open| open.entries().iter().any(|e| e.command == Some(command)))
    }

    /// The `/` menu's highlighted entry is the app's `/goal`.
    #[must_use]
    pub(crate) fn slash_highlights_goal(&self) -> bool {
        self.slash.get().is_some_and(|open| {
            open.entries()
                .get(open.highlighted())
                .is_some_and(|e| e.slug == "goal" && e.section == SlashSection::Commands)
        })
    }

    /// Write the `/` menu's entry at `index` (a skill) in place of the `/word`, and close the menu.
    fn pick_slash(&mut self, index: usize) -> Vec<Effect> {
        let Some(token) = self.wanted_slash() else {
            return Vec::new();
        };
        let Some(entry) = self.slash.get().and_then(|open| open.entries().get(index)) else {
            return Vec::new();
        };
        if entry.command.is_some() || entry.action.is_some() {
            return Vec::new();
        }
        if entry.section == SlashSection::Commands && entry.slug == secret_sheet::NAME {
            let (draft, caret) = slash_commands::remove(&self.draft, &token);
            self.slash.take();
            self.error = None;
            self.set_draft_from_app(draft, caret);
            self.open_secret_sheet(String::new(), false);
            return Vec::new();
        }
        if entry.section == SlashSection::Commands && entry.slug == limits_card::NAME {
            let (draft, caret) = slash_commands::remove(&self.draft, &token);
            self.slash.take();
            self.error = None;
            self.set_draft_from_app(draft, caret);
            return self.open_limits_card();
        }
        let (draft, caret) = slash_commands::insert(&self.draft, &token, &entry.slug);
        self.draft = draft;
        self.caret = Some(caret);
        self.error = None;
        self.slash.take();
        Vec::new()
    }

    fn apply(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::CaretMoved(caret) => {
                self.caret = Some(caret);
                Vec::new()
            }
            Event::TextPasted {
                text,
                selection_start,
                selection_end,
            } => self.attach_pasted_text(text, (selection_start, selection_end)),
            Event::PasteUndone => self.undo_pasted_text(),
            Event::PastedKeys(input) => self.keys_input(input),
            Event::KeysSecured { locals, result } => {
                self.keys_secured(&locals, result);
                Vec::new()
            }
            Event::TakesSecrets(takes) => {
                self.keys.set_daemon(takes);
                Vec::new()
            }
            Event::NewWorktreeChanged(repository) => {
                if self.chat_id.is_none() && self.online {
                    self.set_worktree_pick(Some(repository.into_iter().collect()));
                }
                Vec::new()
            }
            Event::WorktreeRepositoryToggled(repository) => {
                if self.chat_id.is_some() || !self.online {
                    return Vec::new();
                }
                if let Some(at) = self
                    .worktree_repositories
                    .iter()
                    .position(|r| *r == repository)
                {
                    self.worktree_repositories.remove(at);
                } else if !self.worktree_unavailable(repository) {
                    self.worktree_repositories.push(repository);
                } else {
                    return Vec::new();
                }
                self.worktree_picked();
                Vec::new()
            }
            Event::WorktreeRepositoryMadeFirst(repository) => {
                if self.chat_id.is_none()
                    && let Some(at) = self
                        .worktree_repositories
                        .iter()
                        .position(|r| *r == repository)
                {
                    let chosen = self.worktree_repositories.remove(at);
                    self.worktree_repositories.insert(0, chosen);
                    self.worktree_picked();
                }
                Vec::new()
            }
            Event::PullRequestPasted {
                url,
                selection_start,
                selection_end,
            } => self.paste_pull_request(url, (selection_start, selection_end)),
            Event::PullRequestDebounceElapsed { token } => self.pulls_debounce_elapsed(token),
            Event::PullRequestsFound {
                repository_id,
                query,
                result,
            } => {
                self.link_pulls_found(repository_id, &query, &result);
                self.pulls_found(repository_id, query, result);
                Vec::new()
            }
            Event::MentionDebounceElapsed { token } => self.mention_debounce_elapsed(token),
            Event::FilesFound { seq, result } => {
                self.files_found(seq, result);
                Vec::new()
            }
            Event::MentionThreadsLoaded(result) => {
                self.mention_threads_loaded(result);
                Vec::new()
            }
            Event::LinkedThreadsLoaded(linked) => {
                self.linked_threads_loaded(linked);
                Vec::new()
            }
            Event::FolderMentioned(path) => {
                self.mention_folder(&path);
                Vec::new()
            }
            Event::MentionKey(key) if self.slash.get().is_some_and(|o| !o.entries().is_empty()) => {
                match self.slash.key(key) {
                    PopoverAction::Accept(index) => self.pick_slash(index),
                    _ => Vec::new(),
                }
            }
            Event::SlashPicked(index) if self.skill_text_open() => self.pick_skill_text(index),
            Event::SlashPicked(index) => self.pick_slash(index),
            Event::SkillTextLoaded { request, result } => {
                self.skill_text_loaded(request, result);
                Vec::new()
            }
            Event::AgentCommandsLoaded {
                checkout_ids,
                driver,
                result,
            } => {
                // A failed read keeps the last list.
                if let Ok(commands) = result {
                    self.agent_commands.insert((checkout_ids, driver), commands);
                }
                Vec::new()
            }
            Event::SkillsLoaded {
                checkout_ids,
                driver,
                result,
            } => {
                let key = (checkout_ids, driver);
                if self.skills.get(&key) == Some(&SkillsState::Loading) {
                    let state = result.map_or(SkillsState::Failed, SkillsState::Loaded);
                    self.skills.insert(key, state);
                }
                Vec::new()
            }
            Event::MentionKey(key) if self.skill_text_open() => self.skill_text_key(key),
            Event::MentionKey(key) if self.pulls_open() => {
                self.pulls_key(key);
                Vec::new()
            }
            Event::MentionKey(key) => {
                self.mention_key(key);
                Vec::new()
            }
            Event::MentionPicked(index) => {
                if self.pulls_open() {
                    self.pick_pull_request(index);
                } else {
                    self.pick_mention(index);
                }
                Vec::new()
            }
            // Loaded once: each thread, issue or dock entry asked again, and each ask after the
            // daemon's 60 s cache probes every agent CLI (plan f7745a8b).
            Event::LoadSetup if self.setup_loaded => Vec::new(),
            Event::LoadSetup | Event::ReloadSetup => {
                if !self.online || self.setup_loading {
                    return Vec::new();
                }
                // Skills added meanwhile (a reconnect, the threads list opening) show up.
                self.skills.clear();
                self.setup_loading = true;
                vec![Effect::LoadChatSetup]
            }
            Event::SetupLoaded {
                capabilities,
                checkouts,
                repositories,
            } => {
                self.capabilities = capabilities;
                self.checkouts = checkouts;
                self.repositories = repositories;
                self.setup_loaded = true;
                self.setup_loading = false;
                self.setup_error = None;
                self.normalize();
                self.resolve_default_targets();
                self.attach_pending_drop()
            }
            Event::AccessDefaultsLoaded(defaults) => {
                self.access_defaults = defaults;
                Vec::new()
            }
            Event::AgentDefaultsLoaded(defaults) => {
                self.agent_defaults = defaults;
                Vec::new()
            }
            Event::AgentsOffLoaded(off) => {
                self.agents_off = off;
                // A default agent that is off here gives way to the device's choice.
                self.sync_agent();
                Vec::new()
            }
            Event::ThreadModesLoaded(modes) => {
                self.thread_modes = modes;
                Vec::new()
            }
            Event::SetupFailed { failure } => {
                self.setup_loading = false;
                self.setup_error = failure.display();
                Vec::new()
            }
            Event::AgentsLoaded(agents) => {
                self.agents = agents;
                Vec::new()
            }
            Event::DriverSelected(id) => {
                let offered = self.capabilities.iter().any(|c| c.id == id);
                if self.chat_id.is_some()
                    && self.sending.is_none()
                    && self.online
                    && offered
                    && !self.read_only()
                    && self.driver_block(&id).is_none()
                {
                    // An existing thread moves to another agent on its next send.
                    if self.driver != id {
                        self.switch_agent(&id);
                    }
                    return Vec::new();
                }
                if self.chat_id.is_none()
                    && self.sending.is_none()
                    && self.online
                    && offered
                    && self.driver_block(&id).is_none()
                {
                    let changed = self.driver != id;
                    self.driver.clone_from(&id);
                    self.note_agent_pick();
                    if changed {
                        self.apply_prefs();
                        self.note_agent_pick();
                        // A driver that cannot use the browser takes it off the new thread.
                        if self.browser_unsupported() {
                            self.browser = false;
                        }
                    }
                    self.prefs.set_last_driver(&id);
                    return vec![Effect::SaveChatPrefs {
                        prefs: self.prefs.clone(),
                    }];
                }
                Vec::new()
            }
            Event::Opened {
                chat_id,
                chat,
                plan_id,
            } => {
                // A transcript belongs to the chat it was spoken in.
                let mut effects = self.dictation.cancel();
                self.note_dictation_cancelled(&mut effects);
                self.pending_drop.clear();
                if self.chat_id != chat_id {
                    effects.extend(self.settle_pending(Some(false)));
                }
                self.note_draft();
                self.draft_sync.opened = true;
                self.keep_link_choice();
                self.store_draft();
                self.agent_from = None;
                self.agent_fallback = None;
                if self.chat_id != chat_id {
                    self.worktree_repositories.clear();
                }
                self.keys.left();
                self.chat_id = chat_id;
                self.plan_id = plan_id;
                // A link draft is a new thread of the Chats tab's; anything else drops the slot.
                let next_link = self.next_link.take();
                self.link = next_link.filter(|_| chat_id.is_none() && plan_id.is_none());
                self.keep_secret_sheet();
                let slot = self.new_slot();
                self.model_picker = ModelPickerState::default();
                self.stashes.close();
                self.markup = None;
                self.recall.reset();
                self.suggestion = None;
                self.error = None;
                self.sending = None;
                self.draft = match chat_id {
                    Some(id) => self.drafts.get(&id).cloned().unwrap_or_default(),
                    None => self.new_drafts.get(&slot).cloned().unwrap_or_default(),
                };
                self.attachments = match chat_id {
                    Some(id) => self.stored_attachments.remove(&id),
                    None => self.new_attachments.remove(&slot),
                }
                .unwrap_or_default();
                self.attachment_error = None;
                self.caret = None;
                match chat {
                    Some(chat) => {
                        self.apply_chat(&chat);
                        self.synced = true;
                    }
                    None => {
                        self.driver = self.default_driver();
                        self.apply_prefs();
                        self.apply_link_choice();
                        if chat_id.is_none() && self.link.is_none() {
                            self.restore_agent_pick();
                        }
                        self.synced = chat_id.is_none();
                        // Never remembered: each new thread starts without the browser or devices, on
                        // the default profile.
                        self.browser = false;
                        self.devices = false;
                        self.browser_profile = None;
                        self.browser_profile_saved = None;
                        // A default may have been set since the last new thread.
                        if chat_id.is_none() && self.setup_loaded && self.online {
                            effects.push(Effect::LoadNewThreadDefaults);
                        }
                    }
                }
                effects
            }
            Event::ChatLoaded(chat) => {
                if Some(chat.id) == self.chat_id && !self.synced {
                    self.apply_chat(&chat);
                    self.synced = true;
                } else if Some(chat.id) == self.chat_id {
                    if chat.driver == self.driver {
                        self.origin = Some(chat.clone());
                    }
                    self.browser = chat.browser;
                    self.devices = chat.devices;
                    self.browser_profile = chat.browser_profile_id;
                    self.browser_profile_saved = chat.browser_profile_id;
                }
                self.attach_pending_drop()
            }
            Event::FilesDropped { files } => {
                self.pending_drop = files;
                self.attach_pending_drop()
            }
            Event::DraftChanged(text) => {
                if let Some(taken) = secret_sheet::take_typed(&text, &self.draft) {
                    self.secret_taken(taken);
                    return Vec::new();
                }
                // The caret stays where the edit left it until `CaretMoved` says: a reset to the
                // end would make the `@` word under it look gone for a moment (Esc would forget).
                self.caret = self.caret.map(|c| edited_caret(&self.draft, &text, c));
                self.recall.edited(&text);
                self.draft = text;
                self.error = None;
                Vec::new()
            }
            Event::ModelSelected(id) => {
                let driver = self
                    .caps()
                    .filter(|c| c.models.iter().any(|m| m.id == id))
                    .map(|c| c.id.clone());
                if let Some(driver) = driver
                    && self.online
                {
                    self.prefs.note_recent_model(&driver, &id);
                    self.model = Some(id);
                    self.agent_from = None;
                    self.note_agent_pick();
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::ModelPickerOpened => {
                self.model_picker = ModelPickerState {
                    open: true,
                    ..ModelPickerState::default()
                };
                Vec::new()
            }
            Event::ModelPickerClosed => {
                self.model_picker = ModelPickerState::default();
                Vec::new()
            }
            Event::ModelPickerQueryChanged(query) => {
                self.model_picker.query = query;
                Vec::new()
            }
            Event::ModelPickerAgentBrowsed(driver) => {
                if self.capabilities.iter().any(|c| c.id == driver) {
                    self.model_picker.browsing = Some(driver);
                    // Its models, not the last search's.
                    self.model_picker.query.clear();
                }
                Vec::new()
            }
            Event::ModelPicked { driver, model } => {
                let mut effects = Vec::new();
                if self.caps().map(|c| c.id.as_str()) != Some(driver.as_str()) {
                    effects = self.update(Event::DriverSelected(driver.clone()));
                    if self.caps().map(|c| c.id.as_str()) != Some(driver.as_str()) {
                        return effects;
                    }
                }
                self.model_picker.browsing = Some(driver);
                let picked = self.update(Event::ModelSelected(model));
                if picked.is_empty() { effects } else { picked }
            }
            Event::EffortStepped(by) => {
                let Some(caps) = self.caps() else {
                    return Vec::new();
                };
                let from = self
                    .effort
                    .as_ref()
                    .and_then(|e| caps.efforts.iter().position(|o| o == e));
                match model_picker::stepped(from, by, caps.efforts.len())
                    .and_then(|at| caps.efforts.get(at))
                {
                    Some(effort) if Some(effort) != self.effort.as_ref() => {
                        let effort = effort.clone();
                        self.update(Event::EffortSelected(effort))
                    }
                    _ => Vec::new(),
                }
            }
            Event::UseForNewThreadsChanged(on) => {
                if !self.online || self.read_only() {
                    return Vec::new();
                }
                let Some(driver) = self.caps().map(|c| c.id.clone()) else {
                    return Vec::new();
                };
                self.prefs.set_new_thread_default(on.then(|| ModelChoice {
                    driver,
                    model: self.model.clone(),
                    effort: self.effort.clone(),
                }));
                vec![Effect::SaveChatPrefs {
                    prefs: self.prefs.clone(),
                }]
            }
            Event::EffortSelected(effort) => {
                let offered = self.caps().is_some_and(|c| c.efforts.contains(&effort));
                if offered && self.online {
                    self.effort = Some(effort);
                    self.agent_from = None;
                    self.note_agent_pick();
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::AccessSelected(access) => {
                let offered = self
                    .caps()
                    .is_some_and(|c| c.access_modes.contains(&access));
                if offered && self.online {
                    self.access = access;
                    if self.chat_id.is_none() {
                        self.new_access.insert(self.new_slot(), access);
                        self.access_from = None;
                        self.access_unmet = None;
                    }
                    self.access_pick = None;
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::BrowserToggled(enabled) => {
                if !self.online || self.browser == enabled {
                    return Vec::new();
                }
                // Turning it off is always possible; turning it on needs an installed browser and a
                // driver that can take the browser's MCP server.
                if enabled && (self.browser_missing() || self.browser_unsupported()) {
                    return Vec::new();
                }
                self.browser = enabled;
                match self.chat_id {
                    Some(chat_id) => vec![Effect::SetChatBrowser {
                        chat_id,
                        browser: enabled,
                    }],
                    None => Vec::new(),
                }
            }
            Event::DevicesToggled(enabled) => {
                if !self.online || self.devices == enabled {
                    return Vec::new();
                }
                self.devices = enabled;
                match self.chat_id {
                    Some(chat_id) => vec![Effect::SetChatDevices {
                        chat_id,
                        devices: enabled,
                    }],
                    None => Vec::new(),
                }
            }
            Event::DevicesSaved(chat) => {
                if Some(chat.id) == self.chat_id {
                    self.devices = chat.devices;
                }
                Vec::new()
            }
            Event::DevicesSaveFailed { chat_id, failure } => {
                if Some(chat_id) == self.chat_id {
                    // The daemon kept the old setting.
                    self.devices = !self.devices;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::BrowserStatusLoaded(status) => {
                self.browser_status = Some(status);
                Vec::new()
            }
            Event::BrowserProfilesLoaded(profiles) => {
                self.browser_profiles = profiles;
                Vec::new()
            }
            Event::BrowserProfileSelected(profile) => {
                if !self.online || self.read_only() {
                    return Vec::new();
                }
                // Picking the default profile follows the default, should it change later.
                let profile = profile.filter(|id| {
                    self.browser_profiles
                        .iter()
                        .any(|p| p.id == *id && !p.is_default)
                });
                if profile == self.browser_profile {
                    return Vec::new();
                }
                self.browser_profile = profile;
                match self.chat_id {
                    Some(chat_id) => vec![Effect::SetChatBrowserProfile { chat_id, profile }],
                    None => Vec::new(),
                }
            }
            Event::BrowserProfileSaved(chat) => {
                if Some(chat.id) == self.chat_id {
                    self.browser_profile = chat.browser_profile_id;
                    self.browser_profile_saved = chat.browser_profile_id;
                }
                Vec::new()
            }
            Event::BrowserProfileSaveFailed { chat_id, failure } => {
                if Some(chat_id) == self.chat_id {
                    // The daemon kept the old pick.
                    self.browser_profile = self.browser_profile_saved;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::BrowserSaved(chat) => {
                if Some(chat.id) == self.chat_id {
                    self.browser = chat.browser;
                }
                Vec::new()
            }
            Event::BrowserSaveFailed { chat_id, failure } => {
                if Some(chat_id) == self.chat_id {
                    // The daemon kept the old setting: read it again from the chat on screen.
                    self.browser = !self.browser;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::TargetToggled(id) => {
                if !self.online || self.own_folder() || !self.checkouts.iter().any(|c| c.id == id) {
                    return Vec::new();
                }
                // A folder goes back to its group, which stays as it was.
                if self.targets.contains(&id)
                    && let Some(checkout) = self.checkouts.iter().find(|c| c.id == id)
                {
                    let key = self.group_of(checkout);
                    let open = self.group_default_open(key);
                    self.group_open.insert(key, open);
                }
                let max = self.max_targets();
                if !picker::toggle_ordered(&mut self.targets, id, max) {
                    return Vec::new();
                }
                self.targets_default = None;
                self.remember_choices()
            }
            Event::TargetMadeFirst(id) => match self.targets.iter().position(|t| *t == id) {
                Some(at) if at > 0 && self.online => {
                    let target = self.targets.remove(at);
                    self.targets.insert(0, target);
                    self.targets_default = None;
                    self.remember_choices()
                }
                _ => Vec::new(),
            },
            Event::TargetFilterChanged(text) => {
                self.target_picker.set_query(text);
                Vec::new()
            }
            Event::TargetGroupToggled(key) => {
                let open = self.group_default_open(key);
                self.group_open.insert(key, !open);
                Vec::new()
            }
            Event::RememberChanged(remember) => {
                if self.online && self.remember != remember {
                    self.remember = remember;
                    return self.remember_choices();
                }
                Vec::new()
            }
            Event::LiveMarkdownChanged(live) => {
                if self.prefs.plain_composer == !live {
                    return Vec::new();
                }
                self.prefs.plain_composer = !live;
                vec![Effect::SaveChatPrefs {
                    prefs: self.prefs.clone(),
                }]
            }
            Event::FollowUpsChanged(steer) => {
                if self.prefs.steer_follow_ups == steer {
                    return Vec::new();
                }
                self.prefs.steer_follow_ups = steer;
                vec![Effect::SaveChatPrefs {
                    prefs: self.prefs.clone(),
                }]
            }
            Event::SuggestPromptsChanged(suggest) => {
                if self.prefs.suggest_prompts == suggest {
                    return Vec::new();
                }
                self.prefs.suggest_prompts = suggest;
                vec![Effect::SaveChatPrefs {
                    prefs: self.prefs.clone(),
                }]
            }
            Event::Suggested { turn_id, text } => {
                self.suggested(turn_id, text);
                Vec::new()
            }
            Event::SuggestionAccepted => {
                self.suggestion_accepted();
                Vec::new()
            }
            Event::SuggestionDismissed => {
                self.suggestion = None;
                Vec::new()
            }
            Event::SendTapped => {
                if self.blocker().is_some() || self.run_secret_command() {
                    return Vec::new();
                }
                if let Some(effects) = self.run_limits_command() {
                    return effects;
                }
                self.token += 1;
                self.sending = Some(self.token);
                self.error = None;
                let mut effects: Vec<Effect> =
                    self.settle_pending(Some(true)).into_iter().collect();
                self.composed = self.composed_for_send();
                // `/goal <criteria>` sends the criteria, as the thread's goal.
                let mut prompt = self.send_prompt();
                let mut goal = None;
                if let Some(goal::GoalCommand::Set {
                    criteria,
                    turn_limit,
                }) = goal::parse(&prompt)
                {
                    goal = Some(GoalRequest { turn_limit });
                    prompt = criteria.to_owned();
                }
                effects.push(Effect::SendChat {
                    token: self.token,
                    chat_id: self.chat_id,
                    prompt,
                    driver: self
                        .chat_id
                        .is_none()
                        .then(|| self.driver.clone())
                        .or_else(|| {
                            self.origin
                                .as_ref()
                                .filter(|origin| origin.driver != self.driver)
                                .map(|_| self.driver.clone())
                        }),
                    settings: TurnSettings {
                        command_run_id: None,
                        subject: self.subject,
                        model: self.model.clone(),
                        effort: self.effort.clone(),
                        // Left to the daemon when a default chose it.
                        access: self.access_from.is_none().then_some(self.access),
                        browser: (self.chat_id.is_none()
                            && self.browser
                            && !self.browser_unsupported())
                        .then_some(true),
                        browser_profile_id: self.browser_profile.filter(|_| {
                            self.chat_id.is_none() && self.browser && !self.browser_unsupported()
                        }),
                        devices: (self.chat_id.is_none() && self.devices).then_some(true),
                        targets: Some(self.send_targets())
                            .filter(|t| !t.is_empty() && self.new_worktree().is_none()),
                        worktree: self.worktree_to_send(),
                        plan_id: self.plan_id.filter(|_| self.chat_id.is_none()),
                        goal,
                    },
                    attachments: self.send_attachments(),
                    secrets: self.keys_to_send(),
                    environment: None,
                });
                self.attachment_error = None;
                effects
            }
            Event::EditFinished { chat_id, result } => {
                self.edit_finished(chat_id, result);
                Vec::new()
            }
            Event::EditUndone { chat_id } => self.edit_undone(chat_id),
            Event::Sent { token, chat } => {
                if self.sending == Some(token) {
                    self.edited = None;
                    self.sending = None;
                    self.draft_sync.sent(self.draft_target());
                    drop(self.keys.take(self.draft_target()));
                    self.draft.clear();
                    self.caret = None;
                    let slot = self.new_slot();
                    self.new_drafts.remove(&slot);
                    self.new_access.remove(&slot);
                    self.new_agent.remove(&slot);
                    self.worktree_picks.remove(&slot);
                    self.drafts.remove(&chat.id);
                    self.attachments.clear();
                    self.new_attachments.remove(&slot);
                    // The draft a link opened is sent: its notice, its pull request and its slot
                    // go with it.
                    self.link_notices.remove(&self.notice_key());
                    self.remove_link_pull();
                    self.link = None;
                    self.stored_attachments.remove(&chat.id);
                    self.chat_id = Some(chat.id);
                    self.synced = true;
                    self.worktree_repositories.clear();
                    if chat.driver == self.driver {
                        self.origin = Some(chat.clone());
                        self.access_pick = None;
                    }
                }
                Vec::new()
            }
            Event::SendFailed { token, failure } => {
                if self.sending == Some(token) {
                    self.sending = None;
                    // An archived chat shows its bar instead of an error; the draft stays.
                    let archived = matches!(
                        failure.conflict.as_deref(),
                        Some(ot_client::Conflict::ChatArchived { .. })
                    );
                    self.error = (!archived).then(|| self.send_failure(&failure));
                }
                Vec::new()
            }
            Event::FilesAttached {
                files,
                paste_has_text,
            } => {
                if paste_has_text || files.is_empty() {
                    return Vec::new();
                }
                if let Some(reason) = self.attach_blocker() {
                    // A full draft says why the file did not attach.
                    if self.image_count() >= MAX_TURN_ATTACHMENTS {
                        self.attachment_error = Some(format!("{reason}."));
                    }
                    return Vec::new();
                }
                let checked = attachments::check(files, self.image_count());
                self.attachment_error = checked.error;
                checked
                    .accepted
                    .into_iter()
                    .map(|(mime, image)| {
                        self.attachment_seq += 1;
                        let local = self.attachment_seq;
                        self.attachments.push(DraftAttachment {
                            local,
                            file_name: image.file_name.clone(),
                            mime,
                            byte_size: image.bytes.len() as u64,
                            upload: Upload::InFlight,
                            context: None,
                            restored: false,
                            markup: None,
                        });
                        Effect::UploadAttachment {
                            local,
                            file_name: image.file_name,
                            mime,
                            bytes: image.bytes,
                        }
                    })
                    .collect()
            }
            Event::AnswerFilesAttached {
                turn_id,
                request_id,
                question,
                files,
            } => self.attach_answer_files(turn_id, request_id, question, files),
            Event::AnswerFileRemoved {
                turn_id,
                request_id,
                local,
            } => self.remove_answer_file(turn_id, request_id, local),
            Event::PageChipAdded(chip) => self.add_page_chip(chip),
            Event::ReviewCommentAdded(note) => {
                self.add_context(|number| ContextChip::ReviewComment {
                    number,
                    note: note.clone(),
                });
                Vec::new()
            }
            Event::TerminalExcerptAdded(excerpt) => {
                self.add_context(|number| ContextChip::Terminal {
                    number,
                    excerpt: excerpt.clone(),
                });
                Vec::new()
            }
            Event::ReplyQuoted(quote) => {
                self.add_quote(&quote);
                Vec::new()
            }
            Event::QuoteCommentChanged { local, comment } => {
                self.set_quote_comment(local, comment);
                Vec::new()
            }
            Event::QuoteCommentFocused(local) => {
                self.quote_focused(local);
                Vec::new()
            }
            Event::PathMentioned(path) => {
                if self.sending.is_none() && !self.read_only() && !path.is_empty() {
                    let mut draft = std::mem::take(&mut self.draft);
                    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
                        draft.push(' ');
                    }
                    draft.push_str(&composer_editor::mention_text(&path));
                    self.caret = Some(composer_editor::utf16_len(&draft));
                    self.draft = draft;
                    self.error = None;
                }
                Vec::new()
            }
            Event::AttachmentRemoved(local) => {
                if self.sending.is_none() {
                    self.attachment_error = None;
                    return self.remove_attachment(local);
                }
                Vec::new()
            }
            Event::AttachmentProgress { local, sent } => {
                if let Some(chip) = self
                    .attachments
                    .iter()
                    .chain(self.stored_attachments.values().flatten())
                    .chain(self.new_attachments.values().flatten())
                    .chain(self.answer_files.chips())
                    .find(|a| a.local == local)
                {
                    let percent = sent.saturating_mul(100) / chip.byte_size.max(1);
                    let percent = u8::try_from(percent.min(100)).unwrap_or(100);
                    self.upload_progress.insert(local, percent);
                }
                Vec::new()
            }
            Event::AttachmentUploaded { local, result } => {
                // The chip may have moved to another chat's draft meanwhile, or been removed.
                if let Some(chip) = self
                    .attachments
                    .iter_mut()
                    .chain(self.stored_attachments.values_mut().flatten())
                    .chain(self.new_attachments.values_mut().flatten())
                    .chain(self.answer_files.chips_mut())
                    .find(|a| a.local == local)
                {
                    chip.settle(result);
                }
                self.upload_progress.remove(&local);
                self.settle_window_picture(local);
                self.note_stored_draft(local);
                self.settle_markup(local);
                Vec::new()
            }
            Event::Markup(input) => self.markup_input(input),
            Event::MarkupImageLoaded { id, result } => {
                self.markup_image_loaded(id, result);
                Vec::new()
            }
            Event::Recall { older, source } => self.recall_step(older, source),
            Event::RecallResumed { source } => self.recall_resumed(source),
            Event::RecallFailed => {
                self.recall_failed();
                Vec::new()
            }
            Event::RecentPromptsLoaded(result) => {
                self.recent_prompts_loaded(result);
                Vec::new()
            }
            Event::StashKey => self.stash_key(),
            Event::StashesClosed => {
                self.stashes.close();
                Vec::new()
            }
            Event::StashPicked(id) => self.pick_stash(id),
            Event::StashDeleted(id) => self.delete_stash(id),
            Event::StashesListed(result) => {
                self.stashes_listed(result);
                Vec::new()
            }
            Event::StashAdded(result) => {
                self.stash_added(result);
                Vec::new()
            }
            Event::StashTaken(result) => {
                self.stash_taken(result);
                Vec::new()
            }
            Event::StashDeleteFailed(failure) => self.stash_delete_failed(failure),
            Event::DraftDebounceElapsed { token } => self.save_drafts_due(token),
            Event::PrepareDebounceElapsed { token } => self.prepare_due(token),
            Event::WorktreePrepared {
                draft,
                token,
                environment,
            } => self.worktree_prepared(draft, token, environment),
            Event::DraftLoaded { target, result } => {
                self.draft_loaded(target, result.ok());
                Vec::new()
            }
            Event::DraftSaveFailed {
                target,
                text,
                items,
                worktree,
            } => {
                let content = DraftContent {
                    text,
                    items,
                    worktree,
                };
                self.draft_sync.failed(target, content);
                Vec::new()
            }
            Event::IssueLinkFailed { message } => {
                self.error = message;
                Vec::new()
            }
            Event::DictationStart => {
                let effects = self.dictation.start(self.online);
                self.note_dictation_started(&effects);
                effects
            }
            Event::DictationStop => self.dictation.stop(),
            Event::DictationCancel => {
                let mut effects = self.dictation.cancel();
                self.note_dictation_cancelled(&mut effects);
                effects
            }
            Event::DictationToggle => {
                let effects = self.dictation.toggle(self.online);
                self.note_dictation_started(&effects);
                effects
            }
            Event::Dictation(event) => {
                let session = event.session();
                let live = self.dictation.current_session() == Some(session);
                let failed = matches!(event, dictation::Event::Failed { .. });
                let transcript = self.dictation.update(event);
                // Still listening (a partial) or a stale report: nothing ended.
                if !live || self.dictation.current_session().is_some() {
                    return Vec::new();
                }
                let Some(transcript) = transcript else {
                    let outcome = if failed {
                        DictationOutcome::Failed
                    } else {
                        DictationOutcome::Empty
                    };
                    let record = self.session_record(outcome, 0);
                    return vec![Effect::RecordDictation { record }];
                };
                let mut effects: Vec<Effect> = self.settle_pending(None).into_iter().collect();
                let record =
                    self.session_record(DictationOutcome::Inserted, count_words(&transcript));
                let draft = dictation::insert_into(&self.draft, &transcript);
                effects.extend(self.apply(Event::DraftChanged(draft)));
                self.pending_insert = Some(PendingInsert {
                    record,
                    draft_after: self.draft.clone(),
                });
                effects
            }
        }
    }

    /// Whether a group is open without a filter: what the user last chose, else open when it
    /// holds a selected target.
    fn group_default_open(&self, key: Option<RepositoryId>) -> bool {
        self.group_open.get(&key).copied().unwrap_or_else(|| {
            self.checkouts
                .iter()
                .any(|c| self.group_of(c) == key && self.targets.contains(&c.id))
        })
    }

    /// The repository a checkout is listed under; `None` when it is missing or archived.
    fn group_of(&self, checkout: &Checkout) -> Option<RepositoryId> {
        self.repositories
            .iter()
            .find(|r| r.id == checkout.repository_id && r.archived_at.is_none())
            .map(|r| r.id)
    }

    /// A missing checkout is not offered (OT plan a2a61f62), unless it is already chosen.
    fn listed(&self, checkout: &Checkout) -> bool {
        checkout.missing_since.is_none() || self.targets.contains(&checkout.id)
    }

    fn target_groups(&self, max: usize) -> Vec<TargetGroupView> {
        let filter = self.target_picker.query().trim();
        let mut keys: Vec<Option<RepositoryId>> = Vec::new();
        for checkout in self.checkouts.iter().filter(|c| self.listed(c)) {
            let key = self.group_of(checkout);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        let first_group = self
            .targets
            .first()
            .and_then(|id| self.checkouts.iter().find(|c| c.id == *id))
            .map(|c| self.group_of(c));
        let mut groups: Vec<(u8, TargetGroupView)> = Vec::new();
        for key in keys {
            let repository = key.and_then(|id| self.repositories.iter().find(|r| r.id == id));
            let name = repository.map_or_else(|| "Other".to_owned(), |r| r.name.clone());
            let remote = repository.and_then(|r| r.remote_url.as_deref());
            let remote_label = remote.and_then(remote_label).filter(|label| *label != name);
            let mut members: Vec<&Checkout> = self
                .checkouts
                .iter()
                .filter(|c| self.listed(c) && self.group_of(c) == key)
                .collect();
            let selected_count = members
                .iter()
                .filter(|c| self.targets.contains(&c.id))
                .count();
            members.retain(|c| !self.targets.contains(&c.id));
            members.sort_by_cached_key(|c| {
                (
                    c.kind != CheckoutKind::Primary,
                    target_picker::shown_name(c).to_lowercase(),
                    c.path.clone(),
                )
            });
            let group_matches = !filter.is_empty()
                && picker::contains_query(
                    filter,
                    [Some(name.as_str()), remote].into_iter().flatten(),
                );
            if !filter.is_empty() && !group_matches {
                members.retain(|c| target_picker::matches(c, filter));
            }
            if members.is_empty() {
                continue;
            }
            let expanded = !filter.is_empty() || self.group_default_open(key);
            let choices = members
                .into_iter()
                .map(|c| {
                    let line = if group_matches {
                        target_picker::own_line(c)
                    } else {
                        target_picker::searched_line(c, filter)
                    };
                    TargetChoiceView {
                        name: cut_text(target_picker::shown_name(c), filter),
                        line: line.map(|line| cut_text(&line, filter)),
                        ..self.choice_view(c, max)
                    }
                })
                .collect();
            let rank = match (key.is_none(), Some(key) == first_group, selected_count) {
                (true, _, _) => 3,
                (_, true, _) => 0,
                (_, _, 1..) => 1,
                _ => 2,
            };
            groups.push((
                rank,
                TargetGroupView {
                    repository_id: key.map(|id| id.to_string()),
                    name,
                    remote_label,
                    choices,
                    selected_count: u32::try_from(selected_count).unwrap_or(u32::MAX),
                    expanded,
                },
            ));
        }
        groups.sort_by_cached_key(|(rank, g)| (*rank, g.name.to_lowercase()));
        groups.into_iter().map(|(_, g)| g).collect()
    }

    /// The picked folders. A second line names the repository, since they are not in its group.
    fn picked_targets(&self, max: usize) -> Vec<TargetChoiceView> {
        self.targets
            .iter()
            .filter_map(|id| self.checkouts.iter().find(|c| c.id == *id))
            .enumerate()
            .map(|(at, checkout)| {
                let repository = self
                    .repositories
                    .iter()
                    .find(|r| r.id == checkout.repository_id)
                    .map_or("Other", |r| r.name.as_str());
                let missing = checkout.missing_since.is_some();
                let own = if missing {
                    Some("Folder missing".to_owned())
                } else if at == 0 {
                    None
                } else {
                    target_picker::own_line(checkout)
                };
                let line = own.map_or_else(
                    || repository.to_owned(),
                    |own| format!("{repository} · {own}"),
                );
                TargetChoiceView {
                    line: Some(cut_text(&line, "")),
                    missing,
                    ..self.choice_view(checkout, max)
                }
            })
            .collect()
    }

    fn choice_view(&self, checkout: &Checkout, max: usize) -> TargetChoiceView {
        let at = self.targets.iter().position(|t| *t == checkout.id);
        let full = at.is_none() && self.targets.len() >= max;
        TargetChoiceView {
            id: checkout.id.to_string(),
            label: checkout.display_name.clone(),
            detail: format!(
                "{} · {}",
                checkout.kind,
                checkout.branch.as_deref().unwrap_or(&checkout.path)
            ),
            branch: checkout.branch.clone(),
            kind: checkout.kind.to_string(),
            path_label: truncate_middle(&checkout.path, PATH_LABEL_CHARS),
            path: checkout.path.clone(),
            is_primary_checkout: checkout.kind == CheckoutKind::Primary,
            selected: at.is_some(),
            position: at.map(|i| u32::try_from(i + 1).unwrap_or(u32::MAX)),
            can_toggle: self.online && !full,
            disabled_reason: if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else if full {
                Some(format!("At most {max} folders"))
            } else {
                None
            },
            name: cut_text(target_picker::shown_name(checkout), ""),
            line: None,
            missing: false,
        }
    }

    /// "apex · main" for one target, "apex" when it has no branch, plus " +N" for the others.
    fn target_summary(&self) -> String {
        if self.own_folder() {
            return "Triage folder".to_owned();
        }
        let mut selected = self
            .targets
            .iter()
            .filter_map(|id| self.checkouts.iter().find(|c| c.id == *id));
        let Some(first) = selected.next() else {
            return "Choose folders".to_owned();
        };
        let name = self
            .repositories
            .iter()
            .find(|r| r.id == first.repository_id)
            .map_or(first.display_name.as_str(), |r| r.name.as_str());
        let mut summary = match first.branch.as_deref() {
            Some(branch) => format!("{name} · {branch}"),
            None => name.to_owned(),
        };
        let more = selected.count();
        if more > 0 {
            summary.push_str(&format!(" +{more}"));
        }
        summary
    }

    fn blocker(&self) -> Option<Blocker> {
        if !self.online {
            return Some(Blocker::Reason(OFFLINE_REASON.to_owned()));
        }
        // A send while a stash is being swapped in would send the draft that is leaving.
        if self.sending.is_some() || self.stashes.busy() {
            return Some(Blocker::Empty);
        }
        if self.read_only() {
            return Some(Blocker::Reason(self.read_only_reason()));
        }
        // It runs in the app, whatever else the message waits for.
        if self.has_secret_command() {
            return None;
        }
        if !self.setup_loaded {
            return Some(match &self.setup_error {
                Some(error) => Blocker::Reason(error.clone()),
                None => Blocker::Reason("Loading models and folders…".to_owned()),
            });
        }
        if let Some(reason) = self.driver_warning() {
            return Some(Blocker::Reason(reason));
        }
        if self.access_unmet.is_some() {
            return self.access_note().map(Blocker::Reason);
        }
        if let Some(reason) = &self.access_pick {
            return Some(Blocker::Reason(reason.clone()));
        }
        if let Some(reason) = self.keys_block() {
            return Some(Blocker::Reason(reason));
        }
        if self.draft.trim().is_empty() && !self.attachments.iter().any(|a| a.context.is_some()) {
            if self.has_keys() {
                return Some(Blocker::Reason(
                    "Add a message to send the key with".to_owned(),
                ));
            }
            return Some(Blocker::Empty);
        }
        if let Some(reason) = self.length_refusal() {
            return Some(Blocker::Reason(reason));
        }
        let caps = self.caps()?;
        let images = self.attachments.iter().filter(|a| a.has_image());
        if images
            .clone()
            .any(|a| matches!(a.upload, Upload::Failed(_)))
        {
            return Some(Blocker::Reason(
                if images.clone().any(|a| self.can_retry_window(a.local)) {
                    "Retry or remove the attachments that failed to upload".to_owned()
                } else {
                    "Remove the attachments that failed to upload".to_owned()
                },
            ));
        }
        if images.clone().any(|a| matches!(a.upload, Upload::InFlight)) {
            return Some(Blocker::Reason(
                "Waiting for the attachments to upload…".to_owned(),
            ));
        }
        if caps.target_required
            && self.send_targets().is_empty()
            && self.new_worktree().is_none()
            && !self.own_folder()
        {
            return Some(Blocker::Reason(
                "Choose a folder for the agent to work in".to_owned(),
            ));
        }
        if self.targets.len() > self.max_targets() {
            return Some(Blocker::Reason(format!(
                "Choose at most {} folders",
                self.max_targets()
            )));
        }
        None
    }

    /// What happens to the draft's images on a driver that takes no picture.
    fn image_note(&self) -> Option<String> {
        let count = self
            .attachments
            .iter()
            .filter(|a| a.has_image() && a.mime.is_image())
            .count();
        if count == 0 || self.caps().is_none_or(|caps| caps.images) {
            return None;
        }
        Some(if count == 1 {
            "This agent gets the image as a file, not a picture.".to_owned()
        } else {
            "This agent gets the images as files, not pictures.".to_owned()
        })
    }

    /// The attach button is drawn: every driver takes files and images.
    fn attach_visible(&self) -> bool {
        self.caps().is_some() && !self.read_only()
    }

    /// Attach the files dropped on the open thread's row once its settings and the agents are
    /// known; until then they wait.
    fn attach_pending_drop(&mut self) -> Vec<Effect> {
        if self.pending_drop.is_empty() || !self.synced || !self.setup_loaded {
            return Vec::new();
        }
        let files = std::mem::take(&mut self.pending_drop);
        self.update(Event::FilesAttached {
            files,
            paste_has_text: false,
        })
    }

    /// Why files cannot be attached now; `None` when they can.
    fn attach_blocker(&self) -> Option<String> {
        if !self.attach_visible() {
            return Some("This agent cannot take attachments".to_owned());
        }
        if !self.online {
            return Some(OFFLINE_REASON.to_owned());
        }
        if self.sending.is_some() {
            return Some("Sending…".to_owned());
        }
        if self.image_count() >= MAX_TURN_ATTACHMENTS {
            return Some(format!(
                "A message can carry at most {MAX_TURN_ATTACHMENTS} attachments"
            ));
        }
        None
    }

    /// Take the chip `local` off the draft, stopping its upload if it is still going.
    fn remove_attachment(&mut self, local: u64) -> Vec<Effect> {
        let uploading = self
            .attachments
            .iter()
            .any(|a| a.local == local && a.upload == Upload::InFlight);
        let token = self
            .attachments
            .iter()
            .find(|a| a.local == local)
            .and_then(|a| a.context.as_ref()?.token());
        self.attachments.retain(|a| a.local != local);
        if let Some(token) = token {
            self.remove_token(&token);
        }
        self.upload_progress.remove(&local);
        self.window_pictures.remove(&local);
        if uploading {
            vec![Effect::CancelAttachmentUpload { local }]
        } else {
            Vec::new()
        }
    }

    /// How many of the draft's chips carry an image: picked ones and page chips' crops.
    fn image_count(&self) -> usize {
        self.attachments.iter().filter(|a| a.has_image()).count()
    }

    /// Add a page element or page region chip; its crop uploads when it is an image the limits
    /// allow, and the chip goes as text alone when it is not.
    fn add_page_chip(&mut self, chip: PageChipInput) -> Vec<Effect> {
        if self.sending.is_some() || self.read_only() {
            return Vec::new();
        }
        let name = match &chip.context {
            PageContext::Element { .. } => "page-element.png",
            PageContext::Region { .. } => "page-region.png",
        };
        let crop = chip.crop.and_then(|crop| {
            let crop = FileInput {
                file_name: name.to_owned(),
                ..crop
            };
            attachments::check(vec![crop], self.image_count())
                .accepted
                .into_iter()
                .next()
        });
        self.attachment_seq += 1;
        let local = self.attachment_seq;
        let Some((mime, image)) = crop else {
            self.attachments.push(DraftAttachment {
                local,
                file_name: name.to_owned(),
                mime: ot_client::domain::AttachmentMime::Png,
                byte_size: 0,
                upload: Upload::NoImage,
                context: Some(ContextChip::Page(chip.context)),
                restored: false,
                markup: None,
            });
            return Vec::new();
        };
        self.attachments.push(DraftAttachment {
            local,
            file_name: image.file_name.clone(),
            mime,
            byte_size: image.bytes.len() as u64,
            upload: Upload::InFlight,
            context: Some(ContextChip::Page(chip.context)),
            restored: false,
            markup: None,
        });
        vec![Effect::UploadAttachment {
            local,
            file_name: image.file_name,
            mime,
            bytes: image.bytes,
        }]
    }

    /// The prompt a send carries: the draft, then each context chip's block.
    fn send_prompt(&self) -> String {
        let prompt = context_chips::prompt_with_chips(
            &self.draft,
            self.attachments.iter().filter_map(|a| {
                let context = a.context.as_ref()?;
                Some((context, a.uploaded().is_some()))
            }),
        );
        match self.model_note(&prompt) {
            Some(note) => format!("{prompt}\n\n{note}"),
            None => prompt,
        }
    }

    /// The files a send carries, in the order attached, page chips' crops among them.
    /// Whether the draft holds anything attached.
    pub(crate) fn has_attachments(&self) -> bool {
        !self.attachments.is_empty()
    }

    fn send_attachments(&self) -> Vec<ot_client::domain::AttachmentId> {
        self.attachments
            .iter()
            .filter_map(DraftAttachment::uploaded)
            .collect()
    }

    /// Where the thread runs, for the access popover: a new chat's new worktree, else its first
    /// folder. "Move to a worktree" is offered on a primary checkout; only a chat not started can
    /// take it, as the worktree picker's own toggle.
    fn access_place(&self) -> AccessPlace {
        if let Some(pull) = self.link_pull_worktree() {
            let repository = self.repository_name(pull.repository_id).unwrap_or_default();
            return AccessPlace {
                place: format!(
                    "New worktree of {repository} · {}",
                    pull.branch.unwrap_or_default()
                ),
                kind: Some("Worktree"),
                ..AccessPlace::default()
            };
        }
        if self.new_worktree().is_some() {
            return AccessPlace {
                place: self.worktree_picker(None).summary,
                kind: Some("Worktree"),
                ..AccessPlace::default()
            };
        }
        let Some(first) = self
            .targets
            .iter()
            .find_map(|id| self.checkouts.iter().find(|c| c.id == *id))
        else {
            return AccessPlace {
                place: "No folder chosen".to_owned(),
                ..AccessPlace::default()
            };
        };
        let kind = match first.kind {
            CheckoutKind::Primary => "Primary checkout",
            CheckoutKind::Worktree => "Worktree",
            CheckoutKind::Clone => "Clone",
        };
        let on_primary = first.kind == CheckoutKind::Primary;
        let move_disabled_reason = if !on_primary {
            None
        } else if self.chat_id.is_some() {
            Some("A thread stays where it started".to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if self.sending.is_some() {
            Some("Sending…".to_owned())
        } else if self.worktree_unavailable(first.repository_id) {
            Some("This repository cannot take a new worktree".to_owned())
        } else {
            None
        };
        AccessPlace {
            place: self.target_summary(),
            kind: Some(kind),
            on_primary,
            move_repository: (on_primary && move_disabled_reason.is_none())
                .then_some(first.repository_id),
            move_disabled_reason,
        }
    }

    fn warning(&self) -> Option<String> {
        (self.access == ChatAccess::FullAccess
            && self.new_worktree().is_none()
            && self.targets.iter().any(|id| {
                self.checkouts
                    .iter()
                    .any(|c| c.id == *id && c.kind == CheckoutKind::Primary)
            }))
        .then(|| FULL_ACCESS_WARNING.to_owned())
    }

    /// The drawer for a chat not started yet: where it will run and with what, from the pickers.
    /// None until the capabilities have loaded.
    #[must_use]
    pub(crate) fn drawer(&self, home: Option<&str>) -> Option<DrawerView> {
        let caps = self.caps()?;
        let model = self
            .model
            .as_ref()
            .or_else(|| caps.models.iter().find(|m| m.is_default).map(|m| &m.id))
            .and_then(|id| caps.models.iter().find(|m| m.id == *id))
            .map(|m| m.name.as_str());
        let environment =
            drawer::environment(self.targets.iter().enumerate().filter_map(|(at, id)| {
                let checkout = self.checkouts.iter().find(|c| c.id == *id)?;
                Some(drawer::environment_row_of(
                    &checkout.display_name,
                    checkout.kind,
                    &checkout.path,
                    checkout.branch.as_deref(),
                    at == 0,
                    home,
                ))
            }));
        Some(DrawerView {
            environment,
            session: Some(drawer::session_view(
                &caps.name,
                model,
                self.effort.as_deref(),
                self.access,
                self.warning().is_some(),
            )),
            ..DrawerView::default()
        })
    }

    /// Whether the session drawer is open for `width`.
    #[must_use]
    pub(crate) fn drawer_open(&self, width: WidthClass) -> bool {
        self.prefs.drawer_open(width)
    }

    /// Open or close the session drawer for `width`, and remember it.
    pub(crate) fn set_drawer_open(&mut self, width: WidthClass, open: bool) -> Vec<Effect> {
        self.prefs.set_drawer_open(width, open);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// Whether the plan chat dock is expanded into its thread for `width`.
    pub(crate) fn dock_expanded(&self, width: WidthClass) -> bool {
        self.prefs.dock_expanded(width)
    }

    /// Expand or collapse the plan chat dock for `width`, and remember it.
    pub(crate) fn set_dock_expanded(&mut self, width: WidthClass, expanded: bool) -> Vec<Effect> {
        self.prefs.set_dock_expanded(width, expanded);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// Whether the live Markdown editor is on.
    #[must_use]
    pub(crate) fn live_markdown(&self) -> bool {
        !self.prefs.plain_composer
    }

    pub(crate) fn inspector_open(&self, width: WidthClass) -> bool {
        self.prefs.inspector_open(width)
    }

    /// Open or close the plan and task inspector for `width`, and remember it.
    pub(crate) fn set_inspector_open(&mut self, width: WidthClass, open: bool) -> Vec<Effect> {
        self.prefs.set_inspector_open(width, open);
        vec![Effect::SaveChatPrefs {
            prefs: self.prefs.clone(),
        }]
    }

    /// The composer as a UI draws it. `busy` is whether a turn of this chat is running, so a send
    /// will queue.
    #[must_use]
    pub fn view(&self, busy: bool) -> ComposerView {
        let caps = self.caps();
        let blocker = self.blocker();
        let max = self.max_targets();
        let picked_targets = self.picked_targets(max);
        let target_groups = self.target_groups(max);
        let choices = |ids: Vec<(String, String)>, selected: Option<&String>| {
            ids.into_iter()
                .map(|(id, label)| ChoiceView {
                    selected: selected == Some(&id),
                    id,
                    label,
                })
                .collect::<Vec<_>>()
        };
        let new_chat = self.chat_id.is_none();
        let driver_name = caps.map_or_else(
            || {
                if self.read_only() {
                    self.driver.clone()
                } else {
                    String::new()
                }
            },
            |c| c.name.clone(),
        );
        let models = caps.map_or_else(Vec::new, |c| {
            choices(
                c.models
                    .iter()
                    .filter(|m| m.offered(self.model.as_deref()))
                    .map(|m| (m.id.clone(), m.name.clone()))
                    .collect(),
                self.model.as_ref(),
            )
        });
        let efforts = caps.map_or_else(Vec::new, |c| {
            choices(
                c.efforts.iter().map(|e| (e.clone(), e.clone())).collect(),
                self.effort.as_ref(),
            )
        });
        let access_modes: Vec<AccessChoiceView> = caps.map_or_else(Vec::new, |c| {
            c.access_modes
                .iter()
                .map(|access| {
                    let (label, description) = access_text_for(*access, &c.id);
                    AccessChoiceView {
                        access: *access,
                        label: label.to_owned(),
                        description: description.to_owned(),
                        selected: *access == self.access && self.access_unmet.is_none(),
                        elevated: is_elevated(*access),
                    }
                })
                .collect()
        });
        let offered: Vec<_> = self
            .capabilities
            .iter()
            .filter(|c| !self.is_off(&c.id))
            .collect();
        let warning = self.warning();
        let follow_up = self.follow_up(busy);
        ComposerView {
            driver_id: caps.map_or_else(|| self.driver.clone(), |c| c.id.clone()),
            drivers: agents::driver_choices(
                &self.capabilities,
                &self.agents,
                &self.agents_off,
                &self.thread_repositories(),
                caps.map_or(self.driver.as_str(), |c| c.id.as_str()),
            ),
            can_pick_driver: self.online
                && self.setup_loaded
                && self.sending.is_none()
                && !(busy && !new_chat)
                && !self.read_only(),
            driver_disabled_reason: if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else if busy && !new_chat {
                Some("Wait for the running turn to finish to switch agent".to_owned())
            } else {
                None
            },
            switch_notice: self.switch_notice(),
            agent_note: self.agent_note(),
            agent_fallback: self.agent_fallback.clone(),
            access_pick_needed: self.access_pick.is_some(),
            new_thread: new_chat,
            driver_warning: self.driver_warning(),
            agent_off_action: self.off_action(),
            driver_name: driver_name.clone(),
            draft: self.draft.clone(),
            models: models.clone(),
            efforts: efforts.clone(),
            access_modes: access_modes.clone(),
            browser: self.browser_view(),
            devices: self.devices_view(None),
            browser_profile: self.browser_profile_view(),
            target_count_label: if picked_targets.is_empty() {
                format!("Up to {max}")
            } else {
                format!("{} of {max}", picked_targets.len())
            },
            target_note: if !self.online {
                Some(OFFLINE_REASON.to_owned())
            } else if self.targets.len() >= max {
                Some("Untick one to pick another.".to_owned())
            } else {
                None
            },
            target_empty: if !target_groups.is_empty() {
                None
            } else if !self.target_picker.query().trim().is_empty() {
                Some("No folders match.".to_owned())
            } else if picked_targets.is_empty() {
                Some("No folders to choose from.".to_owned())
            } else {
                None
            },
            picked_targets,
            target_groups,
            target_filter: self.target_picker.query().to_owned(),
            target_summary: self.target_summary(),
            max_targets: u32::try_from(max).unwrap_or(u32::MAX),
            target_required: caps.is_some_and(|c| c.target_required),
            target_fixed: self.own_folder(),
            remember_access: self.remember,
            can_remember_access: is_elevated(self.access)
                && self.access_from.is_none()
                && self.access_unmet.is_none()
                && (!new_chat
                    || self
                        .access_defaults
                        .resolve(&self.thread_repositories())
                        .is_none()),
            access_note: self.access_note(),
            image_note: self.image_note(),
            warning: warning.clone(),
            ready: self.setup_loaded,
            setup_error: self.setup_error.clone(),
            can_edit: self.online,
            can_send: blocker.is_none(),
            can_discard_draft: self.online
                && self.sending.is_none()
                && (!self.draft.is_empty() || !self.attachments.is_empty() || self.has_keys()),
            send_disabled_reason: match blocker {
                Some(Blocker::Reason(reason)) => Some(reason),
                _ => None,
            },
            send_label: follow_up.label,
            send_hint: follow_up.hint,
            will_queue: busy && !follow_up.steers,
            will_steer: follow_up.steers,
            steer_refusal: self.steer_refusal(),
            placeholder: placeholder(&driver_name, busy, false),
            agent_summary: agent_summary(&driver_name, &models, &efforts),
            model_chip: model_chip(
                &driver_name,
                caps.and_then(|c| c.models.iter().find(|m| m.is_default))
                    .map(|m| m.name.as_str()),
                &models,
                &efforts,
                self.driver_warning().is_some(),
            ),
            access_shield: access_shield(
                &access_modes,
                warning.as_deref(),
                self.access_note().as_deref(),
                self.access_place(),
            ),
            model_picker: model_picker::view(&model_picker::Inputs {
                state: &self.model_picker,
                capabilities: &offered,
                agents: &self.agents,
                caps,
                model: self.model.as_deref(),
                effort: self.effort.as_deref(),
                recent: &self.prefs.recent_models,
                new_thread_default: self.prefs.new_thread_default.as_ref(),
                can_edit: self.online && self.setup_loaded && !self.read_only(),
                switch_reason: if busy && !new_chat {
                    Some("Wait for the running turn to finish to switch agent".to_owned())
                } else if !self.online {
                    Some(OFFLINE_REASON.to_owned())
                } else if self.sending.is_some() {
                    Some("Sending…".to_owned())
                } else {
                    None
                },
            }),
            sending: self.sending.is_some(),
            error: self.error.clone(),
            dictation: self
                .dictation
                .view(self.online, (!self.online).then_some(OFFLINE_REASON)),
            slash_commands: self.slash.get().map_or_else(
                || self.skill_text_views(),
                |open| {
                    open.entries()
                        .iter()
                        .enumerate()
                        .map(|(at, entry)| {
                            let group = entry.section.group();
                            let first = at == 0 || open.entries()[at - 1].section.group() != group;
                            let heading = first.then(|| {
                                if group == SlashSection::Agent {
                                    driver_label(&self.driver).to_owned()
                                } else if group == SlashSection::Actions {
                                    self.slash_actions_heading()
                                } else if open
                                    .entries()
                                    .iter()
                                    .any(|e| e.section == SlashSection::Commands)
                                {
                                    "Commands and skills".to_owned()
                                } else {
                                    "Skills".to_owned()
                                }
                            });
                            SlashCommandView::of(entry, at == open.highlighted(), heading)
                        })
                        .collect()
                },
            ),
            file_mentions: {
                let pulls = self.pull_views();
                if pulls.is_empty() {
                    self.mention_views()
                } else {
                    pulls
                }
            },
            mention_indexing: self.mention.get().is_some_and(|m| m.extra.indexing),
            mention_hint: self.pull_hint().or_else(|| self.mention_hint()),
            folder_request: self.mention_sources.folder_request,
            mention_note: self.mention_note(),
            popover_anchor: self
                .slash
                .get()
                .filter(|open| !open.entries().is_empty())
                .map(Popover::anchor)
                .or_else(|| self.mention.get().map(Popover::anchor))
                .or_else(|| self.pulls_anchor()),
            draft_revision: self.draft_revision,
            link_notice: self.link_notice(),
            link_pull: self.link_pull_view(),
            targets_open: self.targets_open,
            skill_insert: self.skill_insert_view(),
            draft_caret: self
                .caret
                .unwrap_or(u32::MAX)
                .min(u32::try_from(self.draft.encode_utf16().count()).unwrap_or(u32::MAX)),
            chat_refs: Vec::new(),
            live_markdown: !self.prefs.plain_composer,
            can_chip_pasted_pull_requests: self.online && self.can_add_context(),
            can_link_pasted_issues: self.online
                && self.chat_id.is_some()
                && !self.targets.is_empty(),
            worktree: self.worktree_picker(None),
            attachments: self
                .attachments
                .iter()
                .filter(|a| a.context.is_none())
                .map(|a| ComposerAttachmentView {
                    progress: self.upload_progress.get(&a.local).copied(),
                    ..a.view()
                })
                .collect(),
            context_chips: self.context_chip_views(),
            attach_visible: self.attach_visible(),
            can_attach: self.attach_blocker().is_none(),
            attach_disabled_reason: self.attach_blocker().filter(|_| self.attach_visible()),
            attachment_error: self.attachment_error.clone(),
            stashes: self.stashes.view(),
            recalled: self.recalled_view(),
            suggestion: self.suggestion_view(busy),
            prompt_length: self.length_view(),
            pasted_file: self.pasted_file(),
            pasted_keys: self.pasted_keys_view(),
            secret_sheet: self.secret_sheet_view(),
            limits_card: self.limits_card_view(),
            can_secure_keys: self.can_secure_keys(),
        }
    }

    /// `browser.status` has said that no Chromium-family browser is installed.
    fn browser_missing(&self) -> bool {
        self.browser_status
            .as_ref()
            .is_some_and(|status| status.installed.is_none())
    }

    /// The composer's driver cannot take MCP servers, so not the browser's either. Unknown until
    /// the capabilities have loaded, and then not assumed.
    fn browser_unsupported(&self) -> bool {
        self.caps().is_some_and(|caps| !caps.mcp)
    }

    fn browser_profile_view(&self) -> BrowserProfilePickerView {
        if self.browser_profiles.len() < 2 || self.browser_unsupported() {
            return BrowserProfilePickerView::default();
        }
        let current = self
            .browser_profile
            .filter(|id| self.browser_profiles.iter().any(|p| p.id == *id))
            .or_else(|| {
                self.browser_profiles
                    .iter()
                    .find(|p| p.is_default)
                    .map(|p| p.id)
            });
        let label = self
            .browser_profiles
            .iter()
            .find(|p| Some(p.id) == current)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let description = if self.chat_id.is_some() {
            "The browser profile whose sign-ins the agent uses. A change applies from the thread's next turn."
        } else {
            "The browser profile whose sign-ins the agent uses."
        };
        BrowserProfilePickerView {
            visible: true,
            label,
            description: description.to_owned(),
            options: self
                .browser_profiles
                .iter()
                .map(|p| BrowserProfileChoiceView {
                    id: p.id.to_string(),
                    label: p.name.clone(),
                    detail: if p.is_default {
                        "Default profile".to_owned()
                    } else {
                        String::new()
                    },
                    selected: Some(p.id) == current,
                })
                .collect(),
            can_change: self.online && !self.read_only(),
        }
    }

    /// The Devices switch. `allowed` is the setting Agents can use devices, `None` until it was read.
    pub(crate) fn devices_view(&self, allowed: Option<bool>) -> DevicesToggleView {
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if !self.devices && allowed == Some(false) {
            Some(DEVICES_OFF_REASON.to_owned())
        } else {
            None
        };
        let hint = if allowed == Some(false) {
            Some(DEVICES_OFF_REASON)
        } else {
            // Without MCP servers, as the browser's is.
            self.browser_unsupported().then_some(DEVICES_NO_MCP_REASON)
        };
        DevicesToggleView {
            label: "Devices".to_owned(),
            description: "Lets the agent use this machine's simulators, emulators and phones"
                .to_owned(),
            enabled: self.devices,
            can_toggle: disabled_reason.is_none(),
            disabled_reason,
            hint: hint.map(str::to_owned),
        }
    }

    fn browser_view(&self) -> BrowserToggleView {
        let unsupported = self.browser_unsupported();
        let disabled_reason = if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else if unsupported {
            Some(BROWSER_NO_MCP_REASON.to_owned())
        } else if !self.browser && self.browser_missing() {
            Some(crate::browser_settings::NOT_INSTALLED.to_owned())
        } else {
            None
        };
        let unsigned = self
            .browser_status
            .as_ref()
            .is_some_and(|status| status.installed.is_some() && !status.profile_used);
        BrowserToggleView {
            label: "Browser".to_owned(),
            description: "Lets the agent open and read pages in the browser you signed in with"
                .to_owned(),
            enabled: self.browser && !unsupported,
            can_toggle: disabled_reason.is_none(),
            disabled_reason,
            hint: (unsigned && !unsupported).then(|| BROWSER_UNSIGNED_HINT.to_owned()),
        }
    }

    /// The repositories that cannot be used now (their checkout is missing).
    fn missing(&self) -> std::collections::HashSet<RepositoryId> {
        missing_repositories(&self.checkouts)
    }

    /// Whether `repository` cannot join a new worktree: unknown, archived, or missing.
    fn worktree_unavailable(&self, repository: RepositoryId) -> bool {
        self.missing().contains(&repository)
            || !self
                .repositories
                .iter()
                .any(|r| r.id == repository && r.archived_at.is_none())
    }

    /// The worktree a new chat starts in: the first chosen repository, and the others added to
    /// its branch. None for a chat that has started, and when nothing is chosen.
    fn new_worktree(&self) -> Option<NewWorktree> {
        if self.chat_id.is_some() {
            return None;
        }
        // A prompt link's pull request, read and not from a fork, starts its own worktree.
        if let Some(worktree) = self.link_pull_worktree() {
            return Some(worktree);
        }
        let missing = self.missing();
        let mut chosen = self
            .worktree_repositories
            .iter()
            .copied()
            .filter(|r| !missing.contains(r));
        let first = chosen.next()?;
        Some(NewWorktree {
            repository_id: first,
            base: None,
            branch: None,
            additional_repositories: chosen
                .map(|repository_id| WorktreeRepository {
                    repository_id,
                    base: None,
                })
                .collect(),
            prepared: None,
        })
    }

    /// The worktree picker. `catalog` brings the projects, so the project's repositories (those
    /// sharing a project with the first chosen repository, or with a chosen folder) come first.
    pub(crate) fn worktree_picker(&self, catalog: Option<&Catalog>) -> WorktreePickerView {
        if self.chat_id.is_some() || self.repositories.is_empty() {
            return WorktreePickerView::default();
        }
        let missing = self.missing();
        let anchor: Vec<RepositoryId> = self
            .worktree_repositories
            .first()
            .copied()
            .into_iter()
            .chain(self.targets.iter().filter_map(|id| {
                self.checkouts
                    .iter()
                    .find(|c| c.id == *id)
                    .map(|c| c.repository_id)
            }))
            .take(1)
            .collect();
        let project_members: Vec<RepositoryId> = catalog.map_or_else(Vec::new, |catalog| {
            anchor
                .iter()
                .flat_map(|repository| catalog.projects_of(*repository))
                .flat_map(|project| catalog.project_repositories(project.id))
                .map(|r| r.id)
                .collect()
        });
        let view = |repository: &Repository| {
            let at = self
                .worktree_repositories
                .iter()
                .position(|r| *r == repository.id);
            WorktreeRepositoryView {
                id: repository.id.to_string(),
                name: repository.name.clone(),
                remote_label: repository.remote_url.as_deref().and_then(remote_label),
                selected: at.is_some(),
                is_primary: at == Some(0),
                in_project: project_members.contains(&repository.id),
                role_label: at.map(|at| if at == 0 { "Primary" } else { "Also" }.to_owned()),
            }
        };
        let mut options: Vec<WorktreeRepositoryView> = self
            .repositories
            .iter()
            .filter(|r| r.archived_at.is_none() && !missing.contains(&r.id))
            .filter(|r| {
                self.checkouts
                    .iter()
                    .any(|c| c.repository_id == r.id && c.kind == CheckoutKind::Primary)
            })
            .map(view)
            .collect();
        options.sort_by(|a, b| {
            (!a.in_project, a.name.to_lowercase()).cmp(&(!b.in_project, b.name.to_lowercase()))
        });
        // A prompt link's pull request starts the thread on its branch, whatever is picked here.
        if let Some(pull) = self.link_pull_worktree() {
            let id = pull.repository_id.to_string();
            for option in &mut options {
                let chosen = option.id == id;
                option.selected = chosen;
                option.is_primary = chosen;
                option.role_label = chosen.then(|| "Primary".to_owned());
            }
            let selected: Vec<WorktreeRepositoryView> =
                options.iter().filter(|o| o.selected).cloned().collect();
            let name = selected.first().map(|o| o.name.clone()).unwrap_or_default();
            return WorktreePickerView {
                visible: !options.is_empty(),
                can_edit: false,
                disabled_reason: Some(
                    "The pull request's branch is used: remove its chip to pick".to_owned(),
                ),
                summary: format!(
                    "New worktree of {name} · {}",
                    pull.branch.unwrap_or_default()
                ),
                selected,
                options,
                note: None,
                clear_label: None,
            };
        }
        let selected: Vec<WorktreeRepositoryView> = self
            .worktree_repositories
            .iter()
            .filter_map(|id| options.iter().find(|o| o.id == id.to_string()).cloned())
            .collect();
        let summary = match selected.as_slice() {
            [] => "No worktree".to_owned(),
            [one] => format!("New worktree of {}", one.name),
            [first, rest @ ..] => format!("New worktree of {} +{}", first.name, rest.len()),
        };
        WorktreePickerView {
            visible: !options.is_empty(),
            can_edit: self.online && self.sending.is_none(),
            disabled_reason: (!self.online).then(|| OFFLINE_REASON.to_owned()),
            summary,
            note: self.worktree_note(),
            clear_label: (!selected.is_empty() && self.online && self.sending.is_none())
                .then(|| "Use the checkout".to_owned()),
            selected,
            options,
        }
    }

    /// The registered checkouts, as last read with the setup.
    pub(crate) fn checkouts(&self) -> &[Checkout] {
        &self.checkouts
    }

    /// The repository a new thread starts in: the worktree's first, else the first target's.
    pub(crate) fn start_repository(&self) -> Option<RepositoryId> {
        self.worktree_repositories.first().copied().or_else(|| {
            self.targets.iter().find_map(|id| {
                self.checkouts
                    .iter()
                    .find(|c| c.id == *id)
                    .map(|c| c.repository_id)
            })
        })
    }

    /// The capabilities and checkouts have been read.
    pub(crate) const fn setup_loaded(&self) -> bool {
        self.setup_loaded
    }

    /// The `@` menu's entries.
    /// The draft as typed.
    #[must_use]
    pub fn draft(&self) -> &str {
        &self.draft
    }

    /// Throw away the open draft, text and attachments both, and return what it held so the undo
    /// can put it back. `None` when there was nothing to discard (or a send is under way).
    /// Attachments still uploading are dropped without a trace: their chip could never finish.
    pub(crate) fn discard_draft(&mut self) -> Option<DiscardedDraft> {
        if self.sending.is_some()
            || (self.draft.is_empty() && self.attachments.is_empty() && !self.has_keys())
        {
            return None;
        }
        let attachments: Vec<DraftAttachment> = std::mem::take(&mut self.attachments)
            .into_iter()
            .filter(|a| !matches!(a.upload, Upload::InFlight))
            .collect();
        // A discarded link draft's notice and pull request go with it; the undo does not bring
        // them back.
        self.link_notices.remove(&self.notice_key());
        self.remove_link_pull();
        let discarded = DiscardedDraft {
            chat_id: self.chat_id,
            slot: self.new_slot(),
            text: std::mem::take(&mut self.draft),
            attachments,
            keys: self.keys.take(self.draft_target()),
            worktree: self.worktree_pick().cloned(),
        };
        self.set_worktree_pick(None);
        self.caret = None;
        self.attachment_error = None;
        self.error = None;
        self.mention.clear();
        self.slash.clear();
        self.pulls.close();
        Some(discarded)
    }

    /// Put a discarded draft back where it came from, a part at a time and only where that part
    /// is empty now, so nothing typed or attached since is overwritten. Returns whether anything
    /// came back.
    pub(crate) fn restore_draft(&mut self, discarded: DiscardedDraft) -> bool {
        let DiscardedDraft {
            chat_id,
            slot,
            text,
            attachments,
            keys,
            worktree,
        } = discarded;
        let open = self.chat_id == chat_id && (chat_id.is_some() || self.new_slot() == slot);
        let mut restored = self.keys.restore(keys);
        if chat_id.is_none()
            && let Some(pick) = worktree
        {
            self.worktree_picks.entry(slot).or_insert(pick);
            self.sync_worktree();
        }
        if open {
            if self.draft.is_empty() && !text.is_empty() {
                self.draft = text;
                self.caret = None;
                restored = true;
            }
            if self.attachments.is_empty() && !attachments.is_empty() {
                self.attachments = attachments;
                restored = true;
            }
            return restored;
        }
        if !text.is_empty() {
            let free = match chat_id {
                Some(id) => !self.drafts.contains_key(&id),
                None => !self.new_drafts.contains_key(&slot),
            };
            if free {
                match chat_id {
                    Some(id) => self.drafts.insert(id, text),
                    None => self.new_drafts.insert(slot, text),
                };
                restored = true;
            }
        }
        if !attachments.is_empty() {
            let free = match chat_id {
                Some(id) => !self.stored_attachments.contains_key(&id),
                None => !self.new_attachments.contains_key(&slot),
            };
            if free {
                match chat_id {
                    Some(id) => self.stored_attachments.insert(id, attachments),
                    None => self.new_attachments.insert(slot, attachments),
                };
                restored = true;
            }
        }
        if restored {
            self.note_target(match chat_id {
                Some(chat_id) => ComposerDraftTarget::Chat { chat_id },
                None => slot.target(),
            });
        }
        restored
    }
}

/// What a discarded draft held, and whose it was: kept for its undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiscardedDraft {
    /// The thread it was written in; `None` for a new thread's.
    chat_id: Option<ChatId>,
    /// Which new thread's draft it was: a plan dock's, the Chats tab's or a link's.
    slot: NewSlot,
    text: String,
    attachments: Vec<DraftAttachment>,
    keys: Vec<pasted_keys::KeyChip>,
    /// The new thread's worktree choice.
    worktree: Option<Vec<RepositoryId>>,
}

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{
        LoginStatus, ModelOption, RepositoryAccessDefault, RepositoryId, UnixMillis,
    };

    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    use super::*;
    use crate::attachments::AttachmentState;
    use crate::chat_list::tests::chat;
    use ot_client::{FileKind, FileMatch};

    pub(crate) fn caps() -> DriverCapabilities {
        DriverCapabilities {
            id: "claude".to_owned(),
            name: "Claude Code".to_owned(),
            models: vec![
                ModelOption {
                    id: "sonnet".to_owned(),
                    name: "Sonnet".to_owned(),
                    is_default: false,
                    context_window: None,
                    removed: false,
                },
                ModelOption {
                    id: "opus".to_owned(),
                    name: "Opus".to_owned(),
                    is_default: true,
                    context_window: None,
                    removed: false,
                },
            ],
            efforts: ["low", "medium", "high"].map(str::to_owned).to_vec(),
            default_effort: "medium".to_owned(),
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 2,
            target_required: true,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: true,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: false,
            native_subagents: false,
        }
    }

    pub(super) fn repository(name: &str, remote: Option<&str>, archived: bool) -> Repository {
        Repository {
            id: RepositoryId::new_v7(),
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            default_branch: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
            archived_at: archived.then_some(UnixMillis(0)),
        }
    }

    fn checkout(name: &str, kind: CheckoutKind) -> Checkout {
        checkout_in(RepositoryId::new_v7(), name, kind)
    }

    pub(crate) fn checkout_in(
        repository_id: RepositoryId,
        name: &str,
        kind: CheckoutKind,
    ) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id,
            kind,
            path: format!("/work/{name}"),
            branch: Some(format!("b-{name}")),
            display_name: name.to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy: false,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    pub(super) fn ready(prefs: ChatPrefs) -> (ComposerScreen, Vec<Checkout>) {
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        assert_eq!(screen.update(Event::LoadSetup), [Effect::LoadChatSetup]);
        assert_eq!(screen.update(Event::LoadSetup), [], "once at a time");
        let apex = repository("apex", Some("https://github.com/OpenThrottle/apex"), false);
        let checkouts = vec![
            checkout_in(apex.id, "wt-a", CheckoutKind::Worktree),
            checkout_in(apex.id, "main", CheckoutKind::Primary),
            checkout_in(apex.id, "wt-b", CheckoutKind::Worktree),
        ];
        // A second active repository (with no checkout) keeps the only-repository default out
        // of tests that pick their own targets.
        let other = repository("other", None, false);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.clone(),
            repositories: vec![apex, other],
        });
        (screen, checkouts)
    }

    #[test]
    fn the_docks_composer_sends_to_the_plan_chat() {
        for style in [ComposerStyle::Dock, ComposerStyle::DockRow] {
            assert!(matches!(style.send_intent(), Intent::SendDockChat));
        }
        for style in [ComposerStyle::Thread, ComposerStyle::ThreadRow] {
            assert!(matches!(style.send_intent(), Intent::SendChat));
        }
    }

    #[test]
    fn a_loaded_setup_is_asked_again_only_by_a_reload() {
        let (mut screen, _) = ready(ChatPrefs::default());
        assert_eq!(
            screen.update(Event::LoadSetup),
            [],
            "loaded: route entries ask for nothing"
        );
        assert_eq!(screen.update(Event::ReloadSetup), [Effect::LoadChatSetup]);
        assert_eq!(screen.update(Event::ReloadSetup), [], "once at a time");
    }

    #[test]
    fn a_second_clone_is_a_target_listed_after_the_primary() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        screen.update(Event::LoadSetup);
        let apex = repository("apex", Some("https://github.com/OpenThrottle/apex"), false);
        let clone = checkout_in(apex.id, "apex-scratch", CheckoutKind::Clone);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: vec![
                checkout_in(apex.id, "a-wt", CheckoutKind::Worktree),
                clone.clone(),
                checkout_in(apex.id, "main", CheckoutKind::Primary),
            ],
            repositories: vec![apex],
        });
        let v = screen.view(false);
        // The only repository's primary checkout is picked from the start.
        assert_eq!(picked(&v), ["main"]);
        assert_eq!(labels(&v), ["a-wt", "apex-scratch"]);
        let choice = &v.target_groups[0].choices[1];
        assert_eq!(choice.kind, "clone");
        assert_eq!(choice.detail, "clone · b-apex-scratch");
        assert!(!choice.is_primary_checkout);
        assert!(choice.can_toggle);
        assert_eq!(choice.id, clone.id.to_string());
    }

    fn picked(v: &ComposerView) -> Vec<&str> {
        v.picked_targets
            .iter()
            .map(|c| c.name.text.as_str())
            .collect()
    }

    fn picked_lines(v: &ComposerView) -> Vec<&str> {
        v.picked_targets
            .iter()
            .filter_map(|c| c.line.as_ref())
            .map(|l| l.text.as_str())
            .collect()
    }

    #[test]
    fn picked_folders_are_one_list_in_pick_order_and_not_in_their_groups() {
        let (mut screen, checkouts) = picker();
        let [zeta, alpha, a_wt] = ["zeta", "alpha", "a-wt"].map(|n| id_of(&checkouts, n));
        screen.update(Event::TargetToggled(zeta));
        screen.update(Event::TargetToggled(a_wt));
        let v = screen.view(false);
        assert_eq!(picked(&v), ["zeta", "a-wt"]);
        assert_eq!(picked_lines(&v), ["zeta", "alpha · b-a-wt"]);
        assert_eq!(labels(&v), ["shared", "alpha", "shared", "lost", "old"]);
        assert_eq!(group_names(&v), ["zeta", "alpha", "Other"]);

        // Starting in the other one swaps them.
        screen.update(Event::TargetMadeFirst(a_wt));
        let v = screen.view(false);
        assert_eq!(picked(&v), ["a-wt", "zeta"]);
        assert_eq!(picked_lines(&v), ["alpha", "zeta · Main checkout · b-zeta"]);

        // Back in its group, which stays open with it.
        screen.update(Event::TargetToggled(a_wt));
        let v = screen.view(false);
        assert_eq!(picked(&v), ["zeta"]);
        let group = v.target_groups.iter().find(|g| g.name == "alpha");
        let group = group.expect("alpha");
        assert!(group.expanded);
        assert_eq!(group.choices.len(), 3);
        assert_eq!(group.choices[0].id, alpha.to_string());
        assert_eq!(group.choices[1].id, a_wt.to_string());
    }

    #[test]
    fn a_group_with_every_folder_picked_is_hidden() {
        let (mut screen, checkouts) = picker();
        let in_zeta: Vec<CheckoutId> = checkouts
            .iter()
            .filter(|c| c.path.contains("zeta"))
            .map(|c| c.id)
            .collect();
        for id in &in_zeta {
            screen.update(Event::TargetToggled(*id));
        }
        assert_eq!(group_names(&screen.view(false)), ["alpha", "Other"]);
        screen.update(Event::TargetToggled(in_zeta[0]));
        assert!(group_names(&screen.view(false)).contains(&"zeta"));
    }

    #[test]
    fn the_search_leaves_the_picked_folders_and_marks_the_rest() {
        let (mut screen, checkouts) = picker();
        screen.update(Event::TargetToggled(id_of(&checkouts, "zeta")));
        screen.update(Event::TargetFilterChanged("SHARED".to_owned()));
        let v = screen.view(false);
        assert_eq!(picked(&v), ["zeta"]);
        assert!(!v.picked_targets[0].name.parts[0].matched);
        assert_eq!(labels(&v), ["shared", "shared"]);
        assert!(v.target_groups[0].choices[0].name.parts[0].matched);

        screen.update(Event::TargetFilterChanged("zzz".to_owned()));
        let v = screen.view(false);
        assert_eq!(picked(&v), ["zeta"]);
        assert_eq!(v.target_empty.as_deref(), Some("No folders match."));

        // Found by its path alone: the row shows the path. Found by its group, it stays as it is.
        screen.update(Event::TargetFilterChanged("wt/alpha/sh".to_owned()));
        let row = screen.view(false).target_groups[0].choices[0].clone();
        assert_eq!(row.line.expect("a line").text, "/wt/alpha/shared");
        screen.update(Event::TargetFilterChanged("alph".to_owned()));
        let v = screen.view(false);
        assert_eq!(
            v.target_groups[0].choices[1]
                .line
                .as_ref()
                .map(|l| l.text.as_str()),
            Some("b-a-wt")
        );
    }

    #[test]
    fn a_picked_folder_that_is_gone_says_so_and_can_be_unticked() {
        let (mut screen, mut checkouts) = ready(ChatPrefs::default());
        let [main, a] = ["main", "wt-a"].map(|n| id_of(&checkouts, n));
        screen.update(Event::TargetToggled(main));
        screen.update(Event::TargetToggled(a));
        for checkout in &mut checkouts {
            checkout.missing_since = (checkout.id == a).then_some(UnixMillis(5));
        }
        let repositories = screen.repositories.clone();
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts,
            repositories,
        });
        let v = screen.view(false);
        assert_eq!(picked_lines(&v), ["apex", "apex · Folder missing"]);
        assert!(v.picked_targets[1].missing && v.picked_targets[1].can_toggle);
        screen.update(Event::TargetToggled(a));
        let v = screen.view(false);
        assert_eq!(picked(&v), ["main"]);
        assert_eq!(labels(&v), ["wt-b"], "a missing folder is not offered");
    }

    #[test]
    fn a_remote_that_is_the_name_is_not_said_twice() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        let apex = repository("Org/apex", Some("https://github.com/Org/apex"), false);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: vec![checkout_in(apex.id, "wt", CheckoutKind::Worktree)],
            repositories: vec![apex],
        });
        assert_eq!(screen.view(false).target_groups[0].remote_label, None);
    }

    fn labels(v: &ComposerView) -> Vec<&str> {
        v.target_groups
            .iter()
            .flat_map(|g| &g.choices)
            .map(|c| c.label.as_str())
            .collect()
    }

    fn group_names(v: &ComposerView) -> Vec<&str> {
        v.target_groups.iter().map(|g| g.name.as_str()).collect()
    }

    /// Three repositories, one archived, plus a checkout of an unknown repository:
    /// `zeta` (worktree `shared`, primary `zeta`), `alpha` (primary `alpha`, worktrees `shared`
    /// and `a-wt`), `old` (archived, primary `old`) and a stray `lost`.
    pub(super) fn picker() -> (ComposerScreen, Vec<Checkout>) {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        let zeta = repository("zeta", None, false);
        let alpha = repository("alpha", Some("https://github.com/Org/Alpha"), false);
        let old = repository("old", Some("https://github.com/org/old"), true);
        let mut z_shared = checkout_in(zeta.id, "shared", CheckoutKind::Worktree);
        z_shared.path = "/wt/zeta/shared".to_owned();
        let mut a_shared = checkout_in(alpha.id, "shared", CheckoutKind::Worktree);
        a_shared.path = "/wt/alpha/shared".to_owned();
        let checkouts = vec![
            z_shared,
            checkout_in(zeta.id, "zeta", CheckoutKind::Primary),
            a_shared,
            checkout_in(alpha.id, "a-wt", CheckoutKind::Worktree),
            checkout_in(alpha.id, "alpha", CheckoutKind::Primary),
            checkout_in(old.id, "old", CheckoutKind::Primary),
            checkout("lost", CheckoutKind::Primary),
        ];
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.clone(),
            repositories: vec![zeta, alpha, old],
        });
        (screen, checkouts)
    }

    pub(super) fn id_of(checkouts: &[Checkout], name: &str) -> CheckoutId {
        checkouts
            .iter()
            .find(|c| c.display_name == name)
            .map(|c| c.id)
            .expect("checkout")
    }

    fn dictating(prefs: ChatPrefs) -> ComposerScreen {
        let (mut screen, _) = ready(prefs);
        screen.set_dictation_available(true);
        screen.set_dictation_model(crate::dictation_model::DictationModelView {
            status: crate::dictation_model::DictationModelStatus::Installed,
            ..crate::dictation_model::DictationModelView::default()
        });
        screen
    }

    fn say(screen: &mut ComposerScreen, session: u64, text: &str) {
        screen.update(Event::Dictation(dictation::Event::Finished {
            session,
            text: text.to_owned(),
        }));
    }

    #[test]
    fn dictation_inserts_the_final_transcript_into_the_draft() {
        use crate::dictation::DictationPhase;
        let mut screen = dictating(ChatPrefs::default());
        assert_eq!(
            screen.update(Event::DictationStart),
            [Effect::StartDictation { session: 1 }]
        );
        screen.update(Event::Dictation(dictation::Event::Partial {
            session: 1,
            text: "hello wor".to_owned(),
        }));
        let v = screen.view(false).dictation;
        assert_eq!(
            (v.phase, v.partial.as_str()),
            (DictationPhase::Listening, "hello wor")
        );
        assert_eq!(
            screen.view(false).draft,
            "",
            "nothing lands until the final transcript"
        );
        assert_eq!(
            screen.update(Event::DictationStop),
            [Effect::StopDictation { session: 1 }]
        );
        say(&mut screen, 1, " hello world ");
        let v = screen.view(false);
        assert_eq!(v.draft, "hello world");
        assert_eq!(v.dictation.phase, DictationPhase::Idle);

        // Appended to a draft with one space; none after trailing whitespace.
        screen.update(Event::DictationStart);
        say(&mut screen, 2, "again");
        assert_eq!(screen.view(false).draft, "hello world again");
        screen.update(Event::DraftChanged("a\n".to_owned()));
        screen.update(Event::DictationStart);
        say(&mut screen, 3, "b");
        assert_eq!(screen.view(false).draft, "a\nb");
    }

    #[test]
    fn a_dictated_draft_updates_the_send_state() {
        let mut screen = dictating(ChatPrefs::default());
        assert!(!screen.view(false).can_send);
        screen.update(Event::DictationStart);
        say(&mut screen, 1, "hello");
        // Still needs a folder, which is the draft-driven reason now rather than empty.
        assert_eq!(
            screen.view(false).send_disabled_reason.as_deref(),
            Some("Choose a folder for the agent to work in")
        );
    }

    #[test]
    fn cancel_inserts_nothing_and_a_late_result_is_stale() {
        let mut screen = dictating(ChatPrefs::default());
        screen.update(Event::DictationStart);
        let effects = screen.update(Event::DictationCancel);
        assert_eq!(effects[0], Effect::CancelDictation { session: 1 });
        assert_eq!(effects.len(), 2, "plus the usage record");
        say(&mut screen, 1, "late");
        assert_eq!(screen.view(false).draft, "");
        screen.update(Event::DictationStart);
        say(&mut screen, 1, "stale");
        assert_eq!(screen.view(false).draft, "");
        assert!(screen.view(false).dictation.can_stop);
    }

    #[test]
    fn a_failure_shows_until_the_next_start() {
        let mut screen = dictating(ChatPrefs::default());
        screen.update(Event::DictationStart);
        screen.update(Event::Dictation(dictation::Event::Failed {
            session: 1,
            message: "Microphone access is off".to_owned(),
        }));
        let v = screen.view(false).dictation;
        assert_eq!(v.error.as_deref(), Some("Microphone access is off"));
        assert!(v.can_start);
        screen.update(Event::DictationStart);
        assert_eq!(screen.view(false).dictation.error, None);
    }

    #[test]
    fn dictation_is_refused_without_an_engine_or_while_offline() {
        let mut screen = dictating(ChatPrefs::default());
        screen.set_online(false);
        assert_eq!(screen.update(Event::DictationStart), []);
        let v = screen.view(false).dictation;
        assert!(v.available && !v.can_start);
        assert_eq!(v.start_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        screen.set_online(true);

        let (mut plain, _) = ready(ChatPrefs::default());
        assert_eq!(plain.update(Event::DictationStart), []);
        assert!(!plain.view(false).dictation.available);
    }

    #[test]
    fn toggle_starts_then_stops() {
        let mut screen = dictating(ChatPrefs::default());
        assert_eq!(
            screen.update(Event::DictationToggle),
            [Effect::StartDictation { session: 1 }]
        );
        assert_eq!(
            screen.update(Event::DictationToggle),
            [Effect::StopDictation { session: 1 }]
        );
        assert_eq!(screen.update(Event::DictationToggle), []);
    }

    #[test]
    fn opening_another_chat_cancels_the_session() {
        let mut screen = dictating(ChatPrefs::default());
        screen.update(Event::DictationStart);
        let effects = screen.update(Event::Opened {
            chat_id: Some(ChatId::new_v7()),
            chat: None,
            plan_id: None,
        });
        assert_eq!(effects[0], Effect::CancelDictation { session: 1 });
        assert!(matches!(
            &effects[1],
            Effect::RecordDictation { record } if record.outcome == DictationOutcome::Cancelled
        ));
        say(&mut screen, 1, "wrong chat");
        assert_eq!(screen.view(false).draft, "");
        assert_eq!(
            screen.update(Event::Opened {
                chat_id: None,
                chat: None,
                plan_id: None,
            }),
            [Effect::LoadNewThreadDefaults]
        );
    }

    /// A dictating composer on a fake clock the test moves, ready to send.
    fn timed() -> (ComposerScreen, Arc<AtomicI64>, CheckoutId) {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.set_dictation_available(true);
        screen.set_dictation_model(crate::dictation_model::DictationModelView {
            status: crate::dictation_model::DictationModelStatus::Installed,
            ..crate::dictation_model::DictationModelView::default()
        });
        let now = Arc::new(AtomicI64::new(10_000));
        let clock = Arc::clone(&now);
        screen.set_clock(Clock::from_fn(move || clock.load(Ordering::SeqCst)));
        let main = id_of(&checkouts, "main");
        screen.update(Event::TargetToggled(main));
        (screen, now, main)
    }

    /// The usage records among `effects`.
    fn records(effects: &[Effect]) -> Vec<DictationRecord> {
        effects
            .iter()
            .filter_map(|e| match e {
                Effect::RecordDictation { record } => Some(record.clone()),
                _ => None,
            })
            .collect()
    }

    /// One whole session that ends with `text`: starts at the clock's time, ends 3 s later.
    fn dictate(
        screen: &mut ComposerScreen,
        now: &AtomicI64,
        session: u64,
        text: &str,
    ) -> Vec<Effect> {
        screen.update(Event::DictationStart);
        now.fetch_add(3_000, Ordering::SeqCst);
        screen.update(Event::Dictation(dictation::Event::Finished {
            session,
            text: text.to_owned(),
        }))
    }

    #[test]
    fn a_cancelled_session_is_recorded_with_its_duration() {
        let (mut screen, now, _) = timed();
        screen.update(Event::DictationStart);
        now.fetch_add(1_500, Ordering::SeqCst);
        let [record] = records(&screen.update(Event::DictationCancel))
            .try_into()
            .expect("one record");
        assert_eq!(
            record,
            DictationRecord {
                at_ms: 10_000,
                field: "chat_composer".to_owned(),
                duration_ms: 1_500,
                words: 0,
                outcome: DictationOutcome::Cancelled,
                sent: None,
                edited_before_send: None,
            }
        );
        assert_eq!(
            screen.update(Event::DictationCancel),
            [],
            "nothing to cancel"
        );
    }

    #[test]
    fn a_failed_or_empty_session_is_recorded_and_partials_are_not() {
        let (mut screen, now, _) = timed();
        screen.update(Event::DictationStart);
        let partial = screen.update(Event::Dictation(dictation::Event::Partial {
            session: 1,
            text: "hi".to_owned(),
        }));
        assert_eq!(partial, []);
        now.fetch_add(2_000, Ordering::SeqCst);
        let effects = screen.update(Event::Dictation(dictation::Event::Failed {
            session: 1,
            message: "no mic".to_owned(),
        }));
        let [failed] = records(&effects).try_into().expect("one record");
        assert_eq!(
            (failed.outcome, failed.duration_ms, failed.words),
            (DictationOutcome::Failed, 2_000, 0)
        );
        let effects = dictate(&mut screen, &now, 2, "  ");
        let [empty] = records(&effects).try_into().expect("one record");
        assert_eq!(
            (empty.outcome, empty.at_ms, empty.duration_ms),
            (DictationOutcome::Empty, 12_000, 3_000)
        );
        // A report for a session that is over records nothing.
        assert_eq!(
            screen.update(Event::Dictation(dictation::Event::Failed {
                session: 2,
                message: "late".to_owned()
            })),
            []
        );
    }

    #[test]
    fn an_inserted_session_waits_for_the_send_and_reports_an_unedited_draft() {
        let (mut screen, now, _) = timed();
        let effects = dictate(&mut screen, &now, 1, "add a  test now");
        assert_eq!(
            records(&effects),
            [],
            "held until the draft's fate is known"
        );
        let effects = screen.update(Event::SendTapped);
        let [record] = records(&effects).try_into().expect("one record");
        assert_eq!(
            record,
            DictationRecord {
                at_ms: 10_000,
                field: "chat_composer".to_owned(),
                duration_ms: 3_000,
                words: 4,
                outcome: DictationOutcome::Inserted,
                sent: Some(true),
                edited_before_send: Some(false),
            }
        );
        assert!(matches!(effects.last(), Some(Effect::SendChat { .. })));
        // Recorded once.
        screen.update(Event::DraftChanged("again".to_owned()));
        assert_eq!(records(&screen.update(Event::SendTapped)), []);
    }

    #[test]
    fn an_edited_draft_is_reported_edited_and_whitespace_alone_is_not_an_edit() {
        let (mut screen, now, _) = timed();
        dictate(&mut screen, &now, 1, "fix the bug");
        screen.update(Event::DraftChanged("please fix the bug".to_owned()));
        let [record] = records(&screen.update(Event::SendTapped))
            .try_into()
            .expect("one record");
        assert_eq!(
            (record.sent, record.edited_before_send),
            (Some(true), Some(true))
        );

        let (mut screen, now, _) = timed();
        dictate(&mut screen, &now, 1, "fix the bug");
        screen.update(Event::DraftChanged("fix the bug \n".to_owned()));
        let [record] = records(&screen.update(Event::SendTapped))
            .try_into()
            .expect("one record");
        assert_eq!(record.edited_before_send, Some(false));
    }

    #[test]
    fn leaving_the_conversation_records_the_insert_as_not_sent() {
        let (mut screen, now, _) = timed();
        dictate(&mut screen, &now, 1, "one two");
        screen.update(Event::DraftChanged("one two three".to_owned()));
        let effects = screen.update(Event::Opened {
            chat_id: Some(ChatId::new_v7()),
            chat: None,
            plan_id: None,
        });
        let [record] = records(&effects).try_into().expect("one record");
        assert_eq!(
            (record.outcome, record.sent, record.edited_before_send),
            (DictationOutcome::Inserted, Some(false), Some(true))
        );
        assert_eq!(
            records(&screen.update(Event::SendTapped)),
            [],
            "already settled"
        );
    }

    #[test]
    fn a_second_insert_settles_the_first_without_a_send() {
        let (mut screen, now, _) = timed();
        dictate(&mut screen, &now, 1, "first part");
        screen.update(Event::DraftChanged("first part, edited".to_owned()));
        let effects = dictate(&mut screen, &now, 2, "second");
        let [first] = records(&effects).try_into().expect("one record");
        assert_eq!(
            (first.words, first.sent, first.edited_before_send),
            (2, None, Some(true))
        );
        assert_eq!(screen.view(false).draft, "first part, edited second");
        let [second] = records(&screen.update(Event::SendTapped))
            .try_into()
            .expect("one record");
        assert_eq!(
            (second.words, second.sent, second.edited_before_send),
            (1, Some(true), Some(false))
        );
    }

    #[test]
    fn a_record_never_carries_the_transcript_or_the_draft() -> anyhow::Result<()> {
        let (mut screen, now, _) = timed();
        screen.update(Event::DraftChanged("topsecretdraft".to_owned()));
        let mut all = dictate(&mut screen, &now, 1, "hushhush words");
        all.extend(screen.update(Event::DraftChanged(
            "topsecretdraft hushhush words more".to_owned(),
        )));
        all.extend(screen.update(Event::SendTapped));
        screen.update(Event::DictationStart);
        all.extend(screen.update(Event::DictationCancel));
        let json = serde_json::to_string(&records(&all))?;
        assert!(json.contains("inserted") && json.contains("cancelled"));
        assert!(
            !json.contains("hushhush") && !json.contains("topsecret"),
            "{json}"
        );
        Ok(())
    }

    #[test]
    fn the_pickers_come_from_the_capabilities_with_the_drivers_defaults() {
        let (screen, _) = ready(ChatPrefs::default());
        let v = screen.view(false);
        assert!(v.ready);
        assert_eq!(v.driver_name, "Claude Code");
        assert_eq!(
            v.models
                .iter()
                .filter(|m| m.selected)
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["opus"]
        );
        assert_eq!(
            v.efforts
                .iter()
                .filter(|m| m.selected)
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["medium"]
        );
        assert_eq!(v.access_modes.len(), 4);
        assert!(v.access_modes[0].selected && !v.access_modes[0].elevated);
        assert!(v.access_modes[3].elevated);
        assert_eq!(v.access_modes[2].access, ChatAccess::Auto);
        // Primary first, then worktrees by name.
        assert_eq!(labels(&v), ["main", "wt-a", "wt-b"]);
        assert_eq!(v.target_count_label, "Up to 2");
        let choices = &v.target_groups[0].choices;
        assert!(choices[0].is_primary_checkout);
        assert_eq!(choices[0].detail, "primary · b-main");
        assert_eq!(choices[0].kind, "primary");
        assert_eq!(choices[0].branch.as_deref(), Some("b-main"));
        assert_eq!(choices[0].path_label, "/work/main");
        assert_eq!((v.max_targets, v.target_required), (2, true));
        assert!(!v.can_remember_access);
    }

    #[test]
    fn targets_are_a_capped_ordered_multi_select_and_send_needs_one() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let [main, a, b] = ["main", "wt-a", "wt-b"].map(|n| id_of(&checkouts, n));
        screen.update(Event::DraftChanged("hello".to_owned()));
        let v = screen.view(false);
        assert!(!v.can_send);
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Choose a folder for the agent to work in")
        );

        screen.update(Event::TargetToggled(a));
        screen.update(Event::TargetToggled(main));
        assert_eq!(
            screen.update(Event::TargetToggled(b)),
            [],
            "capped at the driver's maximum"
        );
        let v = screen.view(false);
        assert_eq!(
            v.picked_targets
                .iter()
                .map(|t| (t.label.as_str(), t.position))
                .collect::<Vec<_>>(),
            [("wt-a", Some(1)), ("main", Some(2))]
        );
        assert!(v.picked_targets.iter().all(|t| t.can_toggle));
        let [left] = &v.target_groups[0].choices[..] else {
            panic!("one folder is not picked");
        };
        assert!(!left.can_toggle);
        assert_eq!(left.disabled_reason.as_deref(), Some("At most 2 folders"));
        // The limit is said once.
        assert_eq!(left.line.as_ref().map(|l| l.text.as_str()), Some("b-wt-b"));
        assert_eq!(v.target_count_label, "2 of 2");
        assert_eq!(
            v.target_note.as_deref(),
            Some("Untick one to pick another.")
        );
        assert!(v.can_send);

        // Make the primary checkout the working directory.
        screen.update(Event::TargetMadeFirst(main));
        assert_eq!(screen.targets, [main, a]);
        screen.update(Event::TargetToggled(a));
        assert_eq!(screen.targets, [main]);
        assert_eq!(screen.view(false).target_note, None);
    }

    #[test]
    fn sending_builds_the_turn_settings_and_clears_the_draft_when_it_lands() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        screen.update(Event::TargetToggled(main));
        screen.update(Event::ModelSelected("sonnet".to_owned()));
        screen.update(Event::EffortSelected("high".to_owned()));
        screen.update(Event::AccessSelected(ChatAccess::AutoAcceptEdits));
        assert_eq!(
            screen.update(Event::ModelSelected("gpt".to_owned())),
            [],
            "not offered"
        );
        screen.update(Event::DraftChanged("  fix it  ".to_owned()));
        let effects = screen.update(Event::SendTapped);
        assert_eq!(
            effects,
            [Effect::SendChat {
                token: 1,
                chat_id: None,
                prompt: "fix it".to_owned(),
                driver: Some("claude".to_owned()),
                settings: TurnSettings {
                    command_run_id: None,
                    subject: None,
                    model: Some("sonnet".to_owned()),
                    effort: Some("high".to_owned()),
                    access: Some(ChatAccess::AutoAcceptEdits),
                    targets: Some(vec![main]),
                    worktree: None,
                    plan_id: None,
                    browser: None,
                    browser_profile_id: None,
                    devices: None,
                    goal: None,
                },
                attachments: Vec::new(),
                environment: None,
                secrets: Vec::new(),
            }]
        );
        assert!(screen.view(false).sending && !screen.view(false).can_send);
        assert_eq!(screen.update(Event::SendTapped), [], "no double send");

        let created = chat("fix it", 1, false);
        screen.update(Event::Sent {
            token: 1,
            chat: created.clone(),
        });
        let v = screen.view(false);
        assert!(v.draft.is_empty() && !v.sending);
        // The next send goes to the chat it created, and does not name a driver.
        screen.update(Event::DraftChanged("more".to_owned()));
        let effects = screen.update(Event::SendTapped);
        assert!(matches!(
            &effects[0],
            Effect::SendChat { chat_id: Some(id), driver: None, token: 2, .. } if *id == created.id
        ));
    }

    #[test]
    fn a_failed_send_keeps_the_draft_and_says_why() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::DraftChanged("hello".to_owned()));
        screen.update(Event::SendTapped);
        screen.update(Event::SendFailed {
            token: 1,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no such folder"),
        });
        let v = screen.view(false);
        assert_eq!(v.draft, "hello");
        assert_eq!(v.error.as_deref(), Some("no such folder"));
        assert!(v.can_send);
    }

    #[test]
    fn choices_are_remembered_per_driver_and_elevated_access_drops_in_a_new_session() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        screen.update(Event::TargetToggled(main));
        screen.update(Event::ModelSelected("sonnet".to_owned()));
        let effects = screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected a save, got {effects:?}");
        };
        let saved = prefs.driver("claude").expect("driver prefs");
        assert_eq!(saved.access, ChatAccess::FullAccess);
        assert_eq!(saved.model.as_deref(), Some("sonnet"));
        assert_eq!(saved.targets, [main]);
        assert!(screen.view(false).can_remember_access);
        let full = screen.view(false).warning;
        assert!(full.is_some(), "full access on a primary checkout warns");

        // Next session: model and targets come back, elevated access does not.
        let (next, _) = ready_with(prefs.clone().for_new_session(), &checkouts);
        let v = next.view(false);
        assert!(v.access_modes[0].selected);
        assert_eq!(
            v.models.iter().find(|m| m.selected).map(|m| m.id.as_str()),
            Some("sonnet")
        );
        assert!(v.picked_targets[0].selected);
        assert!(v.warning.is_none());

        // Ticking "remember" keeps it.
        screen.update(Event::RememberChanged(true));
        let Some(Effect::SaveChatPrefs { prefs }) =
            screen.update(Event::EffortSelected("low".to_owned())).pop()
        else {
            panic!("expected a save");
        };
        let (kept, _) = ready_with(prefs.for_new_session(), &checkouts);
        assert!(kept.view(false).access_modes[3].selected);
    }

    fn ready_with(prefs: ChatPrefs, checkouts: &[Checkout]) -> (ComposerScreen, ()) {
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.to_vec(),
            repositories: Vec::new(),
        });
        (screen, ())
    }

    #[test]
    fn a_chat_whose_driver_is_not_registered_is_read_only() {
        let (mut screen, _) = ready(ChatPrefs::default());
        let mut grok = chat("imported", 1, false);
        grok.driver = "grok".to_owned();
        screen.update(Event::Opened {
            chat_id: Some(grok.id),
            chat: Some(grok),
            plan_id: None,
        });
        screen.update(Event::DraftChanged("hello".to_owned()));
        let v = screen.view(false);
        assert!(!v.can_send);
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Grok threads are read-only in this version")
        );
        assert_eq!(
            screen.driver, "grok",
            "never relabelled as the first driver"
        );
        assert_eq!(screen.update(Event::SendTapped), [], "nothing is sent");

        // A new chat is unaffected, and so is a chat on a registered driver.
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        screen.update(Event::DraftChanged("hello".to_owned()));
        assert_eq!(
            screen.view(false).send_disabled_reason.as_deref(),
            Some("Choose a folder for the agent to work in")
        );
    }

    fn browser_status(installed: bool, used: bool) -> BrowserStatus {
        BrowserStatus {
            installed: installed.then(|| ot_client::BrowserInstall {
                name: "Google Chrome".to_owned(),
                path: "/Applications/Google Chrome.app".to_owned(),
            }),
            profile: ot_client::BrowserLocation::new(
                None,
                "/Users/me/.openthrottle/browser".into(),
            ),
            running: false,
            debugging_port: None,
            profile_used: used,
            allowed_sites: Vec::new(),
        }
    }

    #[test]
    fn a_new_thread_has_no_browser_and_turning_it_on_rides_the_first_send() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        screen.update(Event::TargetToggled(main));
        screen.update(Event::BrowserStatusLoaded(browser_status(true, true)));
        let off = screen.view(false).browser;
        assert!(!off.enabled && off.can_toggle && off.hint.is_none());
        assert_eq!(off.disabled_reason, None);

        // On a new thread the toggle is composer state: no request goes out.
        assert_eq!(screen.update(Event::BrowserToggled(true)), []);
        assert!(screen.view(false).browser.enabled);
        screen.update(Event::DraftChanged("look it up".to_owned()));
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { settings, .. }] = sent.as_slice() else {
            panic!("one send, got {sent:?}");
        };
        assert_eq!(settings.browser, Some(true));

        // Another new thread starts with it off, and sends no value.
        let (mut fresh, checkouts) = ready(ChatPrefs::default());
        fresh.update(Event::TargetToggled(id_of(&checkouts, "main")));
        fresh.update(Event::DraftChanged("hi".to_owned()));
        let sent = fresh.update(Event::SendTapped);
        let [Effect::SendChat { settings, .. }] = sent.as_slice() else {
            panic!("one send, got {sent:?}");
        };
        assert_eq!(settings.browser, None);
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert!(!screen.view(false).browser.enabled, "never remembered");
    }

    fn browser_profile(name: &str, is_default: bool) -> BrowserProfile {
        let id = BrowserProfileId::new_v7();
        BrowserProfile {
            id,
            name: name.to_owned(),
            location: ot_client::BrowserLocation::new(None, format!("/Users/me/{id}")),
            is_default,
            original: is_default,
        }
    }

    #[test]
    fn the_profile_picker_shows_with_several_profiles_and_a_new_threads_pick_rides_its_send() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::BrowserStatusLoaded(browser_status(true, true)));
        let first = browser_profile("Default", true);
        screen.update(Event::BrowserProfilesLoaded(vec![first.clone()]));
        assert!(
            !screen.view(false).browser_profile.visible,
            "one profile: nothing to pick"
        );

        let work = browser_profile("Work", false);
        screen.update(Event::BrowserProfilesLoaded(vec![
            first.clone(),
            work.clone(),
        ]));
        let picker = screen.view(false).browser_profile;
        assert!(picker.visible && picker.can_change);
        assert_eq!(picker.label, "Default");
        assert_eq!(picker.options.len(), 2);
        assert_eq!(picker.options[0].detail, "Default profile");
        assert!(picker.options[0].selected && !picker.options[1].selected);

        // A new thread keeps the pick until its first send, and sends it with the browser on.
        assert_eq!(
            screen.update(Event::BrowserProfileSelected(Some(work.id))),
            []
        );
        assert_eq!(screen.view(false).browser_profile.label, "Work");
        screen.update(Event::BrowserToggled(true));
        screen.update(Event::DraftChanged("look it up".to_owned()));
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { settings, .. }] = sent.as_slice() else {
            panic!("one send, got {sent:?}");
        };
        assert_eq!(settings.browser_profile_id, Some(work.id));
    }

    #[test]
    fn an_existing_threads_profile_pick_saves_the_chat_and_a_refusal_goes_back() {
        let (mut screen, _) = ready(ChatPrefs::default());
        let first = browser_profile("Default", true);
        let work = browser_profile("Work", false);
        screen.update(Event::BrowserProfilesLoaded(vec![
            first.clone(),
            work.clone(),
        ]));
        let existing = chat("old", 1, false);
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing.clone()),
            plan_id: None,
        });
        let picker = screen.view(false).browser_profile;
        assert!(picker.description.contains("next turn"));
        assert_eq!(
            screen.update(Event::BrowserProfileSelected(Some(work.id))),
            [Effect::SetChatBrowserProfile {
                chat_id: existing.id,
                profile: Some(work.id)
            }]
        );
        screen.update(Event::BrowserProfileSaveFailed {
            chat_id: existing.id,
            failure: ClientFailure::new(
                crate::client::FailureKind::NotFound,
                "browser profile not found",
            ),
        });
        assert_eq!(screen.view(false).browser_profile.label, "Default");

        // Picking the default profile follows the default: it saves no profile.
        let mut saved = existing.clone();
        saved.browser_profile_id = Some(work.id);
        screen.update(Event::BrowserProfileSaved(saved));
        assert_eq!(screen.view(false).browser_profile.label, "Work");
        assert_eq!(
            screen.update(Event::BrowserProfileSelected(Some(first.id))),
            [Effect::SetChatBrowserProfile {
                chat_id: existing.id,
                profile: None
            }]
        );
    }

    #[test]
    fn the_devices_switch_rides_a_new_threads_first_send_and_is_never_remembered() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        assert!(!screen.view(false).devices.enabled);
        assert_eq!(screen.update(Event::DevicesToggled(true)), []);
        assert!(screen.view(false).devices.enabled);
        screen.update(Event::DraftChanged("tap it".to_owned()));
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { settings, .. }] = sent.as_slice() else {
            panic!("one send, got {sent:?}");
        };
        assert_eq!(settings.devices, Some(true));
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert!(!screen.view(false).devices.enabled, "never remembered");
    }

    #[test]
    fn an_existing_threads_devices_switch_saves_the_chat() {
        let (mut screen, _) = ready(ChatPrefs::default());
        let mut existing = chat("old", 1, false);
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing.clone()),
            plan_id: None,
        });
        let save = |devices| Effect::SetChatDevices {
            chat_id: existing.id,
            devices,
        };
        assert_eq!(screen.update(Event::DevicesToggled(true)), [save(true)]);
        assert_eq!(screen.update(Event::DevicesToggled(true)), [], "no change");
        let off = save(false);
        existing.devices = true;
        screen.update(Event::DevicesSaved(existing.clone()));
        assert_eq!(screen.update(Event::DevicesToggled(false)), [off]);
        screen.update(Event::DevicesSaveFailed {
            chat_id: existing.id,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no"),
        });
        assert!(screen.view(false).devices.enabled, "it goes back");
    }

    #[test]
    fn the_devices_switch_says_where_agents_are_allowed_and_how_one_without_mcp_does_it() {
        let mut screen = three_drivers(ChatPrefs::default());
        let on = screen.devices_view(Some(true));
        assert!(on.can_toggle && on.hint.is_none());

        // Off for all agents: nothing to turn on here, but a thread that has it may let go.
        let off = screen.devices_view(Some(false));
        assert!(!off.can_toggle);
        assert_eq!(off.disabled_reason.as_deref(), Some(DEVICES_OFF_REASON));
        screen.update(Event::DevicesToggled(true));
        let had = screen.devices_view(Some(false));
        assert!(had.enabled && had.can_toggle);
        assert_eq!(had.hint.as_deref(), Some(DEVICES_OFF_REASON));

        // An agent without MCP servers has `ot device`, so the switch stays usable, and on.
        screen.update(Event::DriverSelected("codex".to_owned()));
        let cli = screen.devices_view(Some(true));
        assert!(cli.enabled && cli.can_toggle);
        assert_eq!(cli.hint.as_deref(), Some(DEVICES_NO_MCP_REASON));
        assert!(DEVICES_NO_MCP_REASON.contains("ot device"));
    }

    #[test]
    fn a_driver_without_mcp_keeps_the_browser_off_and_says_why() {
        let mut screen = three_drivers(ChatPrefs::default());
        screen.update(Event::BrowserStatusLoaded(browser_status(true, false)));
        assert_eq!(screen.update(Event::BrowserToggled(true)), []);
        assert!(screen.view(false).browser.enabled, "claude takes it");

        // Switching the new thread to a driver without MCP servers turns it off.
        screen.update(Event::DriverSelected("codex".to_owned()));
        let off = screen.view(false).browser;
        assert!(!off.enabled && !off.can_toggle && off.hint.is_none());
        assert_eq!(off.disabled_reason.as_deref(), Some(BROWSER_NO_MCP_REASON));
        assert_eq!(screen.update(Event::BrowserToggled(true)), []);
        assert!(!screen.view(false).browser.enabled);

        // And back on a driver that has them, it stays off until turned on again.
        screen.update(Event::DriverSelected("claude".to_owned()));
        let back = screen.view(false).browser;
        assert!(!back.enabled && back.can_toggle);
        assert_eq!(back.disabled_reason, None);
    }

    #[test]
    fn an_existing_threads_toggle_saves_the_chat_and_follows_its_row() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let mut existing = chat("old", 1, false);
        existing.targets = vec![id_of(&checkouts, "wt-a")];
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing.clone()),
            plan_id: None,
        });
        assert!(!screen.view(false).browser.enabled);
        assert_eq!(
            screen.update(Event::BrowserToggled(true)),
            [Effect::SetChatBrowser {
                chat_id: existing.id,
                browser: true
            }]
        );
        assert!(screen.view(false).browser.enabled);
        assert_eq!(screen.update(Event::BrowserToggled(true)), [], "no change");
        existing.browser = true;
        screen.update(Event::BrowserSaved(existing.clone()));
        assert!(screen.view(false).browser.enabled);
        // A failed save puts the toggle back.
        screen.update(Event::BrowserToggled(false));
        screen.update(Event::BrowserSaveFailed {
            chat_id: existing.id,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "no"),
        });
        assert!(screen.view(false).browser.enabled);
        // A chat that arrives with it on shows it on, and its send names no browser.
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        screen.update(Event::DraftChanged("go".to_owned()));
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { settings, .. }] = sent.as_slice() else {
            panic!("one send, got {sent:?}");
        };
        assert_eq!(settings.browser, None);
    }

    #[test]
    fn the_toggle_is_disabled_offline_and_without_an_installed_browser() {
        let (mut screen, _) = ready(ChatPrefs::default());
        screen.update(Event::BrowserStatusLoaded(browser_status(false, false)));
        let view = screen.view(false).browser;
        assert!(!view.can_toggle);
        assert_eq!(
            view.disabled_reason.as_deref(),
            Some(crate::browser_settings::NOT_INSTALLED)
        );
        assert_eq!(screen.update(Event::BrowserToggled(true)), []);
        assert!(!screen.view(false).browser.enabled);

        screen.update(Event::BrowserStatusLoaded(browser_status(true, true)));
        assert!(screen.view(false).browser.can_toggle);
        screen.update(Event::BrowserToggled(true));
        screen.set_online(false);
        let view = screen.view(false).browser;
        assert!(!view.can_toggle);
        assert_eq!(view.disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(screen.update(Event::BrowserToggled(false)), []);
        assert!(screen.view(false).browser.enabled);
    }

    #[test]
    fn a_profile_never_opened_is_a_hint_not_a_disabled_reason() {
        let (mut screen, _) = ready(ChatPrefs::default());
        screen.update(Event::BrowserStatusLoaded(browser_status(true, false)));
        let view = screen.view(false).browser;
        assert!(view.can_toggle && view.disabled_reason.is_none());
        assert_eq!(view.hint.as_deref(), Some(BROWSER_UNSIGNED_HINT));
        assert!(screen.update(Event::BrowserToggled(true)).is_empty());
        assert!(screen.view(false).browser.enabled);
        screen.update(Event::BrowserStatusLoaded(browser_status(true, true)));
        assert_eq!(screen.view(false).browser.hint, None);
    }

    #[test]
    fn the_warning_needs_full_access_and_a_primary_target() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let [main, a] = ["main", "wt-a"].map(|n| id_of(&checkouts, n));
        screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        screen.update(Event::TargetToggled(a));
        assert!(
            screen.view(false).warning.is_none(),
            "a worktree is isolated"
        );
        screen.update(Event::TargetToggled(main));
        assert!(screen.view(false).warning.is_some());
        screen.update(Event::AccessSelected(ChatAccess::AutoAcceptEdits));
        assert!(screen.view(false).warning.is_none());
    }

    #[test]
    fn an_existing_chat_starts_from_its_own_settings_and_keeps_drafts_per_chat() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let a = id_of(&checkouts, "wt-a");
        let mut existing = chat("old", 1, false);
        existing.model = Some("sonnet".to_owned());
        existing.effort = Some("low".to_owned());
        existing.access = ChatAccess::FullAccess;
        existing.targets = vec![a, CheckoutId::new_v7()];

        screen.update(Event::DraftChanged("new chat draft".to_owned()));
        // The row is not known yet: prefs for now, the chat's own settings once it arrives.
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: None,
            plan_id: None,
        });
        assert!(screen.view(false).draft.is_empty());
        screen.update(Event::DraftChanged("half a thought".to_owned()));
        screen.update(Event::ChatLoaded(existing.clone()));
        let v = screen.view(false);
        assert_eq!(
            v.models.iter().find(|m| m.selected).map(|m| m.id.as_str()),
            Some("sonnet")
        );
        assert!(
            v.access_modes[0].selected,
            "elevated access does not carry over unremembered"
        );
        assert_eq!(screen.targets, [a], "unknown checkouts are dropped");
        assert_eq!(v.draft, "half a thought");

        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert_eq!(screen.view(false).draft, "new chat draft");
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        assert_eq!(screen.view(false).draft, "half a thought");
    }

    #[test]
    fn the_send_hint_and_label_follow_the_turn_and_a_waiting_request() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::DraftChanged("go".to_owned()));
        let idle = screen.view(false);
        assert_eq!(idle.send_label, "Send");
        assert!(idle.placeholder.starts_with("Message "));
        assert!(idle.placeholder.contains('@'));
        let busy = screen.view(true);
        assert_eq!(busy.send_label, "Queue");
        assert_eq!(idle.send_hint, "Send");
        assert!(busy.send_hint.starts_with("Queue: sends after this turn"));
        assert!(busy.placeholder.contains("Queue a message"));
        // A pending request: the send still queues, for after, and no steering is offered.
        let mut waiting = busy;
        waiting.mark_waiting_on_request();
        assert_eq!(waiting.send_label, "Queue for after");
        assert!(
            waiting
                .send_hint
                .starts_with("Queue: sends after you answer")
        );
        assert!(waiting.will_queue && waiting.can_send);
        assert!(waiting.placeholder.contains("request"));
    }

    #[test]
    fn the_agent_summary_joins_the_agent_model_and_effort_that_are_set() {
        let choice = |label: &str, selected: bool| ChoiceView {
            id: label.to_lowercase(),
            label: label.to_owned(),
            selected,
        };
        let models = [choice("Opus", true), choice("Sonnet", false)];
        let efforts = [choice("medium", true)];
        assert_eq!(
            agent_summary("Claude Code", &models, &efforts),
            "Claude Code \u{b7} Opus \u{b7} medium"
        );
        assert_eq!(agent_summary("Claude Code", &[], &[]), "Claude Code");
        assert_eq!(agent_summary("", &models, &[]), "Opus");
        assert_eq!(agent_summary("", &[], &[]), "");
    }

    #[test]
    fn the_model_chip_names_the_model_and_lights_a_bar_per_effort_step() {
        let choice = |label: &str, selected: bool| ChoiceView {
            id: label.to_lowercase(),
            label: label.to_owned(),
            selected,
        };
        let models = [choice("Opus", true), choice("Sonnet", false)];
        let efforts = [
            choice("low", false),
            choice("medium", true),
            choice("high", false),
        ];
        let chip = model_chip("Claude Code", None, &models, &efforts, false);
        assert_eq!(chip.label, "Opus");
        assert_eq!((chip.effort_level, chip.effort_steps), (2, 3));
        assert_eq!(chip.title, "Claude Code \u{b7} Opus \u{b7} medium");
        // No model chosen: the agent's default, else the agent, else a word.
        let unchosen = [choice("Opus", false)];
        assert_eq!(
            model_chip("Claude Code", Some("Sonnet"), &unchosen, &[], false).label,
            "Sonnet"
        );
        let chip = model_chip("Claude Code", None, &unchosen, &[], true);
        assert_eq!(chip.label, "Claude Code");
        assert_eq!((chip.effort_level, chip.effort_steps), (0, 0));
        assert!(chip.warn);
        assert_eq!(model_chip("", None, &[], &[], false).label, "Agent");
    }

    #[test]
    fn the_access_shield_turns_risky_only_with_the_warning() {
        let mode = |access, label: &str, selected| AccessChoiceView {
            access,
            label: label.to_owned(),
            description: "what it does".to_owned(),
            selected,
            elevated: access == ChatAccess::FullAccess,
        };
        let modes = [
            mode(ChatAccess::Supervised, "Ask first", false),
            mode(ChatAccess::FullAccess, "Full access", true),
        ];
        let calm = access_shield(&modes, None, None, AccessPlace::default());
        assert_eq!(calm.label, "Full access");
        assert_eq!(calm.title, "Full access: what it does");
        assert!(!calm.risky);
        let primary = AccessPlace {
            place: "apex · main".to_owned(),
            kind: Some("Primary checkout"),
            on_primary: true,
            ..AccessPlace::default()
        };
        let risky = access_shield(&modes, Some(FULL_ACCESS_WARNING), None, primary);
        assert!(risky.risky);
        assert!(risky.title.ends_with(FULL_ACCESS_WARNING));
        assert_eq!(
            risky.accessible_name,
            "Access: Full access, on the primary checkout apex · main"
        );
        assert!(risky.can_offer_move);
        assert_eq!(
            access_shield(&[], None, None, AccessPlace::default()).label,
            "Access"
        );
    }

    #[test]
    fn a_default_mode_seeds_a_new_thread_until_the_user_picks_one() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        screen.update(Event::AccessDefaultsLoaded(AccessDefaults {
            global: Some(ChatAccess::Supervised),
            repositories: vec![RepositoryAccessDefault {
                repository_id: checkouts[1].repository_id,
                access: Some(ChatAccess::Auto),
                from_project: false,
            }],
        }));
        screen.update(Event::TargetToggled(main));
        let view = screen.view(false);
        assert_eq!(view.access_shield.label, "Auto");
        assert_eq!(
            view.access_note.as_deref(),
            Some("Default for this repository")
        );
        // The daemon applies it, and it is not remembered as the agent's own.
        screen.update(Event::DraftChanged("go".to_owned()));
        assert_eq!(
            screen.prefs.driver("claude").map(|p| p.access),
            Some(ChatAccess::Supervised)
        );
        let sent = |effects: Vec<Effect>| {
            effects.into_iter().find_map(|e| match e {
                Effect::SendChat { settings, .. } => Some(settings.access),
                _ => None,
            })
        };
        assert_eq!(sent(screen.update(Event::SendTapped)), Some(None));

        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::AccessDefaultsLoaded(AccessDefaults {
            global: Some(ChatAccess::FullAccess),
            repositories: Vec::new(),
        }));
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::AccessSelected(ChatAccess::Supervised));
        let view = screen.view(false);
        assert_eq!(view.access_shield.label, "Supervised");
        assert_eq!(view.access_note, None);
        screen.update(Event::DraftChanged("go".to_owned()));
        assert_eq!(
            sent(screen.update(Event::SendTapped)),
            Some(Some(ChatAccess::Supervised))
        );
    }

    #[test]
    fn a_default_below_everything_the_agent_offers_asks_the_user_to_pick() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let mut only_full = caps();
        only_full.access_modes = vec![ChatAccess::FullAccess];
        screen.capabilities = vec![only_full];
        screen.update(Event::AccessDefaultsLoaded(AccessDefaults {
            global: Some(ChatAccess::Supervised),
            repositories: Vec::new(),
        }));
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::DraftChanged("go".to_owned()));
        let view = screen.view(false);
        assert!(!view.can_send);
        assert!(view.access_modes.iter().all(|m| !m.selected));
        assert!(
            view.send_disabled_reason
                .is_some_and(|r| r.ends_with("pick an access level"))
        );
        screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        assert!(screen.view(false).can_send);
    }

    #[test]
    fn the_shield_is_risky_only_for_full_access_on_the_primary_checkout() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        let repository = checkouts[1].repository_id;
        screen.update(Event::TargetToggled(main));
        let shield = screen.view(false).access_shield;
        assert!(!shield.risky, "supervised on the primary is calm");
        assert_eq!(shield.place_kind.as_deref(), Some("Primary checkout"));
        assert_eq!(
            shield.move_repository_id,
            Some(repository.to_string()),
            "a new thread on the primary can move to a worktree"
        );

        screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        let shield = screen.view(false).access_shield;
        assert!(shield.risky);
        assert!(shield.accessible_name.contains("Full access"));
        assert!(shield.accessible_name.contains("primary checkout"));

        // Moving to a worktree (the picker's own toggle) calms it, though the target stays.
        screen.update(Event::WorktreeRepositoryToggled(repository));
        let view = screen.view(false);
        assert!(!view.access_shield.risky);
        assert!(view.warning.is_none());
        assert_eq!(view.access_shield.place, "New worktree of apex");
        assert!(!view.access_shield.can_offer_move);

        // Full access on a worktree is calm too.
        screen.update(Event::WorktreeRepositoryToggled(repository));
        screen.update(Event::TargetToggled(main));
        screen.update(Event::TargetToggled(id_of(&checkouts, "wt-a")));
        let shield = screen.view(false).access_shield;
        assert!(!shield.risky);
        assert_eq!(shield.place_kind.as_deref(), Some("Worktree"));
        assert!(shield.move_repository_id.is_none());
    }

    #[test]
    fn it_is_disabled_offline_and_queues_while_a_turn_runs() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.update(Event::DraftChanged("go".to_owned()));
        let v = screen.view(true);
        assert!(v.can_send && v.will_queue);
        assert_eq!(v.send_label, "Queue");
        assert_eq!(screen.view(false).send_label, "Send");

        screen.set_online(false);
        let v = screen.view(false);
        assert!(!v.can_send && !v.can_edit);
        assert_eq!(v.send_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(
            v.target_groups
                .iter()
                .flat_map(|g| &g.choices)
                .all(|t| !t.can_toggle)
        );
        assert!(!v.picked_targets[0].can_toggle);
        assert_eq!(v.target_note.as_deref(), Some(OFFLINE_REASON));
        assert_eq!(screen.update(Event::SendTapped), []);
        assert_eq!(
            screen.update(Event::AccessSelected(ChatAccess::FullAccess)),
            []
        );
        assert_eq!(v.draft, "go", "the draft survives");
    }

    #[test]
    fn before_the_setup_loads_the_composer_says_so() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        screen.update(Event::DraftChanged("hi".to_owned()));
        let v = screen.view(false);
        assert!(!v.ready && !v.can_send);
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Loading models and folders…")
        );
        screen.update(Event::LoadSetup);
        screen.update(Event::SetupFailed {
            failure: ClientFailure::new(crate::client::FailureKind::Other, "boom"),
        });
        assert_eq!(screen.view(false).setup_error.as_deref(), Some("boom"));
        assert_eq!(
            screen.update(Event::LoadSetup),
            [Effect::LoadChatSetup],
            "retry"
        );
    }

    #[test]
    fn checkouts_group_by_repository_with_the_other_group_last() {
        let (screen, _) = picker();
        let v = screen.view(false);
        assert_eq!(group_names(&v), ["alpha", "zeta", "Other"]);
        assert_eq!(
            labels(&v),
            ["alpha", "a-wt", "shared", "zeta", "shared", "lost", "old"],
            "primary first, then worktrees by name"
        );
        let [alpha, zeta, other] = &v.target_groups[..] else {
            panic!("three groups");
        };
        assert_eq!(alpha.remote_label.as_deref(), Some("Org/Alpha"));
        assert_eq!(zeta.remote_label, None, "local-only");
        assert!(alpha.repository_id.is_some() && other.repository_id.is_none());
        // Same display name, told apart by the path subtitle.
        assert_eq!(alpha.choices[2].path_label, "/wt/alpha/shared");
        assert_eq!(zeta.choices[1].path_label, "/wt/zeta/shared");
        // An archived repository's checkout and a stray one are both in Other.
        assert_eq!(other.choices.len(), 2);
    }

    #[test]
    fn the_summary_names_the_first_target_and_counts_the_rest() {
        let (mut screen, checkouts) = picker();
        assert_eq!(screen.view(false).target_summary, "Choose folders");
        screen.update(Event::TargetToggled(id_of(&checkouts, "alpha")));
        assert_eq!(screen.view(false).target_summary, "alpha · b-alpha");
        screen.update(Event::TargetToggled(id_of(&checkouts, "lost")));
        assert_eq!(screen.view(false).target_summary, "alpha · b-alpha +1");
        let mut bare = checkout("bare", CheckoutKind::Primary);
        bare.branch = None;
        let id = bare.id;
        let mut repo = repository("solo", None, false);
        repo.id = bare.repository_id;
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: vec![bare],
            repositories: vec![repo],
        });
        assert_eq!(screen.targets(), [id], "the only repository's checkout");
        assert_eq!(screen.view(false).target_summary, "solo");
    }

    /// One active repository (`apex`: primary `main`, worktree `wt`) and an archived one (`old`).
    fn one_repository(prefs: ChatPrefs) -> (ComposerScreen, Vec<Checkout>) {
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        let apex = repository("apex", None, false);
        let old = repository("old", None, true);
        let checkouts = vec![
            checkout_in(apex.id, "wt", CheckoutKind::Worktree),
            checkout_in(apex.id, "main", CheckoutKind::Primary),
            checkout_in(old.id, "old", CheckoutKind::Primary),
        ];
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.clone(),
            repositories: vec![apex, old],
        });
        (screen, checkouts)
    }

    fn remembering(targets: Vec<CheckoutId>) -> ChatPrefs {
        let mut prefs = ChatPrefs::default();
        prefs.set(DriverPrefs {
            targets,
            ..DriverPrefs::new(DEFAULT_DRIVER)
        });
        prefs
    }

    fn sent_targets(effects: &[Effect]) -> Option<Vec<CheckoutId>> {
        effects.iter().find_map(|e| match e {
            Effect::SendChat { settings, .. } => settings.targets.clone(),
            _ => None,
        })
    }

    #[test]
    fn a_fresh_install_with_one_repository_sends_in_its_primary_checkout() {
        let (mut screen, checkouts) = one_repository(ChatPrefs::default());
        let main = id_of(&checkouts, "main");
        assert_eq!(
            screen.targets(),
            [main],
            "the archived repository does not count"
        );
        assert_eq!(screen.view(false).target_summary, "apex · b-main");
        screen.update(Event::DraftChanged("hello".to_owned()));
        let v = screen.view(false);
        assert!(v.can_send, "{:?}", v.send_disabled_reason);
        let effects = screen.update(Event::SendTapped);
        assert_eq!(sent_targets(&effects), Some(vec![main]));
    }

    #[test]
    fn two_active_repositories_leave_the_choice_to_the_user() {
        let (mut screen, _) = picker();
        assert!(screen.targets().is_empty());
        screen.update(Event::DraftChanged("hello".to_owned()));
        let v = screen.view(false);
        assert_eq!(v.target_summary, "Choose folders");
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Choose a folder for the agent to work in")
        );
    }

    #[test]
    fn remembered_targets_win_over_the_only_repository_and_gone_ones_are_dropped() {
        let (seed, checkouts) = one_repository(ChatPrefs::default());
        let (wt, main) = (id_of(&checkouts, "wt"), id_of(&checkouts, "main"));
        let deleted = CheckoutId::new_v7();
        let load = |checkouts: Vec<Checkout>| {
            let mut screen = ComposerScreen::new(remembering(vec![deleted, wt]));
            screen.set_online(true);
            screen.update(Event::SetupLoaded {
                capabilities: vec![caps()],
                checkouts,
                repositories: seed.repositories.clone(),
            });
            screen
        };
        assert_eq!(
            load(checkouts.clone()).targets(),
            [wt],
            "the deleted checkout is dropped"
        );

        // Every remembered checkout gone (one deregistered, one's folder missing): the next rule.
        let mut gone = checkouts;
        if let Some(c) = gone.iter_mut().find(|c| c.id == wt) {
            c.missing_since = Some(UnixMillis(1));
        }
        assert_eq!(load(gone).targets(), [main]);
    }

    #[test]
    fn a_plan_chat_starts_in_the_plan_checkout_over_remembered_targets() {
        let (seed, checkouts) = one_repository(ChatPrefs::default());
        let repositories = seed.repositories.clone();
        let (wt, main, old) = (
            id_of(&checkouts, "wt"),
            id_of(&checkouts, "main"),
            id_of(&checkouts, "old"),
        );
        let mut screen = ComposerScreen::new(remembering(vec![wt]));
        screen.set_online(true);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts,
            repositories,
        });
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: Some(PlanId::new_v7()),
        });
        screen.set_plan_checkout(Some(old));
        assert_eq!(screen.targets(), [old], "the plan's checkout wins");
        assert_eq!(screen.view(false).target_summary, "old · b-old");

        // A plan checkout that is not registered falls through to the remembered targets.
        screen.set_plan_checkout(Some(CheckoutId::new_v7()));
        assert_eq!(screen.targets(), [wt]);

        // The Chats tab ignores the plan's checkout.
        screen.set_plan_checkout(Some(old));
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert_eq!(screen.targets(), [wt]);
        assert_ne!(screen.targets(), [main]);
    }

    /// A screen over [`one_repository`]'s checkouts, remembering `wt` when asked, and the archived
    /// repository's id (the one to seed).
    fn seeded(remember: bool) -> (ComposerScreen, Vec<Checkout>, RepositoryId) {
        let (seed, checkouts) = one_repository(ChatPrefs::default());
        let old = seed
            .repositories
            .iter()
            .find(|r| r.archived_at.is_some())
            .map(|r| r.id)
            .expect("the archived repository");
        let prefs = if remember {
            remembering(vec![id_of(&checkouts, "wt")])
        } else {
            ChatPrefs::default()
        };
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.clone(),
            repositories: seed.repositories.clone(),
        });
        (screen, checkouts, old)
    }

    #[test]
    fn a_seeded_repository_beats_the_remembered_targets_and_clearing_it_restores_them() {
        let (mut screen, checkouts, repo) = seeded(true);
        let (wt, old) = (id_of(&checkouts, "wt"), id_of(&checkouts, "old"));
        assert_eq!(screen.targets(), [wt]);
        screen.seed_repository(Some(repo));
        assert_eq!(screen.targets(), [old], "the seed wins");
        assert_eq!(screen.view(false).target_summary, "old · b-old");
        screen.seed_repository(None);
        assert_eq!(screen.targets(), [wt], "the old default is back");
    }

    #[test]
    fn the_plan_checkout_beats_a_seeded_repository() {
        let (mut screen, checkouts, repo) = seeded(false);
        let (main, old) = (id_of(&checkouts, "main"), id_of(&checkouts, "old"));
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: Some(PlanId::new_v7()),
        });
        screen.seed_repository(Some(repo));
        assert_eq!(screen.targets(), [old]);
        screen.set_plan_checkout(Some(main));
        assert_eq!(screen.targets(), [main], "the plan's checkout wins");
    }

    #[test]
    fn a_seeded_repository_without_a_usable_primary_falls_through() {
        let (mut screen, mut checkouts, repo) = seeded(true);
        let wt = id_of(&checkouts, "wt");
        // A repository with no checkout at all.
        screen.seed_repository(Some(RepositoryId::new_v7()));
        assert_eq!(screen.targets(), [wt]);

        // A primary checkout whose folder is gone.
        if let Some(c) = checkouts
            .iter_mut()
            .find(|c| c.kind == CheckoutKind::Primary && c.repository_id == repo)
        {
            c.missing_since = Some(UnixMillis(1));
        }
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts,
            repositories: screen.repositories.clone(),
        });
        screen.seed_repository(Some(repo));
        assert_eq!(screen.targets(), [wt]);
    }

    #[test]
    fn a_command_starts_a_thread_in_its_repository_and_keeps_what_is_typed() {
        let (mut screen, checkouts, repo) = seeded(true);
        let (wt, old) = (id_of(&checkouts, "wt"), id_of(&checkouts, "old"));
        // Another repository's checkout was picked.
        screen.update(Event::TargetToggled(wt));
        screen.update(Event::TargetToggled(wt));
        let effects = screen.start_with_command("ot-plans", repo);
        assert!(
            !effects.iter().any(|e| matches!(e, Effect::SendChat { .. })),
            "{effects:?}"
        );
        assert_eq!(screen.targets(), [old], "the repository's primary");
        assert_eq!(screen.draft(), "/ot-plans ");
        // Another skill takes a lone command's place, and goes before anything else typed.
        screen.start_with_command("release", repo);
        assert_eq!(screen.draft(), "/release ");
        screen.update(Event::DraftChanged("/release the app".to_owned()));
        screen.start_with_command("release", repo);
        assert_eq!(screen.draft(), "/release the app");
        screen.update(Event::DraftChanged("fix it".to_owned()));
        screen.start_with_command("release", repo);
        assert_eq!(screen.draft(), "/release fix it");
    }

    #[test]
    fn a_seeded_repository_is_never_remembered_and_a_pick_replaces_it() {
        let (mut screen, checkouts, repo) = seeded(true);
        let (wt, old) = (id_of(&checkouts, "wt"), id_of(&checkouts, "old"));
        screen.seed_repository(Some(repo));
        screen.update(Event::DraftChanged("hello".to_owned()));
        let effects = screen.update(Event::SendTapped);
        assert_eq!(sent_targets(&effects), Some(vec![old]));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::SaveChatPrefs { .. })),
            "{effects:?}"
        );
        // A later save keeps the remembered targets, not the seed.
        let model = screen.view(false).models.last().map(|m| m.id.clone());
        let effects = screen.update(Event::ModelSelected(model.expect("a model")));
        let Some(Effect::SaveChatPrefs { prefs }) = effects.first() else {
            panic!("saved: {effects:?}");
        };
        assert_eq!(
            prefs.driver(DEFAULT_DRIVER).map(|p| p.targets.clone()),
            Some(vec![wt])
        );

        // The user's pick replaces the seed and is what gets remembered.
        let (mut screen, checkouts, repo) = seeded(true);
        let (main, old) = (id_of(&checkouts, "main"), id_of(&checkouts, "old"));
        screen.seed_repository(Some(repo));
        screen.update(Event::TargetToggled(old));
        let effects = screen.update(Event::TargetToggled(main));
        assert_eq!(screen.targets(), [main]);
        let Some(Effect::SaveChatPrefs { prefs }) = effects.first() else {
            panic!("saved: {effects:?}");
        };
        assert_eq!(
            prefs.driver(DEFAULT_DRIVER).map(|p| p.targets.clone()),
            Some(vec![main])
        );
    }

    #[test]
    fn a_picked_target_is_kept_and_a_default_is_never_remembered() {
        let (mut screen, checkouts) = one_repository(ChatPrefs::default());
        let (wt, main, old) = (
            id_of(&checkouts, "wt"),
            id_of(&checkouts, "main"),
            id_of(&checkouts, "old"),
        );
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: Some(PlanId::new_v7()),
        });
        screen.set_plan_checkout(Some(old));
        // Changing the model saves the prefs, but not the plan's checkout as the last-used folder.
        let model = screen.view(false).models.last().map(|m| m.id.clone());
        let effects = screen.update(Event::ModelSelected(model.expect("a model")));
        let Some(Effect::SaveChatPrefs { prefs }) = effects.first() else {
            panic!("saved: {effects:?}");
        };
        assert_eq!(
            prefs.driver(DEFAULT_DRIVER).map(|p| p.targets.clone()),
            Some(vec![])
        );

        // Unpicking the default leaves none, and a setup reload does not put it back.
        screen.update(Event::TargetToggled(old));
        assert!(screen.targets().is_empty());
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: checkouts.clone(),
            repositories: screen.repositories.clone(),
        });
        assert!(screen.targets().is_empty());
        screen.update(Event::TargetToggled(wt));
        assert_eq!(screen.targets(), [wt]);
        assert_ne!(screen.targets(), [main]);
    }

    #[test]
    fn remote_labels_are_the_last_two_segments_without_dot_git() {
        assert_eq!(
            remote_label("https://github.com/OpenThrottle/apex"),
            Some("OpenThrottle/apex".to_owned())
        );
        assert_eq!(
            remote_label("https://gitlab.com/group/sub/repo.git"),
            Some("sub/repo".to_owned())
        );
        assert_eq!(
            remote_label("https://host.dev/solo"),
            Some("solo".to_owned())
        );
        assert_eq!(remote_label("nonsense"), None);
    }

    #[test]
    fn long_paths_are_cut_in_the_middle() {
        assert_eq!(truncate_middle("/short", 44), "/short");
        let long = "/Users/demo/.openthrottle/worktrees/OpenThrottle/apex/chat-picker-and-actions";
        let cut = truncate_middle(long, 44);
        assert_eq!(cut.chars().count(), 44);
        assert!(cut.starts_with("/Users/demo") && cut.ends_with("and-actions"));
        assert!(cut.contains('…'));
    }

    #[test]
    fn groups_with_a_selected_target_come_first_and_the_first_target_leads() {
        let (mut screen, checkouts) = picker();
        let zeta = id_of(&checkouts, "zeta");
        let alpha = id_of(&checkouts, "alpha");
        screen.update(Event::TargetToggled(zeta));
        let v = screen.view(false);
        assert_eq!(group_names(&v), ["zeta", "alpha", "Other"]);
        assert_eq!(v.target_groups[0].selected_count, 1);
        // The first target's group stays on top, whatever the name order.
        screen.update(Event::TargetToggled(alpha));
        assert_eq!(group_names(&screen.view(false)), ["zeta", "alpha", "Other"]);
        screen.update(Event::TargetMadeFirst(alpha));
        assert_eq!(group_names(&screen.view(false)), ["alpha", "zeta", "Other"]);
        // A selection in Other still leaves it last.
        let lost = id_of(&checkouts, "lost");
        screen.update(Event::TargetToggled(zeta));
        screen.update(Event::TargetToggled(lost));
        assert_eq!(group_names(&screen.view(false)), ["alpha", "zeta", "Other"]);
    }

    #[test]
    fn unselected_groups_start_collapsed_and_keep_what_the_user_chose() {
        let (mut screen, checkouts) = picker();
        let v = screen.view(false);
        assert!(v.target_groups.iter().all(|g| !g.expanded));

        let zeta = v.target_groups[1].repository_id.clone().expect("zeta");
        let zeta_id: RepositoryId = zeta.parse().expect("id");
        screen.update(Event::TargetGroupToggled(Some(zeta_id)));
        assert!(screen.view(false).target_groups[1].expanded);
        // Selecting inside an opened group, then selecting elsewhere, leaves it as chosen.
        screen.update(Event::TargetToggled(id_of(&checkouts, "alpha")));
        let v = screen.view(false);
        assert_eq!(group_names(&v), ["alpha", "zeta", "Other"]);
        assert!(v.target_groups[0].expanded, "a selected group opens");
        assert!(v.target_groups[1].expanded);
        screen.update(Event::TargetGroupToggled(Some(zeta_id)));
        assert!(!screen.view(false).target_groups[1].expanded);
        // Closing a group that holds a selection sticks too.
        let alpha_id: RepositoryId = v.target_groups[0]
            .repository_id
            .clone()
            .expect("alpha")
            .parse()
            .expect("id");
        screen.update(Event::TargetGroupToggled(Some(alpha_id)));
        assert!(!screen.view(false).target_groups[0].expanded);
        // The Other group toggles by `None`.
        screen.update(Event::TargetGroupToggled(None));
        assert!(screen.view(false).target_groups[2].expanded);
    }

    #[test]
    fn the_filter_matches_every_field_opens_matches_and_hides_the_rest() {
        let (mut screen, _) = picker();
        let mut shown = |text: &str| {
            screen.update(Event::TargetFilterChanged(text.to_owned()));
            let v = screen.view(false);
            assert_eq!(v.target_filter, text);
            assert!(v.target_groups.iter().all(|g| g.expanded), "filter opens");
            v.target_groups
                .iter()
                .map(|g| {
                    format!(
                        "{}:{}",
                        g.name,
                        g.choices
                            .iter()
                            .map(|c| c.label.as_str())
                            .collect::<Vec<_>>()
                            .join(",")
                    )
                })
                .collect::<Vec<_>>()
        };
        // Display name, in two repositories.
        assert_eq!(shown("shared"), ["alpha:shared", "zeta:shared"]);
        // Repository name keeps the whole group.
        assert_eq!(shown("ZETA"), ["zeta:zeta,shared"]);
        // Remote, branch and path.
        assert_eq!(shown("org/alpha"), ["alpha:alpha,a-wt,shared"]);
        assert_eq!(shown("b-a-wt"), ["alpha:a-wt"]);
        assert_eq!(shown("/wt/zeta"), ["zeta:shared"]);
        assert_eq!(shown("nothing like it"), Vec::<String>::new());
        // Clearing it brings the collapsed groups back.
        screen.update(Event::TargetFilterChanged(String::new()));
        let v = screen.view(false);
        assert_eq!(v.target_groups.len(), 3);
        assert!(v.target_groups.iter().all(|g| !g.expanded));
    }

    fn other_caps(id: &str, name: &str, model: &str) -> DriverCapabilities {
        DriverCapabilities {
            id: id.to_owned(),
            name: name.to_owned(),
            models: vec![ModelOption {
                id: model.to_owned(),
                name: model.to_owned(),
                is_default: true,
                context_window: None,
                removed: false,
            }],
            efforts: ["low", "high"].map(str::to_owned).to_vec(),
            default_effort: "low".to_owned(),
            access_modes: vec![ChatAccess::Supervised],
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn three_drivers(prefs: ChatPrefs) -> ComposerScreen {
        let mut screen = ComposerScreen::new(prefs);
        screen.set_online(true);
        screen.update(Event::LoadSetup);
        screen.update(Event::SetupLoaded {
            capabilities: vec![
                caps(),
                other_caps("codex", "Codex", "gpt-6-luna"),
                other_caps("antigravity", "Antigravity", "gemini"),
            ],
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        screen.update(Event::AgentsLoaded(vec![
            crate::agents::tests::status("claude", true, LoginStatus::Authenticated),
            crate::agents::tests::status("codex", true, LoginStatus::Unknown),
            crate::agents::tests::status("antigravity", false, LoginStatus::Unknown),
        ]));
        screen
    }

    #[test]
    fn a_driver_with_no_effort_setting_preselects_none() {
        let mut screen = three_drivers(ChatPrefs::default());
        let mut cursor = other_caps("cursor", "Cursor", "auto");
        cursor.efforts.clear();
        cursor.default_effort.clear();
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps(), cursor],
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        screen.update(Event::DriverSelected("cursor".to_owned()));
        assert_eq!(screen.driver, "cursor");
        assert_eq!(
            screen.effort, None,
            "never an empty effort the daemon would refuse"
        );
        assert!(screen.view(false).efforts.is_empty());
    }

    #[test]
    fn a_driver_with_full_access_only_gets_it_and_no_other_driver_does() {
        let mut screen = three_drivers(ChatPrefs::default());
        let mut goose = other_caps("goose", "Goose", "default");
        goose.access_modes = vec![ChatAccess::FullAccess];
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps(), goose],
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        screen.update(Event::DriverSelected("goose".to_owned()));
        assert_eq!(screen.access, ChatAccess::FullAccess);
        let view = screen.view(false);
        assert!(view.access_modes[0].selected && view.access_modes[0].elevated);
        screen.update(Event::DriverSelected("claude".to_owned()));
        assert_eq!(screen.access, ChatAccess::Supervised);
    }

    #[test]
    fn a_new_chat_picks_its_driver_and_the_pickers_follow_its_capabilities() {
        let mut screen = three_drivers(ChatPrefs::default());
        let v = screen.view(false);
        assert!(v.can_pick_driver && v.driver_disabled_reason.is_none());
        assert_eq!(v.driver_id, "claude");
        assert_eq!(
            v.drivers.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
            ["claude", "codex", "antigravity"]
        );
        assert_eq!(
            v.drivers
                .iter()
                .filter(|d| d.selected)
                .map(|d| d.id.as_str())
                .collect::<Vec<_>>(),
            ["claude"]
        );

        // Codex's login could not be read (unknown): that never disables it.
        let effects = screen.update(Event::DriverSelected("codex".to_owned()));
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("saves the choice: {effects:?}");
        };
        assert_eq!(prefs.last_driver.as_deref(), Some("codex"));
        let v = screen.view(false);
        assert_eq!(
            (v.driver_id.as_str(), v.driver_name.as_str()),
            ("codex", "Codex")
        );
        assert_eq!(
            v.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gpt-6-luna"]
        );
        assert_eq!(
            v.efforts.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            ["low", "high"]
        );
        assert_eq!(v.access_modes.len(), 1);
        assert_eq!((v.max_targets, v.target_required), (1, false));
        screen.update(Event::DraftChanged("hi".to_owned()));
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { driver, .. }] = sent.as_slice() else {
            panic!("sends");
        };
        assert_eq!(driver.as_deref(), Some("codex"));
    }

    #[test]
    fn a_driver_that_cannot_run_is_disabled_with_its_fix_and_cannot_be_picked() {
        let mut screen = three_drivers(ChatPrefs::default());
        let v = screen.view(false);
        let agy = &v.drivers[2];
        assert!(!agy.can_select);
        assert_eq!(
            agy.disabled_reason.as_deref(),
            Some(
                "Antigravity is not installed: install Antigravity (`brew install antigravity` or `npm i -g antigravity`)"
            )
        );
        assert!(v.drivers[0].can_select && v.drivers[1].can_select);
        assert_eq!(
            screen.update(Event::DriverSelected("antigravity".to_owned())),
            []
        );
        assert_eq!(screen.view(false).driver_id, "claude");

        // A login that is confirmed gone disables it too, with the login line.
        screen.update(Event::AgentsLoaded(vec![
            crate::agents::tests::status("claude", true, LoginStatus::Authenticated),
            crate::agents::tests::status("codex", true, LoginStatus::Unauthenticated),
        ]));
        let v = screen.view(false);
        assert_eq!(
            v.drivers[1].disabled_reason.as_deref(),
            Some("Codex is not logged in: run `codex login`")
        );
        assert!(
            v.drivers[2].can_select,
            "an unlisted driver is not known to be broken"
        );
    }

    #[test]
    fn the_local_driver_lists_its_models_and_an_unreachable_endpoint_says_why() {
        let mut screen = three_drivers(ChatPrefs::default());
        let mut local = other_caps("local", "Local models", "qwen3-coder");
        local.models.push(ModelOption {
            id: "llama3.2".to_owned(),
            name: "llama3.2".to_owned(),
            is_default: false,
            context_window: None,
            removed: false,
        });
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps(), local],
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        let mut status = crate::agents::tests::status("local", true, LoginStatus::Unknown);
        status.name = "Local models".to_owned();
        screen.update(Event::AgentsLoaded(vec![
            crate::agents::tests::status("claude", true, LoginStatus::Authenticated),
            status.clone(),
        ]));
        let v = screen.view(false);
        assert_eq!(v.drivers[1].name, "Local models");
        assert!(v.drivers[1].can_select, "listed like any other driver");
        screen.update(Event::DriverSelected("local".to_owned()));
        let v = screen.view(false);
        assert_eq!(v.driver_id, "local");
        assert_eq!(
            v.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["qwen3-coder", "llama3.2"]
        );

        // The endpoint stops answering: the driver stays listed, disabled with the reason.
        status.unavailable = Some("nothing is listening at http://localhost:11434/v1".to_owned());
        screen.update(Event::AgentsLoaded(vec![
            crate::agents::tests::status("claude", true, LoginStatus::Authenticated),
            status,
        ]));
        screen.update(Event::DraftChanged("hi".to_owned()));
        let v = screen.view(false);
        assert!(!v.drivers[1].can_select);
        assert_eq!(
            v.drivers[1].disabled_reason.as_deref(),
            Some("Local models is unavailable: nothing is listening at http://localhost:11434/v1")
        );
        assert_eq!(v.drivers[1].label, "Local models unavailable");
        assert_eq!(v.drivers[0].label, v.drivers[0].name);
        assert!(!v.can_send);
        assert_eq!(v.driver_warning, v.drivers[1].disabled_reason);
    }

    #[test]
    fn the_remembered_driver_starts_the_next_new_chat_and_a_blocked_one_cannot_send() {
        let mut prefs = ChatPrefs::default();
        prefs.set_last_driver("codex");
        let mut screen = three_drivers(prefs);
        assert_eq!(screen.view(false).driver_id, "codex");
        screen.update(Event::DriverSelected("claude".to_owned()));
        // Another new chat comes back to the last pick.
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert_eq!(screen.view(false).driver_id, "claude");

        // The remembered driver's CLI is gone: the picker shows why and send says so.
        let mut prefs = ChatPrefs::default();
        prefs.set_last_driver("antigravity");
        let mut screen = three_drivers(prefs);
        screen.update(Event::DraftChanged("hi".to_owned()));
        let v = screen.view(false);
        assert_eq!(v.driver_id, "antigravity");
        assert!(!v.can_send);
        assert_eq!(v.driver_warning, v.send_disabled_reason);
        assert!(
            v.driver_warning
                .is_some_and(|w| w.contains("not installed"))
        );
    }

    #[test]
    fn an_existing_chat_switches_driver_on_its_next_send_and_access_never_rises() {
        let mut screen = three_drivers(ChatPrefs::default());
        let mut existing = chat("old", 1, false);
        existing.driver = "claude".to_owned();
        existing.access = ChatAccess::Supervised;
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        let v = screen.view(false);
        assert!(v.can_pick_driver);
        assert_eq!(v.driver_id, "claude");
        assert_eq!(v.switch_notice, None);
        screen.update(Event::DriverSelected("codex".to_owned()));
        let v = screen.view(false);
        assert_eq!(v.driver_id, "codex");
        assert!(v.switch_notice.is_some_and(|n| n.contains("Codex")));
        assert!(
            !screen
                .view(false)
                .switch_notice
                .unwrap_or_default()
                .contains("subagents"),
            "nothing is lost when neither driver had subagent threads"
        );
        for caps in &mut screen.capabilities {
            caps.native_subagents = caps.id == "claude";
        }
        assert!(
            screen
                .view(false)
                .switch_notice
                .is_some_and(|n| n.contains("subagents get no threads"))
        );
        screen.update(Event::DraftChanged("go on".to_owned()));
        let effects = screen.update(Event::SendTapped);
        assert!(matches!(
            effects.last(),
            Some(Effect::SendChat { driver: Some(d), .. }) if d == "codex"
        ));
    }

    #[test]
    fn a_switch_to_an_agent_offering_only_more_access_waits_for_a_pick() {
        let mut screen = three_drivers(ChatPrefs::default());
        let mut full_only = other_caps("goose", "Goose", "m");
        full_only.access_modes = vec![ChatAccess::FullAccess];
        let mut capabilities = vec![caps(), full_only];
        capabilities.truncate(2);
        screen.update(Event::SetupLoaded {
            capabilities,
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        screen.update(Event::AgentsLoaded(vec![
            crate::agents::tests::status("claude", true, LoginStatus::Authenticated),
            crate::agents::tests::status("goose", true, LoginStatus::Unknown),
        ]));
        let mut existing = chat("old", 1, false);
        existing.access = ChatAccess::Supervised;
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        screen.update(Event::DriverSelected("goose".to_owned()));
        screen.update(Event::DraftChanged("go on".to_owned()));
        let v = screen.view(false);
        assert!(v.access_pick_needed);
        assert!(!v.can_send, "sending waits for an explicit mode");
        assert!(
            v.send_disabled_reason
                .is_some_and(|reason| reason.contains("Goose"))
        );
        screen.update(Event::AccessSelected(ChatAccess::FullAccess));
        let v = screen.view(false);
        assert!(!v.access_pick_needed);
        assert!(v.can_send);
        // Picking the thread's own agent again puts everything back.
        screen.update(Event::DriverSelected("claude".to_owned()));
        let v = screen.view(false);
        assert_eq!(v.driver_id, "claude");
        assert!(v.switch_notice.is_none());
    }

    #[test]
    fn an_existing_chat_cannot_switch_while_a_turn_runs() {
        let mut screen = three_drivers(ChatPrefs::default());
        let existing = chat("old", 1, false);
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        let v = screen.view(true);
        assert!(!v.can_pick_driver);
        assert!(v.driver_disabled_reason.is_some());
        screen.update(Event::ModelPickerOpened);
        screen.update(Event::ModelPickerQueryChanged("gpt".to_owned()));
        let v = screen.view(true);
        assert!(!v.model_picker.groups[0].models[0].can_pick);
    }

    #[test]
    fn an_existing_chat_on_a_started_driver_shows_no_switch_reason_until_busy() {
        let mut screen = three_drivers(ChatPrefs::default());
        let mut existing = chat("old", 1, false);
        existing.driver = "codex".to_owned();
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        let v = screen.view(false);
        assert_eq!(v.driver_id, "codex");
        assert!(v.driver_disabled_reason.is_none());

        // A started chat of the new-chat composer is fixed too, once its send lands.
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert!(screen.view(false).can_pick_driver);
        screen.set_online(false);
        let v = screen.view(false);
        assert!(!v.can_pick_driver);
        assert_eq!(v.driver_disabled_reason.as_deref(), Some(OFFLINE_REASON));
    }

    #[test]
    fn the_live_markdown_editor_is_on_until_turned_off_and_remembered() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        assert!(screen.view(false).live_markdown);
        assert!(screen.update(Event::LiveMarkdownChanged(true)).is_empty());

        let effects = screen.update(Event::LiveMarkdownChanged(false));
        assert!(!screen.view(false).live_markdown);
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("expected one save, got {effects:?}");
        };
        assert!(prefs.plain_composer);
        // The next launch reads it back.
        assert!(!ComposerScreen::new(prefs.clone()).view(false).live_markdown);
    }

    // ----- the `@` file menu -----

    fn file(checkout: &Checkout, path: &str, kind: FileKind) -> FileMatch {
        FileMatch {
            checkout_id: checkout.id,
            path: path.to_owned(),
            kind,
            match_indices: vec![0, 1, 2, 5],
        }
    }

    fn found(entries: Vec<FileMatch>) -> Result<FileSearchResult, ClientFailure> {
        Ok(FileSearchResult {
            entries,
            truncated: false,
            indexing: false,
        })
    }

    /// A new chat with `main` picked, online.
    fn mentioning() -> (ComposerScreen, Vec<Checkout>) {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        (screen, checkouts)
    }

    fn debounce(effects: &[Effect]) -> u64 {
        match effects {
            // A menu that just opened loads the threads too.
            [Effect::FileMentionDebounce { token, delay }]
            | [
                Effect::FileMentionDebounce { token, delay },
                Effect::LoadMentionThreads,
                Effect::LoadLinkedThreads,
            ] => {
                assert_eq!(*delay, MENTION_DEBOUNCE);
                *token
            }
            other => panic!("not one debounce: {other:?}"),
        }
    }

    /// Whether typing `text` and running the debounce searches any files.
    fn searches_files(screen: &mut ComposerScreen, text: &str) -> bool {
        let token = debounce(&screen.update(Event::DraftChanged(text.to_owned())));
        !screen
            .update(Event::MentionDebounceElapsed { token })
            .is_empty()
    }

    /// Type `text` (caret at its end) and run the debounce: the search it sends.
    fn type_and_search(screen: &mut ComposerScreen, text: &str) -> (Vec<CheckoutId>, String, u64) {
        let effects = screen.update(Event::DraftChanged(text.to_owned()));
        let token = debounce(&effects);
        match screen
            .update(Event::MentionDebounceElapsed { token })
            .as_slice()
        {
            [
                Effect::SearchFiles {
                    checkout_ids,
                    query,
                    limit,
                    seq,
                },
            ] => {
                assert_eq!(*limit, 50);
                (checkout_ids.clone(), query.clone(), *seq)
            }
            other => panic!("not one search: {other:?}"),
        }
    }

    fn skill_entry(slug: &str, description: &str) -> SkillEntry {
        SkillEntry {
            slug: slug.to_owned(),
            description: Some(description.to_owned()),
            source: ot_client::SkillSource::Repository,
            hidden: false,
        }
    }

    fn slash_names(screen: &ComposerScreen) -> Vec<String> {
        screen
            .view(false)
            .slash_commands
            .into_iter()
            .map(|c| c.name)
            .collect()
    }

    #[test]
    fn the_agent_s_commands_follow_the_app_s_in_their_own_section() {
        let (mut screen, _) = ready(ChatPrefs::default());
        screen.update(Event::Opened {
            chat_id: Some(ChatId::new_v7()),
            chat: None,
            plan_id: None,
        });
        screen.update(Event::DraftChanged("/".to_owned()));
        let command = |name: &str| AgentCommand {
            name: name.to_owned(),
            description: format!("The {name} command"),
        };
        screen.update(Event::AgentCommandsLoaded {
            checkout_ids: Vec::new(),
            driver: "claude".to_owned(),
            result: Ok(["clear", "Compact", "restart", "review", "probe"]
                .map(command)
                .to_vec()),
        });
        screen.update(Event::SkillsLoaded {
            checkout_ids: Vec::new(),
            driver: "claude".to_owned(),
            result: Ok(vec![skill_entry("review", "Review the diff")]),
        });
        assert_eq!(
            slash_names(&screen),
            [
                "/clear",
                "/compact",
                "/restart",
                "/fork",
                "/side",
                "/btw",
                "/goal",
                "/secret",
                "/usage-limits",
                "/review",
                "/probe"
            ]
        );
        let view = screen.view(false);
        assert_eq!(
            view.slash_commands[10].heading.as_deref(),
            Some("Claude Code")
        );
        assert_eq!(view.slash_commands[10].description, "The probe command");

        // Picked, it is written to be sent.
        screen.update(Event::SlashPicked(10));
        assert_eq!(screen.view(false).draft, "/probe ");

        // Mid-message a CLI would not run it, so it is not offered; a new opening reads again.
        let effects = screen.update(Event::DraftChanged("please /pro".to_owned()));
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::LoadAgentCommands { .. }))
        );
        assert!(!slash_names(&screen).contains(&"/probe".to_owned()));
    }

    #[test]
    fn the_slash_menu_merges_session_commands_with_skills_loaded_once() {
        let (mut screen, _) = ready(ChatPrefs::default());
        screen.update(Event::Opened {
            chat_id: Some(ChatId::new_v7()),
            chat: None,
            plan_id: None,
        });
        let effects = screen.update(Event::DraftChanged("/".to_owned()));
        assert_eq!(
            effects,
            [
                Effect::LoadSlashSkills {
                    checkout_ids: Vec::new(),
                    driver: "claude".to_owned(),
                },
                Effect::LoadAgentCommands {
                    checkout_ids: Vec::new(),
                    driver: "claude".to_owned(),
                }
            ]
        );
        assert_eq!(
            slash_names(&screen),
            [
                "/clear",
                "/compact",
                "/restart",
                "/fork",
                "/side",
                "/btw",
                "/goal",
                "/secret",
                "/usage-limits"
            ]
        );
        assert!(screen.view(false).slash_commands[0].selected);
        assert_eq!(screen.view(false).popover_anchor, Some(0));
        screen.update(Event::SkillsLoaded {
            checkout_ids: Vec::new(),
            driver: "claude".to_owned(),
            result: Ok(vec![
                skill_entry("review", "Review the diff"),
                skill_entry("ship", "Open a pull request"),
            ]),
        });
        assert_eq!(
            slash_names(&screen),
            [
                "/clear",
                "/compact",
                "/restart",
                "/fork",
                "/side",
                "/btw",
                "/goal",
                "/secret",
                "/usage-limits",
                "/review",
                "/ship"
            ]
        );
        let view = screen.view(false);
        assert_eq!(view.slash_commands[9].description, "Review the diff");
        assert_eq!(view.slash_commands[0].command, Some(SessionCommand::Clear));
        assert_eq!(view.slash_commands[9].command, None);

        // Typing on ranks again; the skills are not asked for again.
        assert_eq!(screen.update(Event::DraftChanged("/rev".to_owned())), []);
        assert_eq!(slash_names(&screen), ["/review"]);
        assert_eq!(
            screen.view(false).slash_commands[0].highlights,
            [HighlightRange { start: 1, end: 4 }]
        );
        // A session command is the app's to run: Accept leaves it to it.
        screen.update(Event::DraftChanged("/cl".to_owned()));
        assert_eq!(
            screen.slash_session_command(None),
            Some(SessionCommand::Clear)
        );
        assert!(screen.slash_offers(SessionCommand::Clear));
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(screen.draft(), "/cl");

        // Accepting a skill writes `/slug ` and closes the menu: arguments follow.
        screen.update(Event::DraftChanged("/rev".to_owned()));
        assert_eq!(screen.slash_session_command(None), None);
        screen.update(Event::MentionKey(MentionKey::Accept));
        let view = screen.view(false);
        assert_eq!(view.draft, "/review ");
        assert_eq!(view.draft_caret, 8);
        assert!(view.slash_commands.is_empty());
        assert_eq!(view.popover_anchor, None);
    }

    #[test]
    fn a_new_chat_offers_skills_at_any_word_start() {
        let (mut screen, checkouts) = mentioning();
        let main = id_of(&checkouts, "main");
        let loaded = |result| Event::SkillsLoaded {
            checkout_ids: vec![main],
            driver: "claude".to_owned(),
            result,
        };
        assert_eq!(
            screen.update(Event::DraftChanged("see src/r".to_owned())),
            []
        );
        assert!(slash_names(&screen).is_empty(), "a path opens nothing");
        assert_eq!(
            screen.update(Event::DraftChanged("hi\n/r".to_owned())),
            [
                Effect::LoadSlashSkills {
                    checkout_ids: vec![main],
                    driver: "claude".to_owned(),
                },
                Effect::LoadAgentCommands {
                    checkout_ids: vec![main],
                    driver: "claude".to_owned(),
                }
            ]
        );
        assert_eq!(
            slash_names(&screen),
            ["/secret", "/usage-limits"],
            "no session commands before a chat starts"
        );
        screen.update(loaded(Ok(vec![
            skill_entry("recap", "Summarise the thread"),
            skill_entry("review", "Review the diff"),
        ])));
        assert_eq!(
            slash_names(&screen),
            ["/recap", "/review", "/secret", "/usage-limits"]
        );
        assert_eq!(screen.view(false).popover_anchor, Some(3));
        screen.update(Event::MentionKey(MentionKey::Up));
        assert!(screen.view(false).slash_commands[3].selected, "Up wraps");
        screen.update(Event::SlashPicked(0));
        assert_eq!(screen.draft(), "hi\n/recap ");

        // Esc keeps the word closed while the caret stays in it.
        screen.update(Event::DraftChanged("/r".to_owned()));
        screen.update(Event::MentionKey(MentionKey::Dismiss));
        assert!(slash_names(&screen).is_empty());
        screen.update(Event::DraftChanged("/re".to_owned()));
        assert!(slash_names(&screen).is_empty());
        screen.update(Event::DraftChanged(String::new()));
        screen.update(Event::DraftChanged("/re".to_owned()));
        // `/goal` matches by its description, as a new thread can start with one.
        assert_eq!(
            slash_names(&screen),
            ["/recap", "/review", "/secret", "/goal"]
        );

        // Mid-sentence, a skill goes in at the caret and the text around it stays.
        screen.update(Event::DraftChanged("Now /rec and then push".to_owned()));
        screen.update(Event::CaretMoved(8));
        assert_eq!(slash_names(&screen), ["/recap"]);
        assert_eq!(screen.view(false).popover_anchor, Some(4));
        screen.update(Event::MentionKey(MentionKey::Accept));
        let view = screen.view(false);
        assert_eq!(view.draft, "Now /recap and then push");
        assert_eq!(view.draft_caret, 11);
    }

    #[test]
    fn the_slash_menu_offers_actions_under_their_heading_and_takes_their_word_out() {
        let (mut screen, checkouts) = mentioning();
        let main = id_of(&checkouts, "main");
        let repository = checkouts
            .iter()
            .find(|c| c.id == main)
            .map(|c| c.repository_id);
        let action = ProjectActionId::new_v7();
        screen.update(Event::DraftChanged(
            "The gate is green. Now /git".to_owned(),
        ));
        screen.update(Event::SkillsLoaded {
            checkout_ids: vec![main],
            driver: "claude".to_owned(),
            result: Ok(vec![skill_entry("github-squash", "Squash the branch")]),
        });
        screen.set_slash_actions(
            repository,
            vec![SlashEntry::action(
                action,
                "Git status",
                "git status --short",
                false,
            )],
        );
        let view = screen.view(false);
        let names: Vec<_> = view
            .slash_commands
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, ["/github-squash", "/usage-limits", "/git-status"]);
        assert_eq!(
            view.slash_commands[0].heading.as_deref(),
            Some("Commands and skills")
        );
        let heading = view.slash_commands[2].heading.clone().unwrap_or_default();
        assert!(heading.starts_with("Actions"), "{heading}");
        assert_eq!(view.slash_commands[2].action_id, Some(action.to_string()));
        assert!(view.slash_commands.iter().all(|c| c.command.is_none()));

        // An action is the app's to run: picking it here writes nothing.
        assert_eq!(screen.slash_action(Some(2)), Some(action));
        screen.update(Event::SlashPicked(2));
        assert_eq!(screen.draft(), "The gate is green. Now /git");
        screen.take_slash_word();
        assert_eq!(screen.draft(), "The gate is green. Now");
        assert!(slash_names(&screen).is_empty());
    }

    #[test]
    fn failed_skills_are_asked_for_again_once_the_menu_closes() {
        let (mut screen, checkouts) = mentioning();
        let main = id_of(&checkouts, "main");
        let load = Effect::LoadSlashSkills {
            checkout_ids: vec![main],
            driver: "claude".to_owned(),
        };
        let commands = Effect::LoadAgentCommands {
            checkout_ids: vec![main],
            driver: "claude".to_owned(),
        };
        assert_eq!(
            screen.update(Event::DraftChanged("/".to_owned())),
            [load.clone(), commands.clone()]
        );
        screen.update(Event::SkillsLoaded {
            checkout_ids: vec![main],
            driver: "claude".to_owned(),
            result: Err(ClientFailure::unreachable("gone")),
        });
        // The app's own are there without the skills.
        assert_eq!(slash_names(&screen), ["/goal", "/secret", "/usage-limits"]);
        assert_eq!(screen.update(Event::DraftChanged("/x".to_owned())), []);
        screen.update(Event::DraftChanged(String::new()));
        assert_eq!(
            screen.update(Event::DraftChanged("/".to_owned())),
            [load, commands]
        );
    }

    #[test]
    fn the_mention_menu_is_anchored_at_its_at_in_utf16() {
        let (mut screen, _) = mentioning();
        assert_eq!(screen.view(false).popover_anchor, None);
        // The emoji is two UTF-16 units, the `(` one more: the `@` is unit 4.
        type_and_search(&mut screen, "😀 (@li");
        assert_eq!(screen.view(false).popover_anchor, Some(4));
        // Esc closes it; typing on in the same word keeps it closed.
        screen.update(Event::MentionKey(MentionKey::Dismiss));
        assert_eq!(screen.view(false).popover_anchor, None);
        screen.update(Event::DraftChanged("😀 (@lib".to_owned()));
        assert_eq!(screen.view(false).popover_anchor, None);
        // A new word opens it again, anchored at its own `@`.
        screen.update(Event::DraftChanged("😀 (@lib @x".to_owned()));
        assert_eq!(screen.view(false).popover_anchor, Some(9));
    }

    fn labels_of(view: &ComposerView) -> Vec<&str> {
        view.file_mentions
            .iter()
            .map(|m| m.label.as_str())
            .collect()
    }

    #[test]
    fn typing_an_at_word_searches_the_picked_checkout_after_a_debounce() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        let (ids, query, seq) = type_and_search(&mut screen, "look at @sr");
        assert_eq!((ids, query.as_str()), (vec![main.id], "sr"));
        assert!(
            screen.view(false).file_mentions.is_empty(),
            "nothing before the answer"
        );
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![
                file(main, "src/lib.rs", FileKind::File),
                file(main, "src/app", FileKind::Dir),
            ]),
        });
        let view = screen.view(false);
        assert_eq!(labels_of(&view), ["src/lib.rs", "src/app/"]);
        assert_eq!(view.file_mentions[0].detail, "main");
        assert_eq!(view.file_mentions[1].kind, FileMentionKind::Dir);
        assert_eq!(
            view.file_mentions[0].highlights,
            [
                HighlightRange { start: 0, end: 3 },
                HighlightRange { start: 5, end: 6 }
            ]
        );
        assert!(view.file_mentions[0].selected && !view.file_mentions[1].selected);
        // The same word again asks for nothing.
        assert!(screen.update(Event::CaretMoved(11)).is_empty());
    }

    #[test]
    fn only_the_newest_search_and_debounce_count() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        let first = debounce(&screen.update(Event::DraftChanged("@a".to_owned())));
        let second = debounce(&screen.update(Event::DraftChanged("@ab".to_owned())));
        assert!(
            screen
                .update(Event::MentionDebounceElapsed { token: first })
                .is_empty(),
            "a superseded timer does nothing"
        );
        let searched = screen.update(Event::MentionDebounceElapsed { token: second });
        let [Effect::SearchFiles { seq: seq2, .. }] = searched.as_slice() else {
            panic!("no search");
        };
        let seq2 = *seq2;
        // The user types on and a third search goes out before the second answers.
        let (_, _, seq3) = type_and_search(&mut screen, "@abc");
        assert!(seq3 > seq2);
        screen.update(Event::FilesFound {
            seq: seq3,
            result: found(vec![file(main, "abc.rs", FileKind::File)]),
        });
        // The older answer arrives late: dropped.
        screen.update(Event::FilesFound {
            seq: seq2,
            result: found(vec![file(main, "ab-old.rs", FileKind::File)]),
        });
        assert_eq!(labels_of(&screen.view(false)), ["abc.rs"]);
        // An answer after the menu closed is dropped too.
        let (_, _, late) = type_and_search(&mut screen, "@abcd");
        screen.update(Event::DraftChanged("plain".to_owned()));
        screen.update(Event::FilesFound {
            seq: late,
            result: found(vec![file(main, "late.rs", FileKind::File)]),
        });
        assert!(screen.view(false).file_mentions.is_empty());
    }

    /// Open the menu on `draft` with the caret at `caret` and answer the search with `names`.
    fn open_with(
        screen: &mut ComposerScreen,
        checkouts: &[Checkout],
        draft: &str,
        caret: u32,
        names: &[&str],
    ) {
        screen.update(Event::DraftChanged(String::new()));
        screen.update(Event::CaretMoved(0));
        let mut effects = screen.update(Event::DraftChanged(draft.to_owned()));
        effects.extend(screen.update(Event::CaretMoved(caret)));
        let token = effects
            .iter()
            .rev()
            .find_map(|e| match e {
                Effect::FileMentionDebounce { token, .. } => Some(*token),
                _ => None,
            })
            .expect("a debounce");
        let searched = screen.update(Event::MentionDebounceElapsed { token });
        let [Effect::SearchFiles { seq, .. }] = searched.as_slice() else {
            panic!("no search");
        };
        let seq = *seq;
        let entries = names
            .iter()
            .map(|n| file(&checkouts[1], n, FileKind::File))
            .collect();
        screen.update(Event::FilesFound {
            seq,
            result: found(entries),
        });
    }

    #[test]
    fn esc_on_a_mid_draft_word_holds_while_typing_in_it() {
        let (mut screen, checkouts) = mentioning();
        open_with(&mut screen, &checkouts, "see @fo and more", 7, &["foo.rs"]);
        assert!(!screen.view(false).file_mentions.is_empty());
        screen.update(Event::MentionKey(MentionKey::Dismiss));
        assert!(screen.view(false).file_mentions.is_empty());
        // The user types `o` in the word: the draft arrives first, then the caret.
        screen.update(Event::DraftChanged("see @foo and more".to_owned()));
        let effects = screen.update(Event::CaretMoved(8));
        assert!(effects.is_empty(), "no search reopens: {effects:?}");
        assert!(screen.view(false).file_mentions.is_empty());
        // A backspace before the caret keeps it in the word too.
        screen.update(Event::DraftChanged("see @fo and more".to_owned()));
        assert!(screen.update(Event::CaretMoved(7)).is_empty());
        assert!(screen.view(false).file_mentions.is_empty());
        // Leaving the word forgets the dismissal.
        screen.update(Event::CaretMoved(0));
        assert!(!screen.update(Event::CaretMoved(7)).is_empty());
    }

    #[test]
    fn a_new_word_or_checkout_set_never_offers_the_old_entries() {
        let (mut screen, checkouts) = mentioning();
        open_with(&mut screen, &checkouts, "@foo and @bar", 4, &["foo.rs"]);
        assert_eq!(labels_of(&screen.view(false)), ["foo.rs"]);
        // The caret moves to the other word: its search has not answered, so nothing to accept.
        screen.update(Event::CaretMoved(13));
        assert!(screen.view(false).file_mentions.is_empty());
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(screen.view(false).draft, "@foo and @bar");
        // The same on a change of the checkouts searched.
        open_with(&mut screen, &checkouts, "@foo", 4, &["foo.rs"]);
        screen.update(Event::TargetToggled(id_of(&checkouts, "wt-a")));
        assert!(screen.view(false).file_mentions.is_empty());
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(screen.view(false).draft, "@foo");
        // Typing on in the same word keeps its entries.
        open_with(&mut screen, &checkouts, "@fo", 3, &["foo.rs"]);
        screen.update(Event::DraftChanged("@foo".to_owned()));
        screen.update(Event::CaretMoved(4));
        assert_eq!(labels_of(&screen.view(false)), ["foo.rs"]);
    }

    #[test]
    fn up_down_wrap_and_enter_or_tab_insert_the_selected_path() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        // The caret sits inside the word, not at the end of the draft.
        screen.update(Event::DraftChanged("see @r then".to_owned()));
        let token = debounce(&screen.update(Event::CaretMoved(6)));
        let searched = screen.update(Event::MentionDebounceElapsed { token });
        let [Effect::SearchFiles { seq, .. }] = searched.as_slice() else {
            panic!("no search");
        };
        let seq = *seq;
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![
                file(main, "README.md", FileKind::File),
                file(main, "docs", FileKind::Dir),
                file(main, "run.sh", FileKind::File),
            ]),
        });
        let selected =
            |s: &ComposerScreen| s.view(false).file_mentions.iter().position(|m| m.selected);
        assert_eq!(selected(&screen), Some(0));
        screen.update(Event::MentionKey(MentionKey::Up));
        assert_eq!(selected(&screen), Some(2), "Up from the first wraps");
        screen.update(Event::MentionKey(MentionKey::Down));
        assert_eq!(selected(&screen), Some(0), "Down from the last wraps");
        screen.update(Event::MentionKey(MentionKey::Down));
        assert_eq!(selected(&screen), Some(1));
        screen.update(Event::MentionKey(MentionKey::Accept));
        let view = screen.view(false);
        assert_eq!(
            view.draft, "see @docs/  then",
            "the word is replaced, a space follows"
        );
        assert_eq!(view.draft_caret, 11);
        assert!(view.file_mentions.is_empty() && !view.mention_indexing);
    }

    #[test]
    fn escape_closes_the_menu_until_the_word_changes() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        let (_, _, seq) = type_and_search(&mut screen, "@a");
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![file(main, "a.rs", FileKind::File)]),
        });
        screen.update(Event::MentionKey(MentionKey::Dismiss));
        assert!(screen.view(false).file_mentions.is_empty());
        // Typing on in the same word keeps it closed.
        assert!(
            screen
                .update(Event::DraftChanged("@ab".to_owned()))
                .is_empty()
        );
        assert!(screen.view(false).file_mentions.is_empty());
        // Leaving the word and starting another opens it again.
        screen.update(Event::DraftChanged("@ab ".to_owned()));
        let effects = screen.update(Event::DraftChanged("@ab @c".to_owned()));
        debounce(&effects);
        // Keys with no menu do nothing.
        let (mut idle, _) = mentioning();
        assert!(
            idle.update(Event::MentionKey(MentionKey::Accept))
                .is_empty()
        );
        assert_eq!(idle.view(false).draft, "");
    }

    #[test]
    fn the_menu_only_opens_for_a_real_token() {
        let (mut screen, _) = mentioning();
        for draft in [
            "mail a@b.com",
            "mid@word",
            "plain",
            "```\n@src\n```",
            "`@src`",
            "`code` and `@src`",
            "``a ` @src``",
        ] {
            assert!(
                screen
                    .update(Event::DraftChanged(draft.to_owned()))
                    .is_empty(),
                "{draft:?}"
            );
        }
        for draft in ["@", "x\n@s", "`lone @s", "``` \n```\n@s"] {
            debounce(&screen.update(Event::DraftChanged(draft.to_owned())));
        }
    }

    #[test]
    fn no_target_no_file_search_and_offline_no_menu() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        assert!(!searches_files(&mut screen, "@a"), "nowhere to search");
        screen.update(Event::TargetToggled(id_of(&checkouts, "main")));
        screen.set_online(false);
        assert!(
            screen
                .update(Event::DraftChanged("@ab".to_owned()))
                .is_empty()
        );
        screen.set_online(true);
        debounce(&screen.update(Event::DraftChanged("@abc".to_owned())));
    }

    #[test]
    fn a_failed_search_shows_no_menu() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        let (_, _, seq) = type_and_search(&mut screen, "@a");
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![file(main, "a.rs", FileKind::File)]),
        });
        let (_, _, seq) = type_and_search(&mut screen, "@ab");
        screen.update(Event::FilesFound {
            seq,
            result: Err(ClientFailure::new(
                crate::client::FailureKind::NotFound,
                "no such checkout".to_owned(),
            )),
        });
        assert!(screen.view(false).file_mentions.is_empty());
    }

    #[test]
    fn indexing_is_reported_while_the_menu_is_open() {
        let (mut screen, _) = mentioning();
        let (_, _, seq) = type_and_search(&mut screen, "@a");
        screen.update(Event::FilesFound {
            seq,
            result: Ok(FileSearchResult {
                entries: Vec::new(),
                truncated: false,
                indexing: true,
            }),
        });
        let view = screen.view(false);
        assert!(view.mention_indexing);
        assert!(
            view.file_mentions
                .iter()
                .all(|m| m.section != MentionSection::Files)
        );
        screen.update(Event::DraftChanged("done".to_owned()));
        assert!(!screen.view(false).mention_indexing);
    }

    #[test]
    fn an_existing_chat_searches_its_targets_working_directory_first() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let mut existing = chat("Existing", 1, false);
        existing.targets = vec![id_of(&checkouts, "wt-b"), id_of(&checkouts, "main")];
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: Some(existing),
            plan_id: None,
        });
        let (ids, _, seq) = type_and_search(&mut screen, "@x");
        assert_eq!(ids, [id_of(&checkouts, "wt-b"), id_of(&checkouts, "main")]);
        // The working directory's files insert relative, the other target's absolute.
        let wt_b = checkouts
            .iter()
            .find(|c| c.display_name == "wt-b")
            .expect("wt-b");
        let main = checkouts
            .iter()
            .find(|c| c.display_name == "main")
            .expect("main");
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![
                file(wt_b, "x/one.rs", FileKind::File),
                file(main, "x/two.rs", FileKind::File),
            ]),
        });
        screen.update(Event::MentionPicked(1));
        assert_eq!(screen.view(false).draft, "@/work/main/x/two.rs ");
        let (_, _, seq) = type_and_search(&mut screen, "@x");
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![file(wt_b, "x/one.rs", FileKind::File)]),
        });
        screen.update(Event::MentionPicked(0));
        assert_eq!(screen.view(false).draft, "@x/one.rs ");
    }

    #[test]
    fn a_new_worktree_chat_searches_the_repositorys_primary_checkout() {
        let (mut screen, checkouts) = ready(ChatPrefs::default());
        let primary = checkouts
            .iter()
            .find(|c| c.display_name == "main")
            .expect("main");
        screen.update(Event::NewWorktreeChanged(Some(primary.repository_id)));
        let (ids, _, seq) = type_and_search(&mut screen, "@l");
        assert_eq!(ids, [primary.id]);
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![file(primary, "lib.rs", FileKind::File)]),
        });
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(
            screen.view(false).draft,
            "@lib.rs ",
            "relative: the worktree has the same tree"
        );
        screen.update(Event::NewWorktreeChanged(None));
        assert!(!searches_files(&mut screen, "@l"), "nowhere to search");
    }

    const THREAD: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";

    fn thread(title: &str) -> MentionThread {
        MentionThread {
            id: THREAD.parse().expect("a uuid"),
            title: title.to_owned(),
        }
    }

    fn rows(screen: &ComposerScreen) -> Vec<(MentionSection, String)> {
        screen
            .view(false)
            .file_mentions
            .into_iter()
            .map(|m| (m.section, m.label))
            .collect()
    }

    /// Type `text` and have the file search answer with `files`.
    fn type_and_find(screen: &mut ComposerScreen, text: &str, files: Vec<FileMatch>) {
        let (_, _, seq) = type_and_search(screen, text);
        screen.update(Event::FilesFound {
            seq,
            result: found(files),
        });
    }

    #[test]
    fn a_thread_is_found_by_its_title_and_written_as_a_chip() {
        let (mut screen, _) = mentioning();
        screen.update(Event::DraftChanged("see @".to_owned()));
        screen.update(Event::MentionThreadsLoaded(Ok(vec![thread(
            "Fix flaky test",
        )])));
        type_and_find(&mut screen, "see @flak", Vec::new());
        assert_eq!(
            rows(&screen),
            [(MentionSection::Threads, "Fix flaky test".to_owned())]
        );
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(
            screen.view(false).draft,
            format!("see [Fix flaky test](openthrottle://chat/{THREAD}) ")
        );
    }

    #[test]
    fn a_linked_thread_names_its_machine_and_joins_without_moving_the_highlight() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        type_and_find(
            &mut screen,
            "@flak",
            vec![
                file(main, "flak.rs", FileKind::File),
                file(main, "flake.nix", FileKind::File),
            ],
        );
        screen.update(Event::MentionKey(MentionKey::Down));
        screen.update(Event::LinkedThreadsLoaded(vec![
            LinkedThreads {
                machine: "attic".to_owned(),
                result: Err("could not reach attic".to_owned()),
            },
            LinkedThreads {
                machine: "studio".to_owned(),
                result: Ok(vec![thread("Flaky CI")]),
            },
        ]));
        let view = screen.view(false);
        assert_eq!(view.mention_hint.as_deref(), Some("Could not reach attic"));
        let selected: Vec<_> = view.file_mentions.iter().filter(|m| m.selected).collect();
        assert_eq!(selected[0].label, "flake.nix");
        let at = view
            .file_mentions
            .iter()
            .position(|m| m.label == "Flaky CI")
            .expect("the linked thread");
        screen.update(Event::MentionPicked(at));
        assert_eq!(
            screen.view(false).draft,
            format!("[Flaky CI (on studio)](openthrottle://chat/{THREAD}?machine=studio) ")
        );
    }

    #[test]
    fn a_model_chip_tells_the_agent_and_leaves_the_threads_model() {
        let (mut screen, _) = mentioning();
        let model = screen.view(false).model_chip.clone();
        type_and_find(&mut screen, "ask @sonn", Vec::new());
        assert_eq!(
            rows(&screen),
            [(MentionSection::Models, "Claude Code · Sonnet".to_owned())]
        );
        screen.update(Event::MentionKey(MentionKey::Accept));
        let view = screen.view(false);
        assert_eq!(
            view.draft,
            "ask [Claude Code · Sonnet](openthrottle://model/claude/sonnet) "
        );
        assert_eq!(view.model_chip, model, "the thread's model stays");
        assert_eq!(view.mention_note, None);
        let prompt = screen.send_prompt();
        assert!(prompt.contains("`delegate_chat`"), "{prompt}");
        assert!(
            prompt.contains("driver `claude`, model `sonnet`"),
            "{prompt}"
        );
    }

    #[test]
    fn a_driver_without_mcp_says_so_and_gets_no_note() {
        let (mut screen, _) = mentioning();
        for caps in &mut screen.capabilities {
            caps.mcp = false;
        }
        screen.update(Event::DraftChanged(
            "[x](openthrottle://model/claude/sonnet) do it".to_owned(),
        ));
        assert_eq!(
            screen.view(false).mention_note.as_deref(),
            Some("Claude Code has no MCP support, so it cannot hand work to a mentioned model.")
        );
        assert!(!screen.send_prompt().contains("delegate_chat"));
    }

    #[test]
    fn a_folder_goes_in_as_its_path_and_uploads_nothing() {
        let (mut screen, _) = mentioning();
        type_and_find(&mut screen, "look in @fold", Vec::new());
        assert_eq!(
            rows(&screen),
            [(MentionSection::Folder, "Choose a folder…".to_owned())]
        );
        let asked = screen.view(false).folder_request;
        assert!(
            screen
                .update(Event::MentionKey(MentionKey::Accept))
                .is_empty()
        );
        assert_eq!(screen.view(false).folder_request, asked + 1);
        assert_eq!(screen.view(false).draft, "look in ");
        let effects = screen.update(Event::FolderMentioned("/Users/me/My Docs".to_owned()));
        assert!(
            !effects
                .iter()
                .any(|e| matches!(e, Effect::UploadAttachment { .. }))
        );
        let view = screen.view(false);
        assert_eq!(view.draft, "look in @\"/Users/me/My Docs/\" ");
        assert!(view.attachments.is_empty());
    }

    #[test]
    fn a_path_with_whitespace_is_quoted() {
        let (mut screen, checkouts) = mentioning();
        let main = &checkouts[1];
        let (_, _, seq) = type_and_search(&mut screen, "@my");
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![
                file(main, "my notes/a b.md", FileKind::File),
                file(main, "my dir", FileKind::Dir),
            ]),
        });
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(screen.view(false).draft, "@\"my notes/a b.md\" ");
        let (_, _, seq) = type_and_search(&mut screen, "@my");
        screen.update(Event::FilesFound {
            seq,
            result: found(vec![file(main, "my dir", FileKind::Dir)]),
        });
        screen.update(Event::MentionKey(MentionKey::Accept));
        assert_eq!(screen.view(false).draft, "@\"my dir/\" ");
    }

    #[test]
    fn a_new_chat_in_a_worktree_of_several_repositories_sends_the_first_as_primary() {
        let (mut screen, checkouts) = picker();
        let repo = |name: &str| {
            screen
                .repositories
                .iter()
                .find(|r| r.name == name)
                .map(|r| r.id)
                .expect("repository")
        };
        let (alpha, zeta, old) = (repo("alpha"), repo("zeta"), repo("old"));
        // Archived repositories are not offered; the others by name.
        let picker_view = screen.view(false).worktree;
        assert!(picker_view.visible && picker_view.selected.is_empty());
        let names: Vec<&str> = picker_view
            .options
            .iter()
            .map(|o| o.name.as_str())
            .collect();
        assert_eq!(names, ["alpha", "zeta"]);
        assert_eq!(picker_view.summary, "No worktree");
        assert!(!picker_view.options.iter().any(|o| o.id == old.to_string()));

        screen.update(Event::WorktreeRepositoryToggled(zeta));
        screen.update(Event::WorktreeRepositoryToggled(alpha));
        // An archived repository cannot join.
        screen.update(Event::WorktreeRepositoryToggled(old));
        let view = screen.view(false).worktree;
        assert_eq!(view.summary, "New worktree of zeta +1");
        assert_eq!(
            view.selected
                .iter()
                .map(|r| (r.name.as_str(), r.role_label.as_deref()))
                .collect::<Vec<_>>(),
            [("zeta", Some("Primary")), ("alpha", Some("Also"))]
        );
        screen.update(Event::WorktreeRepositoryMadeFirst(alpha));
        assert_eq!(
            screen.view(false).worktree.summary,
            "New worktree of alpha +1"
        );

        screen.update(Event::DraftChanged("share the types".to_owned()));
        let effects = screen.update(Event::SendTapped);
        let Some(Effect::SendChat { settings, .. }) = effects
            .iter()
            .find(|e| matches!(e, Effect::SendChat { .. }))
        else {
            panic!("no send: {effects:?}");
        };
        assert_eq!(settings.targets, None, "never with targets");
        assert_eq!(
            settings.worktree,
            Some(NewWorktree {
                repository_id: alpha,
                base: None,
                branch: None,
                additional_repositories: vec![WorktreeRepository {
                    repository_id: zeta,
                    base: None
                }],
                prepared: None,
            })
        );
        let _ = checkouts;
    }

    #[test]
    fn a_repository_with_a_missing_checkout_is_in_no_picker() {
        let (mut screen, checkouts) = picker();
        let mut gone = checkouts.clone();
        let alpha_primary = gone
            .iter_mut()
            .find(|c| c.display_name == "alpha")
            .expect("alpha");
        alpha_primary.missing_since = Some(UnixMillis(7));
        let alpha = alpha_primary.repository_id;
        let repositories = screen.repositories.clone();
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts: gone,
            repositories,
        });
        let view = screen.view(false);
        assert!(
            !view.worktree.options.iter().any(|o| o.name == "alpha"),
            "not in the worktree picker"
        );
        screen.update(Event::WorktreeRepositoryToggled(alpha));
        assert!(screen.view(false).worktree.selected.is_empty());
        let labels: Vec<&str> = view
            .target_groups
            .iter()
            .flat_map(|g| g.choices.iter().map(|c| c.label.as_str()))
            .collect();
        assert!(
            !labels.contains(&"alpha"),
            "nor in the target picker: {labels:?}"
        );
        assert!(
            labels.contains(&"a-wt"),
            "its worktrees are separate checkouts"
        );
    }

    fn png(name: &str) -> FileInput {
        FileInput {
            file_name: name.to_owned(),
            mime: "image/png".to_owned(),
            bytes: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2],
        }
    }

    /// A composer on a driver that takes images, with a target and a draft.
    pub(super) fn imaging() -> ComposerScreen {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        let apex = repository("apex", None, false);
        let main = checkout_in(apex.id, "main", CheckoutKind::Primary);
        screen.update(Event::SetupLoaded {
            capabilities: vec![DriverCapabilities {
                images: true,
                ..caps()
            }],
            checkouts: vec![main],
            repositories: vec![apex],
        });
        screen.update(Event::DraftChanged("look".to_owned()));
        screen
    }

    fn attach(screen: &mut ComposerScreen, images: Vec<FileInput>) -> Vec<u64> {
        screen
            .update(Event::FilesAttached {
                files: images,
                paste_has_text: false,
            })
            .into_iter()
            .filter_map(|e| match e {
                Effect::UploadAttachment { local, .. } => Some(local),
                _ => None,
            })
            .collect()
    }

    fn uploaded(local: u64) -> (Event, ot_client::domain::AttachmentId) {
        let id = ot_client::domain::AttachmentId::new_v7();
        let event = Event::AttachmentUploaded {
            local,
            result: Ok(Attachment {
                id,
                mime: ot_client::domain::AttachmentMime::Png,
                byte_size: 10,
                file_name: "a.png".to_owned(),
                created_at: UnixMillis(0),
                turn_id: None,
            }),
        };
        (event, id)
    }

    fn states(screen: &ComposerScreen) -> Vec<AttachmentState> {
        screen
            .view(false)
            .attachments
            .iter()
            .map(|a| a.state)
            .collect()
    }

    #[test]
    fn files_dropped_on_a_loading_thread_wait_for_it_and_join_its_draft() {
        let mut screen = imaging();
        let mut existing = chat("old", 1, false);
        existing.driver = "claude".to_owned();
        screen.update(Event::Opened {
            chat_id: Some(existing.id),
            chat: None,
            plan_id: None,
        });
        screen.update(Event::DraftChanged("half a thought".to_owned()));
        let effects = screen.update(Event::FilesDropped {
            files: vec![png("shot.png")],
        });
        assert!(effects.is_empty(), "the thread is not loaded yet");
        assert!(screen.view(false).attachments.is_empty());
        let effects = screen.update(Event::ChatLoaded(existing.clone()));
        assert!(
            matches!(effects.as_slice(), [Effect::UploadAttachment { .. }]),
            "{effects:?}"
        );
        let v = screen.view(false);
        assert_eq!(v.draft, "half a thought");
        assert_eq!(v.attachments.len(), 1);
        // Another thread opened first: the drop does not follow.
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert!(screen.view(false).attachments.is_empty());
    }

    #[test]
    fn an_attached_image_uploads_as_a_chip_and_send_waits_for_it() {
        let mut screen = imaging();
        let effects = screen.update(Event::FilesAttached {
            files: vec![png("shot.png")],
            paste_has_text: false,
        });
        let [
            Effect::UploadAttachment {
                local,
                file_name,
                mime,
                bytes,
            },
        ] = effects.as_slice()
        else {
            panic!("one upload: {effects:?}");
        };
        assert_eq!(file_name, "shot.png");
        assert_eq!(*mime, ot_client::domain::AttachmentMime::Png);
        assert_eq!(bytes.len(), 10);
        let v = screen.view(false);
        assert_eq!(v.attachments.len(), 1);
        assert_eq!(v.attachments[0].state, AttachmentState::Uploading);
        assert_eq!(v.attachments[0].image_key, format!("local-{local}"));
        assert_eq!(v.attachments[0].size_label, "10 bytes");
        assert!(!v.can_send);
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Waiting for the attachments to upload…")
        );

        let (done, id) = uploaded(*local);
        screen.update(done);
        assert_eq!(states(&screen), [AttachmentState::Ready]);
        assert!(screen.view(false).can_send);
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { attachments, .. }] = sent.as_slice() else {
            panic!("a send: {sent:?}");
        };
        assert_eq!(attachments, &[id]);
        assert!(!screen.view(false).can_attach, "not while sending");

        screen.update(Event::Sent {
            token: 1,
            chat: chat("t", 0, false),
        });
        assert!(
            screen.view(false).attachments.is_empty(),
            "sent with the turn"
        );
    }

    #[test]
    fn a_failed_upload_blocks_the_send_until_it_is_removed() {
        let mut screen = imaging();
        let locals = attach(&mut screen, vec![png("a.png"), png("b.png")]);
        let (done, id) = uploaded(locals[0]);
        screen.update(done);
        screen.update(Event::AttachmentUploaded {
            local: locals[1],
            result: Err(ClientFailure {
                conflict: Some(Box::new(ot_client::Conflict::AttachmentType)),
                ..ClientFailure::new(crate::client::FailureKind::Other, "attachment type")
            }),
        });
        let v = screen.view(false);
        assert_eq!(
            v.attachments.iter().map(|a| a.state).collect::<Vec<_>>(),
            [AttachmentState::Ready, AttachmentState::Failed]
        );
        assert_eq!(
            v.attachments[1].error.as_deref(),
            Some("Attach a PNG, JPEG, GIF or WebP image.")
        );
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Remove the attachments that failed to upload")
        );

        screen.update(Event::AttachmentRemoved(locals[1]));
        let sent = screen.update(Event::SendTapped);
        assert!(
            matches!(sent.as_slice(), [Effect::SendChat { attachments, .. }] if attachments == &[id])
        );
    }

    fn page_element() -> PageChipInput {
        PageChipInput {
            context: crate::context_chips::PageContext::Element {
                url: "https://example.com/login".to_owned(),
                selector: "form > button".to_owned(),
                text: "Sign in".to_owned(),
                outer_html: "<button>Sign in</button>".to_owned(),
            },
            crop: Some(png("")),
        }
    }

    #[test]
    fn a_recording_goes_in_as_an_at_mention_at_the_end_of_the_draft() {
        let mut screen = imaging();
        screen.update(Event::DraftChanged("Look at this".to_owned()));
        let effects = screen.update(Event::PathMentioned(
            "/data/chats/c1/recordings/recording-20261216-103105.gif".to_owned(),
        ));
        assert_eq!(effects, []);
        assert_eq!(
            screen.view(false).draft,
            "Look at this @/data/chats/c1/recordings/recording-20261216-103105.gif "
        );
        // A path with a space is quoted, and a draft ending in a space gets no second one.
        screen.update(Event::DraftChanged("x ".to_owned()));
        screen.update(Event::PathMentioned("/tmp/my rec.gif".to_owned()));
        assert_eq!(screen.view(false).draft, "x @\"/tmp/my rec.gif\" ");
    }

    #[test]
    fn a_page_chip_sends_untrusted_page_content_and_its_crop() {
        let mut screen = imaging();
        let chip = page_element();
        let effects = screen.update(Event::PageChipAdded(chip.clone()));
        let [
            Effect::UploadAttachment {
                local, file_name, ..
            },
        ] = effects.as_slice()
        else {
            panic!("its crop uploads: {effects:?}");
        };
        assert_eq!(file_name, "page-element.png");
        let v = screen.view(false);
        assert!(v.attachments.is_empty(), "not drawn as an image chip");
        let [page] = v.context_chips.as_slice() else {
            panic!("one page chip: {:?}", v.context_chips);
        };
        assert_eq!(page.kind, crate::context_chips::ContextChipKind::Element);
        assert_eq!(
            (page.title.as_str(), page.detail.as_str()),
            ("Sign in", "example.com")
        );
        assert_eq!(page.image_key, Some(format!("local-{local}")));
        assert_eq!(
            v.send_disabled_reason.as_deref(),
            Some("Waiting for the attachments to upload…")
        );

        let (done, id) = uploaded(*local);
        screen.update(done);
        let sent = screen.update(Event::SendTapped);
        let [
            Effect::SendChat {
                prompt,
                attachments,
                ..
            },
        ] = sent.as_slice()
        else {
            panic!("a send: {sent:?}");
        };
        assert_eq!(attachments, &[id]);
        assert_eq!(
            prompt,
            &context_chips::prompt_with_chips(
                "look",
                [(&ContextChip::Page(chip.context.clone()), true)]
            )
        );
        assert!(
            prompt.starts_with("look\n\nThe user pointed at this page element:\n<page-content")
        );
        assert!(prompt.contains("(screenshot attached)"));
    }

    fn review_note() -> ReviewNote {
        ReviewNote {
            path: "src/lib.rs".to_owned(),
            line: 12,
            removed: false,
            repository: None,
            line_text: "log();".to_owned(),
            comment: "Why?".to_owned(),
            commit: None,
            end_line: None,
            in_file: false,
        }
    }

    #[test]
    fn two_quotes_stay_apart_and_in_order_with_each_comment_under_its_own() {
        let mut screen = imaging();
        let quote = |turn: &str, text: &str| {
            ReplyQuote::new(turn, "Explain the parser", text).expect("a quote")
        };
        screen.update(Event::ReplyQuoted(quote("t1", "one token")));
        let first = screen.view(false).context_chips[0].clone();
        assert!(first.focus_comment);
        assert_eq!(first.turn_id.as_deref(), Some("t1"));
        let first: u64 = first.id.parse().expect("a local id");
        screen.update(Event::QuoteCommentFocused(first));
        screen.update(Event::QuoteCommentChanged {
            local: first,
            comment: "Why?".to_owned(),
        });
        screen.update(Event::ReplyQuoted(quote("t2", "the column")));
        let chips = screen.view(false).context_chips;
        assert!(!chips[0].focus_comment && chips[1].focus_comment);
        assert!(
            screen.draft().contains("[Quote 1] [Quote 2]"),
            "{}",
            screen.draft()
        );
        let sent = screen.update(Event::SendTapped);
        let [Effect::SendChat { prompt, .. }] = sent.as_slice() else {
            panic!("a send: {sent:?}");
        };
        let at = |part: &str| {
            prompt
                .find(part)
                .unwrap_or_else(|| panic!("{part}: {prompt}"))
        };
        assert!(at("> one token\n\nWhy?") < at("> the column"), "{prompt}");
    }

    #[test]
    fn a_chip_puts_its_token_at_the_caret_and_takes_it_along_when_removed() {
        let mut screen = imaging();
        screen.update(Event::DraftChanged("look at this please".to_owned()));
        screen.update(Event::CaretMoved(7));
        screen.update(Event::ReviewCommentAdded(review_note()));
        assert_eq!(screen.draft(), "look at [Comment 1] this please");
        let excerpt = TerminalExcerpt::new("zsh", "boom").expect("an excerpt");
        screen.update(Event::TerminalExcerptAdded(excerpt.clone()));
        screen.update(Event::TerminalExcerptAdded(excerpt));
        assert_eq!(
            screen.draft(),
            "look at [Comment 1] [Terminal 1] [Terminal 2] this please"
        );
        let v = screen.view(false);
        assert_eq!(
            v.context_chips
                .iter()
                .map(|c| (c.title.as_str(), c.comment.as_deref()))
                .collect::<Vec<_>>(),
            [("lib.rs:12", Some("Why?")), ("zsh", None), ("zsh", None)]
        );
        let prompt = screen.send_prompt();
        assert!(
            prompt.contains(
                "[Comment 1] The user commented on this line of the diff:\n> src/lib.rs:12\n"
            ),
            "{prompt}"
        );

        let id = v.context_chips[1].id.parse().expect("a local id");
        screen.update(Event::AttachmentRemoved(id));
        assert_eq!(
            screen.draft(),
            "look at [Comment 1] [Terminal 2] this please"
        );
        assert_eq!(screen.view(false).context_chips.len(), 2);
        assert!(screen.view(false).draft_revision > v.draft_revision);
    }

    #[test]
    fn a_driver_without_images_gets_a_page_chips_crop_as_a_file() {
        let mut screen = imaging();
        let repositories = screen.repositories.clone();
        let checkouts = screen.checkouts.clone();
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts,
            repositories,
        });
        screen.update(Event::DraftChanged(String::new()));
        let region = PageChipInput {
            context: crate::context_chips::PageContext::Region {
                url: "https://example.com/".to_owned(),
                rect: crate::context_chips::PageRect {
                    x: 0,
                    y: 10,
                    width: 200,
                    height: 50,
                },
                note: "this".to_owned(),
            },
            crop: None,
        };
        assert_eq!(screen.update(Event::PageChipAdded(region.clone())), []);
        let element = page_element();
        let cropped = screen.update(Event::PageChipAdded(element.clone()));
        let [Effect::UploadAttachment { local, .. }] = cropped.as_slice() else {
            panic!("the crop uploads: {cropped:?}");
        };
        let v = screen.view(false);
        assert_eq!(v.context_chips.len(), 2);
        assert_eq!(v.context_chips[0].image_key, None, "a region with no crop");
        assert!(v.image_note.is_some(), "the crop goes as a file");
        assert!(!v.can_send, "the crop is still uploading");
        let (event, crop) = uploaded(*local);
        screen.update(event);

        let sent = screen.update(Event::SendTapped);
        let [
            Effect::SendChat {
                prompt,
                attachments,
                ..
            },
        ] = sent.as_slice()
        else {
            panic!("a send: {sent:?}");
        };
        assert_eq!(attachments, &[crop]);
        assert_eq!(
            prompt,
            &context_chips::prompt_with_chips(
                "",
                [
                    (&ContextChip::Page(region.context.clone()), false),
                    (&ContextChip::Page(element.context.clone()), true)
                ]
            )
        );

        screen.update(Event::Sent {
            token: 1,
            chat: chat("t", 0, false),
        });
        assert!(
            screen.view(false).context_chips.is_empty(),
            "sent with the turn"
        );
    }

    #[test]
    fn the_limits_refuse_with_clear_copy_and_a_paste_with_text_is_text() {
        let mut screen = imaging();
        assert_eq!(
            screen.update(Event::FilesAttached {
                files: vec![png("a.png")],
                paste_has_text: true,
            }),
            [],
            "the paste is text"
        );
        assert!(screen.view(false).attachments.is_empty());

        let most: Vec<FileInput> = (0..MAX_TURN_ATTACHMENTS)
            .map(|n| png(&format!("{n}.png")))
            .collect();
        assert_eq!(attach(&mut screen, most).len(), MAX_TURN_ATTACHMENTS);
        let v = screen.view(false);
        assert_eq!(v.attachments.len(), MAX_TURN_ATTACHMENTS);
        assert!(!v.can_attach);
        assert_eq!(
            v.attach_disabled_reason.as_deref(),
            Some("A message can carry at most 100 attachments")
        );
        assert!(attach(&mut screen, vec![png("x.png")]).is_empty(), "full");
        let v = screen.view(false);
        assert_eq!(v.attachments.len(), MAX_TURN_ATTACHMENTS, "they stay");
        assert_eq!(
            v.attachment_error.as_deref(),
            Some("A message can carry at most 100 attachments.")
        );
    }

    #[test]
    fn a_large_upload_reports_progress_and_removing_its_chip_cancels_it() {
        let mut screen = imaging();
        let big = FileInput {
            file_name: "big.zip".to_owned(),
            mime: String::new(),
            bytes: vec![0; 4 * 1024 * 1024],
        };
        let locals = attach(&mut screen, vec![big]);
        let local = locals[0];
        assert_eq!(screen.view(false).attachments[0].progress, None);
        screen.update(Event::AttachmentProgress {
            local,
            sent: 1024 * 1024,
        });
        assert_eq!(screen.view(false).attachments[0].progress, Some(25));
        assert_eq!(
            screen.update(Event::AttachmentRemoved(local)),
            [Effect::CancelAttachmentUpload { local }]
        );
        assert!(screen.view(false).attachments.is_empty());

        // A finished upload has nothing to cancel.
        let done = attach(&mut screen, vec![png("a.png")])[0];
        screen.update(uploaded(done).0);
        assert_eq!(screen.update(Event::AttachmentRemoved(done)), []);
    }

    #[test]
    fn a_driver_without_images_takes_them_and_says_they_go_as_files() {
        let mut screen = imaging();
        let (repositories, checkouts) = (screen.repositories.clone(), screen.checkouts.clone());
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps()],
            checkouts,
            repositories,
        });
        let v = screen.view(false);
        assert!(v.attach_visible && v.can_attach);
        let text = FileInput {
            file_name: "lib.rs".to_owned(),
            mime: String::new(),
            bytes: b"fn main() {}".to_vec(),
        };
        let code = attach(&mut screen, vec![text])[0];
        assert_eq!(screen.view(false).image_note, None, "no picture");
        screen.update(Event::AttachmentRemoved(code));
        let local = attach(&mut screen, vec![png("a.png")])[0];
        let v = screen.view(false);
        assert_eq!(v.attachment_error, None);
        assert_eq!(
            v.image_note.as_deref(),
            Some("This agent gets the image as a file, not a picture.")
        );
        screen.update(uploaded(local).0);
        screen.update(Event::DraftChanged("look".to_owned()));
        let sent = screen.update(Event::SendTapped);
        assert!(
            matches!(sent.as_slice(), [Effect::SendChat { attachments, .. }] if attachments.len() == 1),
            "{sent:?}"
        );

        let mut screen = imaging();
        assert!(screen.view(false).attach_visible);
        screen.set_online(false);
        let v = screen.view(false);
        assert!(v.attach_visible && !v.can_attach);
        assert_eq!(v.attach_disabled_reason.as_deref(), Some(OFFLINE_REASON));
    }

    #[test]
    fn images_stay_with_their_draft_and_a_late_upload_finds_its_chip() {
        let mut screen = imaging();
        let locals = attach(&mut screen, vec![png("a.png")]);
        let other = ChatId::new_v7();
        screen.update(Event::Opened {
            chat_id: Some(other),
            chat: None,
            plan_id: None,
        });
        assert!(screen.view(false).attachments.is_empty());
        let (done, _) = uploaded(locals[0]);
        screen.update(done);
        screen.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        assert_eq!(states(&screen), [AttachmentState::Ready]);
    }

    #[test]
    fn discarding_a_draft_clears_text_and_images_and_the_undo_never_overwrites_new_typing() {
        let mut screen = imaging();
        screen.update(Event::DraftChanged(String::new()));
        assert!(!screen.view(false).can_discard_draft);
        screen.update(Event::DraftChanged("half a thought".to_owned()));
        let locals = attach(&mut screen, vec![png("a.png")]);
        let (done, _) = uploaded(locals[0]);
        screen.update(done);
        assert!(screen.view(false).can_discard_draft);

        let discarded = screen.discard_draft().expect("something to discard");
        let view = screen.view(false);
        assert!(view.draft.is_empty() && view.attachments.is_empty() && !view.can_discard_draft);
        assert!(screen.discard_draft().is_none(), "nothing left to discard");

        // Undone into an empty composer: both come back.
        assert!(screen.restore_draft(discarded.clone()));
        let view = screen.view(false);
        assert_eq!(view.draft, "half a thought");
        assert_eq!(view.attachments.len(), 1);

        // Discarded again, then something new is typed: the text stays as typed, the image
        // still returns because no image was attached since.
        let discarded = screen.discard_draft().expect("again");
        screen.update(Event::DraftChanged("new words".to_owned()));
        assert!(screen.restore_draft(discarded.clone()));
        let view = screen.view(false);
        assert_eq!(view.draft, "new words");
        assert_eq!(view.attachments.len(), 1);
        // Nothing is left to bring back once both parts are filled.
        assert!(!screen.restore_draft(discarded));
        assert_eq!(screen.view(false).draft, "new words");
    }

    #[test]
    fn a_draft_discarded_in_one_thread_is_restored_into_that_thread_from_another() {
        let mut screen = imaging();
        let first = ChatId::new_v7();
        screen.update(Event::Opened {
            chat_id: Some(first),
            chat: None,
            plan_id: None,
        });
        screen.update(Event::DraftChanged("for the first".to_owned()));
        let discarded = screen.discard_draft().expect("text");
        screen.update(Event::Opened {
            chat_id: Some(ChatId::new_v7()),
            chat: None,
            plan_id: None,
        });
        screen.update(Event::DraftChanged("for the second".to_owned()));
        assert!(screen.restore_draft(discarded));
        assert_eq!(screen.view(false).draft, "for the second");
        screen.update(Event::Opened {
            chat_id: Some(first),
            chat: None,
            plan_id: None,
        });
        assert_eq!(screen.view(false).draft, "for the first");
    }

    fn picker_names(v: &ComposerView) -> Vec<String> {
        v.model_picker
            .groups
            .iter()
            .flat_map(|g| g.models.iter().map(|m| format!("{}/{}", m.driver, m.id)))
            .collect()
    }

    #[test]
    fn the_model_picker_search_finds_models_of_other_agents() {
        let mut screen = three_drivers(ChatPrefs::default());
        screen.update(Event::ModelPickerOpened);
        let v = screen.view(false);
        assert!(v.model_picker.open);
        assert_eq!(picker_names(&v), ["claude/sonnet", "claude/opus"]);
        assert_eq!(v.model_picker.count_label, "2 models");

        screen.update(Event::ModelPickerQueryChanged("luna".to_owned()));
        let v = screen.view(false);
        assert_eq!(picker_names(&v), ["codex/gpt-6-luna"]);
        assert_eq!(v.model_picker.groups[0].label, "Codex");
        assert!(v.model_picker.groups[0].models[0].can_pick);

        // The agent's name matches too, and a miss says so.
        screen.update(Event::ModelPickerQueryChanged("claude opus".to_owned()));
        assert_eq!(picker_names(&screen.view(false)), ["claude/opus"]);
        screen.update(Event::ModelPickerQueryChanged("zzz".to_owned()));
        let v = screen.view(false);
        assert!(v.model_picker.groups.is_empty());
        assert_eq!(
            v.model_picker.empty_label.as_deref(),
            Some("No models match “zzz”")
        );

        // Picking another agent's model moves the new thread to it, and the chip follows.
        screen.update(Event::ModelPickerQueryChanged("luna".to_owned()));
        let effects = screen.update(Event::ModelPicked {
            driver: "codex".to_owned(),
            model: "gpt-6-luna".to_owned(),
        });
        assert!(matches!(effects.as_slice(), [Effect::SaveChatPrefs { .. }]));
        let v = screen.view(false);
        assert_eq!(v.driver_id, "codex");
        assert_eq!(v.model_chip.label, "gpt-6-luna");
        assert!(v.model_picker.open, "the picker stays open");

        // An agent that is not set up cannot be switched to.
        screen.update(Event::ModelPicked {
            driver: "antigravity".to_owned(),
            model: "gemini".to_owned(),
        });
        assert_eq!(screen.view(false).driver_id, "codex");

        screen.update(Event::ModelPickerClosed);
        assert!(!screen.view(false).model_picker.open);
    }

    #[test]
    fn the_rail_holds_every_agent_with_the_ones_not_set_up_last() {
        let mut screen = ComposerScreen::new(ChatPrefs::default());
        screen.set_online(true);
        screen.update(Event::LoadSetup);
        let ids = [
            "claude", "codex", "cursor", "copilot", "opencode", "goose", "pi", "gemini", "amp",
            "qwen", "kiro", "local",
        ];
        let capabilities: Vec<DriverCapabilities> = ids
            .iter()
            .map(|id| {
                let mut c = other_caps(id, &crate::agents::capitalized(id), "m0");
                c.models = (0..30)
                    .map(|n| ModelOption {
                        id: format!("m{n}"),
                        name: format!("Model {n}"),
                        is_default: n == 0,
                        context_window: None,
                        removed: false,
                    })
                    .collect();
                c
            })
            .collect();
        screen.update(Event::SetupLoaded {
            capabilities,
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        // Every other agent is installed except codex, goose and amp.
        screen.update(Event::AgentsLoaded(
            ids.iter()
                .map(|id| {
                    let installed = !matches!(*id, "codex" | "goose" | "amp");
                    crate::agents::tests::status(id, installed, LoginStatus::Authenticated)
                })
                .collect(),
        ));
        screen.update(Event::ModelPickerOpened);
        let v = screen.view(false);
        let rail: Vec<&str> = v
            .model_picker
            .agents
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(rail.len(), 12);
        assert_eq!(&rail[9..], ["codex", "goose", "amp"]);
        assert!(v.model_picker.agents[..9].iter().all(|a| a.set_up));
        assert_eq!(
            v.model_picker.not_set_up_label.as_deref(),
            Some("Not set up")
        );
        assert_eq!(v.model_picker.needs_setup(), None);
        assert_eq!(v.model_picker.count_label, "30 models");

        // Browsing another agent shows its models and changes nothing.
        screen.update(Event::ModelPickerAgentBrowsed("qwen".to_owned()));
        let v = screen.view(false);
        assert!(
            v.model_picker
                .agents
                .iter()
                .any(|a| a.id == "qwen" && a.browsing)
        );
        assert_eq!(v.model_picker.groups[0].models[0].driver, "qwen");
        assert_eq!(v.driver_id, "claude");

        // One not set up says why; a search is over every agent's models again.
        screen.update(Event::ModelPickerAgentBrowsed("goose".to_owned()));
        let v = screen.view(false);
        let goose = v.model_picker.needs_setup().expect("goose is not set up");
        assert_eq!(goose.id, "goose");
        assert!(goose.note.is_some());
        assert_eq!(goose.setup_page(), crate::settings::SettingsPage::AgentClis);
        screen.update(Event::ModelPickerQueryChanged("model".to_owned()));
        assert_eq!(screen.view(false).model_picker.needs_setup(), None);
        // Choosing an agent ends the search.
        screen.update(Event::ModelPickerAgentBrowsed("goose".to_owned()));
        let v = screen.view(false);
        assert!(v.model_picker.query.is_empty() && v.model_picker.needs_setup().is_some());
    }

    #[test]
    fn recent_models_come_first() {
        let mut screen = three_drivers(ChatPrefs::default());
        screen.update(Event::ModelSelected("sonnet".to_owned()));
        screen.update(Event::ModelSelected("opus".to_owned()));
        screen.update(Event::ModelPickerOpened);
        let v = screen.view(false);
        let groups: Vec<(&str, Vec<&str>)> = v
            .model_picker
            .groups
            .iter()
            .map(|g| {
                (
                    g.label.as_str(),
                    g.models.iter().map(|m| m.id.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(groups, [("Recent", vec!["opus", "sonnet"])]);
        assert!(v.model_picker.groups[0].models[0].selected);
    }

    #[test]
    fn the_effort_slider_has_a_stop_per_effort_and_steps_with_the_arrows() {
        let mut screen = three_drivers(ChatPrefs::default());
        let effort = |screen: &ComposerScreen| screen.view(false).model_picker.effort;
        let slider = effort(&screen).expect("claude takes an effort");
        let labels: Vec<&str> = slider.stops.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["Low", "Medium", "High"]);
        assert_eq!(slider.selected, Some(1));
        assert_eq!(slider.label, "Medium");

        // A click on the track picks a stop by its id.
        screen.update(Event::EffortSelected("low".to_owned()));
        assert_eq!(effort(&screen).and_then(|s| s.selected), Some(0));
        // The arrows step it and stop at the ends.
        let effects = screen.update(Event::EffortStepped(1));
        assert!(matches!(effects.as_slice(), [Effect::SaveChatPrefs { .. }]));
        assert_eq!(effort(&screen).and_then(|s| s.selected), Some(1));
        screen.update(Event::EffortStepped(5));
        assert_eq!(screen.view(false).model_chip.effort_level, 3);
        assert_eq!(
            screen.update(Event::EffortStepped(1)),
            [],
            "already at the end"
        );
        screen.update(Event::EffortStepped(-1));
        assert_eq!(effort(&screen).map(|s| s.label), Some("Medium".to_owned()));

        // Codex takes two efforts; a driver with none hides the slider.
        screen.update(Event::DriverSelected("codex".to_owned()));
        assert_eq!(effort(&screen).map(|s| s.stops.len()), Some(2));
        let mut cursor = other_caps("cursor", "Cursor", "auto");
        cursor.efforts.clear();
        cursor.default_effort.clear();
        screen.update(Event::SetupLoaded {
            capabilities: vec![caps(), cursor],
            checkouts: vec![checkout("main", CheckoutKind::Primary)],
            repositories: Vec::new(),
        });
        screen.update(Event::AgentsLoaded(vec![crate::agents::tests::status(
            "cursor",
            true,
            LoginStatus::Authenticated,
        )]));
        screen.update(Event::DriverSelected("cursor".to_owned()));
        assert_eq!(screen.view(false).driver_id, "cursor");
        assert_eq!(effort(&screen), None);
        assert_eq!(screen.update(Event::EffortStepped(1)), []);
    }

    #[test]
    fn use_this_for_new_threads_survives_a_relaunch() -> anyhow::Result<()> {
        let mut screen = three_drivers(ChatPrefs::default());
        screen.update(Event::ModelPicked {
            driver: "codex".to_owned(),
            model: "gpt-6-luna".to_owned(),
        });
        screen.update(Event::EffortSelected("high".to_owned()));
        assert!(!screen.view(false).model_picker.use_for_new_threads);
        let effects = screen.update(Event::UseForNewThreadsChanged(true));
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("saved: {effects:?}");
        };
        assert!(screen.view(false).model_picker.use_for_new_threads);

        // Later choices are remembered per driver, but a new thread starts on the default.
        screen.update(Event::DriverSelected("claude".to_owned()));
        let Some(Effect::SaveChatPrefs { prefs: later }) = screen
            .update(Event::ModelSelected("sonnet".to_owned()))
            .pop()
        else {
            panic!("saved");
        };
        assert!(!screen.view(false).model_picker.use_for_new_threads);
        assert_eq!(later.new_thread_default, prefs.new_thread_default);

        // The app writes the file, quits, and starts again from it.
        let dir = std::env::temp_dir().join(format!("ot-prefs-{}", uuid::Uuid::now_v7()));
        crate::chat_prefs::save(&dir, &later)?;
        let mut relaunched = three_drivers(crate::chat_prefs::load(&dir).for_new_session());
        relaunched.update(Event::Opened {
            chat_id: None,
            chat: None,
            plan_id: None,
        });
        let v = relaunched.view(false);
        assert_eq!(v.driver_id, "codex");
        assert_eq!(v.model_chip.label, "gpt-6-luna");
        assert_eq!(v.model_picker.effort.and_then(|e| e.selected), Some(1));
        assert!(v.model_picker.use_for_new_threads);

        // Unticking it goes back to the last choices.
        let effects = relaunched.update(Event::UseForNewThreadsChanged(false));
        let [Effect::SaveChatPrefs { prefs }] = effects.as_slice() else {
            panic!("saved: {effects:?}");
        };
        assert_eq!(prefs.new_thread_default, None);
        Ok(())
    }
}
