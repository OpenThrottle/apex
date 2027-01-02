//! The chat sidebar (ADR-24): Pinned, then the user's groups in order (each collapsible, renamable,
//! deletable, reorderable, empty ones included), then Active (Today, Previous 7 days and Older for
//! the ungrouped chats, each a section after the Active header) and Settled; a running badge, unread dots,
//! rename, pin, settle, archive, fork and delete with a short undo, the archived view, one-letter
//! shortcuts, keyset paging, and a live feed from `chat.subscribeList`.
//!
//! Settled (plan f660f439) is a state between active and archived: a settled chat leaves Active and
//! its group (its `group_id` is kept, so reactivating returns it there) and shows only in the Settled
//! section. That section is collapsed until opened ([`Event::SettledToggled`]), loads its first page
//! (`chat.list` with `view: settled`, newest settled first) when first opened, and pages on its own
//! ([`Event::LoadMoreSettled`]). Settle and Reactivate are row actions with the archive undo; dropping
//! a row on Settled settles it, and dropping one out of Settled reactivates it ([`Event::ChatDropped`]).
//! Pinning or grouping a settled chat reactivates it first.
//!
//! Snoozed (plan 01a29436) is built the same way, soonest wake first ([`Event::SnoozedToggled`],
//! [`Event::LoadMoreSnoozed`]), and a snoozed chat keeps its pin and group. The presets and the
//! dialog are [`crate::snooze`]'s. Dropping a row on Snoozed opens the dialog; dropping one out of
//! it wakes it first, and pins or groups it once the daemon has answered ([`Then`]).
//!
//! A row's quick button ([`RowQuickActionView`]: Settle, Reactivate or Wake) acts on that row, or,
//! dragged over others, on a range of them ([`range`]). One undo covers however many threads an
//! action changed ([`Undo`]).
//!
//! Both apps render each row's context menu from [`ChatRowView::actions`] (built by
//! [`ChatListScreen::row_actions`]), and send [`Event::ShortcutPressed`] (through
//! `Intent::ChatShortcut`) only while the list has focus and no text field is editing.
//!
//! The filter field above the list: typing searches chats (`search.query` with the chat source,
//! debounced like the Search tab) and replaces the sections with one "Matches" section, best first,
//! each row carrying its snippet. In the archived view it searches archived chats only
//! (`includeArchived`, and only the hits marked archived are kept: OT plan 01a29ab9), so what an
//! archived thread said finds it there; elsewhere archived chats are never searched. An answer for an older
//! query is dropped. A hit for a chat the list has not loaded is drawn from the hit alone (no menu,
//! no time). Offline, or when the search fails, it matches the loaded titles instead and says so.
//!
//! The thread list's own data (the plan "threads UX round"): every row carries a [`ChatRowState`]
//! derived from what the daemon already sends (an open question or permission request, or a turn
//! that failed or was lost and has not been looked at: Needs you; a turn in flight: Working;
//! nothing pending: Idle; archived), a lead word and one line about what the agent is doing or
//! asking, where the thread works, and the inline action that opens it. Above the list sit the
//! status tabs ([`ChatTab`]: Active, the default, is everything not archived) with counts, a title
//! filter, a sort and a project filter. Like the plans list, the daemon runs them (`chat.list`
//! takes `state`, `title`, `projectId` and `sort`; `chat.counts` counts per tab under the title and
//! project filter) because the list pages: filtering loaded rows would hide matches on unloaded
//! pages. The held rows are narrowed and sorted here too, so the list looks right before the
//! reload lands; the daemon's answer is authoritative. The Group control ([`ChatGrouping`]) picks
//! the layout: Your groups (the default, what the sections above describe) or Status (Needs you,
//! Working and Idle sections).
//!
//! The offline cache (ADR-16) keeps its first rows and the groups as a [`ChatListSnapshot`].
//!
//! Groups (`chat.groups`) are not broadcast when created, renamed or reordered, so the screen
//! refetches them on every (re)subscribe, and when a row names a group it does not know (that row
//! sits in the date buckets until the groups arrive). Group changes are optimistic: the screen
//! applies them at once and rolls them back, with the banner, when the daemon refuses. Which groups
//! are collapsed lives in memory only: it resets with the app.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

use jiff::tz::TimeZone;
use ot_client::domain::{
    CHAT_GROUP_NAME_MAX, Chat, ChatActivityKind, ChatAttention, ChatBulkAction, ChatBulkResult,
    ChatCounts, ChatGroup, ChatGroupId, ChatId, ChatListFilter, ChatListItem,
    ChatListView as ListKind, ChatRowDetail, ChatSettledBy, ChatSort, ChatState as ChatStateKind,
    DriverCapabilities, Project, ProjectId, SearchHit, SearchResults, SearchSource, TurnStatus,
    UnixMillis,
};
use ot_client::{Cursor, Page};
use serde::{Deserialize, Serialize};

mod bulk;
pub use bulk::{
    BulkAction, ChatBulkConfirmView, ChatBulkView, ChatRestore, GroupActionsView, GroupBulkAction,
    PickMode, RestoreStep,
};
mod details;
mod offline;
mod range;
pub(crate) use details::apply as apply_details;
pub use details::{PullRequestView, RowDetail, RowDetailOptionView, RowDetails, RowDetailsView};
pub use range::{ChatRangeInput, ChatRangeView, RowQuickActionView};

use crate::app::Intent;
use crate::automations::relative_time;
use crate::badge::ProjectBadge;
use crate::catalog::Catalog;
use crate::chat_ref::{self, ChatRefView, CopyActionView};
use crate::client::ClientFailure;
use crate::common::{Clock, OFFLINE_REASON, Tone};
use crate::effect::Effect;
use crate::needs_you::{self, Candidate, NeedsYou, NeedsYouView};
use crate::offline_queue::{QueueChange, QueuedAction, RestAction, RestOutcome};
use crate::project_picker::{ProjectChoice, project_choices};
use crate::route_toolbar::UnderlineTabView;
use crate::run_question::{OpenRunQuestion, needs_you_label};
use crate::search::DEBOUNCE as FILTER_DEBOUNCE;
use crate::snooze::{self, SnoozeDialogView, SnoozePreset, SnoozePresetView, is_snoozed};
use crate::stepper::StepDirection;
use crate::toasts::{RetryTarget, Toast};
use crate::tool_name::tool_label;

/// How long a deleted chat can be brought back.
pub const UNDO_WINDOW: Duration = Duration::from_secs(5);

/// How long before the sidebar resubscribes after its stream ended on its own.
pub const RESUBSCRIBE_DELAY: Duration = Duration::from_secs(1);

/// The list's note while the daemon is away.
const OFFLINE_NOTE: &str =
    "Offline: settling and snoozing sync later, everything else waits for the daemon";

/// How many of the sidebar's rows the offline cache keeps.
pub const CACHED_ROWS: usize = 100;

const DAY_MS: i64 = 86_400_000;

/// What the offline cache keeps of the sidebar: its first rows, in the daemon's order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatListSnapshot {
    pub rows: Vec<ChatListItem>,
    /// The groups, in order. Snapshots from before groups existed load with none.
    #[serde(default)]
    pub groups: Vec<ChatGroup>,
}

/// Which section of the sidebar a chat sits in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatSectionKind {
    Pinned,
    /// A user group: [`ChatSectionView::group_id`] says which.
    Group,
    /// A project's threads (the Project grouping): [`ChatSectionView::project_id`] says which.
    /// It accepts no drops: a thread's project comes from its checkout.
    Project,
    /// The Project grouping's threads whose repository no project holds.
    NoProject,
    /// The header of the active chats: [`Self::Today`], [`Self::Previous7Days`] and [`Self::Older`]
    /// follow it, each holding the rows. It has no rows itself and accepts dropped chats
    /// (reactivating a settled one).
    Active,
    Today,
    Previous7Days,
    Older,
    /// The settled chats: collapsed by default, paged on its own (`ChatSectionView::has_more`).
    /// It accepts dropped chats (settling them).
    Settled,
    /// The snoozed chats, soonest wake first: collapsed by default and paged on its own, like
    /// [`Self::Settled`]. Dropping a chat on it opens the snooze dialog for it.
    Snoozed,
    /// The filter's matches, best first, replacing every other section while it has text.
    Matches,
    /// The Status layout's sections: the threads in that [`ChatRowState`].
    NeedsYou,
    Working,
    /// Threads that finished and changed files you have not looked at.
    ToReview,
    Idle,
    /// The archived tab's one section when it is not sorted by activity (by activity it is the
    /// age buckets).
    Archived,
}

impl ChatSectionKind {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Pinned => "Pinned",
            Self::Group => "Group",
            Self::Project => "Project",
            Self::NoProject => "No project",
            Self::Active => "Active",
            Self::Today => "Today",
            Self::Previous7Days => "Previous 7 days",
            Self::Older => "Older",
            Self::Settled => "Settled",
            Self::Snoozed => "Snoozed",
            Self::Matches => "Matches",
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::ToReview => "To review",
            Self::Idle => "Idle",
            Self::Archived => "Archived",
        }
    }
}

/// One entry of a row's context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowAction {
    Pin,
    Unpin,
    /// A submenu: [`RowActionView::group_targets`] are its entries. Choosing it does nothing by
    /// itself.
    MoveToGroup,
    MarkUnread,
    MarkRead,
    Rename,
    /// Write the title again with the daemon's text generator (shortcut `E`). It replaces a title
    /// the user typed.
    RegenerateTitle,
    Fork,
    /// "Add to project context…": pick a project to feed the thread's summary to (shortcut `C`).
    AddToContext,
    /// Move the chat from Active to Settled (shortcut `S`).
    Settle,
    /// Bring a settled chat back to Active (shortcut `S`).
    Reactivate,
    /// A submenu: [`RowActionView::snooze_presets`] are its entries (shortcut `Z`, which opens the
    /// snooze dialog). On a snoozed chat it changes the wake time and has no shortcut.
    Snooze,
    /// Bring a snoozed chat back to Active (shortcut `Z`).
    Wake,
    /// The "Auto-settle" toggle (shortcut `T`): [`RowActionView::checked`] says whether it is on.
    /// Off keeps the daemon from settling the chat by itself.
    AutoSettle,
    Archive,
    Unarchive,
    Delete,
}

impl RowAction {
    /// The one-letter shortcut, upper-case.
    #[must_use]
    pub const fn shortcut(self) -> char {
        match self {
            Self::Pin | Self::Unpin => 'P',
            Self::MoveToGroup => 'G',
            Self::MarkUnread | Self::MarkRead => 'U',
            Self::Rename => 'R',
            Self::RegenerateTitle => 'E',
            Self::Fork => 'F',
            Self::AddToContext => 'C',
            Self::Settle | Self::Reactivate => 'S',
            Self::Snooze | Self::Wake => 'Z',
            Self::AutoSettle => 'T',
            Self::Archive | Self::Unarchive => 'A',
            Self::Delete => 'D',
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pin => "Pin",
            Self::Unpin => "Unpin",
            Self::MoveToGroup => "Move to group",
            Self::MarkUnread => "Mark as unread",
            Self::MarkRead => "Mark as read",
            Self::Rename => "Rename",
            Self::RegenerateTitle => "Regenerate title",
            Self::Fork => "Fork",
            Self::AddToContext => "Add to project context…",
            Self::Settle => "Settle",
            Self::Reactivate => "Reactivate",
            Self::Snooze => "Snooze",
            Self::Wake => "Wake",
            Self::AutoSettle => "Auto-settle",
            Self::Archive => "Archive",
            Self::Unarchive => "Unarchive",
            Self::Delete => "Delete",
        }
    }
}

/// The state a thread is in, as its row shows it. Derived in [`row_state`] from what the daemon
/// sends; nothing is stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatRowState {
    /// An open question or permission request, or a turn that failed or was lost and has not been
    /// looked at.
    NeedsYou,
    /// A turn is in flight and needs nothing.
    Working,
    /// The latest turn finished and the thread changed files you have not looked at (or that
    /// changed again since).
    ToReview,
    /// Nothing pending. Settled threads are idle.
    Idle,
    Archived,
}

impl ChatRowState {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::ToReview => "To review",
            Self::Idle => "Idle",
            Self::Archived => "Archived",
        }
    }

    /// The tone its badge is drawn in.
    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::NeedsYou => Tone::Warning,
            Self::Working => Tone::Active,
            Self::ToReview => Tone::Success,
            Self::Idle | Self::Archived => Tone::Neutral,
        }
    }
}

/// A status tab of the thread list. Active, the default, is everything not archived.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChatTab {
    #[default]
    Active,
    NeedsYou,
    Working,
    ToReview,
    Idle,
    Archived,
}

impl ChatTab {
    /// The tabs in the order they are drawn: [`ChatListView::tabs`] follows it.
    pub const ALL: [Self; 6] = [
        Self::Active,
        Self::NeedsYou,
        Self::Working,
        Self::ToReview,
        Self::Idle,
        Self::Archived,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::NeedsYou => "Needs you",
            Self::Working => "Working",
            Self::ToReview => "To review",
            Self::Idle => "Idle",
            Self::Archived => "Archived",
        }
    }

    /// The state the tab keeps; none for Active and Archived.
    const fn state(self) -> Option<ChatStateKind> {
        match self {
            Self::NeedsYou => Some(ChatStateKind::NeedsYou),
            Self::Working => Some(ChatStateKind::Working),
            Self::ToReview => Some(ChatStateKind::ToReview),
            Self::Idle => Some(ChatStateKind::Idle),
            Self::Active | Self::Archived => None,
        }
    }

    /// Whether the tab lists the settled threads (they are idle, and not archived).
    const fn shows_settled(self) -> bool {
        matches!(self, Self::Active | Self::Idle)
    }
}

/// How the list is laid out (the Group control).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChatGrouping {
    /// Needs you, Working, To review and Idle sections (then the collapsed Settled one).
    Status,
    /// Pinned, then one collapsible section per project by name, then No project.
    Project,
    /// Pinned, then the user's groups, then Active by age, then Settled: the layout the list had
    /// before the Group control, and still the default until the apps offer the control.
    #[default]
    YourGroups,
}

impl ChatGrouping {
    pub const ALL: [Self; 3] = [Self::Status, Self::YourGroups, Self::Project];

    /// The name the device's preferences keep it under.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::YourGroups => "yourGroups",
            Self::Project => "project",
        }
    }

    /// The grouping stored under `key`, if it is one.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|g| g.key() == key)
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Status => "Status",
            Self::YourGroups => "Your groups",
            Self::Project => "Project",
        }
    }
}

/// One choice of the Group control.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatGroupingOptionView {
    pub grouping: ChatGrouping,
    pub label: String,
    pub selected: bool,
}

/// One choice of the sort menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatSortOptionView {
    pub sort: ChatSort,
    pub label: String,
    pub selected: bool,
}

/// The sort choices, in the menu's order.
const SORTS: [(ChatSort, &str); 3] = [
    (ChatSort::Updated, "Last activity"),
    (ChatSort::Created, "Created"),
    (ChatSort::Title, "Title"),
];

/// The button on a row that needs the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatInlineAction {
    /// Answer the question, or see what failed.
    Reply,
    /// Review the tool request.
    Approve,
    /// Open the thread with its changes review open (`Intent::ReviewChat`).
    Review,
}

/// A row's inline action: it opens the thread (`Intent::OpenChat`), where the answer is given; a
/// [`ChatInlineAction::Review`] opens it with the changes review open (`Intent::ReviewChat`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatInlineActionView {
    pub action: ChatInlineAction,
    pub label: String,
    /// The thread it opens.
    pub chat_id: String,
}

/// A menu entry, ready to draw. A disabled entry stays in the menu and its shortcut does nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowActionView {
    pub id: RowAction,
    pub label: String,
    /// The shortcut letter, upper-case ("P").
    pub shortcut: String,
    pub destructive: bool,
    pub enabled: bool,
    /// A toggle's state (draw a check mark): `Some` for [`RowAction::AutoSettle`], `None` for every
    /// other entry.
    pub checked: Option<bool>,
    /// The submenu of [`RowAction::MoveToGroup`]: each other group, "New group…", and "Remove from
    /// group" when the chat is in one. Empty for every other entry.
    pub group_targets: Vec<GroupTargetView>,
    /// The submenu of [`RowAction::Snooze`] (`SnoozeInput::Choose`). Empty for every other entry.
    pub snooze_presets: Vec<SnoozePresetView>,
}

/// What a [`GroupTargetView`] does when chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupTargetKind {
    /// Move the chat into the group: `Intent::MoveChatToGroup` with `group_id`.
    Group,
    /// Ask for a name, then create the group and move the chat into it:
    /// `Intent::StartNewChatGroup` with the chat's id.
    NewGroup,
    /// Take the chat out of its group: `Intent::MoveChatToGroup` with no `group_id`.
    RemoveFromGroup,
}

/// One entry of the "Move to group" submenu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupTargetView {
    pub kind: GroupTargetKind,
    /// The group, for [`GroupTargetKind::Group`].
    pub group_id: Option<String>,
    pub label: String,
}

/// The name field for a new group is open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewGroupView {
    /// The chat that moves into the group once it exists; `None` makes an empty group.
    pub chat_id: Option<String>,
}

/// Where a dragged chat row was dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatDropTarget {
    /// The Pinned section: pins the chat (a settled one is reactivated first).
    Pinned,
    /// A group's section: moves the chat into it (a settled one is reactivated first).
    Group { group_id: String },
    /// The Active section: reactivates a settled chat; takes any other out of Pinned and its group.
    Active,
    /// The Settled section: settles the chat.
    Settled,
    /// The Snoozed section: opens the snooze dialog for the chat.
    Snoozed,
}

/// What can happen to the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Switch between the chat list and the archived view, and load the one switched to.
    ArchivedToggled,
    /// Show a status tab: Active, a state, or Archived (the same switch as [`Self::ArchivedToggled`]).
    TabSelected(ChatTab),
    /// Order the list by this (the daemon's order is asked for again).
    SortChanged(ChatSort),
    /// Keep the threads whose title contains this (empty clears it).
    TitleFilterChanged(String),
    /// Keep the threads working in a repository of this project (`None` clears it).
    ProjectFilterChanged(Option<ProjectId>),
    /// Lay the list out by status or by the user's groups. Nothing is asked of the daemon.
    GroupingChanged(ChatGrouping),
    /// The per-tab counts arrived, from [`Effect::CountChatStates`]; `token` echoes it.
    StateCountsLoaded {
        token: u64,
        counts: ChatCounts,
    },
    /// A menu entry was chosen for a chat.
    ActionTapped {
        chat_id: ChatId,
        action: RowAction,
    },
    /// A letter was typed with the list focused and no field editing. `selected` is the open chat.
    ShortcutPressed {
        key: char,
        selected: Option<ChatId>,
    },
    /// The rename field for a row opened.
    RenameStarted {
        chat_id: ChatId,
    },
    RenameCancelled,
    /// Regenerate title was chosen (menu or `E`).
    RegenerateTitleTapped {
        chat_id: ChatId,
    },
    /// The daemon wrote a new title.
    TitleRegenerated {
        chat: Chat,
    },
    /// The daemon could not: the title stays, and `message` says why.
    TitleRegenerateFailed {
        chat_id: ChatId,
        message: Option<String>,
    },
    ArchiveTapped {
        chat_id: ChatId,
    },
    /// Settle a chat (row action `S`).
    SettleTapped {
        chat_id: ChatId,
    },
    /// Reactivate a settled chat (row action `S`).
    ReactivateTapped {
        chat_id: ChatId,
    },
    /// The Auto-settle toggle: on lets the daemon settle the chat by itself, off opts it out.
    AutoSettleTapped {
        chat_id: ChatId,
        auto_settle: bool,
    },
    /// A chat row was dropped on a section.
    ChatDropped {
        chat_id: ChatId,
        target: ChatDropTarget,
    },
    /// Open or close the Settled section; opening it the first time loads its first page.
    SettledToggled,
    /// Load the page of Settled after the last one.
    LoadMoreSettled,
    /// A snooze preset was chosen, for a chat or (`None`) the picked ones.
    SnoozeChosen {
        chat_id: Option<ChatId>,
        preset: SnoozePreset,
    },
    /// Wake a snoozed chat. `until` is its wake time, for the undo: the chat may be open without
    /// being loaded here.
    WakeTapped {
        chat_id: ChatId,
        until: Option<UnixMillis>,
    },
    /// Open the snooze dialog for a chat.
    SnoozeDialogOpened {
        chat_id: ChatId,
    },
    SnoozeDateChanged(String),
    SnoozeTimeChanged(String),
    /// The dialog's Snooze button.
    SnoozeSaved,
    SnoozeDialogClosed,
    /// Open or close the Snoozed section; opening it the first time loads its first page.
    SnoozedToggled,
    /// Load the page of Snoozed after the last one.
    LoadMoreSnoozed,
    /// The device's time zone, by IANA name.
    SetTimezone(String),
    UnarchiveTapped {
        chat_id: ChatId,
    },
    MarkUnreadTapped {
        chat_id: ChatId,
    },
    MarkReadTapped {
        chat_id: ChatId,
    },
    ForkTapped {
        chat_id: ChatId,
    },
    /// A chat was archived (or, for the undo of an unarchive, archived again).
    Archived {
        chat: Chat,
    },
    Unarchived {
        chat: Chat,
    },
    /// A chat was settled (or, for the undo of a reactivation, settled again).
    ChatSettled {
        chat: Chat,
    },
    /// A chat was reactivated.
    ChatUnsettled {
        chat: Chat,
    },
    /// A chat was snoozed, or its wake time changed.
    ChatSnoozed {
        chat: Chat,
    },
    /// A chat was woken by the user.
    ChatWoken {
        chat: Chat,
    },
    /// A page of Snoozed arrived, as [`Self::SettledLoaded`].
    SnoozedLoaded {
        generation: u64,
        more: bool,
        page: Page<ChatListItem>,
    },
    SnoozedLoadFailed {
        generation: u64,
        more: bool,
        failure: ClientFailure,
    },
    /// A page of Settled arrived. `generation` and `more` echo [`Effect::LoadChats`].
    SettledLoaded {
        generation: u64,
        more: bool,
        page: Page<ChatListItem>,
    },
    SettledLoadFailed {
        generation: u64,
        more: bool,
        failure: ClientFailure,
    },
    /// The chats a search found that the list has not loaded, from [`Effect::ResolveChatHits`]:
    /// their state says which are settled.
    HitsResolved {
        chats: Vec<Chat>,
    },
    /// The fork arrived: the app opens it.
    Forked {
        chat: Chat,
    },
    /// The Needs-you panel (see [`crate::needs_you`]).
    NeedsYou(needs_you::Event),
    /// The sidebar came into view: load and follow it unless it is already live.
    Opened,
    /// Load the first page again and resubscribe.
    Refresh,
    /// Load the page after the last one.
    LoadMore,
    /// A page arrived. `generation` and `more` echo [`Effect::LoadChats`].
    Loaded {
        generation: u64,
        more: bool,
        page: Page<ChatListItem>,
    },
    LoadFailed {
        generation: u64,
        more: bool,
        failure: ClientFailure,
    },
    /// How many chats the default list holds, from [`Effect::CountChats`]; `token` echoes it.
    Counted {
        token: u64,
        total: u32,
    },
    /// The list stream is established. `generation` echoes [`Effect::SubscribeChatList`].
    Subscribed {
        generation: u64,
    },
    SubscribeFailed {
        generation: u64,
        failure: ClientFailure,
    },
    /// A chat changed: created, renamed, pinned, deleted, restored, or a turn started or ended.
    Changed {
        generation: u64,
        item: ChatListItem,
    },
    /// The stream ended on its own (the client fell behind, or the connection broke).
    StreamEnded {
        generation: u64,
    },
    RenameTapped {
        chat_id: ChatId,
        title: String,
    },
    PinTapped {
        chat_id: ChatId,
        pinned: bool,
    },
    DeleteTapped {
        chat_id: ChatId,
    },
    /// A chat row was dropped on a pinned row: a pinned one takes that row's place, any other is
    /// pinned just before it (a settled one is reactivated first).
    PinPlaced {
        chat_id: ChatId,
        target_id: ChatId,
    },
    /// The daemon took the order from [`Effect::PlacePins`].
    PinsReordered {
        token: u64,
    },
    /// An unpin went through: the toast offers to pin the chat again where it was.
    Unpinned {
        chat: Chat,
    },
    /// The undo of an unpin went through.
    Repinned {
        chat: Chat,
    },
    UndoTapped,
    /// The delete of `chat_id` failed: its row comes back.
    DeleteFailed {
        chat_id: ChatId,
        message: Option<String>,
    },
    /// The undo window of the delete numbered `token` is over.
    UndoExpired {
        token: u64,
    },
    /// A rename or pin went through.
    Updated {
        chat: Chat,
    },
    Deleted {
        chat: Chat,
    },
    Restored {
        chat: Chat,
    },
    ActionFailed {
        message: Option<String>,
    },
    /// The local time zone, as seconds east of UTC: where "Today" starts.
    SetUtcOffset(i32),
    /// The filter field's text changed (an empty one clears it; Escape sends that).
    FilterChanged(String),
    /// The filter's debounce timer for `token` fired.
    FilterDebounceElapsed {
        token: u64,
    },
    /// The filter's search answered. `generation` and `query` echo [`Effect::SearchChats`].
    FilterAnswered {
        generation: u64,
        query: String,
        results: SearchResults,
    },
    FilterFailed {
        generation: u64,
        query: String,
    },
    /// The groups arrived (`chat.groups`).
    GroupsLoaded {
        groups: Vec<ChatGroup>,
    },
    /// `chat.groups` failed: the groups already known stay.
    GroupsLoadFailed,
    /// Collapse or expand a project's section (the Project grouping).
    ProjectToggled {
        project_id: ProjectId,
    },
    /// Collapse or expand a group's section.
    GroupToggled {
        group_id: ChatGroupId,
    },
    /// The new-group name field opened: the chat moves into the group once made, if given.
    NewGroupStarted {
        chat_id: Option<ChatId>,
    },
    NewGroupCancelled,
    NewGroupSubmitted {
        name: String,
    },
    GroupRenameStarted {
        group_id: ChatGroupId,
    },
    GroupRenameCancelled,
    GroupRenameSubmitted {
        group_id: ChatGroupId,
        name: String,
    },
    GroupDeleteTapped {
        group_id: ChatGroupId,
    },
    /// A group was dragged onto another: it takes that group's place.
    GroupMoved {
        group_id: ChatGroupId,
        target_id: ChatGroupId,
    },
    /// A chat was moved into a group (`Some`) or out of its group (`None`).
    ChatMoveTapped {
        chat_id: ChatId,
        group_id: Option<ChatGroupId>,
    },
    /// A group was created; `then_move` echoes [`Effect::CreateChatGroup`].
    GroupCreated {
        group: ChatGroup,
        then_move: Option<ChatId>,
    },
    GroupRenamed {
        token: u64,
        group: ChatGroup,
    },
    /// A delete went through.
    GroupSettled {
        token: u64,
    },
    GroupsReordered {
        token: u64,
        groups: Vec<ChatGroup>,
    },
    ChatMoved {
        token: u64,
        chat: Chat,
    },
    /// A group change failed: its optimistic change is undone.
    GroupFailed {
        token: u64,
        message: Option<String>,
    },
    /// A row's box was clicked (or the row alt- or shift-clicked): see [`PickMode`].
    PickTapped {
        chat_id: ChatId,
        mode: PickMode,
    },
    /// "Select all N": pick every row the list draws.
    PickAll,
    /// Esc, or the bar's close: pick nothing.
    PicksCleared,
    /// A bulk bar button; Delete only asks.
    BulkTapped(BulkAction),
    /// The bar's Move to group menu: into a group, or out of its group with `None`.
    BulkMoveTapped {
        group_id: Option<ChatGroupId>,
    },
    BulkDeleteConfirmed,
    BulkDeleteCancelled,
    /// A group's menu acted on every thread showing in it; Archive only asks.
    GroupActionTapped {
        group_id: ChatGroupId,
        action: GroupBulkAction,
    },
    GroupArchiveConfirmed,
    GroupArchiveCancelled,
    /// A group was pinned or unpinned from its header.
    GroupPinTapped {
        group_id: ChatGroupId,
    },
    GroupPinned {
        token: u64,
        group: ChatGroup,
    },
    /// `chat.bulk` answered, from [`Effect::BulkChats`].
    BulkDone {
        action: ChatBulkAction,
        result: ChatBulkResult,
    },
    /// `chat.bulk` itself failed: nothing is known to have changed.
    BulkFailed {
        action: ChatBulkAction,
        failure: ClientFailure,
    },
    /// The undo of a batch is done, from [`Effect::RestoreChats`]; `token` echoes it. The chats
    /// restored, as they are now, and those that could not be.
    BulkUndone {
        token: u64,
        result: ChatBulkResult,
    },
    /// A row's quick button was pressed and dragged: see [`ChatRangeInput`].
    Range(ChatRangeInput),
    /// The daemon answered an action that had waited in the offline queue, the one of `at`.
    RestSent {
        chat_id: ChatId,
        title: String,
        at: UnixMillis,
        outcome: RestOutcome,
    },
    /// Everything that waited was sent, or the connection was `lost`; `token` echoes
    /// [`Effect::SendOfflineQueue`].
    QueueSent {
        token: u64,
        lost: bool,
    },
    /// Another window changed the offline queue.
    QueueChanged(QueueChange),
}

/// Groups in the order they show: pinned first, then `sort_order` within each part.
fn sort_groups(groups: &mut [ChatGroup]) {
    groups.sort_by_key(|group| (!group.pinned, group.sort_order));
}

/// What undoes an optimistic group change.
#[derive(Debug)]
enum Rollback {
    Move {
        chat_id: ChatId,
        group_id: Option<ChatGroupId>,
        pinned: bool,
    },
    Rename(ChatGroup),
    Delete {
        group: ChatGroup,
        chats: Vec<ChatId>,
    },
    Reorder(Vec<ChatGroup>),
    /// The rows a pin placement touched, each with its pinned flag, group and pin order before.
    Pins(Vec<(ChatId, bool, Option<ChatGroupId>, Option<i64>)>),
}

/// One chat row, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatRowView {
    pub id: String,
    pub title: String,
    pub pinned: bool,
    /// A turn is running: show a badge.
    pub running: bool,
    /// When the thread was last active (a turn started or ended).
    pub updated_at_ms: i64,
    /// [`Self::updated_at_ms`] as words ("5 min ago"); empty when the time is not known.
    pub last_activity: String,
    /// What the thread is in: Needs you, Working, Idle or Archived (derived, see [`row_state`]).
    pub state: ChatRowState,
    /// The tone of the state's badge: the state's own, or danger for a failed or lost turn.
    pub tone: Tone,
    /// The status the row shows beside its dot, in [`Self::tone`]: the state's label ("Working",
    /// "Needs you", "To review", "Idle"), or "Failed" / "Lost" for a turn that ended that way. The
    /// row shows this and not the command at work.
    pub status: String,
    /// The lead word of the status line: the tool at work ("Editing"), "Question", "Approval",
    /// "Failed", "Lost", "Done"; empty when there is nothing to say.
    pub lead: String,
    /// The one line after the lead: the tool's target, the question, the command, the outcome.
    /// Empty when there is none.
    pub line: String,
    /// The project the thread works in (its repository's name when no project holds it).
    pub project: Option<String>,
    /// The branch of the thread's first checkout.
    pub branch: Option<String>,
    /// The agent driver's id, and its model's, as the chat stores them: [`details::apply`] turns
    /// them into the names the composer shows.
    pub driver: String,
    pub model: Option<String>,
    /// The latest pull request, whatever the Row details choice.
    pub pull_request: Option<PullRequestView>,
    /// What the Row details choice shows besides the title, ready to draw.
    pub details: RowDetailsView,
    /// The button for a thread that needs the user; it opens the thread.
    pub inline_action: Option<ChatInlineActionView>,
    /// A turn finished since the chat was last read, or it was marked unread.
    pub unread: bool,
    /// An automation made this chat (D3): draw a small "Automation" marker.
    pub from_automation: bool,
    /// The automation that made it; open it with `Intent::OpenAutomation`.
    pub automation_id: Option<String>,
    /// The automation's name, for the marker's hover text and secondary line. `None` until the
    /// automations list has loaded: say just "Automation".
    pub automation_name: Option<String>,
    /// The agent whose session files this chat was imported from (plan 01a29eb2): its driver id.
    /// [`details::apply`] turns it into [`Self::imported_label`].
    pub imported_driver: Option<String>,
    /// "Imported from Claude Code", named from the driver list; `None` for a chat made in apex.
    pub imported_label: Option<String>,
    /// The plan whose chat this is (plan 43854e09): draw its title as a marker, the way a
    /// automation chat is marked. Open the plan with `Intent::OpenPlan`.
    pub plan_id: Option<String>,
    /// The plan's title, for the marker. `None` until the app knows the plan: draw no marker yet.
    pub plan_title: Option<String>,
    /// The best-matching text, for a row the filter found; `None` outside the filter.
    pub snippet: Option<String>,
    /// The chat is settled: draw the Settled badge (rows of Settled, and settled chats among the
    /// filter's matches).
    pub settled: bool,
    /// The chat is snoozed: its `caption` says so, drawn as a badge outside the Snoozed section.
    pub snoozed: bool,
    /// Why a chat settled when the daemon did it ("Settled · PR merged", "Settled · idle 7 days"),
    /// or its snooze: "Snoozed until Mon 9:00", "Snoozed", and "Snooze over" on one its wake time
    /// brought back, until it is read. `None` for a chat the user settled, and for any other.
    pub caption: Option<String>,
    /// "Will sync": the thread was settled, reactivated, snoozed or woken without the daemon, which
    /// is told on reconnect.
    pub sync_label: Option<String>,
    /// The conversation open next to the list.
    pub selected: bool,
    /// The row's box is ticked: it is part of the bulk selection.
    pub picked: bool,
    /// The button shown on hover and keyboard focus, beside the inline action: press it, or drag it
    /// over other rows (`Intent::DragChats`). `None` in the archived view and read-only lists.
    pub quick_action: Option<RowQuickActionView>,
    /// The row is in the range being dragged.
    pub in_range: bool,
    /// The context menu, in order.
    pub actions: Vec<RowActionView>,
    /// The menu's "Copy …" entries, after `actions`: the UI copies their text itself.
    pub copy_actions: Vec<CopyActionView>,
    pub can_rename: bool,
    pub can_pin: bool,
    pub can_delete: bool,
    /// Why Delete does nothing, when it does not.
    pub delete_disabled_reason: Option<String>,
}

/// The Project grouping's last section: threads whose project is archived, each naming it.
const ARCHIVED_PROJECTS_TITLE: &str = "In archived projects";

/// What the thread list knows of the projects ([`ChatListScreen::set_catalog`]).
#[derive(Debug, Default)]
struct KnownProjects {
    pinned: HashSet<ProjectId>,
    archived: HashSet<ProjectId>,
    names: HashMap<ProjectId, String>,
    choices: Vec<ProjectChoice>,
}

/// A titled run of rows.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatSectionView {
    pub kind: ChatSectionKind,
    pub title: String,
    pub rows: Vec<ChatRowView>,
    /// How many chats the section holds, loaded or not, when the daemon has said (only Snoozed).
    pub total: Option<u32>,
    /// The group, for [`ChatSectionKind::Group`]; it accepts dropped chats and can be dragged.
    pub group_id: Option<String>,
    /// The project, for [`ChatSectionKind::Project`]: its header has a New thread button.
    pub project_id: Option<String>,
    /// The project's badge, filled in by the app, which knows the projects.
    pub badge: Option<ProjectBadge>,
    /// The group or the project is pinned: it sits before the others and shows the pin.
    pub pinned: bool,
    /// What the group's menu offers on every thread showing in it.
    pub actions: Option<GroupActionsView>,
    /// A group the user collapsed, or Settled until it is opened: draw the header only (`rows`
    /// still lists the chats loaded).
    pub collapsed: bool,
    /// More rows can be loaded into this section (only Settled pages): `LoadMoreSettledChats`.
    pub has_more: bool,
    pub can_load_more: bool,
    /// The section's first page is loading.
    pub loading: bool,
    pub loading_more: bool,
}

impl ChatSectionView {
    fn new(kind: ChatSectionKind, title: String, rows: Vec<ChatRowView>) -> Self {
        Self {
            kind,
            title,
            rows,
            total: None,
            group_id: None,
            project_id: None,
            badge: None,
            pinned: false,
            actions: None,
            collapsed: false,
            has_more: false,
            can_load_more: false,
            loading: false,
            loading_more: false,
        }
    }
}

/// The "Deleted … Undo" affordance, shown for [`UNDO_WINDOW`].
#[derive(Clone, Debug, PartialEq)]
pub struct UndoView {
    /// The thread it is about, or the first of them.
    pub chat_id: String,
    pub message: String,
    pub seconds: u32,
    /// Undo is on its way to the daemon.
    pub restoring: bool,
}

/// The sidebar, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatListView {
    pub sections: Vec<ChatSectionView>,
    pub row_count: u32,
    pub running_count: u32,
    pub loading: bool,
    pub has_more: bool,
    pub can_load_more: bool,
    pub loading_more: bool,
    /// New chat, rename, pin and delete work (the daemon is reachable).
    pub can_write: bool,
    /// Settle, Reactivate, Snooze and Wake work, so a row can be dragged to a section: offline too
    /// (they wait in the offline queue), but not in the archived view.
    pub can_rest: bool,
    pub write_disabled_reason: Option<String>,
    pub undo: Option<UndoView>,
    pub selected_id: Option<String>,
    /// The daemon is unreachable: this is the last loaded state.
    pub stale: bool,
    pub empty_message: Option<String>,
    pub banner: Option<String>,
    pub banner_tone: Tone,
    /// The list shows the archived chats, not the chat list. The UI renders the way back.
    pub archived: bool,
    /// The filter field's text (what the UI shows in it).
    pub filter: String,
    /// The filter field is offered. Always, since the archived view searches archived chats (OT
    /// plan 01a29ab9); kept for the clients that read it.
    pub can_filter: bool,
    /// The filter's search is in flight.
    pub filter_searching: bool,
    /// Why the matches are only loaded titles (offline, search failed).
    pub filter_note: Option<String>,
    /// The row whose title is being edited, after Rename (menu or `R`).
    pub renaming_id: Option<String>,
    /// The group whose name is being edited.
    pub renaming_group_id: Option<String>,
    /// The name field for a new group is open.
    pub new_group: Option<NewGroupView>,
    /// The status tabs in [`ChatTab::ALL`] order, each with its count once the daemon has given
    /// them (under the title and project filter, whatever the tab).
    pub tabs: Vec<UnderlineTabView>,
    pub tab: ChatTab,
    pub sort: ChatSort,
    pub sort_options: Vec<ChatSortOptionView>,
    /// The sort is not the default (last activity): its toolbar button shows it is set.
    pub sort_active: bool,
    /// The title filter as typed; empty when there is none.
    pub title_filter: String,
    /// The project the list is limited to, when it is.
    pub project_filter: Option<String>,
    /// That project's name, archived or not; `None` without a filter.
    pub project_filter_name: Option<String>,
    /// The projects the list can be limited to, pinned ones first and archived ones left out
    /// (`project_items` makes the popover's rows of them).
    pub project_choices: Vec<ProjectChoice>,
    pub grouping: ChatGrouping,
    pub grouping_options: Vec<ChatGroupingOptionView>,
    /// The grouping is not the default (your groups): its toolbar button shows it is set.
    pub grouping_active: bool,
    /// The Row details checklist; the app fills it from the device's saved choice.
    pub row_details: Vec<RowDetailOptionView>,
    /// The choice is not the default: its toolbar button shows it is set.
    pub row_details_active: bool,
    /// The panel for the thread that needs you, one at a time with previous and next; `None`
    /// while no loaded thread waits on a question or a permission request.
    pub needs_you: Option<NeedsYouView>,
    /// The bulk bar, drawn in the tab strip's place while any listed row is picked.
    pub bulk: Option<ChatBulkView>,
    /// The snooze dialog, while it is open.
    pub snooze: Option<SnoozeDialogView>,
    /// The range being dragged from a row's quick button.
    pub range: Option<ChatRangeView>,
    /// Archive all in a group is asking; confirmed with `GroupArchiveConfirmed`.
    pub group_confirm: Option<ChatBulkConfirmView>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UndoKind {
    Delete,
    Archive,
    Unarchive,
    Settle,
    Unsettle,
    Snooze,
    Wake,
    Unpin,
}

/// One chat an undo brings back.
#[derive(Clone, Debug)]
struct UndoChat {
    chat_id: ChatId,
    title: String,
    /// What the chat was before: undoing restores it.
    prior: Prior,
    /// The action still waits in the offline queue, where it replaced this one, if any: undoing
    /// puts that back instead.
    queued: Option<Option<QueuedAction>>,
}

/// The undo on offer: for one chat, or for every chat a batch changed.
#[derive(Debug)]
struct Undo {
    /// Never empty.
    chats: Vec<UndoChat>,
    /// They changed in one `chat.bulk` call: they are restored together
    /// ([`Effect::RestoreChats`]) and answered together ([`Event::BulkUndone`]).
    bulk: bool,
    kind: UndoKind,
    token: u64,
    restoring: bool,
    started_ms: i64,
}

impl Undo {
    /// Whether this is the undo of the one-chat action on `id`.
    fn is_of(&self, id: ChatId) -> bool {
        !self.bulk && self.chats.iter().any(|chat| chat.chat_id == id)
    }
}

/// What a chat was before an action, so its undo can restore that.
#[derive(Clone, Copy, Debug, Default)]
struct Prior {
    pinned: bool,
    settled: bool,
    /// It was snoozed, until this time or (`None` inside) until something wakes it.
    snoozed: Option<Option<UnixMillis>>,
    /// Where it sat among the pinned chats: an unpin's undo pins it back there.
    pin_order: Option<i64>,
}

impl Prior {
    fn of(chat: &Chat) -> Self {
        Self {
            pinned: chat.pinned,
            settled: chat.settled_at.is_some(),
            snoozed: is_snoozed(chat).then_some(chat.snoozed_until),
            pin_order: chat.pin_order,
        }
    }
}

/// A second step to send once the first one's answer is in (the daemon does one thing per call).
#[derive(Clone, Copy, Debug)]
enum Then {
    Settle,
    Snooze(Option<UnixMillis>),
    Pin,
    Group(ChatGroupId),
}

/// Which section outside the active list, for what both do alike.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ParkedKind {
    Settled,
    Snoozed,
}

/// A section outside the active list (Settled, Snoozed): collapsed by default, loaded when first
/// opened and paged on its own.
#[derive(Debug, Default)]
struct Parked {
    rows: Vec<ChatListItem>,
    next: Option<Cursor>,
    /// Bumped by every first page asked for, so an older answer is dropped.
    generation: u64,
    loading: bool,
    loading_more: bool,
    loaded: bool,
    /// The section is open (it starts collapsed).
    open: bool,
}

impl Parked {
    /// Forget every row, as when the list is reloaded in another view. Open stays open.
    fn reset(&mut self) {
        self.rows.clear();
        self.next = None;
        self.loaded = false;
        self.loading = false;
        self.loading_more = false;
        self.generation += 1;
    }

    /// Put a chat that belongs here in its place. Not loaded yet, or past the last loaded page:
    /// left for the page that brings it, unless it is `kept` whatever is loaded.
    fn upsert<K: Ord>(&mut self, item: ChatListItem, key: fn(&ChatListItem) -> K, kept: bool) {
        if let Some(row) = self.rows.iter_mut().find(|r| r.chat.id == item.chat.id) {
            *row = item;
        } else if kept {
            self.rows.push(item);
        } else if !self.loaded {
            return;
        } else {
            let beyond =
                self.next.is_some() && self.rows.last().is_some_and(|last| key(&item) > key(last));
            if beyond {
                return;
            }
            self.rows.push(item);
        }
        self.rows.sort_by_key(key);
    }

    fn section(
        &self,
        kind: ChatSectionKind,
        rows: Vec<ChatRowView>,
        online: bool,
    ) -> ChatSectionView {
        let mut section = ChatSectionView::new(kind, kind.title().to_owned(), rows);
        section.collapsed = !self.open;
        section.has_more = self.next.is_some();
        section.can_load_more =
            self.next.is_some() && online && self.loaded && !self.loading && !self.loading_more;
        section.loading = self.loading && !self.loaded;
        section.loading_more = self.loading_more;
        section
    }
}

/// The sidebar's model.
#[derive(Debug)]
pub struct ChatListScreen {
    /// In the daemon's order: pinned first, then newest activity first.
    rows: Vec<ChatListItem>,
    next: Option<Cursor>,
    generation: u64,
    sub_generation: u64,
    loading: bool,
    loading_more: bool,
    loaded: bool,
    /// The list stream is established.
    live: bool,
    opened: bool,
    /// Followed for the tab's count although the sidebar was never opened ([`Self::follow`]).
    watching: bool,
    /// How many chats the unfiltered Active tab holds, from `chat.count`: the sidebar's count.
    /// Never the loaded rows, which leave out Settled and follow the tab and filters. `None`
    /// until answered.
    total: Option<u32>,
    /// Bumped by every count asked for, so an older answer is dropped.
    count_token: u64,
    online: bool,
    error: Option<String>,
    undo: Option<Undo>,
    undo_token: u64,
    /// For a settle, snooze, wake or archive in flight, what the chat was.
    priors: HashMap<ChatId, Prior>,
    /// What follows the answer now awaited for a chat: the rest of an undo, or of a drop.
    then: HashMap<ChatId, Then>,
    /// Chats a [`Then`] is settling or snoozing: the answer offers no undo of its own.
    quiet: HashSet<ChatId>,
    /// Chats deleted from here, each with its row as it was: hidden from the list at once, so no
    /// refresh, live event or other answer that predates the delete brings one back. An entry
    /// ends when the delete fails (the row returns) or is undone.
    deleted: HashMap<ChatId, ChatListItem>,
    utc_offset_secs: i32,
    clock: Clock,
    /// The archived view is showing.
    archived: bool,
    /// The Settled section: newest settled first.
    settled: Parked,
    /// The Snoozed section: soonest wake first.
    snoozed: Parked,
    /// The device's time zone: the snooze presets and captions are wall-clock times in it.
    zone: TimeZone,
    /// Its IANA name, kept so a new offset can stand in for a zone that is not known.
    zone_name: String,
    /// The snooze dialog, while it is open.
    snooze_dialog: Option<snooze::Dialog>,
    /// What a search found that neither list has loaded: only to say which are settled.
    resolved: HashMap<ChatId, Chat>,
    /// The row being renamed.
    renaming: Option<ChatId>,
    /// The chats whose title is being written again.
    regenerating: HashSet<ChatId>,
    /// The drivers this build has: a chat of any of them can fork, natively or through the
    /// handoff history.
    fork_drivers: HashSet<String>,
    /// Each driver's name as the composer shows it, by id.
    agent_names: HashMap<String, String>,
    /// The Needs-you panel's model.
    needs_you: NeedsYou,
    /// The threads that need the user wherever they are (the list's filters may leave some out),
    /// those put to rest here, and the open questions of command runs ([`Self::set_needs_you`]).
    live_needs_you: Vec<ChatListItem>,
    needs_you_resting: Vec<ChatId>,
    run_questions: Vec<OpenRunQuestion>,
    /// The conversation the user is looking at: it never shows unread.
    open_chat: Option<ChatId>,
    /// The open chat the user marked unread themselves: left unread until they look away.
    manual_unread: Option<ChatId>,
    /// The open chat whose markRead is on its way, so one unread item sends it once.
    reading: Option<ChatId>,
    /// The groups, in `sort_order`.
    groups: Vec<ChatGroup>,
    /// A `chat.groups` fetch is in flight.
    groups_loading: bool,
    /// Group ids a row named that were not known, already asked for since the last resubscribe.
    asked_groups: HashSet<ChatGroupId>,
    collapsed: HashSet<ChatGroupId>,
    /// The projects whose section is collapsed under the Project grouping.
    collapsed_projects: HashSet<ProjectId>,
    /// What the catalog says of the projects: which lead, which are archived, what to pick from.
    projects: KnownProjects,
    renaming_group: Option<ChatGroupId>,
    /// Archive all of this group is asking first.
    group_confirm: Option<ChatGroupId>,
    /// The new-group field is open; the inner chat moves into the group once made.
    new_group: Option<Option<ChatId>>,
    group_token: u64,
    rollbacks: HashMap<u64, Rollback>,
    /// The status tab showing. `archived` is true exactly for [`ChatTab::Archived`].
    tab: ChatTab,
    grouping: ChatGrouping,
    sort: ChatSort,
    /// The title filter, as typed.
    title_filter: String,
    project: Option<ProjectId>,
    /// The per-tab counts, once the daemon has given them for the current filters.
    state_counts: Option<ChatCounts>,
    /// Bumped by every count asked for, so an older answer is dropped.
    state_count_token: u64,
    /// The filter field's text, as typed.
    filter: String,
    /// Bumped on every change, so only the newest debounce fires.
    filter_token: u64,
    /// Bumped on every search sent and every clear, so an older answer is dropped.
    filter_generation: u64,
    filter_searching: bool,
    filter_failed: bool,
    /// The last answer: the query it was for and its chat hits, best first.
    filter_answer: Option<(String, Vec<SearchHit>)>,
    /// The bulk selection.
    picks: bulk::Picks,
    /// The range being dragged from a row's quick button.
    range: Option<range::Range>,
    /// What waits for the daemon.
    queue: offline::Queue,
}

/// `item` from a file: whether its turn still runs is not known any more.
fn at_rest(item: ChatListItem) -> ChatListItem {
    ChatListItem {
        running: false,
        attention: ChatAttention::Idle,
        // What the agent was doing is not known any more; how its last turn ended is.
        detail: ChatRowDetail {
            activity: item.detail.activity.filter(|a| {
                matches!(
                    a.kind,
                    ChatActivityKind::Outcome | ChatActivityKind::Failure
                )
            }),
            ..item.detail
        },
        ..item
    }
}

/// Whether a chat sits in Settled: settled and not archived (archiving ends settling).
fn is_settled(chat: &Chat) -> bool {
    chat.settled_at.is_some() && chat.archived_at.is_none()
}

/// Why a chat settled, when the daemon did it by itself. A chat the user settled has none.
fn settled_caption(chat: &Chat) -> Option<String> {
    if !is_settled(chat) {
        return None;
    }
    match chat.settled_by? {
        ChatSettledBy::PrMerged => Some("Settled · PR merged".to_owned()),
        ChatSettledBy::Idle => Some("Settled · idle 7 days".to_owned()),
        ChatSettledBy::User => None,
    }
}

/// A row's caption: when it resumes after a usage limit, its snooze, or why it settled.
fn row_caption(chat: &Chat, now: i64, zone: &TimeZone) -> Option<String> {
    crate::usage_limit::caption(chat, now, zone)
        .or_else(|| snooze::caption(chat, now, zone))
        .or_else(|| settled_caption(chat))
}

/// Settled's order: newest settled first.
fn settled_key(item: &ChatListItem) -> (Reverse<i64>, Reverse<ChatId>) {
    (
        Reverse(item.chat.settled_at.unwrap_or(item.chat.updated_at).0),
        Reverse(item.chat.id),
    )
}

/// Snoozed's order: soonest wake first, the ones with no wake time last.
fn snoozed_key(item: &ChatListItem) -> (i64, Reverse<ChatId>) {
    (
        item.chat.snoozed_until.map_or(i64::MAX, |until| until.0),
        Reverse(item.chat.id),
    )
}

/// The column a list is ordered by: a time, newest first, or the title, A to Z.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SortColumn {
    Time(Reverse<i64>),
    Title(String),
}

/// The id after the column: descending after a time, ascending after a title (the daemon's order).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SortTie {
    Newest(Reverse<ChatId>),
    Oldest(ChatId),
}

type SortKey = (Reverse<bool>, SortColumn, SortTie);

/// The daemon's order under `sort`: pinned first (the archived view ignores pin), then by the
/// sort, then by id.
fn sort_key(item: &ChatListItem, archived: bool, sort: ChatSort) -> SortKey {
    let pinned = Reverse(item.chat.pinned && !archived);
    match sort {
        ChatSort::Updated => (
            pinned,
            SortColumn::Time(Reverse(item.chat.listed_at().0)),
            SortTie::Newest(Reverse(item.chat.id)),
        ),
        ChatSort::Created => (
            pinned,
            SortColumn::Time(Reverse(item.chat.created_at.0)),
            SortTie::Newest(Reverse(item.chat.id)),
        ),
        ChatSort::Title => (
            pinned,
            SortColumn::Title(item.chat.title.to_lowercase()),
            SortTie::Oldest(item.chat.id),
        ),
    }
}

/// The state of a thread, from what the daemon sent with it (nothing is stored):
///
/// - archived: `archived_at` is set;
/// - needs you: its running turn (or a delegated thread's) waits on a tool prompt or a question,
///   or no turn runs and the latest one failed or was lost while the thread is still unread
///   (looking at the thread clears that);
/// - working: a turn is in flight, or one in a thread it delegated, at any depth
///   (`ChatRowDetail::running_below`);
/// - to review: the latest turn finished (or was stopped), the thread is not settled and it has
///   changed files you have not looked at (`ChatRowDetail::unreviewed_files`);
/// - idle: anything else, a settled thread included.
#[must_use]
pub fn row_state(item: &ChatListItem) -> ChatRowState {
    if item.chat.archived_at.is_some() {
        return ChatRowState::Archived;
    }
    if item.attention.is_waiting() {
        return ChatRowState::NeedsYou;
    }
    if item.running || item.attention == ChatAttention::Working || item.detail.running_below > 0 {
        return ChatRowState::Working;
    }
    let failed = matches!(
        item.detail.latest_turn,
        Some(TurnStatus::Failed | TurnStatus::Interrupted)
    );
    if failed && item.chat.unread {
        return ChatRowState::NeedsYou;
    }
    let finished = matches!(
        item.detail.latest_turn,
        Some(TurnStatus::Completed | TurnStatus::Cancelled)
    );
    if finished && !is_settled(&item.chat) && item.detail.unreviewed_files > 0 {
        ChatRowState::ToReview
    } else {
        ChatRowState::Idle
    }
}

/// Whether the lists leave the chat out: a command run's script started it, and it does not need
/// the user (plan 735b50a9, C11). It shows under its run.
fn is_hidden(item: &ChatListItem) -> bool {
    item.chat.command_run_id.is_some() && row_state(item) != ChatRowState::NeedsYou
}

/// The lead word a tool at work is shown with ("Editing"), from its name.
fn tool_lead(tool: &str) -> &'static str {
    match tool {
        "Read" | "NotebookRead" => "Reading",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => "Editing",
        "Bash" | "BashOutput" | "KillShell" => "Running",
        "Grep" | "Glob" | "LS" | "ToolSearch" => "Searching",
        "WebFetch" | "WebSearch" => "Browsing",
        "Task" | "Agent" => "Delegating",
        _ => "Working",
    }
}

/// A row's status line: the lead word, the line, the tone, and the inline action's kind.
pub(crate) struct RowSummary {
    pub(crate) status: String,
    pub(crate) lead: String,
    pub(crate) line: String,
    pub(crate) tone: Tone,
    pub(crate) action: Option<ChatInlineAction>,
}

/// What a row says about what the thread's agent is doing or asking, by its state: the current
/// tool and target while working; the question, or the tool and its command, while waiting; how
/// the latest turn ended when idle (a failure or a lost turn in the danger tone).
pub(crate) fn row_summary(item: &ChatListItem, state: ChatRowState) -> RowSummary {
    let detail: &ChatRowDetail = &item.detail;
    let activity = detail.activity.as_ref();
    let text = activity.map(|a| a.text.clone()).unwrap_or_default();
    let (lead, line, tone, action) = match (state, activity.map(|a| a.kind)) {
        (ChatRowState::NeedsYou, Some(ChatActivityKind::Question)) => (
            "Question",
            text,
            state.tone(),
            Some(ChatInlineAction::Reply),
        ),
        (ChatRowState::NeedsYou, Some(ChatActivityKind::Failure)) => {
            let lost = activity.is_some_and(|a| a.lost);
            let line = if text.is_empty() {
                if lost {
                    "The daemon stopped mid-turn"
                } else {
                    "The turn failed"
                }
                .to_owned()
            } else {
                text
            };
            (
                if lost { "Lost" } else { "Failed" },
                line,
                Tone::Danger,
                Some(ChatInlineAction::Reply),
            )
        }
        (ChatRowState::NeedsYou, _) => {
            // A tool prompt, or the thread waits on one a delegated thread asked.
            let tool = activity.and_then(|a| a.tool.clone());
            let line = match (tool, text.is_empty()) {
                (Some(tool), true) => tool_label(&tool),
                (Some(tool), false) => format!("{} · {text}", tool_label(&tool)),
                (None, _) => text,
            };
            let action = if item.attention == ChatAttention::NeedsInput {
                ChatInlineAction::Reply
            } else {
                ChatInlineAction::Approve
            };
            ("Approval", line, state.tone(), Some(action))
        }
        // Its own turn ended while a thread it delegated still runs.
        (ChatRowState::Working, _)
            if !item.running
                && item.attention == ChatAttention::Idle
                && detail.running_below > 0 =>
        {
            let n = detail.running_below;
            let line = format!("Waiting on {n} agent{}", if n == 1 { "" } else { "s" });
            ("", line, state.tone(), None)
        }
        (ChatRowState::Working, kind) => {
            let lead = activity
                .and_then(|a| a.tool.as_deref())
                .map_or("Working", tool_lead);
            let line = if kind == Some(ChatActivityKind::Tool) {
                text
            } else {
                "Thinking…".to_owned()
            };
            (lead, line, state.tone(), None)
        }
        (ChatRowState::Idle | ChatRowState::Archived, Some(ChatActivityKind::Failure)) => {
            let lost = activity.is_some_and(|a| a.lost);
            (
                if lost { "Lost" } else { "Failed" },
                text,
                Tone::Danger,
                None,
            )
        }
        (ChatRowState::ToReview, _) => {
            let lead = if detail.latest_turn == Some(TurnStatus::Cancelled) {
                "Stopped"
            } else {
                "Done"
            };
            (lead, text, state.tone(), Some(ChatInlineAction::Review))
        }
        (ChatRowState::Idle | ChatRowState::Archived, Some(ChatActivityKind::Outcome)) => {
            let lead = if detail.latest_turn == Some(TurnStatus::Cancelled) {
                "Stopped"
            } else {
                "Done"
            };
            (lead, text, state.tone(), None)
        }
        (ChatRowState::Idle | ChatRowState::Archived, _) => ("", String::new(), state.tone(), None),
    };
    let status = match lead {
        "Failed" | "Lost" => lead,
        _ => state.label(),
    }
    .to_owned();
    RowSummary {
        status,
        lead: lead.to_owned(),
        line,
        tone,
        action,
    }
}

/// A row as the Threads list draws it, read-only: no menu, copy entries, rename, pin or delete,
/// and not selected. The list adds those; an embedded list (`crate::scoped_chats`) uses it as is.
pub(crate) fn read_only_row(item: &ChatListItem, now: i64, zone: &TimeZone) -> ChatRowView {
    let state = row_state(item);
    let summary = row_summary(item, state);
    ChatRowView {
        state,
        tone: summary.tone,
        status: summary.status,
        lead: summary.lead,
        line: summary.line,
        project: item.detail.place.as_ref().and_then(|p| p.project.clone()),
        branch: item.detail.place.as_ref().and_then(|p| p.branch.clone()),
        driver: item.chat.driver.clone(),
        model: item.chat.model.clone(),
        pull_request: item.chat.pull_requests.last().map(|pr| {
            let merged = pr.merged_at.is_some();
            let number = pr
                .number
                .map_or_else(|| "PR".to_owned(), |n| format!("PR #{n}"));
            PullRequestView {
                label: format!("{number} · {}", if merged { "merged" } else { "open" }),
                merged,
                url: pr.url.clone(),
            }
        }),
        details: RowDetailsView::default(),
        inline_action: summary.action.map(|action| ChatInlineActionView {
            action,
            label: match action {
                ChatInlineAction::Reply => "Reply",
                ChatInlineAction::Approve => "Approve",
                ChatInlineAction::Review => "Review",
            }
            .to_owned(),
            chat_id: item.chat.id.to_string(),
        }),
        last_activity: relative_time(now, item.chat.updated_at.0),
        id: item.chat.id.to_string(),
        title: if item.chat.title.trim().is_empty() {
            "New thread".to_owned()
        } else {
            item.chat.title.clone()
        },
        pinned: item.chat.pinned,
        running: item.running,
        updated_at_ms: item.chat.updated_at.0,
        unread: item.chat.unread,
        from_automation: item.chat.automation_id.is_some(),
        automation_id: item.chat.automation_id.map(|id| id.to_string()),
        automation_name: None,
        imported_driver: item.chat.imported.as_ref().map(|i| i.driver.clone()),
        imported_label: None,
        plan_id: item.chat.plan_id.map(|id| id.to_string()),
        plan_title: None,
        snippet: None,
        settled: is_settled(&item.chat),
        snoozed: is_snoozed(&item.chat),
        caption: row_caption(&item.chat, now, zone),
        sync_label: None,
        selected: false,
        picked: false,
        quick_action: None,
        in_range: false,
        actions: Vec::new(),
        copy_actions: Vec::new(),
        can_rename: false,
        can_pin: false,
        can_delete: false,
        delete_disabled_reason: None,
    }
}

impl ChatListScreen {
    #[must_use]
    pub fn new(clock: Clock) -> Self {
        Self {
            rows: Vec::new(),
            next: None,
            generation: 0,
            sub_generation: 0,
            loading: false,
            loading_more: false,
            loaded: false,
            live: false,
            opened: false,
            watching: false,
            total: None,
            count_token: 0,
            online: false,
            error: None,
            undo: None,
            undo_token: 0,
            priors: HashMap::new(),
            then: HashMap::new(),
            quiet: HashSet::new(),
            deleted: HashMap::new(),
            utc_offset_secs: 0,
            clock,
            archived: false,
            settled: Parked::default(),
            snoozed: Parked::default(),
            zone: TimeZone::UTC,
            zone_name: "UTC".to_owned(),
            snooze_dialog: None,
            resolved: HashMap::new(),
            renaming: None,
            regenerating: HashSet::new(),
            fork_drivers: HashSet::new(),
            agent_names: HashMap::new(),
            needs_you: NeedsYou::default(),
            live_needs_you: Vec::new(),
            needs_you_resting: Vec::new(),
            run_questions: Vec::new(),
            open_chat: None,
            manual_unread: None,
            reading: None,
            groups: Vec::new(),
            groups_loading: false,
            asked_groups: HashSet::new(),
            collapsed: HashSet::new(),
            collapsed_projects: HashSet::new(),
            projects: KnownProjects::default(),
            renaming_group: None,
            group_confirm: None,
            new_group: None,
            group_token: 0,
            rollbacks: HashMap::new(),
            tab: ChatTab::Active,
            grouping: ChatGrouping::YourGroups,
            sort: ChatSort::Updated,
            title_filter: String::new(),
            project: None,
            state_counts: None,
            state_count_token: 0,
            filter: String::new(),
            filter_token: 0,
            filter_generation: 0,
            filter_searching: false,
            filter_failed: false,
            filter_answer: None,
            picks: bulk::Picks::default(),
            range: None,
            queue: offline::Queue::default(),
        }
    }

    /// Whether the chat has a session or a turn to fork from.
    fn has_begun(item: &ChatListItem) -> bool {
        item.chat.resume_session_id.is_some() || item.detail.latest_turn.is_some()
    }

    /// Which drivers there are, from `chat.capabilities`. Every one can fork a chat that has begun:
    /// by its own fork where it has one, else through the handoff history.
    pub(crate) fn set_capabilities(&mut self, capabilities: &[DriverCapabilities]) {
        self.fork_drivers = capabilities.iter().map(|c| c.id.clone()).collect();
        self.agent_names = capabilities
            .iter()
            .map(|c| (c.id.clone(), c.name.clone()))
            .collect();
    }

    /// The conversation on screen changed (`None`: none, or a new chat). Opening an unread chat
    /// reads it.
    pub(crate) fn set_open_chat(&mut self, id: Option<ChatId>) -> Vec<Effect> {
        if self.open_chat == id {
            return Vec::new();
        }
        self.open_chat = id;
        self.manual_unread = None;
        self.reading = None;
        self.read_open_chat()
    }

    /// Mark the open chat read when it is unread, unless the user marked it so just now.
    fn read_open_chat(&mut self) -> Vec<Effect> {
        match self.open_chat {
            Some(chat_id)
                if self.online
                    && self.manual_unread != Some(chat_id)
                    && self.reading != Some(chat_id)
                    && self.chat(chat_id).is_some_and(|row| row.chat.unread) =>
            {
                self.reading = Some(chat_id);
                vec![Effect::MarkChatRead { chat_id }]
            }
            _ => Vec::new(),
        }
    }

    /// The context menu of a row: Claude's order. The archived view has Unarchive for Archive and
    /// no Pin.
    #[must_use]
    pub fn row_actions(&self, item: &ChatListItem) -> Vec<RowActionView> {
        self.row_actions_with(item, &snooze::presets(self.clock.now_ms(), &self.zone))
    }

    /// [`Self::row_actions`] with the snooze presets worked out once for the whole list.
    fn row_actions_with(
        &self,
        item: &ChatListItem,
        presets: &[SnoozePresetView],
    ) -> Vec<RowActionView> {
        let online = self.online;
        let entry = |id: RowAction, destructive: bool, enabled: bool| RowActionView {
            id,
            label: id.label().to_owned(),
            shortcut: id.shortcut().to_string(),
            destructive,
            enabled,
            checked: None,
            group_targets: Vec::new(),
            snooze_presets: Vec::new(),
        };
        let can_fork = self.fork_drivers.contains(&item.chat.driver) && Self::has_begun(item);
        let mut actions = Vec::new();
        if !self.archived {
            let id = if item.chat.pinned {
                RowAction::Unpin
            } else {
                RowAction::Pin
            };
            actions.push(entry(id, false, online));
            let mut targets: Vec<GroupTargetView> = self
                .groups
                .iter()
                .filter(|group| Some(group.id) != item.chat.group_id)
                .map(|group| GroupTargetView {
                    kind: GroupTargetKind::Group,
                    group_id: Some(group.id.to_string()),
                    label: group.name.clone(),
                })
                .collect();
            targets.push(GroupTargetView {
                kind: GroupTargetKind::NewGroup,
                group_id: None,
                label: "New group…".to_owned(),
            });
            if item.chat.group_id.is_some() {
                targets.push(GroupTargetView {
                    kind: GroupTargetKind::RemoveFromGroup,
                    group_id: None,
                    label: "Remove from group".to_owned(),
                });
            }
            let mut move_to = entry(RowAction::MoveToGroup, false, online);
            move_to.group_targets = targets;
            actions.push(move_to);
        }
        actions.push(entry(
            if item.chat.unread {
                RowAction::MarkRead
            } else {
                RowAction::MarkUnread
            },
            false,
            online,
        ));
        actions.push(entry(RowAction::Rename, false, online));
        let mut regenerate = entry(
            RowAction::RegenerateTitle,
            false,
            online && Self::has_finished_turn(item) && !self.regenerating.contains(&item.chat.id),
        );
        if self.regenerating.contains(&item.chat.id) {
            regenerate.label = "Regenerating title…".to_owned();
        }
        actions.push(regenerate);
        actions.push(entry(RowAction::Fork, false, online && can_fork));
        actions.push(entry(RowAction::AddToContext, false, online));
        if !self.archived {
            let id = if item.chat.settled_at.is_some() {
                RowAction::Reactivate
            } else {
                RowAction::Settle
            };
            // These four wait in the offline queue without the daemon.
            actions.push(entry(id, false, true));
            let mut snooze = entry(RowAction::Snooze, false, true);
            snooze.snooze_presets = presets.to_vec();
            if is_snoozed(&item.chat) {
                actions.push(entry(RowAction::Wake, false, true));
                snooze.label = "Change wake time".to_owned();
                snooze.shortcut = String::new();
            }
            actions.push(snooze);
            let mut auto = entry(RowAction::AutoSettle, false, online);
            auto.checked = Some(item.chat.auto_settle);
            actions.push(auto);
        }
        actions.push(entry(
            if self.archived {
                RowAction::Unarchive
            } else {
                RowAction::Archive
            },
            false,
            online,
        ));
        actions.push(entry(RowAction::Delete, true, online && !item.running));
        actions
    }

    /// Whether Regenerate title can run on the chat now, and whether it is running: the open
    /// thread's menu shows both.
    #[must_use]
    pub fn title_regeneration(&self, chat_id: ChatId) -> (bool, bool) {
        let busy = self.regenerating.contains(&chat_id);
        let can = self.online && !busy && self.chat(chat_id).is_some_and(Self::has_finished_turn);
        (can, busy)
    }

    /// Whether a turn of the chat has finished: a title can be written from it.
    fn has_finished_turn(item: &ChatListItem) -> bool {
        !item.running && item.detail.latest_turn.is_some_and(TurnStatus::is_settled)
    }

    /// Run the menu entry `action` on a chat, if it is offered and enabled.
    fn run_action(&mut self, chat_id: ChatId, action: RowAction) -> Vec<Effect> {
        let Some(row) = self.chat(chat_id) else {
            return Vec::new();
        };
        if !self
            .row_actions(row)
            .iter()
            .any(|a| a.id == action && a.enabled)
        {
            return Vec::new();
        }
        let event = match action {
            RowAction::Pin => Event::PinTapped {
                chat_id,
                pinned: true,
            },
            RowAction::Unpin => Event::PinTapped {
                chat_id,
                pinned: false,
            },
            // A submenu: the UI opens it and sends the entry chosen in it.
            // Add to context is the app's: it opens a dialog (`App::open_context_attach`).
            RowAction::MoveToGroup | RowAction::AddToContext => return Vec::new(),
            RowAction::MarkUnread => Event::MarkUnreadTapped { chat_id },
            RowAction::MarkRead => Event::MarkReadTapped { chat_id },
            RowAction::Rename => Event::RenameStarted { chat_id },
            RowAction::RegenerateTitle => Event::RegenerateTitleTapped { chat_id },
            RowAction::Fork => Event::ForkTapped { chat_id },
            RowAction::Settle => Event::SettleTapped { chat_id },
            RowAction::Reactivate => Event::ReactivateTapped { chat_id },
            // The submenu's entries are sent as chosen; the shortcut opens them as a dialog.
            RowAction::Snooze => Event::SnoozeDialogOpened { chat_id },
            RowAction::Wake => Event::WakeTapped {
                chat_id,
                until: row.chat.snoozed_until,
            },
            RowAction::AutoSettle => Event::AutoSettleTapped {
                chat_id,
                auto_settle: !row.chat.auto_settle,
            },
            RowAction::Archive => Event::ArchiveTapped { chat_id },
            RowAction::Unarchive => Event::UnarchiveTapped { chat_id },
            RowAction::Delete => Event::DeleteTapped { chat_id },
        };
        self.update(event)
    }

    fn offer_undo(&mut self, chat: &Chat, kind: UndoKind) -> Vec<Effect> {
        // What the chat was before the action, noted when it was tapped.
        let prior = self.priors.remove(&chat.id).unwrap_or_default();
        let chat = UndoChat {
            chat_id: chat.id,
            title: chat.title.clone(),
            prior,
            queued: None,
        };
        self.show_undo(vec![chat], kind, false)
    }

    /// Offer the undo of `kind` for `chats`, in place of the one on offer.
    fn show_undo(&mut self, chats: Vec<UndoChat>, kind: UndoKind, bulk: bool) -> Vec<Effect> {
        self.undo_token += 1;
        self.undo = Some(Undo {
            chats,
            bulk,
            kind,
            token: self.undo_token,
            restoring: false,
            started_ms: self.clock.now_ms(),
        });
        vec![Effect::ExpireUndo {
            token: self.undo_token,
            delay: UNDO_WINDOW,
        }]
    }

    /// An archive, unarchive, settle, reactivation, snooze or wake went through: it was the undo of
    /// the toast on screen, a step of something longer ([`Then`]), or a new action to offer an
    /// undo for.
    fn chat_moved(&mut self, chat: Chat, kind: UndoKind) -> Vec<Effect> {
        self.error = None;
        let was_undo = self
            .undo
            .as_ref()
            .is_some_and(|undo| undo.is_of(chat.id) && undo.restoring);
        let was_snoozed = self.chat(chat.id).is_some_and(|row| is_snoozed(&row.chat));
        let quiet = self.quiet.remove(&chat.id);
        let (running, attention, detail) = self.state_of(chat.id);
        self.upsert(ChatListItem {
            chat: chat.clone(),
            running,
            attention,
            detail,
        });
        let then = self.then.remove(&chat.id);
        if was_undo {
            self.undo = None;
        }
        let mut effects = if let Some(then) = then {
            self.priors.remove(&chat.id);
            vec![self.then_effect(chat.id, then)]
        } else if was_undo || quiet {
            self.priors.remove(&chat.id);
            Vec::new()
        } else {
            self.offer_undo(&chat, kind)
        };
        // Settled and snoozed chats are counted too: only an archive or unarchive moves the count.
        if matches!(kind, UndoKind::Archive | UndoKind::Unarchive) {
            effects.extend(self.recount());
        }
        // The Snoozed header's count: the stream's own event finds the row already moved.
        if (was_snoozed || matches!(kind, UndoKind::Snooze | UndoKind::Wake))
            && self.state_counts.is_some()
        {
            effects.push(self.state_count_effect());
        }
        effects
    }

    /// The second step of an undo or a drop.
    fn then_effect(&mut self, chat_id: ChatId, then: Then) -> Effect {
        match then {
            Then::Settle => {
                self.quiet.insert(chat_id);
                Effect::SettleChat { chat_id }
            }
            Then::Snooze(until) => {
                self.quiet.insert(chat_id);
                Effect::SnoozeChat { chat_id, until }
            }
            Then::Pin => Effect::PinChat {
                chat_id,
                pinned: true,
            },
            Then::Group(group_id) => Effect::SetChatGroup {
                token: self.next_token(),
                chat_id,
                group_id: Some(group_id),
            },
        }
    }

    /// What the toast's Undo sends, with any second step noted in `then`.
    fn undo_effect(&mut self, chat_id: ChatId, kind: UndoKind, prior: Prior) -> Effect {
        // A wake time that has passed since would be refused: the chat would be awake by now.
        let now = self.clock.now_ms();
        let snoozed = prior
            .snoozed
            .filter(|until| until.is_none_or(|until| until.0 > now));
        match kind {
            UndoKind::Delete => Effect::RestoreChat { chat_id },
            UndoKind::Archive => {
                if prior.settled {
                    self.then.insert(chat_id, Then::Settle);
                } else if let Some(until) = snoozed {
                    self.then.insert(chat_id, Then::Snooze(until));
                }
                Effect::UnarchiveChat { chat_id }
            }
            UndoKind::Unarchive => Effect::ArchiveChat { chat_id },
            // One pin call undoes the settle of a pinned chat: the daemon reactivates.
            UndoKind::Settle if prior.pinned => {
                if let Some(until) = snoozed {
                    self.then.insert(chat_id, Then::Snooze(until));
                }
                Effect::PinChat {
                    chat_id,
                    pinned: true,
                }
            }
            UndoKind::Settle => match snoozed {
                Some(until) => Effect::SnoozeChat { chat_id, until },
                None => Effect::UnsettleChat { chat_id },
            },
            UndoKind::Unsettle => Effect::SettleChat { chat_id },
            UndoKind::Snooze if prior.settled => Effect::SettleChat { chat_id },
            UndoKind::Snooze | UndoKind::Wake => match snoozed {
                Some(until) => Effect::SnoozeChat { chat_id, until },
                None => Effect::WakeChat { chat_id },
            },
            UndoKind::Unpin => Effect::RepinChat {
                chat_id,
                ids: self.repin_ids(chat_id, prior.pin_order),
            },
        }
    }

    /// The pins in order with `chat_id` back where it sat: after every pin that sorted before
    /// `pin_order`, or last without one.
    fn repin_ids(&self, chat_id: ChatId, pin_order: Option<i64>) -> Vec<ChatId> {
        let mut ids = self.pinned_ids();
        ids.retain(|id| *id != chat_id);
        let at = pin_order.map_or(ids.len(), |prior| {
            ids.iter()
                .filter(|id| {
                    self.rows.iter().any(|row| {
                        row.chat.id == **id && row.chat.pin_order.unwrap_or(i64::MAX) < prior
                    })
                })
                .count()
        });
        ids.insert(at, chat_id);
        ids
    }

    /// Snooze a chat until `until`, or with `None` until something wakes it.
    fn snooze(&mut self, chat_id: ChatId, until: Option<UnixMillis>) -> Vec<Effect> {
        if self.archived {
            return Vec::new();
        }
        if self.queues(chat_id) {
            return self.rest(&[chat_id], RestAction::Snooze { until }, false);
        }
        let Some(row) = self.chat(chat_id) else {
            return Vec::new();
        };
        let prior = Prior::of(&row.chat);
        self.priors.insert(chat_id, prior);
        vec![Effect::SnoozeChat { chat_id, until }]
    }

    fn open_snooze_dialog(&mut self, target: snooze::Target, picking: bool) {
        let title = match target {
            snooze::Target::Chat(id) => match self.chat(id) {
                Some(row) if row.chat.title.trim().is_empty() => "Snooze the thread".to_owned(),
                Some(row) => format!("Snooze “{}”", row.chat.title),
                None => return,
            },
            snooze::Target::Picked => match self.picked_label() {
                Some(label) => format!("Snooze {label}"),
                None => return,
            },
        };
        if !self.archived {
            self.snooze_dialog = Some(snooze::Dialog::new(
                target,
                title,
                picking,
                self.clock.now_ms(),
                &self.zone,
            ));
        }
    }

    fn handle_snooze(&mut self, event: Event) -> Vec<Effect> {
        let now = self.clock.now_ms();
        match event {
            Event::SnoozeChosen { chat_id, preset } => {
                if preset == SnoozePreset::PickTime {
                    match &mut self.snooze_dialog {
                        Some(dialog) => dialog.pick_time(),
                        None => self.open_snooze_dialog(
                            chat_id.map_or(snooze::Target::Picked, snooze::Target::Chat),
                            true,
                        ),
                    }
                    return Vec::new();
                }
                self.snooze_dialog = None;
                let until = snooze::wake_time(preset, now, &self.zone).map(UnixMillis);
                if until.is_none() && preset != SnoozePreset::UntilWoken {
                    return Vec::new();
                }
                match chat_id {
                    Some(chat_id) => self.snooze(chat_id, until),
                    None => self.bulk_snooze(until),
                }
            }
            Event::SnoozeSaved => {
                let Some(dialog) = &self.snooze_dialog else {
                    return Vec::new();
                };
                let Ok(until) = dialog.until(now, &self.zone) else {
                    return Vec::new();
                };
                let (target, until) = (dialog.target, Some(UnixMillis(until)));
                self.snooze_dialog = None;
                match target {
                    snooze::Target::Chat(chat_id) => self.snooze(chat_id, until),
                    snooze::Target::Picked => self.bulk_snooze(until),
                }
            }
            Event::SnoozeDialogOpened { chat_id } => {
                self.open_snooze_dialog(snooze::Target::Chat(chat_id), false);
                Vec::new()
            }
            Event::SnoozeDateChanged(date) => {
                if let Some(dialog) = &mut self.snooze_dialog {
                    dialog.date = date;
                }
                Vec::new()
            }
            Event::SnoozeTimeChanged(time) => {
                if let Some(dialog) = &mut self.snooze_dialog {
                    dialog.time = time;
                }
                Vec::new()
            }
            Event::SnoozeDialogClosed => {
                self.snooze_dialog = None;
                Vec::new()
            }
            // Not tied to a loaded row: the bar of an open snoozed chat wakes it too.
            Event::WakeTapped { chat_id, until } => {
                let held = self.chat(chat_id);
                if held.is_some_and(|row| !is_snoozed(&row.chat)) {
                    return Vec::new();
                }
                if self.queues(chat_id) {
                    return self.rest(&[chat_id], RestAction::Wake, false);
                }
                let prior = held.map_or(
                    Prior {
                        snoozed: Some(until),
                        ..Prior::default()
                    },
                    |row| Prior::of(&row.chat),
                );
                self.priors.insert(chat_id, prior);
                vec![Effect::WakeChat { chat_id }]
            }
            Event::ChatSnoozed { chat } => self.chat_moved(chat, UndoKind::Snooze),
            Event::ChatWoken { chat } => self.chat_moved(chat, UndoKind::Wake),
            Event::SetTimezone(name) => {
                self.zone = snooze::zone(&name, self.utc_offset_secs);
                self.zone_name = name;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.filter_searching = false;
            self.loading = false;
            self.loading_more = false;
            for parked in [&mut self.settled, &mut self.snoozed] {
                parked.loading = false;
                parked.loading_more = false;
            }
            self.live = false;
            self.queue_offline();
        }
    }

    /// Show `snapshot`, from the offline cache, until the first load replaces it. Whether a chat
    /// was running is not known any more, so none shows as running. A restored screen shows the
    /// chat list, not the archived view, so archived chats (a snapshot taken while the archived
    /// view was open) are left out.
    pub(crate) fn restore(&mut self, snapshot: ChatListSnapshot) {
        self.archived = false;
        self.reset_parked();
        self.rows = snapshot
            .rows
            .into_iter()
            .filter(|item| {
                item.chat.deleted_at.is_none()
                    && item.chat.archived_at.is_none()
                    && item.chat.settled_at.is_none()
                    && item.chat.snoozed_at.is_none()
            })
            .map(at_rest)
            .collect();
        self.rows
            .sort_by_key(|row| sort_key(row, false, ChatSort::Updated));
        self.next = None;
        self.groups = snapshot.groups;
        sort_groups(&mut self.groups);
    }

    /// The device's time zone.
    pub(crate) const fn zone(&self) -> &TimeZone {
        &self.zone
    }

    /// What the offline cache keeps: the first [`CACHED_ROWS`] rows.
    pub(crate) fn snapshot(&self) -> ChatListSnapshot {
        ChatListSnapshot {
            rows: self.rows_as_told().into_iter().take(CACHED_ROWS).collect(),
            groups: self.groups.clone(),
        }
    }

    /// The loaded chat with `id`, if any.
    /// Every chat the list holds, in its order.
    pub(crate) fn rows(&self) -> &[ChatListItem] {
        &self.rows
    }

    /// The loaded chat with `id`, in the list, in Settled or in Snoozed.
    pub(crate) fn chat(&self, id: ChatId) -> Option<&ChatListItem> {
        self.rows
            .iter()
            .chain(&self.settled.rows)
            .chain(&self.snoozed.rows)
            .find(|row| row.chat.id == id)
    }

    /// Take the chat with `id` out of whichever list holds it.
    fn take_row(&mut self, id: ChatId) -> Option<ChatListItem> {
        if let Some(index) = self.rows.iter().position(|row| row.chat.id == id) {
            return Some(self.rows.remove(index));
        }
        [&mut self.settled, &mut self.snoozed]
            .into_iter()
            .find_map(|parked| {
                let index = parked.rows.iter().position(|row| row.chat.id == id)?;
                Some(parked.rows.remove(index))
            })
    }

    const fn parked(&mut self, kind: ParkedKind) -> &mut Parked {
        match kind {
            ParkedKind::Settled => &mut self.settled,
            ParkedKind::Snoozed => &mut self.snoozed,
        }
    }

    /// The daemon's list behind a parked section, and what narrows it.
    fn parked_query(&self, kind: ParkedKind) -> (ListKind, ChatListFilter) {
        match kind {
            ParkedKind::Settled => (ListKind::Settled, self.settled_filter()),
            // A snoozed thread keeps its state (its turn may still run), so the tab's holds.
            ParkedKind::Snoozed => (ListKind::Snoozed, self.list_filter()),
        }
    }

    /// Forget every Settled and Snoozed row, as when the list is reloaded in another view.
    fn reset_parked(&mut self) {
        self.settled.reset();
        self.snoozed.reset();
    }

    /// Ask for a parked section's first page.
    fn load_parked(&mut self, kind: ParkedKind) -> Effect {
        let (view, filter) = self.parked_query(kind);
        let parked = self.parked(kind);
        parked.generation += 1;
        parked.loading = true;
        parked.loading_more = false;
        Effect::LoadChats {
            after: None,
            generation: parked.generation,
            view,
            filter,
        }
    }

    /// Load the parked sections that are open and belong to the tab showing.
    fn load_open_parked(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if self.settled_shown() {
            if self.settled.open {
                effects.push(self.load_parked(ParkedKind::Settled));
            }
            if self.snoozed.open {
                effects.push(self.load_parked(ParkedKind::Snoozed));
            }
        }
        effects
    }

    fn toggle_parked(&mut self, kind: ParkedKind) -> Vec<Effect> {
        if self.archived {
            return Vec::new();
        }
        let online = self.online;
        let parked = self.parked(kind);
        parked.open = !parked.open;
        if parked.open && online && !parked.loaded && !parked.loading {
            vec![self.load_parked(kind)]
        } else {
            Vec::new()
        }
    }

    fn load_more_parked(&mut self, kind: ParkedKind) -> Vec<Effect> {
        let (view, filter) = self.parked_query(kind);
        let online = self.online;
        let parked = self.parked(kind);
        match &parked.next {
            Some(after) if online && parked.loaded && !parked.loading && !parked.loading_more => {
                let after = after.clone();
                parked.loading_more = true;
                vec![Effect::LoadChats {
                    after: Some(after),
                    generation: parked.generation,
                    view,
                    filter,
                }]
            }
            _ => Vec::new(),
        }
    }

    fn parked_loaded(
        &mut self,
        kind: ParkedKind,
        generation: u64,
        more: bool,
        page: Page<ChatListItem>,
    ) {
        self.told_page(&page.items);
        let parked = match kind {
            ParkedKind::Settled => &mut self.settled,
            ParkedKind::Snoozed => &mut self.snoozed,
        };
        if generation != parked.generation || (more && !parked.loading_more) {
            return;
        }
        parked.next = page.next;
        self.error = None;
        if more {
            parked.loading_more = false;
            for item in page.items {
                if parked.rows.iter().all(|row| row.chat.id != item.chat.id) {
                    parked.rows.push(item);
                }
            }
        } else {
            parked.loading = false;
            parked.loaded = true;
            parked.rows = page.items;
        }
        let deleted = &self.deleted;
        parked
            .rows
            .retain(|row| !deleted.contains_key(&row.chat.id));
        match kind {
            ParkedKind::Settled => parked.rows.sort_by_key(settled_key),
            ParkedKind::Snoozed => parked.rows.sort_by_key(snoozed_key),
        }
    }

    fn parked_load_failed(
        &mut self,
        kind: ParkedKind,
        generation: u64,
        more: bool,
        failure: &ClientFailure,
    ) {
        let parked = self.parked(kind);
        if generation != parked.generation {
            return;
        }
        if more {
            parked.loading_more = false;
        } else {
            parked.loading = false;
        }
        self.error = failure.display();
    }

    /// What narrows the Settled list: the title and project filters and the sort. Settled threads
    /// are idle, so the tab's state is not asked for.
    fn settled_filter(&self) -> ChatListFilter {
        ChatListFilter {
            state: None,
            ..self.list_filter()
        }
    }

    /// What narrows and orders the main list: the tab's state, the title and project filters and
    /// the sort.
    fn list_filter(&self) -> ChatListFilter {
        ChatListFilter {
            state: self.tab.state(),
            title: Some(self.title_filter.trim().to_owned()).filter(|t| !t.is_empty()),
            project_id: self.project,
            repository_id: None,
            sort: self.sort,
        }
    }

    /// Whether the Settled and Snoozed sections belong to the tab showing.
    const fn settled_shown(&self) -> bool {
        !self.archived && self.tab.shows_settled()
    }

    /// Whether a held thread passes the tab's state and the title filter: the narrowing the daemon
    /// does for the pages it sends, so held rows and live changes look right before a reload
    /// lands. The project filter cannot be checked here (a row does not name its project's id);
    /// the daemon applies it.
    fn passes_filters(&self, item: &ChatListItem) -> bool {
        let state_ok = match self.tab.state() {
            Some(ChatStateKind::NeedsYou) => row_state(item) == ChatRowState::NeedsYou,
            Some(ChatStateKind::Working) => row_state(item) == ChatRowState::Working,
            Some(ChatStateKind::ToReview) => row_state(item) == ChatRowState::ToReview,
            // A settled thread is idle whatever its last turn did.
            Some(ChatStateKind::Idle) => {
                is_settled(&item.chat) || row_state(item) == ChatRowState::Idle
            }
            None => true,
        };
        state_ok && self.passes_title(item)
    }

    fn passes_title(&self, item: &ChatListItem) -> bool {
        let needle = self.title_filter.trim().to_lowercase();
        needle.is_empty() || item.chat.title.to_lowercase().contains(&needle)
    }

    /// Drop the held rows the filters no longer keep and put the rest in the sort's order.
    fn narrow(&mut self) {
        let rows = std::mem::take(&mut self.rows);
        self.rows = rows
            .into_iter()
            .filter(|item| self.passes_filters(item))
            .collect();
        let settled = std::mem::take(&mut self.settled.rows);
        self.settled.rows = settled
            .into_iter()
            .filter(|item| self.passes_title(item))
            .collect();
        let snoozed = std::mem::take(&mut self.snoozed.rows);
        self.snoozed.rows = snoozed
            .into_iter()
            .filter(|item| self.passes_filters(item))
            .collect();
        self.sort();
    }

    /// Ask for the first page again under the current filters, keeping the held rows (narrowed)
    /// until it lands: the same list, without resubscribing. The counts are asked again too.
    fn reload_first_page(&mut self, recount: bool) -> Vec<Effect> {
        self.narrow();
        self.next = None;
        if recount {
            self.state_counts = None;
        }
        if !self.online {
            return Vec::new();
        }
        self.generation += 1;
        self.loading = true;
        self.loading_more = false;
        let mut effects = vec![Effect::LoadChats {
            after: None,
            generation: self.generation,
            view: self.view_kind(),
            filter: self.list_filter(),
        }];
        self.reset_parked();
        effects.extend(self.load_open_parked());
        if recount {
            effects.push(self.state_count_effect());
        }
        effects
    }

    /// Ask for the per-tab counts under the title and project filters.
    fn state_count_effect(&mut self) -> Effect {
        self.state_count_token += 1;
        Effect::CountChatStates {
            token: self.state_count_token,
            title: Some(self.title_filter.trim().to_owned()).filter(|t| !t.is_empty()),
            project_id: self.project,
        }
    }

    /// Whether the sidebar was ever opened, so it should follow reconnects.
    pub(crate) const fn is_open(&self) -> bool {
        self.opened
    }

    /// Insert or replace a chat (a send created or moved it). `runs_now`: the send started a
    /// turn; a chat already running stays running.
    pub(crate) fn upsert_chat(&mut self, chat: Chat, runs_now: bool) {
        let (was_running, attention, detail) = self.state_of(chat.id);
        let running = runs_now || was_running;
        let attention = match attention {
            ChatAttention::Idle if runs_now => ChatAttention::Working,
            kept => kept,
        };
        self.upsert(ChatListItem {
            chat,
            running,
            attention,
            detail,
        });
    }

    /// The running flag, attention and row detail a known chat has; idle for one not listed.
    fn state_of(&self, id: ChatId) -> (bool, ChatAttention, ChatRowDetail) {
        self.chat(id).map_or(
            (false, ChatAttention::Idle, ChatRowDetail::default()),
            |row| (row.running, row.attention, row.detail.clone()),
        )
    }

    /// Follow the list from now on, on screen or not, so the tab's count stays live. Loads it
    /// unless it is live already; a reconnect loads it again.
    pub(crate) fn follow(&mut self) -> Vec<Effect> {
        self.watching = true;
        if self.opened || (self.loaded && self.live) {
            Vec::new()
        } else {
            self.refresh(Duration::ZERO)
        }
    }

    /// How many chats the sidebar's Threads row shows: the Active tab's count with no filter,
    /// whatever tab, filter or sections the list shows. `None` until the daemon has answered.
    pub(crate) fn count(&self) -> Option<u32> {
        self.total
    }

    /// A recount after our own action may have moved a chat into or out of the count.
    fn recount(&mut self) -> Option<Effect> {
        Some(self.count_effect())
    }

    fn count_effect(&mut self) -> Effect {
        self.count_token += 1;
        Effect::CountChats {
            token: self.count_token,
        }
    }

    fn refresh(&mut self, delay: Duration) -> Vec<Effect> {
        // Opened offline: the reconnect loads it. What waits is sent first, so no row jumps back.
        if !self.online || self.refresh_waits() {
            return Vec::new();
        }
        self.generation += 1;
        self.sub_generation += 1;
        self.loading = true;
        self.loading_more = false;
        self.live = false;
        // Group changes are not broadcast: a resubscribe is when to catch up.
        self.asked_groups.clear();
        let mut effects = vec![
            Effect::SubscribeChatList {
                generation: self.sub_generation,
                delay,
                view: self.view_kind(),
            },
            Effect::LoadChats {
                after: None,
                generation: self.generation,
                view: self.view_kind(),
                filter: self.list_filter(),
            },
            self.state_count_effect(),
        ];
        effects.extend(self.load_open_parked());
        // The archived view has no groups to show.
        self.groups_loading = !self.archived;
        if !self.archived {
            effects.push(Effect::LoadChatGroups);
        }
        effects.extend(self.filter_search_now());
        effects
    }

    /// The daemon's list the screen shows in its main section.
    const fn view_kind(&self) -> ListKind {
        if self.archived {
            ListKind::Archived
        } else {
            ListKind::Active
        }
    }

    /// The filter's text, trimmed: what is searched for.
    fn filter_query(&self) -> &str {
        self.filter.trim()
    }

    /// Whether the filter is replacing the sections.
    fn filtering(&self) -> bool {
        !self.filter_query().is_empty()
    }

    /// Keep the filter's text but drop its answer and any search in flight: the view it searched
    /// (archived or not) changed, and the refresh searches again.
    fn restart_filter(&mut self) {
        self.filter_token += 1;
        self.filter_generation += 1;
        self.filter_searching = false;
        self.filter_failed = false;
        self.filter_answer = None;
    }

    /// Empty the filter and drop any search in flight.
    fn clear_filter(&mut self) {
        self.filter.clear();
        self.filter_token += 1;
        self.filter_generation += 1;
        self.filter_searching = false;
        self.filter_failed = false;
        self.filter_answer = None;
    }

    /// Send the filter's search, unless there is nothing to search for or the daemon is away (the
    /// view matches the loaded titles then).
    fn filter_search_now(&mut self) -> Option<Effect> {
        if !self.filtering() || !self.online {
            return None;
        }
        self.filter_generation += 1;
        self.filter_searching = true;
        self.filter_failed = false;
        Some(Effect::SearchChats {
            query: self.filter_query().to_owned(),
            generation: self.filter_generation,
            archived: self.archived,
        })
    }

    fn handle_filter(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::FilterChanged(text) => {
                if text == self.filter {
                    return Vec::new();
                }
                self.filter = text;
                self.filter_token += 1;
                if self.filter_query().is_empty() {
                    self.clear_filter();
                    return Vec::new();
                }
                if !self.online {
                    return Vec::new();
                }
                vec![Effect::ChatFilterDebounce {
                    token: self.filter_token,
                    delay: FILTER_DEBOUNCE,
                }]
            }
            Event::FilterDebounceElapsed { token } if token == self.filter_token => {
                self.filter_search_now().into_iter().collect()
            }
            Event::FilterAnswered {
                generation,
                query,
                results,
            } if generation == self.filter_generation && query == self.filter_query() => {
                self.filter_searching = false;
                self.filter_failed = false;
                // The archived view lists archived chats only, the others never one.
                let archived = self.archived;
                let hits: Vec<SearchHit> = results
                    .hits
                    .into_iter()
                    .filter(|hit| hit.source == SearchSource::Chat && hit.archived == archived)
                    .collect();
                // A hit for a chat not loaded: ask its state, to badge it when it is settled.
                let unknown: Vec<ChatId> = hits
                    .iter()
                    .filter_map(|hit| hit.id.parse().ok())
                    .filter(|id| self.chat(*id).is_none() && !self.resolved.contains_key(id))
                    .collect();
                self.filter_answer = Some((query, hits));
                if unknown.is_empty() || !self.online {
                    Vec::new()
                } else {
                    vec![Effect::ResolveChatHits { ids: unknown }]
                }
            }
            Event::HitsResolved { chats } => {
                for chat in chats {
                    self.resolved.insert(chat.id, chat);
                }
                Vec::new()
            }
            Event::FilterFailed { generation, query }
                if generation == self.filter_generation && query == self.filter_query() =>
            {
                self.filter_searching = false;
                self.filter_failed = true;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// A chat as the daemon told it goes to its place.
    fn upsert(&mut self, item: ChatListItem) {
        let (item, waits) = self.told(item);
        self.place(item, waits);
    }

    /// Put a chat in the list it belongs to and out of the others. One past the last loaded page
    /// is left for its page unless it is `kept`.
    fn place(&mut self, item: ChatListItem, kept: bool) {
        let id = item.chat.id;
        if !item.chat.unread && self.reading == Some(id) {
            self.reading = None;
        }
        // The stream sends every change: a chat belongs to a list only while it is not deleted
        // and its archived and settled state are the list's.
        if self.deleted.contains_key(&id) {
            return;
        }
        let chat = &item.chat;
        let hidden = is_hidden(&item);
        let live = chat.deleted_at.is_none() && !hidden;
        let archived = chat.archived_at.is_some();
        let settled = !archived && chat.settled_at.is_some();
        let snoozed = is_snoozed(chat);
        let held = self.chat(id).is_some();
        // The stream sends every change; the tab and the title filter keep their own, and under a
        // project filter only the threads already held (a change does not say its project).
        let wanted = self.passes_filters(&item) && (held || self.project.is_none());
        let in_main = live && wanted && archived == self.archived && !settled && !snoozed;
        let in_settled = live
            && !self.archived
            && settled
            && self.settled_shown()
            && self.passes_title(&item)
            && (held || self.project.is_none());
        let in_snoozed = live && wanted && !self.archived && snoozed && self.settled_shown();
        if let Some(resolved) = self.resolved.get_mut(&id) {
            resolved.clone_from(chat);
        }
        if !in_main {
            self.rows.retain(|row| row.chat.id != id);
        }
        if !in_settled {
            self.settled.rows.retain(|row| row.chat.id != id);
        }
        if !in_snoozed {
            self.snoozed.rows.retain(|row| row.chat.id != id);
        }
        if !in_main && !in_settled && !in_snoozed {
            // A settled or snoozed chat stays among the matches; a deleted or archived one leaves them.
            // One the lists leave out can still be searched for.
            if !hidden {
                self.drop_hit(id);
            }
            return;
        }
        if in_settled {
            self.settled.upsert(item, settled_key, kept);
            return;
        }
        if in_snoozed {
            self.snoozed.upsert(item, snoozed_key, kept);
            return;
        }
        if let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == id) {
            *row = item;
        } else {
            // Past the last loaded page: the next page brings it in its place.
            let (archived, sort) = (self.archived, self.sort);
            let beyond = !kept
                && self.next.is_some()
                && self.rows.last().is_some_and(|last| {
                    sort_key(&item, archived, sort) > sort_key(last, archived, sort)
                });
            if beyond {
                return;
            }
            self.rows.push(item);
        }
        self.sort();
    }

    fn sort(&mut self) {
        let (archived, sort) = (self.archived, self.sort);
        self.rows.sort_by_key(|row| sort_key(row, archived, sort));
    }

    fn remove(&mut self, id: ChatId) {
        self.rows.retain(|row| row.chat.id != id);
        self.settled.rows.retain(|row| row.chat.id != id);
        self.snoozed.rows.retain(|row| row.chat.id != id);
        self.drop_hit(id);
    }

    /// A chat that was deleted or archived leaves the filter's matches too.
    fn drop_hit(&mut self, id: ChatId) {
        if let Some((_, hits)) = &mut self.filter_answer {
            let id = id.to_string();
            hits.retain(|hit| hit.id != id);
        }
    }

    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        if let Event::Changed { item, .. } = &event {
            self.needs_you.touched(item.chat.id);
        }
        let mut effects = self.handle(event);
        // Whatever the event did to the rows, a waiting thread stays where its action put it.
        self.place_waiting();
        effects.extend(self.refetch_unknown_groups());
        effects.extend(self.sync_needs_you());
        effects
    }

    /// The generation of the thread feed now followed, for a test to send it a change.
    #[cfg(test)]
    pub(crate) const fn sub_generation(&self) -> u64 {
        self.sub_generation
    }

    #[cfg(test)]
    fn needs_you_has_entry(&self, id: ChatId) -> bool {
        self.needs_you.has_entry(id)
    }

    /// What needs the user beyond the list's own rows: every thread the sidebar follows, those put
    /// to rest here, and the questions of command runs.
    pub(crate) fn set_needs_you(
        &mut self,
        live: &[ChatListItem],
        resting: Vec<ChatId>,
        questions: Vec<OpenRunQuestion>,
    ) -> Vec<Effect> {
        let live: Vec<ChatListItem> = live
            .iter()
            .filter(|item| needs_you::needs_user(item))
            .cloned()
            .collect();
        if live == self.live_needs_you
            && questions == self.run_questions
            && resting == self.needs_you_resting
        {
            return Vec::new();
        }
        self.live_needs_you = live;
        self.run_questions = questions;
        self.needs_you_resting = resting;
        self.sync_needs_you()
    }

    fn needs_you_candidates(&self) -> Vec<Candidate<'_>> {
        needs_you::candidates(
            &self.rows,
            &self.live_needs_you,
            &self.needs_you_resting,
            &self.run_questions,
        )
    }

    /// "2 need you" while anything does: the sidebar's Threads row and the tray say it, and the
    /// panel's badge says the same.
    pub(crate) fn needs_you_note(&self) -> Option<String> {
        match self.needs_you_candidates().len() {
            0 => None,
            count => Some(needs_you_label(count)),
        }
    }

    /// Settle what the panel shows and read its request when it is not known.
    fn sync_needs_you(&mut self) -> Vec<Effect> {
        let mut panel = std::mem::take(&mut self.needs_you);
        let effects = if self.archived {
            panel.sync(&[], self.online)
        } else {
            panel.sync(&self.needs_you_candidates(), self.online)
        };
        self.needs_you = panel;
        effects
    }

    fn needs_you_event(&mut self, event: needs_you::Event) -> Vec<Effect> {
        let mut panel = std::mem::take(&mut self.needs_you);
        let effects = if self.archived {
            panel.event(event, &[], self.online)
        } else {
            panel.event(event, &self.needs_you_candidates(), self.online)
        };
        self.needs_you = panel;
        effects
    }

    /// Fetch the groups when a row names one that is not known, once per id until the next
    /// resubscribe. Until they arrive the row sits in the date buckets.
    fn refetch_unknown_groups(&mut self) -> Option<Effect> {
        if self.archived || !self.online || self.groups_loading {
            return None;
        }
        let unknown: Vec<ChatGroupId> = self
            .rows
            .iter()
            .filter_map(|row| row.chat.group_id)
            .filter(|id| self.group(*id).is_none() && !self.asked_groups.contains(id))
            .collect();
        if unknown.is_empty() {
            return None;
        }
        self.asked_groups.extend(unknown);
        self.groups_loading = true;
        Some(Effect::LoadChatGroups)
    }

    /// A fetch just answered: a row's group still unknown now is not worth asking for again.
    fn mark_unknown_groups_asked(&mut self) {
        let unknown: Vec<ChatGroupId> = self
            .rows
            .iter()
            .filter_map(|row| row.chat.group_id)
            .filter(|id| self.group(*id).is_none())
            .collect();
        self.asked_groups.extend(unknown);
    }

    fn group(&self, id: ChatGroupId) -> Option<&ChatGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    fn next_token(&mut self) -> u64 {
        self.group_token += 1;
        self.group_token
    }

    /// Validate a group name: trimmed, 1 to [`CHAT_GROUP_NAME_MAX`] characters. Too long sets the
    /// banner.
    fn group_name(&mut self, name: &str) -> Option<String> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        if name.chars().count() > CHAT_GROUP_NAME_MAX {
            self.error = Some(format!(
                "A group name is at most {CHAT_GROUP_NAME_MAX} characters"
            ));
            return None;
        }
        Some(name.to_owned())
    }

    /// Move a chat into `group_id` (or out of its group) at once and ask the daemon to.
    fn move_chat(&mut self, chat_id: ChatId, group_id: Option<ChatGroupId>) -> Vec<Effect> {
        if !self.online || self.archived {
            return Vec::new();
        }
        if group_id.is_some_and(|id| self.group(id).is_none()) {
            return Vec::new();
        }
        let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == chat_id) else {
            return Vec::new();
        };
        if row.chat.group_id == group_id && (group_id.is_none() || !row.chat.pinned) {
            return Vec::new();
        }
        let rollback = Rollback::Move {
            chat_id,
            group_id: row.chat.group_id,
            pinned: row.chat.pinned,
        };
        row.chat.group_id = group_id;
        if group_id.is_some() {
            // Pinned and grouped are exclusive: moving in unpins.
            row.chat.pinned = false;
        }
        self.sort();
        let token = self.next_token();
        self.rollbacks.insert(token, rollback);
        vec![Effect::SetChatGroup {
            token,
            chat_id,
            group_id,
        }]
    }

    /// A move from the menu or a drop. The daemon reactivates a settled chat moved into a group,
    /// so its answer, not an optimistic change, moves the row. A snoozed one stays snoozed, in its
    /// new group.
    fn move_tapped(&mut self, chat_id: ChatId, group_id: Option<ChatGroupId>) -> Vec<Effect> {
        let parked = [&self.settled, &self.snoozed]
            .iter()
            .any(|parked| parked.rows.iter().any(|row| row.chat.id == chat_id));
        if !parked {
            return self.move_chat(chat_id, group_id);
        }
        if !self.online || group_id.is_some_and(|id| self.group(id).is_none()) {
            return Vec::new();
        }
        let token = self.next_token();
        vec![Effect::SetChatGroup {
            token,
            chat_id,
            group_id,
        }]
    }

    /// A row dropped on a section.
    fn drop_chat(&mut self, chat_id: ChatId, target: ChatDropTarget) -> Vec<Effect> {
        if self.archived {
            return Vec::new();
        }
        let Some(row) = self.chat(chat_id) else {
            return Vec::new();
        };
        let settled = row.chat.settled_at.is_some();
        // Without the daemon a thread only comes to rest or back: pins and groups need it.
        let rests = match &target {
            ChatDropTarget::Settled | ChatDropTarget::Snoozed => true,
            ChatDropTarget::Active => settled || is_snoozed(&row.chat),
            ChatDropTarget::Pinned | ChatDropTarget::Group { .. } => false,
        };
        if self.queues(chat_id) && !rests {
            return Vec::new();
        }
        let (pinned, grouped) = (row.chat.pinned, row.chat.group_id.is_some());
        if is_snoozed(&row.chat) {
            // Dragged out: it wakes, and then is pinned or grouped (which alone would leave it
            // snoozed). Active only wakes it, back to where it was.
            let then = match &target {
                ChatDropTarget::Snoozed => return Vec::new(),
                ChatDropTarget::Settled => return self.update(Event::SettleTapped { chat_id }),
                ChatDropTarget::Active => None,
                ChatDropTarget::Pinned => Some(Then::Pin),
                ChatDropTarget::Group { group_id } => match group_id.parse() {
                    Ok(id) if self.group(id).is_some() => Some(Then::Group(id)),
                    _ => return Vec::new(),
                },
            };
            let until = row.chat.snoozed_until;
            if let Some(then) = then {
                self.then.insert(chat_id, then);
            }
            return self.update(Event::WakeTapped { chat_id, until });
        }
        match target {
            ChatDropTarget::Snoozed => self.update(Event::SnoozeDialogOpened { chat_id }),
            ChatDropTarget::Settled if settled => Vec::new(),
            ChatDropTarget::Settled => self.update(Event::SettleTapped { chat_id }),
            ChatDropTarget::Pinned => self.update(Event::PinTapped {
                chat_id,
                pinned: true,
            }),
            ChatDropTarget::Group { group_id } => match group_id.parse() {
                Ok(group_id) => self.move_tapped(chat_id, Some(group_id)),
                Err(_) => Vec::new(),
            },
            ChatDropTarget::Active if settled => self.update(Event::ReactivateTapped { chat_id }),
            ChatDropTarget::Active if pinned => self.update(Event::PinTapped {
                chat_id,
                pinned: false,
            }),
            ChatDropTarget::Active if grouped => self.move_chat(chat_id, None),
            ChatDropTarget::Active => Vec::new(),
        }
    }

    fn rollback(&mut self, rollback: Rollback) {
        match rollback {
            Rollback::Move {
                chat_id,
                group_id,
                pinned,
            } => {
                if let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == chat_id) {
                    row.chat.group_id = group_id;
                    row.chat.pinned = pinned;
                }
                self.sort();
            }
            Rollback::Rename(group) => {
                if let Some(known) = self.groups.iter_mut().find(|g| g.id == group.id) {
                    known.name = group.name;
                }
            }
            Rollback::Delete { group, chats } => {
                if self.group(group.id).is_none() {
                    self.groups.push(group.clone());
                    sort_groups(&mut self.groups);
                }
                for row in &mut self.rows {
                    if chats.contains(&row.chat.id) && row.chat.group_id.is_none() {
                        row.chat.group_id = Some(group.id);
                    }
                }
            }
            Rollback::Reorder(groups) => self.groups = groups,
            Rollback::Pins(before) => {
                for (chat_id, pinned, group_id, pin_order) in before {
                    if let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == chat_id) {
                        row.chat.pinned = pinned;
                        row.chat.group_id = group_id;
                        row.chat.pin_order = pin_order;
                    }
                }
                self.sort();
            }
        }
    }

    /// The pinned rows' ids in the order the Pinned section draws them: by pin order, a pin
    /// from before the order existed last, ties in the daemon's order.
    fn pinned_ids(&self) -> Vec<ChatId> {
        let mut pinned: Vec<&ChatListItem> =
            self.rows.iter().filter(|row| row.chat.pinned).collect();
        pinned.sort_by_key(|row| row.chat.pin_order.unwrap_or(i64::MAX));
        pinned.into_iter().map(|row| row.chat.id).collect()
    }

    /// A row dropped on a pinned row: show the new order at once and ask the daemon for it.
    fn place_pin(&mut self, chat_id: ChatId, target_id: ChatId) -> Vec<Effect> {
        if !self.online || self.archived || chat_id == target_id {
            return Vec::new();
        }
        let mut order = self.pinned_ids();
        let Some(target) = order.iter().position(|id| *id == target_id) else {
            return Vec::new();
        };
        let Some(item) = self.chat(chat_id) else {
            return Vec::new();
        };
        let settled = item.chat.settled_at.is_some();
        let was_pinned = item.chat.pinned;
        if was_pinned {
            let Some(from) = order.iter().position(|id| *id == chat_id) else {
                return Vec::new();
            };
            order.remove(from);
        }
        order.insert(target, chat_id);
        let token = self.next_token();
        if !settled {
            // Everything the placement changes, as it is now, for a refusal.
            let before = self
                .rows
                .iter()
                .filter(|row| row.chat.pinned || row.chat.id == chat_id)
                .map(|row| {
                    (
                        row.chat.id,
                        row.chat.pinned,
                        row.chat.group_id,
                        row.chat.pin_order,
                    )
                })
                .collect();
            self.rollbacks.insert(token, Rollback::Pins(before));
            for (n, id) in order.iter().enumerate() {
                if let Some(row) = self.rows.iter_mut().find(|row| row.chat.id == *id) {
                    row.chat.pin_order = Some(1000 * (i64::try_from(n).unwrap_or(0) + 1));
                    if *id == chat_id {
                        row.chat.pinned = true;
                        row.chat.group_id = None;
                    }
                }
            }
            self.sort();
        }
        vec![Effect::PlacePins {
            token,
            pin: (!was_pinned).then_some(chat_id),
            ids: order,
        }]
    }

    fn handle(&mut self, event: Event) -> Vec<Effect> {
        match event {
            event @ (Event::FilterChanged(_)
            | Event::HitsResolved { .. }
            | Event::FilterDebounceElapsed { .. }
            | Event::FilterAnswered { .. }
            | Event::FilterFailed { .. }) => self.handle_filter(event),
            event @ (Event::PickTapped { .. }
            | Event::PickAll
            | Event::PicksCleared
            | Event::BulkTapped(_)
            | Event::BulkMoveTapped { .. }
            | Event::BulkDeleteConfirmed
            | Event::BulkDeleteCancelled
            | Event::GroupActionTapped { .. }
            | Event::GroupArchiveConfirmed
            | Event::GroupArchiveCancelled
            | Event::BulkDone { .. }
            | Event::BulkFailed { .. }
            | Event::BulkUndone { .. }) => self.handle_bulk(event),
            event @ (Event::SnoozeChosen { .. }
            | Event::WakeTapped { .. }
            | Event::SnoozeDialogOpened { .. }
            | Event::SnoozeDateChanged(_)
            | Event::SnoozeTimeChanged(_)
            | Event::SnoozeSaved
            | Event::SnoozeDialogClosed
            | Event::ChatSnoozed { .. }
            | Event::ChatWoken { .. }
            | Event::SetTimezone(_)) => self.handle_snooze(event),
            Event::Range(input) => self.handle_range(&input),
            Event::RestSent {
                chat_id,
                title,
                at,
                outcome,
            } => {
                self.rest_sent(chat_id, title, at, outcome);
                Vec::new()
            }
            Event::QueueSent { token, lost } => self.queue_sent(token, lost),
            Event::QueueChanged(change) => self.queue_changed(&change),
            Event::NeedsYou(event) => self.needs_you_event(event),
            Event::GroupsLoaded { groups } => {
                self.groups_loading = false;
                self.groups = groups;
                sort_groups(&mut self.groups);
                self.collapsed
                    .retain(|id| self.groups.iter().any(|group| group.id == *id));
                self.mark_unknown_groups_asked();
                Vec::new()
            }
            Event::GroupsLoadFailed => {
                self.groups_loading = false;
                self.mark_unknown_groups_asked();
                Vec::new()
            }
            Event::ProjectToggled { project_id } => {
                if !self.collapsed_projects.remove(&project_id) {
                    self.collapsed_projects.insert(project_id);
                }
                Vec::new()
            }
            Event::GroupToggled { group_id } => {
                if !self.collapsed.remove(&group_id) && self.group(group_id).is_some() {
                    self.collapsed.insert(group_id);
                }
                Vec::new()
            }
            Event::NewGroupStarted { chat_id } => {
                if self.online && !self.archived {
                    self.new_group = Some(chat_id);
                    self.renaming_group = None;
                }
                Vec::new()
            }
            Event::NewGroupCancelled => {
                self.new_group = None;
                Vec::new()
            }
            Event::NewGroupSubmitted { name } => {
                let then_move = self.new_group.take().flatten();
                if !self.online {
                    return Vec::new();
                }
                let Some(name) = self.group_name(&name) else {
                    return Vec::new();
                };
                let token = self.next_token();
                vec![Effect::CreateChatGroup {
                    token,
                    name,
                    then_move,
                }]
            }
            Event::GroupRenameStarted { group_id } => {
                if self.online && self.group(group_id).is_some() {
                    self.renaming_group = Some(group_id);
                    self.new_group = None;
                }
                Vec::new()
            }
            Event::GroupRenameCancelled => {
                self.renaming_group = None;
                Vec::new()
            }
            Event::GroupRenameSubmitted { group_id, name } => {
                self.renaming_group = None;
                if !self.online {
                    return Vec::new();
                }
                let Some(name) = self.group_name(&name) else {
                    return Vec::new();
                };
                let Some(group) = self.groups.iter_mut().find(|g| g.id == group_id) else {
                    return Vec::new();
                };
                if group.name == name {
                    return Vec::new();
                }
                let previous = group.clone();
                group.name.clone_from(&name);
                let token = self.next_token();
                self.rollbacks.insert(token, Rollback::Rename(previous));
                vec![Effect::RenameChatGroup {
                    token,
                    group_id,
                    name,
                }]
            }
            Event::GroupDeleteTapped { group_id } => {
                if !self.online {
                    return Vec::new();
                }
                let Some(group) = self.group(group_id).cloned() else {
                    return Vec::new();
                };
                let mut chats = Vec::new();
                for row in &mut self.rows {
                    if row.chat.group_id == Some(group_id) {
                        row.chat.group_id = None;
                        chats.push(row.chat.id);
                    }
                }
                self.groups.retain(|g| g.id != group_id);
                self.collapsed.remove(&group_id);
                if self.renaming_group == Some(group_id) {
                    self.renaming_group = None;
                }
                let token = self.next_token();
                self.rollbacks
                    .insert(token, Rollback::Delete { group, chats });
                vec![Effect::DeleteChatGroup { token, group_id }]
            }
            Event::GroupMoved {
                group_id,
                target_id,
            } => {
                if !self.online || group_id == target_id {
                    return Vec::new();
                }
                let from = self.groups.iter().position(|g| g.id == group_id);
                let to = self.groups.iter().position(|g| g.id == target_id);
                let (Some(from), Some(to)) = (from, to) else {
                    return Vec::new();
                };
                let previous = self.groups.clone();
                let group = self.groups.remove(from);
                self.groups.insert(to, group);
                // A drag is not a pin: pinned groups stay first, whatever was dropped where.
                self.groups.sort_by_key(|g| !g.pinned);
                for (n, group) in self.groups.iter_mut().enumerate() {
                    group.sort_order = i64::try_from(n).unwrap_or(i64::MAX);
                }
                let ids = self.groups.iter().map(|g| g.id).collect();
                let token = self.next_token();
                self.rollbacks.insert(token, Rollback::Reorder(previous));
                vec![Effect::ReorderChatGroups { token, ids }]
            }
            Event::GroupPinTapped { group_id } => {
                if !self.online {
                    return Vec::new();
                }
                let previous = self.groups.clone();
                let Some(group) = self.groups.iter_mut().find(|g| g.id == group_id) else {
                    return Vec::new();
                };
                group.pinned = !group.pinned;
                let pinned = group.pinned;
                sort_groups(&mut self.groups);
                let token = self.next_token();
                self.rollbacks.insert(token, Rollback::Reorder(previous));
                vec![Effect::PinChatGroup {
                    token,
                    group_id,
                    pinned,
                }]
            }
            Event::GroupPinned { token, group } => {
                self.rollbacks.remove(&token);
                self.error = None;
                if let Some(known) = self.groups.iter_mut().find(|g| g.id == group.id) {
                    *known = group;
                }
                sort_groups(&mut self.groups);
                Vec::new()
            }
            Event::ChatMoveTapped { chat_id, group_id } => self.move_tapped(chat_id, group_id),
            Event::GroupCreated { group, then_move } => {
                self.error = None;
                if self.group(group.id).is_none() {
                    self.groups.push(group.clone());
                    sort_groups(&mut self.groups);
                }
                match then_move {
                    Some(chat_id) => self.move_chat(chat_id, Some(group.id)),
                    None => Vec::new(),
                }
            }
            Event::GroupRenamed { token, group } => {
                self.rollbacks.remove(&token);
                self.error = None;
                if let Some(known) = self.groups.iter_mut().find(|g| g.id == group.id) {
                    *known = group;
                }
                Vec::new()
            }
            Event::GroupSettled { token } => {
                self.rollbacks.remove(&token);
                self.error = None;
                Vec::new()
            }
            Event::GroupsReordered { token, groups } => {
                self.rollbacks.remove(&token);
                self.error = None;
                self.groups = groups;
                sort_groups(&mut self.groups);
                Vec::new()
            }
            Event::ChatMoved { token, chat } => {
                self.rollbacks.remove(&token);
                self.error = None;
                let (running, attention, detail) = self.state_of(chat.id);
                self.upsert(ChatListItem {
                    chat,
                    running,
                    attention,
                    detail,
                });
                Vec::new()
            }
            Event::GroupFailed { token, message } => {
                let title = match self.rollbacks.remove(&token) {
                    Some(rollback) => {
                        let pins = matches!(rollback, Rollback::Pins(_));
                        self.rollback(rollback);
                        if pins {
                            "Could not reorder the pinned threads"
                        } else {
                            "Could not update the group"
                        }
                    }
                    None => "Could not update the group",
                };
                message
                    .map(|message| Effect::Toast(Toast::error(title, message)))
                    .into_iter()
                    .collect()
            }
            Event::TabSelected(tab) => {
                if tab == self.tab {
                    return Vec::new();
                }
                self.clear_picks();
                let was_archived = self.archived;
                self.tab = tab;
                self.archived = tab == ChatTab::Archived;
                if self.archived == was_archived {
                    // Between the chat list's tabs the same stream and groups serve: ask for the
                    // first page under the tab's state.
                    return self.reload_first_page(false);
                }
                self.rows.clear();
                self.next = None;
                self.reset_parked();
                self.loaded = false;
                self.error = None;
                self.renaming = None;
                self.state_counts = None;
                // The search filter is kept, and searches the view now showing.
                self.restart_filter();
                self.refresh(Duration::ZERO)
            }
            Event::SortChanged(sort) => {
                if sort == self.sort {
                    return Vec::new();
                }
                self.sort = sort;
                self.reload_first_page(false)
            }
            Event::TitleFilterChanged(title) => {
                if title == self.title_filter {
                    return Vec::new();
                }
                self.title_filter = title;
                self.reload_first_page(true)
            }
            Event::ProjectFilterChanged(project) => {
                if project == self.project {
                    return Vec::new();
                }
                self.project = project;
                // A project cannot be checked against held rows: only the daemon's page is right.
                self.rows.retain(|_| project.is_none());
                self.reload_first_page(true)
            }
            Event::GroupingChanged(grouping) => {
                self.grouping = grouping;
                Vec::new()
            }
            Event::StateCountsLoaded { token, counts } => {
                if token == self.state_count_token {
                    self.state_counts = Some(counts);
                }
                Vec::new()
            }
            event => self.handle_chat(event),
        }
    }

    fn handle_chat(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Opened => {
                // A drag does not outlive the list it was on.
                self.range = None;
                let was_open = self.opened;
                self.opened = true;
                if was_open && self.loaded && self.live {
                    Vec::new()
                } else {
                    self.refresh(Duration::ZERO)
                }
            }
            Event::Refresh => {
                self.opened = true;
                self.refresh(Duration::ZERO)
            }
            Event::ArchivedToggled => {
                self.clear_picks();
                self.archived = !self.archived;
                self.tab = if self.archived {
                    ChatTab::Archived
                } else {
                    ChatTab::Active
                };
                self.state_counts = None;
                self.rows.clear();
                self.next = None;
                self.reset_parked();
                self.loaded = false;
                self.error = None;
                self.renaming = None;
                // The search filter is kept, and searches the view now showing.
                self.restart_filter();
                self.refresh(Duration::ZERO)
            }
            Event::ActionTapped { chat_id, action } => self.run_action(chat_id, action),
            Event::ShortcutPressed { key, selected } => {
                // N steps the Needs-you panel; it is no row's action, so no thread has to be selected.
                if key.eq_ignore_ascii_case(&'n') && self.renaming.is_none() {
                    return self.needs_you_event(needs_you::Event::Step(StepDirection::Next));
                }
                let Some(chat_id) = selected else {
                    return Vec::new();
                };
                if self.renaming.is_some() {
                    return Vec::new();
                }
                let key = key.to_ascii_uppercase();
                let action = self.chat(chat_id).and_then(|row| {
                    self.row_actions(row)
                        .into_iter()
                        .find(|a| a.shortcut.starts_with(key))
                        .map(|a| a.id)
                });
                match action {
                    Some(action) => self.run_action(chat_id, action),
                    None => Vec::new(),
                }
            }
            Event::RenameStarted { chat_id } => {
                if self.online && self.chat(chat_id).is_some() {
                    self.renaming = Some(chat_id);
                }
                Vec::new()
            }
            Event::RenameCancelled => {
                self.renaming = None;
                Vec::new()
            }
            Event::ArchiveTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                if let Some(row) = self.chat(chat_id) {
                    let prior = Prior::of(&row.chat);
                    self.priors.insert(chat_id, prior);
                }
                vec![Effect::ArchiveChat { chat_id }]
            }
            // Not tied to a loaded row: the archived bar of an open chat unarchives it too.
            Event::UnarchiveTapped { chat_id } => {
                if !self.online {
                    return Vec::new();
                }
                vec![Effect::UnarchiveChat { chat_id }]
            }
            Event::SettleTapped { chat_id } => {
                let settled = self.chat(chat_id).map(|row| row.chat.settled_at.is_some());
                if self.archived || settled != Some(false) {
                    return Vec::new();
                }
                if self.queues(chat_id) {
                    return self.rest(&[chat_id], RestAction::Settle, false);
                }
                if let Some(row) = self.chat(chat_id) {
                    let prior = Prior::of(&row.chat);
                    self.priors.insert(chat_id, prior);
                }
                vec![Effect::SettleChat { chat_id }]
            }
            Event::ReactivateTapped { chat_id } => {
                let settled = self.chat(chat_id).map(|row| row.chat.settled_at.is_some());
                if self.archived || settled != Some(true) {
                    return Vec::new();
                }
                if self.queues(chat_id) {
                    return self.rest(&[chat_id], RestAction::Reactivate, false);
                }
                vec![Effect::UnsettleChat { chat_id }]
            }
            Event::AutoSettleTapped {
                chat_id,
                auto_settle,
            } => {
                if !self.online || self.archived || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                vec![Effect::SetAutoSettle {
                    chat_id,
                    auto_settle,
                }]
            }
            Event::ChatDropped { chat_id, target } => self.drop_chat(chat_id, target),
            Event::SettledToggled => self.toggle_parked(ParkedKind::Settled),
            Event::SnoozedToggled => self.toggle_parked(ParkedKind::Snoozed),
            Event::LoadMoreSettled => self.load_more_parked(ParkedKind::Settled),
            Event::LoadMoreSnoozed => self.load_more_parked(ParkedKind::Snoozed),
            Event::SettledLoaded {
                generation,
                more,
                page,
            } => {
                self.parked_loaded(ParkedKind::Settled, generation, more, page);
                Vec::new()
            }
            Event::SnoozedLoaded {
                generation,
                more,
                page,
            } => {
                self.parked_loaded(ParkedKind::Snoozed, generation, more, page);
                Vec::new()
            }
            Event::SettledLoadFailed {
                generation,
                more,
                failure,
            } => {
                self.parked_load_failed(ParkedKind::Settled, generation, more, &failure);
                Vec::new()
            }
            Event::SnoozedLoadFailed {
                generation,
                more,
                failure,
            } => {
                self.parked_load_failed(ParkedKind::Snoozed, generation, more, &failure);
                Vec::new()
            }
            Event::MarkUnreadTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                if self.open_chat == Some(chat_id) {
                    self.manual_unread = Some(chat_id);
                }
                vec![Effect::MarkChatUnread { chat_id }]
            }
            Event::MarkReadTapped { chat_id } => {
                if !self.online || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                if self.manual_unread == Some(chat_id) {
                    self.manual_unread = None;
                }
                vec![Effect::MarkChatRead { chat_id }]
            }
            Event::ForkTapped { chat_id } => match self.chat(chat_id) {
                Some(row)
                    if self.online
                        && self.fork_drivers.contains(&row.chat.driver)
                        && Self::has_begun(row) =>
                {
                    vec![Effect::ForkChat { chat_id }]
                }
                _ => Vec::new(),
            },
            Event::Archived { chat } => self.chat_moved(chat, UndoKind::Archive),
            Event::Unarchived { chat } => self.chat_moved(chat, UndoKind::Unarchive),
            Event::ChatSettled { chat } => self.chat_moved(chat, UndoKind::Settle),
            Event::ChatUnsettled { chat } => self.chat_moved(chat, UndoKind::Unsettle),
            Event::Forked { chat } => {
                self.error = None;
                self.upsert(ChatListItem {
                    chat,
                    running: false,
                    attention: ChatAttention::Idle,
                    detail: ChatRowDetail::default(),
                });
                Vec::new()
            }
            Event::LoadMore => match &self.next {
                Some(after) if self.online && !self.loading && !self.loading_more => {
                    self.loading_more = true;
                    vec![Effect::LoadChats {
                        after: Some(after.clone()),
                        generation: self.generation,
                        view: self.view_kind(),
                        filter: self.list_filter(),
                    }]
                }
                _ => Vec::new(),
            },
            Event::Loaded {
                generation,
                more,
                page,
            } => {
                if generation != self.generation || (more && !self.loading_more) {
                    return Vec::new();
                }
                self.told_page(&page.items);
                self.next = page.next;
                self.error = None;
                if more {
                    self.loading_more = false;
                    for item in page.items {
                        if self.rows.iter().all(|row| row.chat.id != item.chat.id) {
                            self.rows.push(item);
                        }
                    }
                } else {
                    self.loading = false;
                    self.loaded = true;
                    self.rows = page.items;
                }
                let deleted = &self.deleted;
                self.rows.retain(|row| !deleted.contains_key(&row.chat.id));
                self.sort();
                let mut effects = self.read_open_chat();
                // The rows are never the count (Settled loads apart, the tab and filters narrow
                // them): ask the daemon.
                if !more {
                    effects.push(self.count_effect());
                }
                effects
            }
            Event::Counted { token, total } => {
                if token == self.count_token {
                    self.total = Some(total);
                }
                Vec::new()
            }
            Event::LoadFailed {
                generation,
                more,
                failure,
            } => {
                if generation == self.generation {
                    if more {
                        self.loading_more = false;
                    } else {
                        self.loading = false;
                    }
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Subscribed { generation } => {
                if generation == self.sub_generation {
                    self.live = true;
                }
                Vec::new()
            }
            Event::SubscribeFailed {
                generation,
                failure,
            } => {
                if generation == self.sub_generation {
                    self.live = false;
                    self.error = failure.display();
                }
                Vec::new()
            }
            Event::Changed { generation, item } => {
                if generation != self.sub_generation {
                    return Vec::new();
                }
                // A new turn on a chat marked unread by hand ends the hold.
                if item.running && self.manual_unread == Some(item.chat.id) {
                    self.manual_unread = None;
                }
                let hidden = is_hidden(&item);
                if hidden && self.chat(item.chat.id).is_none() {
                    self.upsert(item);
                    return Vec::new();
                }
                let was_listed = self.rows.iter().any(|row| row.chat.id == item.chat.id);
                let belongs = !hidden
                    && item.chat.deleted_at.is_none()
                    && item.chat.archived_at.is_none()
                    && item.chat.settled_at.is_none()
                    && item.chat.snoozed_at.is_none();
                // The tabs' counts move when a thread changes state, arrives or goes: a thread
                // the list holds is compared with what it was, one it does not hold is new to it.
                let counts_move = self.state_counts.is_some()
                    && match self.chat(item.chat.id) {
                        Some(held) => {
                            (
                                row_state(held),
                                held.chat.settled_at.is_some(),
                                is_snoozed(&held.chat),
                                held.chat.deleted_at.is_some(),
                            ) != (
                                row_state(&item),
                                item.chat.settled_at.is_some(),
                                is_snoozed(&item.chat),
                                item.chat.deleted_at.is_some(),
                            )
                        }
                        None => true,
                    };
                self.upsert(item);
                // A turn settled on the chat being looked at: it is read already.
                let mut effects = self.read_open_chat();
                // A chat that came, went or moved between the lists may change the count, which
                // the rows cannot give.
                if self.archived || !was_listed || !belongs {
                    effects.push(self.count_effect());
                }
                if counts_move {
                    effects.push(self.state_count_effect());
                }
                effects
            }
            Event::StreamEnded { generation } => {
                if generation == self.sub_generation
                    && self.online
                    && (self.opened || self.watching)
                {
                    self.refresh(RESUBSCRIBE_DELAY)
                } else {
                    Vec::new()
                }
            }
            Event::RenameTapped { chat_id, title } => {
                self.renaming = None;
                let title = title.trim().to_owned();
                if !self.online || title.is_empty() || self.chat(chat_id).is_none() {
                    return Vec::new();
                }
                vec![Effect::RenameChat { chat_id, title }]
            }
            Event::RegenerateTitleTapped { chat_id } => {
                let Some(row) = self.chat(chat_id) else {
                    return Vec::new();
                };
                if !self.online
                    || !Self::has_finished_turn(row)
                    || !self.regenerating.insert(chat_id)
                {
                    return Vec::new();
                }
                vec![Effect::RegenerateTitle { chat_id }]
            }
            Event::TitleRegenerated { chat } => {
                self.regenerating.remove(&chat.id);
                self.update(Event::Updated { chat })
            }
            Event::TitleRegenerateFailed { chat_id, message } => {
                self.regenerating.remove(&chat_id);
                let toast = Toast::error(
                    "Could not regenerate the title",
                    message.unwrap_or_else(|| "The title stays as it was.".to_owned()),
                )
                .with_retry(
                    "Retry",
                    Intent::ChatRowAction {
                        chat_id: chat_id.to_string(),
                        action: RowAction::RegenerateTitle,
                    },
                    RetryTarget::Chat(chat_id),
                );
                vec![Effect::Toast(toast)]
            }
            Event::PinPlaced { chat_id, target_id } => self.place_pin(chat_id, target_id),
            Event::PinsReordered { token } => {
                self.rollbacks.remove(&token);
                self.error = None;
                Vec::new()
            }
            Event::Unpinned { chat } => {
                let mut effects = self.update(Event::Updated { chat: chat.clone() });
                effects.extend(self.offer_undo(&chat, UndoKind::Unpin));
                effects
            }
            Event::Repinned { chat } => {
                if self.undo.as_ref().is_some_and(|undo| undo.is_of(chat.id)) {
                    self.undo = None;
                }
                self.update(Event::Updated { chat })
            }
            Event::PinTapped { chat_id, pinned } => {
                let Some(row) = self.chat(chat_id) else {
                    return Vec::new();
                };
                if !self.online {
                    return Vec::new();
                }
                if !pinned && row.chat.pinned {
                    let prior = Prior::of(&row.chat);
                    self.priors.insert(chat_id, prior);
                }
                // Pinning a settled chat reactivates it: the daemon does both at once.
                vec![Effect::PinChat { chat_id, pinned }]
            }
            Event::DeleteTapped { chat_id } => {
                let Some(row) = self.chat(chat_id) else {
                    return Vec::new();
                };
                if !self.online {
                    return Vec::new();
                }
                if row.running {
                    return vec![Effect::Toast(Toast::error(
                        "Could not delete the chat",
                        "Stop the thread before deleting it",
                    ))];
                }
                // Gone at once; the row is kept for a failure, and the daemon's answer offers the
                // undo.
                if let Some(row) = self.take_row(chat_id) {
                    self.deleted.insert(chat_id, row);
                }
                self.drop_hit(chat_id);
                if self.reading == Some(chat_id) {
                    self.reading = None;
                }
                vec![Effect::DeleteChat { chat_id }]
            }
            Event::DeleteFailed { chat_id, message } => {
                if let Some(row) = self.deleted.remove(&chat_id) {
                    self.upsert(row);
                }
                message
                    .map(|message| {
                        Effect::Toast(Toast::error("Could not delete the chat", message))
                    })
                    .into_iter()
                    .chain(self.recount())
                    .collect()
            }
            Event::UndoTapped => {
                let waiting = self
                    .undo
                    .as_ref()
                    .is_some_and(|undo| undo.chats.iter().any(|chat| chat.queued.is_some()));
                let mut effects = if waiting {
                    self.undo_waiting()
                } else {
                    Vec::new()
                };
                match &mut self.undo {
                    Some(undo)
                        if self.online
                            && !undo.restoring
                            && undo.chats.iter().all(|chat| chat.queued.is_none()) =>
                    {
                        undo.restoring = true;
                        let kind = undo.kind;
                        if undo.bulk {
                            effects.extend(self.restore_effect());
                        } else if let Some(chat) = undo.chats.first().cloned() {
                            effects.push(self.undo_effect(chat.chat_id, kind, chat.prior));
                        }
                    }
                    _ => {}
                }
                effects
            }
            Event::UndoExpired { token } => {
                if self.undo.as_ref().is_some_and(|undo| undo.token == token) {
                    self.undo = None;
                }
                Vec::new()
            }
            Event::Updated { chat } => {
                self.error = None;
                let id = chat.id;
                let (running, attention, detail) = self.state_of(chat.id);
                self.upsert(ChatListItem {
                    chat,
                    running,
                    attention,
                    detail,
                });
                // The pin that undid the settle of a pinned, snoozed chat: snooze it again.
                let then = match self.then.get(&id) {
                    Some(Then::Snooze(_)) => self.then.remove(&id),
                    _ => None,
                };
                let mut effects: Vec<Effect> = then
                    .map(|then| self.then_effect(id, then))
                    .into_iter()
                    .collect();
                effects.extend(self.read_open_chat());
                effects
            }
            Event::Deleted { chat } => {
                self.error = None;
                self.remove(chat.id);
                self.deleted.entry(chat.id).or_insert_with(|| ChatListItem {
                    chat: chat.clone(),
                    running: false,
                    attention: ChatAttention::Idle,
                    detail: ChatRowDetail::default(),
                });
                let mut effects = self.offer_undo(&chat, UndoKind::Delete);
                effects.extend(self.recount());
                effects
            }
            Event::Restored { chat } => {
                self.error = None;
                self.deleted.remove(&chat.id);
                if self.undo.as_ref().is_some_and(|undo| undo.is_of(chat.id)) {
                    self.undo = None;
                }
                self.upsert(ChatListItem {
                    chat,
                    running: false,
                    attention: ChatAttention::Idle,
                    detail: ChatRowDetail::default(),
                });
                self.recount().into_iter().collect()
            }
            Event::ActionFailed { message } => {
                self.reading = None;
                // The answer does not say which chat: no second step runs on a guess.
                self.then.clear();
                self.quiet.clear();
                // A batch's undo answers on its own.
                if let Some(undo) = self.undo.as_mut().filter(|undo| !undo.bulk) {
                    undo.restoring = false;
                }
                message
                    .map(|message| {
                        Effect::Toast(Toast::error("Could not update the chat", message))
                    })
                    .into_iter()
                    .collect()
            }
            Event::SetUtcOffset(seconds) => {
                self.utc_offset_secs = seconds;
                self.zone = snooze::zone(&self.zone_name, seconds);
                Vec::new()
            }
            // Handled by `handle`.
            Event::SnoozeChosen { .. }
            | Event::WakeTapped { .. }
            | Event::SnoozeDialogOpened { .. }
            | Event::SnoozeDateChanged(_)
            | Event::SnoozeTimeChanged(_)
            | Event::SnoozeSaved
            | Event::SnoozeDialogClosed
            | Event::ChatSnoozed { .. }
            | Event::ChatWoken { .. }
            | Event::SetTimezone(_)
            | Event::TabSelected(_)
            | Event::PickTapped { .. }
            | Event::PickAll
            | Event::PicksCleared
            | Event::BulkTapped(_)
            | Event::BulkMoveTapped { .. }
            | Event::BulkDeleteConfirmed
            | Event::BulkDeleteCancelled
            | Event::GroupActionTapped { .. }
            | Event::GroupArchiveConfirmed
            | Event::GroupArchiveCancelled
            | Event::BulkDone { .. }
            | Event::BulkFailed { .. }
            | Event::BulkUndone { .. }
            | Event::Range(_)
            | Event::RestSent { .. }
            | Event::QueueSent { .. }
            | Event::QueueChanged(_)
            | Event::SortChanged(_)
            | Event::TitleFilterChanged(_)
            | Event::ProjectFilterChanged(_)
            | Event::GroupingChanged(_)
            | Event::StateCountsLoaded { .. }
            | Event::FilterChanged(_)
            | Event::FilterDebounceElapsed { .. }
            | Event::FilterAnswered { .. }
            | Event::FilterFailed { .. }
            | Event::HitsResolved { .. }
            | Event::GroupsLoaded { .. }
            | Event::GroupsLoadFailed
            | Event::GroupToggled { .. }
            | Event::ProjectToggled { .. }
            | Event::NewGroupStarted { .. }
            | Event::NewGroupCancelled
            | Event::NewGroupSubmitted { .. }
            | Event::GroupRenameStarted { .. }
            | Event::GroupRenameCancelled
            | Event::GroupRenameSubmitted { .. }
            | Event::GroupDeleteTapped { .. }
            | Event::GroupMoved { .. }
            | Event::ChatMoveTapped { .. }
            | Event::GroupCreated { .. }
            | Event::GroupRenamed { .. }
            | Event::GroupSettled { .. }
            | Event::GroupsReordered { .. }
            | Event::GroupPinTapped { .. }
            | Event::GroupPinned { .. }
            | Event::ChatMoved { .. }
            | Event::NeedsYou(_)
            | Event::GroupFailed { .. } => Vec::new(),
        }
    }

    fn section_of(&self, item: &ChatListItem, now_ms: i64) -> ChatSectionKind {
        if item.chat.pinned && !self.archived {
            return ChatSectionKind::Pinned;
        }
        let offset = i64::from(self.utc_offset_secs) * 1000;
        let day = |ms: i64| (ms + offset).div_euclid(DAY_MS);
        match day(now_ms) - day(item.chat.listed_at().0) {
            ..=0 => ChatSectionKind::Today,
            1..=7 => ChatSectionKind::Previous7Days,
            _ => ChatSectionKind::Older,
        }
    }

    /// Every chat in the list, by id and title, for naming the chips pasted into a composer.
    #[must_use]
    pub fn chat_refs(&self) -> Vec<ChatRefView> {
        self.rows
            .iter()
            .map(|item| ChatRefView {
                id: item.chat.id.to_string(),
                title: item.chat.title.clone(),
            })
            .collect()
    }

    /// The filter's matches and the note for why they are only titles, if they are. Online, the
    /// last answer (best first; the loaded row where there is one, else drawn from the hit); until
    /// there is one, offline, or after a failed search, the loaded titles that hold every word.
    fn filter_rows(
        &self,
        selected: Option<ChatId>,
        row_view: &dyn Fn(&ChatListItem) -> ChatRowView,
    ) -> (Vec<ChatRowView>, Option<String>) {
        let now = self.clock.now_ms();
        let from_answer = self.online && !self.filter_failed;
        if let (true, Some((_, hits))) = (from_answer, &self.filter_answer) {
            let rows = hits
                .iter()
                .filter_map(|hit| {
                    let id: ChatId = hit.id.parse().ok()?;
                    let snippet = Some(hit.snippet.clone()).filter(|s| !s.trim().is_empty());
                    let hit_state = if hit.archived {
                        ChatRowState::Archived
                    } else {
                        ChatRowState::Idle
                    };
                    let mut row = match self.chat(id) {
                        Some(item) => row_view(item),
                        None => ChatRowView {
                            id: hit.id.clone(),
                            title: if hit.title.trim().is_empty() {
                                "New thread".to_owned()
                            } else {
                                hit.title.clone()
                            },
                            pinned: false,
                            running: false,
                            // Not loaded: its time is not known, so none is drawn.
                            updated_at_ms: 0,
                            last_activity: String::new(),
                            state: hit_state,
                            tone: Tone::Neutral,
                            status: hit_state.label().to_owned(),
                            lead: String::new(),
                            line: String::new(),
                            project: None,
                            branch: None,
                            driver: String::new(),
                            model: None,
                            pull_request: None,
                            details: RowDetailsView::default(),
                            inline_action: None,
                            unread: false,
                            from_automation: false,
                            automation_id: None,
                            automation_name: None,
                            imported_driver: None,
                            imported_label: None,
                            plan_id: None,
                            plan_title: None,
                            snippet: None,
                            settled: self.resolved.get(&id).is_some_and(is_settled),
                            snoozed: self.resolved.get(&id).is_some_and(is_snoozed),
                            caption: self
                                .resolved
                                .get(&id)
                                .and_then(|chat| row_caption(chat, now, &self.zone)),
                            sync_label: None,
                            selected: selected == Some(id),
                            picked: self.is_picked(id),
                            quick_action: None,
                            in_range: false,
                            actions: Vec::new(),
                            copy_actions: chat_ref::copy_actions(&id, None),
                            can_rename: false,
                            can_pin: false,
                            can_delete: false,
                            delete_disabled_reason: None,
                        },
                    };
                    row.snippet = snippet;
                    Some(row)
                })
                .collect();
            return (rows, None);
        }
        let words: Vec<String> = self
            .filter_query()
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let rows = self
            .rows
            .iter()
            .filter(|item| {
                let title = item.chat.title.to_lowercase();
                words.iter().all(|word| title.contains(word))
            })
            .map(row_view)
            .collect();
        let note = if !self.online {
            Some("Offline: showing loaded threads whose title matches".to_owned())
        } else if self.filter_failed {
            Some("Search failed: showing loaded threads whose title matches".to_owned())
        } else {
            None
        };
        (rows, note)
    }

    /// The sidebar as a UI draws it; `selected` is the conversation open beside it.
    #[must_use]
    pub fn view(&self, selected: Option<ChatId>) -> ChatListView {
        let now = self.clock.now_ms();
        let presets = snooze::presets(now, &self.zone);
        let row_view = |item: &ChatListItem| -> ChatRowView {
            ChatRowView {
                imported_label: item.chat.imported.as_ref().map(|imported| {
                    let name = self
                        .agent_names
                        .get(&imported.driver)
                        .unwrap_or(&imported.driver);
                    format!("Imported from {name}")
                }),
                sync_label: self.sync_label(item.chat.id),
                selected: selected == Some(item.chat.id),
                picked: self.is_picked(item.chat.id),
                quick_action: self.quick_action(&item.chat),
                actions: self.row_actions_with(item, &presets),
                copy_actions: chat_ref::copy_actions(
                    &item.chat.id,
                    item.chat.first_pull_request_url(),
                ),
                can_rename: self.online,
                can_pin: self.online,
                can_delete: self.online && !item.running,
                delete_disabled_reason: if !self.online {
                    Some(OFFLINE_REASON.to_owned())
                } else if item.running {
                    Some("Stop the thread before deleting it".to_owned())
                } else {
                    None
                },
                ..read_only_row(item, now, &self.zone)
            }
        };
        let mut sections: Vec<ChatSectionView> = Vec::new();
        let in_group = |item: &ChatListItem| {
            !self.archived
                && !item.chat.pinned
                && item
                    .chat
                    .group_id
                    .is_some_and(|id| self.group(id).is_some())
        };
        let by_status = !self.archived && self.grouping == ChatGrouping::Status;
        let by_project = !self.archived && self.grouping == ChatGrouping::Project;
        // Status and Project lay the rows out themselves: no user groups, no Active buckets.
        let flat = by_status || by_project;
        // Pinned first, then each group in order (empty ones too: a chat can be dropped in), then
        // Active (the header, and the ungrouped chats by age after it), then Settled. A row naming
        // an unknown group is ungrouped until the groups are refetched. The archived view is one
        // plain list by age. Grouped by status there is no Pinned or group section: one section
        // per state that has threads (a pinned thread leads its own), then Settled.
        // The Pinned section follows the pin order whatever the sort.
        let mut pinned_items: Vec<&ChatListItem> = self
            .rows
            .iter()
            .filter(|item| item.chat.pinned && !self.archived && !by_status)
            .collect();
        pinned_items.sort_by_key(|item| item.chat.pin_order.unwrap_or(i64::MAX));
        let pinned: Vec<ChatRowView> = pinned_items.into_iter().map(&row_view).collect();
        if by_status {
            for (state, kind) in [
                (ChatRowState::NeedsYou, ChatSectionKind::NeedsYou),
                (ChatRowState::Working, ChatSectionKind::Working),
                (ChatRowState::ToReview, ChatSectionKind::ToReview),
                (ChatRowState::Idle, ChatSectionKind::Idle),
            ] {
                let rows: Vec<ChatRowView> = self
                    .rows
                    .iter()
                    .filter(|item| row_state(item) == state)
                    .map(&row_view)
                    .collect();
                if !rows.is_empty() {
                    sections.push(ChatSectionView::new(kind, kind.title().to_owned(), rows));
                }
            }
        }
        if !pinned.is_empty() {
            let kind = ChatSectionKind::Pinned;
            sections.push(ChatSectionView::new(kind, kind.title().to_owned(), pinned));
        }
        if by_project {
            sections.extend(self.project_sections(&row_view));
        }
        if !self.archived && !flat {
            for group in &self.groups {
                let mut section = ChatSectionView::new(
                    ChatSectionKind::Group,
                    group.name.clone(),
                    self.rows
                        .iter()
                        .filter(|item| !item.chat.pinned && item.chat.group_id == Some(group.id))
                        .map(&row_view)
                        .collect(),
                );
                section.group_id = Some(group.id.to_string());
                section.pinned = group.pinned;
                section.actions = Some(self.group_actions());
                section.collapsed = self.collapsed.contains(&group.id);
                sections.push(section);
            }
            let kind = ChatSectionKind::Active;
            sections.push(ChatSectionView::new(
                kind,
                kind.title().to_owned(),
                Vec::new(),
            ));
        }
        for item in self
            .rows
            .iter()
            .filter(|item| !flat && !(item.chat.pinned && !self.archived) && !in_group(item))
        {
            // The age buckets say when a thread was active: only the activity sort keeps them.
            let kind = if self.sort == ChatSort::Updated {
                self.section_of(item, now)
            } else if self.archived {
                ChatSectionKind::Archived
            } else {
                ChatSectionKind::Active
            };
            let row = row_view(item);
            match sections.last_mut() {
                Some(section) if section.kind == kind => section.rows.push(row),
                _ => sections.push(ChatSectionView::new(
                    kind,
                    kind.title().to_owned(),
                    vec![row],
                )),
            }
        }
        if self.settled_shown() {
            let rows = self.settled.rows.iter().map(&row_view).collect();
            sections.push(
                self.settled
                    .section(ChatSectionKind::Settled, rows, self.online),
            );
            let rows = self.snoozed.rows.iter().map(&row_view).collect();
            let mut section = self
                .snoozed
                .section(ChatSectionKind::Snoozed, rows, self.online);
            // The daemon's count is over every state: only the Active tab lists them all.
            section.total = self
                .state_counts
                .filter(|_| self.tab == ChatTab::Active)
                .map(|counts| {
                    let here = i64::from(counts.snoozed) + self.snoozed_ahead();
                    u32::try_from(here.max(0)).unwrap_or(u32::MAX)
                });
            sections.push(section);
        }
        let filtering = self.filtering();
        let mut filter_note = None;
        if filtering {
            let (rows, note) = self.filter_rows(selected, &row_view);
            filter_note = note;
            sections = if rows.is_empty() {
                Vec::new()
            } else {
                vec![ChatSectionView::new(
                    ChatSectionKind::Matches,
                    ChatSectionKind::Matches.title().to_owned(),
                    rows,
                )]
            };
        }
        let undo = self.undo.as_ref().map(|undo| {
            let elapsed = now.saturating_sub(undo.started_ms).max(0);
            let left = (i64::try_from(UNDO_WINDOW.as_millis()).unwrap_or(0) - elapsed).max(0);
            let verb = match undo.kind {
                UndoKind::Delete => "Deleted",
                UndoKind::Archive => "Archived",
                UndoKind::Unarchive => "Unarchived",
                UndoKind::Settle => "Settled",
                UndoKind::Unsettle => "Reactivated",
                UndoKind::Snooze => "Snoozed",
                UndoKind::Wake => "Woke",
                UndoKind::Unpin => "Unpinned",
            };
            let first = undo.chats.first();
            UndoView {
                chat_id: first
                    .map(|chat| chat.chat_id.to_string())
                    .unwrap_or_default(),
                message: match &undo.chats[..] {
                    [chat] => format!("{verb} “{}”", chat.title),
                    chats => format!("{verb} {}", bulk::threads(chats.len())),
                },
                seconds: u32::try_from((left + 999) / 1000).unwrap_or(0),
                restoring: undo.restoring,
            }
        });
        let mut view = ChatListView {
            row_count: u32::try_from(self.rows.len()).unwrap_or(u32::MAX),
            running_count: u32::try_from(self.rows.iter().filter(|r| r.running).count())
                .unwrap_or(u32::MAX),
            sections,
            loading: self.loading,
            has_more: self.next.is_some() && !filtering,
            can_load_more: self.next.is_some()
                && !filtering
                && self.online
                && !self.loading
                && !self.loading_more,
            loading_more: self.loading_more && !filtering,
            can_write: self.online,
            can_rest: !self.archived,
            write_disabled_reason: (!self.online).then(|| OFFLINE_NOTE.to_owned()),
            undo,
            selected_id: selected.map(|id| id.to_string()),
            stale: !self.online,
            empty_message: (self.rows.is_empty() && !self.loading || filtering).then(|| {
                if filtering {
                    if self.filter_searching {
                        "Searching…".to_owned()
                    } else {
                        format!("No threads match “{}”", self.filter_query())
                    }
                } else if self.loaded && self.archived {
                    "No archived threads.".to_owned()
                } else if self.loaded && !self.title_filter.trim().is_empty() {
                    format!("No threads match “{}”", self.title_filter.trim())
                } else if self.loaded {
                    match self.tab {
                        ChatTab::NeedsYou => "No threads need you.".to_owned(),
                        ChatTab::Working => "No threads are working.".to_owned(),
                        ChatTab::ToReview => "No threads to review.".to_owned(),
                        ChatTab::Idle => "No idle threads.".to_owned(),
                        ChatTab::Active | ChatTab::Archived => {
                            "No threads yet. Start one with New thread.".to_owned()
                        }
                    }
                } else if self.online {
                    "Loading threads…".to_owned()
                } else {
                    "Connect to the daemon to see your threads.".to_owned()
                }
            }),
            banner: self.error.clone(),
            group_confirm: self.group_confirm_view(),
            banner_tone: Tone::Danger,
            archived: self.archived,
            filter: self.filter.clone(),
            can_filter: true,
            filter_searching: self.filter_searching,
            filter_note,
            renaming_id: self.renaming.map(|id| id.to_string()),
            renaming_group_id: self.renaming_group.map(|id| id.to_string()),
            new_group: self.new_group.map(|chat_id| NewGroupView {
                chat_id: chat_id.map(|id| id.to_string()),
            }),
            tabs: self.tab_views(),
            tab: self.tab,
            sort: self.sort,
            sort_options: SORTS
                .iter()
                .map(|&(sort, label)| ChatSortOptionView {
                    sort,
                    label: label.to_owned(),
                    selected: sort == self.sort,
                })
                .collect(),
            sort_active: self.sort != ChatSort::default(),
            title_filter: self.title_filter.clone(),
            project_filter: self.project.map(|id| id.to_string()),
            project_filter_name: self
                .project
                .and_then(|id| self.projects.names.get(&id).cloned()),
            project_choices: self.projects.choices.clone(),
            grouping: self.grouping,
            grouping_options: ChatGrouping::ALL
                .iter()
                .map(|&grouping| ChatGroupingOptionView {
                    grouping,
                    label: grouping.label().to_owned(),
                    selected: grouping == self.grouping,
                })
                .collect(),
            grouping_active: self.grouping != ChatGrouping::default(),
            row_details: RowDetails::default().options(),
            row_details_active: false,
            needs_you: self.needs_you_view(),
            bulk: None,
            snooze: self
                .snooze_dialog
                .as_ref()
                .map(|dialog| dialog.view(now, &self.zone)),
            range: None,
        };
        view.bulk = self.bulk_view(&view);
        self.draw_range(&mut view);
        view
    }

    /// The catalog changed: pins order the Project grouping, and archived projects leave it and
    /// the project filter's choices.
    pub(crate) fn set_catalog(&mut self, catalog: &Catalog) {
        let every = catalog.all_projects();
        let marked = |mark: fn(&Project) -> bool| -> HashSet<ProjectId> {
            every
                .iter()
                .filter(|p| mark(&p.project))
                .map(|p| p.project.id)
                .collect()
        };
        self.projects = KnownProjects {
            pinned: marked(|p| p.pinned_at.is_some()),
            archived: marked(|p| p.archived_at.is_some()),
            names: every
                .iter()
                .map(|p| (p.project.id, p.project.name.clone()))
                .collect(),
            choices: project_choices(catalog, &[]),
        };
    }

    /// The Project grouping's sections: one per project, the pinned ones first, by name (then id,
    /// so two projects with one name stay two sections), then No project, then the threads of
    /// archived projects together, which have no section of their own. The loaded unpinned
    /// threads, in the sort's order.
    fn project_sections(
        &self,
        row_view: &dyn Fn(&ChatListItem) -> ChatRowView,
    ) -> Vec<ChatSectionView> {
        let mut projects: Vec<(ProjectId, String, Vec<ChatRowView>)> = Vec::new();
        let mut loose: Vec<ChatRowView> = Vec::new();
        let mut archived: Vec<ChatRowView> = Vec::new();
        for item in self.rows.iter().filter(|item| !item.chat.pinned) {
            let place = item.detail.place.as_ref();
            match place.and_then(|p| p.project_id.map(|id| (id, p))) {
                Some((id, _)) if self.projects.archived.contains(&id) => {
                    archived.push(row_view(item));
                }
                Some((id, place)) => {
                    let row = row_view(item);
                    match projects.iter_mut().find(|(known, _, _)| *known == id) {
                        Some((_, _, rows)) => rows.push(row),
                        None => projects.push((
                            id,
                            place.project.clone().unwrap_or_default(),
                            vec![row],
                        )),
                    }
                }
                None => loose.push(row_view(item)),
            }
        }
        let unpinned = |id: &ProjectId| !self.projects.pinned.contains(id);
        projects.sort_by(|a, b| {
            unpinned(&a.0)
                .cmp(&unpinned(&b.0))
                .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
                .then_with(|| a.0.to_string().cmp(&b.0.to_string()))
        });
        let mut sections: Vec<ChatSectionView> = projects
            .into_iter()
            .map(|(id, name, rows)| {
                let mut section = ChatSectionView::new(ChatSectionKind::Project, name, rows);
                section.project_id = Some(id.to_string());
                section.collapsed = self.collapsed_projects.contains(&id);
                section.pinned = self.projects.pinned.contains(&id);
                section
            })
            .collect();
        if !loose.is_empty() {
            let kind = ChatSectionKind::NoProject;
            sections.push(ChatSectionView::new(kind, kind.title().to_owned(), loose));
        }
        if !archived.is_empty() {
            sections.push(ChatSectionView::new(
                ChatSectionKind::NoProject,
                ARCHIVED_PROJECTS_TITLE.to_owned(),
                archived,
            ));
        }
        sections
    }

    /// Start under `grouping` with these project sections collapsed (the device's saved choice).
    pub fn restore_view_prefs(&mut self, grouping: Option<ChatGrouping>, collapsed: &[String]) {
        if let Some(grouping) = grouping {
            self.grouping = grouping;
        }
        self.collapsed_projects = collapsed.iter().filter_map(|id| id.parse().ok()).collect();
    }

    /// The grouping and collapsed projects to remember, the ids in order.
    #[must_use]
    pub fn view_prefs(&self) -> (ChatGrouping, Vec<String>) {
        let mut collapsed: Vec<String> = self
            .collapsed_projects
            .iter()
            .map(ToString::to_string)
            .collect();
        collapsed.sort();
        (self.grouping, collapsed)
    }

    /// The Needs-you panel, when anything waits on the user.
    fn needs_you_view(&self) -> Option<NeedsYouView> {
        if self.archived {
            return None;
        }
        self.needs_you.view(
            &self.needs_you_candidates(),
            &self.agent_names,
            self.clock.now_ms(),
            self.online,
        )
    }

    /// The status tabs with the daemon's counts (none until it has given them for the filters).
    fn tab_views(&self) -> Vec<UnderlineTabView> {
        ChatTab::ALL
            .iter()
            .map(|&tab| {
                let count = self.state_counts.map(|counts| match tab {
                    ChatTab::Active => counts.active,
                    ChatTab::NeedsYou => counts.needs_you,
                    ChatTab::Working => counts.working,
                    ChatTab::ToReview => counts.to_review,
                    ChatTab::Idle => counts.idle,
                    ChatTab::Archived => counts.archived,
                });
                UnderlineTabView::new(tab.label(), count, tab == self.tab)
            })
            .collect()
    }
}

#[cfg(test)]
mod needs_you_tests;

#[cfg(test)]
pub(crate) mod tests {
    use ot_client::domain::{ChatAccess, ChatActivity, ChatPlace};

    use super::*;

    pub(crate) const NOW: i64 = 1_800_000_000_000;
    const HOUR: i64 = 3_600_000;

    pub(crate) fn chat(title: &str, updated: i64, pinned: bool) -> Chat {
        Chat {
            id: ChatId::new_v7(),
            title: title.to_owned(),
            title_set_by_user: false,
            pin_order: None,
            pinned,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            resume_session_id: None,
            automation_id: None,
            deleted_at: None,
            archived_at: None,
            settled_at: None,
            settled_by: None,
            snoozed_at: None,
            snoozed_until: None,
            woke_at: None,
            resume_at: None,
            auto_settle: true,
            browser: false,
            browser_profile_id: None,
            devices: false,
            unread: false,
            forked_from_chat_id: None,
            parent_chat_id: None,
            command_run_id: None,
            native_subagent: false,
            imported: None,
            plan_id: None,
            pull_requests: Vec::new(),
            pending_repository_ids: Vec::new(),
            thread_folder: None,
            group_id: None,
            created_at: UnixMillis(updated),
            updated_at: UnixMillis(updated),
        }
    }

    pub(crate) fn item(title: &str, updated: i64, pinned: bool, running: bool) -> ChatListItem {
        ChatListItem {
            detail: Default::default(),
            chat: chat(title, updated, pinned),
            running,
            attention: if running {
                ChatAttention::Working
            } else {
                ChatAttention::Idle
            },
        }
    }

    pub(crate) fn screen() -> ChatListScreen {
        let mut screen = ChatListScreen::new(Clock::fixed(NOW));
        screen.set_online(true);
        screen
    }

    pub(crate) fn load(
        screen: &mut ChatListScreen,
        items: Vec<ChatListItem>,
        next: Option<Cursor>,
    ) {
        let effects = screen.update(Event::Opened);
        assert_eq!(effects.len(), 4);
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: Page { items, next },
        });
    }

    /// The sections that hold the chats: without the Active header and an empty Settled section.
    fn bare(view: &ChatListView) -> Vec<&ChatSectionView> {
        view.sections
            .iter()
            .filter(|s| {
                s.kind != ChatSectionKind::Active
                    && !(matches!(s.kind, ChatSectionKind::Settled | ChatSectionKind::Snoozed)
                        && s.rows.is_empty())
            })
            .collect()
    }

    fn titles(view: &ChatListView) -> Vec<(String, Vec<String>)> {
        bare(view)
            .into_iter()
            .map(|s| {
                (
                    s.title.clone(),
                    s.rows.iter().map(|r| r.title.clone()).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn deleting_a_chat_removes_its_row_at_once_and_no_stale_answer_brings_it_back() {
        let mut screen = screen();
        let doomed = item("doomed", NOW - 1000, false, false);
        let id = doomed.chat.id;
        load(
            &mut screen,
            vec![doomed.clone(), item("kept", NOW - 2000, false, false)],
            None,
        );
        let effects = screen.update(Event::DeleteTapped { chat_id: id });
        assert_eq!(effects, [Effect::DeleteChat { chat_id: id }]);
        assert!(screen.chat(id).is_none(), "gone before the daemon answers");
        // A live event or a list that predates the delete does not bring it back.
        let sub = screen.sub_generation;
        screen.update(Event::Changed {
            generation: sub,
            item: doomed.clone(),
        });
        assert!(screen.chat(id).is_none());
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: Page {
                items: vec![doomed.clone()],
                next: None,
            },
        });
        assert!(screen.chat(id).is_none());
        // The answer offers the undo; undoing puts the row back.
        let mut deleted = doomed.chat.clone();
        deleted.deleted_at = Some(UnixMillis(NOW));
        let effects = screen.update(Event::Deleted { chat: deleted });
        assert!(matches!(
            effects[..],
            [Effect::ExpireUndo { .. }, Effect::CountChats { .. }]
        ));
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::RestoreChat { chat_id: id }]
        );
        screen.update(Event::Restored { chat: doomed.chat });
        assert!(screen.chat(id).is_some());
        assert!(screen.undo.is_none());
    }

    #[test]
    fn a_failed_delete_puts_the_row_back_with_an_error() {
        let mut screen = screen();
        let doomed = item("doomed", NOW - 1000, false, false);
        let id = doomed.chat.id;
        load(&mut screen, vec![doomed], None);
        screen.update(Event::DeleteTapped { chat_id: id });
        assert!(screen.chat(id).is_none());
        let effects = screen.update(Event::DeleteFailed {
            chat_id: id,
            message: Some("nope".to_owned()),
        });
        assert!(screen.chat(id).is_some());
        assert!(
            matches!(effects[..], [Effect::Toast(_), Effect::CountChats { .. }]),
            "{effects:?}"
        );
        assert!(screen.undo.is_none());
    }

    #[test]
    fn deleting_or_archiving_and_undoing_on_a_partial_list_recounts_each_step() {
        fn counts(effects: &[Effect]) -> usize {
            effects
                .iter()
                .filter(|effect| matches!(effect, Effect::CountChats { .. }))
                .count()
        }
        let mut screen = screen();
        let doomed = item("doomed", NOW - HOUR, false, false);
        let id = doomed.chat.id;
        let cursor = Cursor::for_chat(false, doomed.chat.updated_at, doomed.chat.id);
        load(&mut screen, vec![doomed.clone()], Some(cursor));
        let token = screen.count_token;
        screen.update(Event::Counted { token, total: 64 });
        assert_eq!(screen.count(), Some(64));

        screen.update(Event::DeleteTapped { chat_id: id });
        let mut deleted = doomed.chat.clone();
        deleted.deleted_at = Some(UnixMillis(NOW));
        assert_eq!(counts(&screen.update(Event::Deleted { chat: deleted })), 1);
        let token = screen.count_token;
        screen.update(Event::Counted { token, total: 63 });
        screen.update(Event::UndoTapped);
        // The live change for the restored chat finds it listed already, so this is the recount.
        assert_eq!(
            counts(&screen.update(Event::Restored {
                chat: doomed.chat.clone()
            })),
            1
        );
        let token = screen.count_token;
        screen.update(Event::Counted { token, total: 64 });
        assert_eq!(screen.count(), Some(64));

        let mut archived = doomed.chat.clone();
        archived.archived_at = Some(UnixMillis(NOW));
        assert_eq!(
            counts(&screen.update(Event::Archived { chat: archived })),
            1
        );
        screen.update(Event::UndoTapped);
        assert_eq!(
            counts(&screen.update(Event::Unarchived {
                chat: doomed.chat.clone()
            })),
            1
        );

        screen.update(Event::DeleteTapped { chat_id: id });
        let effects = screen.update(Event::DeleteFailed {
            chat_id: id,
            message: None,
        });
        assert_eq!(counts(&effects), 1);
    }

    #[test]
    fn a_row_with_a_stored_pr_offers_its_link_without_being_opened() {
        let mut screen = screen();
        let mut with_pr = item("Shipped", NOW - HOUR, false, false);
        with_pr.chat.pull_requests = vec![ot_client::domain::ChatPullRequest {
            repository_id: ot_client::domain::RepositoryId::new_v7(),
            url: "https://github.com/o/r/pull/7".to_owned(),
            number: Some(7),
            merged_at: None,
        }];
        let without = item("Talked", NOW - 2 * HOUR, false, false);
        load(&mut screen, vec![with_pr, without], None);
        let view = screen.view(None);
        let labels = |title: &str| -> Vec<String> {
            view.sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|row| row.title == title)
                .map(|row| row.copy_actions.iter().map(|a| a.label.clone()).collect())
                .unwrap_or_default()
        };
        assert_eq!(labels("Shipped"), ["Copy PR Link", "Copy Link", "Copy ID"]);
        assert_eq!(labels("Talked"), ["Copy Link", "Copy ID"]);
    }

    #[test]
    fn a_snapshot_restores_the_rows_offline_and_the_first_load_replaces_them() {
        let mut first = screen();
        let pinned = item("Pinned", NOW - HOUR, true, true);
        let rows: Vec<ChatListItem> = std::iter::once(pinned.clone())
            .chain((0..CACHED_ROWS).map(|n| {
                item(
                    &format!("chat {n}"),
                    NOW - 2 * HOUR - i64::try_from(n).unwrap_or(0),
                    false,
                    false,
                )
            }))
            .collect();
        load(&mut first, rows.clone(), None);
        let snapshot = first.snapshot();
        assert_eq!(snapshot.rows, rows[..CACHED_ROWS]);

        let mut restored = ChatListScreen::new(Clock::fixed(NOW));
        restored.restore(snapshot);
        let view = restored.view(None);
        assert!(view.stale && !view.can_write && view.empty_message.is_none());
        assert_eq!(view.row_count, u32::try_from(CACHED_ROWS).unwrap_or(0));
        assert_eq!(
            view.running_count, 0,
            "a cached chat is not known to be running"
        );
        assert_eq!(bare(&view)[0].rows[0].title, "Pinned");

        restored.set_online(true);
        load(&mut restored, vec![pinned], None);
        assert_eq!(restored.view(None).row_count, 1);
    }

    #[test]
    fn rows_group_by_age_relative_to_the_clock() {
        let mut screen = screen();
        let items = vec![
            item("pinned old", NOW - 40 * 24 * HOUR, true, false),
            item("just now", NOW - HOUR, false, true),
            item("yesterday", NOW - 20 * HOUR, false, false),
            item("last week", NOW - 7 * 24 * HOUR, false, false),
            item("ancient", NOW - 9 * 24 * HOUR, false, false),
        ];
        load(&mut screen, items, None);
        let view = screen.view(None);
        assert_eq!(
            titles(&view),
            [
                ("Pinned".to_owned(), vec!["pinned old".to_owned()]),
                ("Today".to_owned(), vec!["just now".to_owned()]),
                (
                    "Previous 7 days".to_owned(),
                    vec!["yesterday".to_owned(), "last week".to_owned()]
                ),
                ("Older".to_owned(), vec!["ancient".to_owned()]),
            ]
        );
        assert_eq!(view.running_count, 1);
        assert!(bare(&view)[1].rows[0].running);
        assert!(!bare(&view)[1].rows[0].can_delete);
        assert!(view.empty_message.is_none());
    }

    #[test]
    fn the_demo_chats_keep_a_today_section_around_midnight() {
        const MIN: i64 = 60_000;
        let midnight_utc = NOW - NOW.rem_euclid(DAY_MS);
        // 00:03 UTC, and 23:57 at UTC-8 (07:57 UTC the next day).
        for (now, offset) in [
            (midnight_utc + 3 * MIN, 0),
            (midnight_utc + DAY_MS + 7 * HOUR + 57 * MIN, -8 * 3600),
        ] {
            let mut screen = screen();
            screen.clock = Clock::fixed(now);
            screen.update(Event::SetUtcOffset(offset));
            load(
                &mut screen,
                crate::memory::MemoryDaemon::demo_chat_items_at(now),
                None,
            );
            let kinds: Vec<_> = screen.view(None).sections.iter().map(|s| s.kind).collect();
            assert_eq!(
                kinds,
                [
                    ChatSectionKind::Pinned,
                    ChatSectionKind::Active,
                    ChatSectionKind::Today,
                    ChatSectionKind::Previous7Days,
                    ChatSectionKind::Older,
                    ChatSectionKind::Settled,
                    ChatSectionKind::Snoozed
                ],
                "at {now} with offset {offset}"
            );
        }
    }

    #[test]
    fn today_follows_the_local_time_zone() {
        let mut screen = screen();
        // 20:00 UTC on some day is already tomorrow at UTC+5.
        let midnight_utc = NOW - NOW.rem_euclid(DAY_MS);
        let last_night = midnight_utc - 4 * HOUR;
        let clock_now = midnight_utc + HOUR;
        screen.clock = Clock::fixed(clock_now);
        load(
            &mut screen,
            vec![item("late", last_night, false, false)],
            None,
        );
        assert_eq!(
            bare(&screen.view(None))[0].kind,
            ChatSectionKind::Previous7Days
        );
        screen.update(Event::SetUtcOffset(-5 * 3600));
        assert_eq!(bare(&screen.view(None))[0].kind, ChatSectionKind::Today);
    }

    #[test]
    fn the_stream_upserts_re_sorts_and_removes_and_resubscribes_after_it_ends() {
        let mut screen = screen();
        let a = item("a", NOW - 3 * HOUR, false, false);
        let b = item("b", NOW - 2 * HOUR, false, false);
        let a_id = a.chat.id;
        load(&mut screen, vec![b, a.clone()], None);
        let sub = screen.sub_generation;
        screen.update(Event::Subscribed { generation: sub });
        assert!(screen.live);
        assert_eq!(screen.update(Event::Opened), [], "live: nothing to do");

        // `a` starts running and moves to the top; a new chat appears.
        let mut moved = a;
        moved.chat.updated_at = UnixMillis(NOW - HOUR);
        moved.running = true;
        screen.update(Event::Changed {
            generation: sub,
            item: moved,
        });
        let fresh = item("c", NOW - 30 * 60_000, false, false);
        screen.update(Event::Changed {
            generation: sub,
            item: fresh,
        });
        let view = screen.view(Some(a_id));
        assert_eq!(titles(&view)[0].1, ["c", "a", "b"]);
        assert!(bare(&view)[0].rows[1].running && bare(&view)[0].rows[1].selected);

        // Stale generations are ignored; a deletion removes the row.
        screen.update(Event::Changed {
            generation: sub + 7,
            item: item("ghost", NOW, false, false),
        });
        let mut gone = screen.rows[0].clone();
        gone.chat.deleted_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: gone,
        });
        assert_eq!(screen.view(None).row_count, 2);

        // The stream ends: list again and resubscribe, after a pause.
        let effects = screen.update(Event::StreamEnded { generation: sub });
        assert_eq!(
            effects,
            [
                Effect::SubscribeChatList {
                    generation: sub + 1,
                    delay: RESUBSCRIBE_DELAY,
                    view: ListKind::Active
                },
                Effect::LoadChats {
                    after: None,
                    generation: screen.generation,
                    view: ListKind::Active,
                    filter: ChatListFilter::default(),
                },
                Effect::CountChatStates {
                    token: screen.state_count_token,
                    title: None,
                    project_id: None,
                },
                Effect::LoadChatGroups
            ]
        );
        assert_eq!(screen.update(Event::StreamEnded { generation: sub }), []);
    }

    #[test]
    fn load_more_follows_the_keyset_cursor_and_an_unloaded_chat_waits_for_its_page() {
        let mut screen = screen();
        let first = item("first", NOW - HOUR, false, false);
        let cursor = Cursor::for_chat(false, first.chat.updated_at, first.chat.id);
        load(&mut screen, vec![first], Some(cursor.clone()));
        let view = screen.view(None);
        assert!(view.can_load_more && view.has_more);
        assert_eq!(
            screen.update(Event::LoadMore),
            [Effect::LoadChats {
                after: Some(cursor),
                generation: screen.generation,
                view: ListKind::Active,
                filter: ChatListFilter::default(),
            }]
        );
        assert_eq!(screen.update(Event::LoadMore), [], "one page at a time");

        // An old chat touched on another client belongs to a page not loaded yet.
        let sub = screen.sub_generation;
        screen.update(Event::Changed {
            generation: sub,
            item: item("elsewhere", NOW - 30 * 24 * HOUR, false, false),
        });
        assert_eq!(screen.view(None).row_count, 1);

        let older = item("older", NOW - 2 * HOUR, false, false);
        let dup = screen.rows[0].clone();
        screen.update(Event::Loaded {
            generation: screen.generation,
            more: true,
            page: Page {
                items: vec![dup, older],
                next: None,
            },
        });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2);
        assert!(!view.has_more && !view.can_load_more);
    }

    #[test]
    fn delete_removes_at_once_and_undo_restores_until_it_expires() {
        let mut screen = screen();
        let doomed = item("doomed", NOW - HOUR, false, false);
        let id = doomed.chat.id;
        load(
            &mut screen,
            vec![doomed.clone(), item("stays", NOW - 2 * HOUR, false, false)],
            None,
        );
        assert_eq!(
            screen.update(Event::DeleteTapped { chat_id: id }),
            [Effect::DeleteChat { chat_id: id }]
        );
        let mut deleted = doomed.chat.clone();
        deleted.deleted_at = Some(UnixMillis(NOW));
        let effects = screen.update(Event::Deleted { chat: deleted });
        assert_eq!(
            effects,
            [
                Effect::ExpireUndo {
                    token: 1,
                    delay: UNDO_WINDOW
                },
                Effect::CountChats {
                    token: screen.count_token
                }
            ]
        );
        let view = screen.view(None);
        assert_eq!(view.row_count, 1);
        let undo = view.undo.expect("undo offered");
        assert_eq!(undo.message, "Deleted “doomed”");
        assert_eq!(undo.seconds, 5);

        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::RestoreChat { chat_id: id }]
        );
        assert_eq!(screen.update(Event::UndoTapped), [], "once");
        screen.update(Event::Restored { chat: doomed.chat });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2);
        assert!(view.undo.is_none());

        // A second delete replaces the first's undo; the first's timer is then a no-op.
        screen.update(Event::Deleted {
            chat: screen.rows[0].chat.clone(),
        });
        screen.update(Event::Deleted {
            chat: screen.rows[0].chat.clone(),
        });
        screen.update(Event::UndoExpired { token: 2 });
        assert!(screen.view(None).undo.is_some());
        screen.update(Event::UndoExpired { token: 3 });
        assert!(screen.view(None).undo.is_none());
    }

    #[test]
    fn a_running_chat_cannot_be_deleted_and_offline_writes_are_refused() {
        let mut screen = screen();
        let busy = item("busy", NOW - HOUR, false, true);
        let id = busy.chat.id;
        load(&mut screen, vec![busy], None);
        assert_eq!(
            screen.update(Event::DeleteTapped { chat_id: id }),
            [Effect::Toast(Toast::error(
                "Could not delete the chat",
                "Stop the thread before deleting it"
            ))]
        );
        let view = screen.view(None);
        assert_eq!(view.banner, None);
        assert!(!bare(&view)[0].rows[0].can_delete);

        screen.set_online(false);
        let view = screen.view(None);
        assert!(view.stale && !view.can_write);
        assert_eq!(view.write_disabled_reason.as_deref(), Some(OFFLINE_NOTE));
        assert_eq!(
            screen.update(Event::PinTapped {
                chat_id: id,
                pinned: true
            }),
            []
        );
        assert_eq!(
            screen.update(Event::RenameTapped {
                chat_id: id,
                title: "x".to_owned()
            }),
            []
        );
        assert_eq!(view.row_count, 1, "the last state stays on screen");
    }

    #[test]
    fn rename_and_pin_send_effects_and_pinning_moves_the_row() {
        let mut screen = screen();
        let old = item("old", NOW - 5 * HOUR, false, true);
        let id = old.chat.id;
        load(
            &mut screen,
            vec![item("new", NOW - HOUR, false, false), old.clone()],
            None,
        );
        assert_eq!(
            screen.update(Event::RenameTapped {
                chat_id: id,
                title: "  Better  ".to_owned()
            }),
            [Effect::RenameChat {
                chat_id: id,
                title: "Better".to_owned()
            }]
        );
        assert_eq!(
            screen.update(Event::RenameTapped {
                chat_id: id,
                title: "   ".to_owned()
            }),
            []
        );
        let mut pinned = old.chat;
        pinned.pinned = true;
        pinned.title = "Better".to_owned();
        screen.update(Event::Updated { chat: pinned });
        let view = screen.view(None);
        assert_eq!(bare(&view)[0].kind, ChatSectionKind::Pinned);
        assert_eq!(bare(&view)[0].rows[0].title, "Better");
        assert!(bare(&view)[0].rows[0].running, "the running flag is kept");
    }

    fn forkable(screen: &mut ChatListScreen) {
        screen.set_capabilities(&[DriverCapabilities {
            id: "claude".to_owned(),
            name: "Claude".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: true,
            permission_prompts: false,
            steer: false,
            native_compact: true,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: false,
            native_subagents: false,
        }]);
    }

    fn started(title: &str, updated: i64) -> ChatListItem {
        let mut item = item(title, updated, false, false);
        item.chat.resume_session_id = Some("session".to_owned());
        item
    }

    fn ids(view: &ChatRowView) -> Vec<(RowAction, &str, bool)> {
        view.actions
            .iter()
            .map(|a| (a.id, a.shortcut.as_str(), a.enabled))
            .collect()
    }

    #[test]
    fn the_menu_is_claudes_order_and_flips_with_the_row() {
        let mut screen = screen();
        forkable(&mut screen);
        let mut unread = started("unread", NOW - HOUR);
        unread.chat.unread = true;
        let mut pinned = item("pinned", NOW - 2 * HOUR, true, true);
        pinned.chat.resume_session_id = Some("s".to_owned());
        load(
            &mut screen,
            vec![pinned, unread, item("fresh", NOW - 3 * HOUR, false, false)],
            None,
        );
        let view = screen.view(None);
        let rows: Vec<&ChatRowView> = view.sections.iter().flat_map(|s| &s.rows).collect();
        // Pinned and running: Unpin, no Delete.
        assert_eq!(
            ids(rows[0]),
            [
                (RowAction::Unpin, "P", true),
                (RowAction::MoveToGroup, "G", true),
                (RowAction::MarkUnread, "U", true),
                (RowAction::Rename, "R", true),
                (RowAction::RegenerateTitle, "E", false),
                (RowAction::Fork, "F", true),
                (RowAction::AddToContext, "C", true),
                (RowAction::Settle, "S", true),
                (RowAction::Snooze, "Z", true),
                (RowAction::AutoSettle, "T", true),
                (RowAction::Archive, "A", true),
                (RowAction::Delete, "D", false),
            ]
        );
        assert_eq!(rows[0].actions[11].label, "Delete");
        assert!(rows[0].actions[11].destructive && !rows[0].actions[0].destructive);
        // The toggle shows its state: on by default.
        assert_eq!(rows[0].actions[9].label, "Auto-settle");
        assert_eq!(rows[0].actions[9].checked, Some(true));
        assert_eq!(rows[0].actions[0].checked, None);
        // Unread flips the label and the id.
        assert!(rows[1].unread);
        assert_eq!(rows[1].actions[2].id, RowAction::MarkRead);
        assert_eq!(rows[1].actions[2].label, "Mark as read");
        assert_eq!(rows[1].actions[0].id, RowAction::Pin);
        // No session yet: Fork is there but disabled.
        assert_eq!(rows[2].actions[5].id, RowAction::Fork);
        assert!(!rows[2].actions[5].enabled);
        // Offline disables everything but what waits in the offline queue.
        screen.set_online(false);
        let view = screen.view(None);
        let enabled: Vec<RowAction> = bare(&view)[0].rows[0]
            .actions
            .iter()
            .filter(|action| action.enabled)
            .map(|action| action.id)
            .collect();
        assert_eq!(enabled, [RowAction::Settle, RowAction::Snooze]);
    }

    #[test]
    fn fork_needs_a_driver_that_can_and_a_session() {
        let mut screen = screen();
        let chat = started("a", NOW - HOUR);
        let id = chat.chat.id;
        load(&mut screen, vec![chat], None);
        // Capabilities not loaded: disabled, and the shortcut does nothing.
        assert!(!bare(&screen.view(None))[0].rows[0].actions[5].enabled);
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'f',
                selected: Some(id)
            }),
            []
        );
        forkable(&mut screen);
        assert!(bare(&screen.view(None))[0].rows[0].actions[5].enabled);
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'F',
                selected: Some(id)
            }),
            [Effect::ForkChat { chat_id: id }]
        );
        // The fork lands in the list.
        let mut fork = chat_of("Fork of a", NOW);
        fork.forked_from_chat_id = Some(id);
        screen.update(Event::Forked { chat: fork });
        assert_eq!(screen.view(None).row_count, 2);
    }

    fn chat_of(title: &str, updated: i64) -> Chat {
        chat(title, updated, false)
    }

    #[test]
    fn archive_removes_the_row_and_undo_unarchives() {
        let mut screen = screen();
        let target = item("keep me", NOW - HOUR, false, false);
        let id = target.chat.id;
        load(
            &mut screen,
            vec![target.clone(), item("other", NOW - 2 * HOUR, false, false)],
            None,
        );
        assert_eq!(
            screen.update(Event::ArchiveTapped { chat_id: id }),
            [Effect::ArchiveChat { chat_id: id }]
        );
        let mut archived = target.chat.clone();
        archived.archived_at = Some(UnixMillis(NOW));
        let effects = screen.update(Event::Archived {
            chat: archived.clone(),
        });
        assert_eq!(
            effects,
            [
                Effect::ExpireUndo {
                    token: 1,
                    delay: UNDO_WINDOW
                },
                Effect::CountChats {
                    token: screen.count_token
                }
            ]
        );
        let view = screen.view(None);
        assert_eq!(view.row_count, 1);
        assert_eq!(view.undo.expect("undo").message, "Archived “keep me”");
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::UnarchiveChat { chat_id: id }]
        );
        screen.update(Event::Unarchived {
            chat: target.chat.clone(),
        });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2, "back in the list");
        assert!(
            view.undo.is_none(),
            "the undo's own result is not a new toast"
        );
    }

    #[test]
    fn the_archived_view_lists_archived_chats_with_unarchive_and_no_pin() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![item("live", NOW - HOUR, false, false)],
            None,
        );
        screen.update(Event::Subscribed {
            generation: screen.sub_generation,
        });
        let effects = screen.update(Event::ArchivedToggled);
        assert_eq!(
            effects,
            [
                Effect::SubscribeChatList {
                    generation: screen.sub_generation,
                    delay: Duration::ZERO,
                    view: ListKind::Archived
                },
                Effect::LoadChats {
                    after: None,
                    generation: screen.generation,
                    view: ListKind::Archived,
                    filter: ChatListFilter::default(),
                },
                Effect::CountChatStates {
                    token: screen.state_count_token,
                    title: None,
                    project_id: None,
                },
            ]
        );
        let view = screen.view(None);
        assert!(view.archived && view.row_count == 0 && view.loading);

        let mut old = item("old", NOW - 10 * HOUR, true, false);
        old.chat.archived_at = Some(UnixMillis(NOW));
        let mut newer = item("newer", NOW - 2 * HOUR, false, false);
        newer.chat.archived_at = Some(UnixMillis(NOW));
        let cursor = Cursor::for_chat(false, newer.chat.updated_at, newer.chat.id);
        screen.update(Event::Loaded {
            generation: screen.generation,
            more: false,
            page: Page {
                items: vec![old.clone(), newer.clone()],
                next: Some(cursor.clone()),
            },
        });
        let view = screen.view(None);
        // Pin is ignored: newest first, and no Pinned section.
        let order: Vec<&str> = view
            .sections
            .iter()
            .flat_map(|s| s.rows.iter().map(|r| r.title.as_str()))
            .collect();
        assert_eq!(order, ["newer", "old"]);
        assert!(
            view.sections
                .iter()
                .all(|s| s.kind != ChatSectionKind::Pinned)
        );
        let row = &bare(&view)[0].rows[0];
        assert_eq!(
            ids(row),
            [
                (RowAction::MarkUnread, "U", true),
                (RowAction::Rename, "R", true),
                (RowAction::RegenerateTitle, "E", false),
                (RowAction::Fork, "F", false),
                (RowAction::AddToContext, "C", true),
                (RowAction::Unarchive, "A", true),
                (RowAction::Delete, "D", true),
            ]
        );
        // Keyset paging asks for the archived page.
        assert_eq!(
            screen.update(Event::LoadMore),
            [Effect::LoadChats {
                after: Some(cursor),
                generation: screen.generation,
                view: ListKind::Archived,
                filter: ChatListFilter::default(),
            }]
        );

        // Unarchive removes it, with an undo that archives again; the live list ignores
        // archived items from the stream and vice versa.
        let sub = screen.sub_generation;
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'a',
                selected: Some(newer.chat.id)
            }),
            [Effect::UnarchiveChat {
                chat_id: newer.chat.id
            }]
        );
        let mut back = newer.chat.clone();
        back.archived_at = None;
        screen.update(Event::Unarchived { chat: back.clone() });
        let view = screen.view(None);
        assert_eq!(view.row_count, 1);
        assert_eq!(view.undo.expect("undo").message, "Unarchived “newer”");
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::ArchiveChat {
                chat_id: newer.chat.id
            }]
        );
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                detail: Default::default(),
                chat: item("live", NOW, false, false).chat,
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert_eq!(
            screen.view(None).row_count,
            1,
            "an unarchived chat is not in this view"
        );
        let mut arch = back;
        arch.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                detail: Default::default(),
                chat: arch,
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert_eq!(
            screen.view(None).row_count,
            2,
            "an archived chat arrives from the stream"
        );

        // Delete in the archived view uses the same undo; toggling back reloads the list.
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'd',
                selected: Some(old.chat.id)
            }),
            [Effect::DeleteChat {
                chat_id: old.chat.id
            }]
        );
        let effects = screen.update(Event::ArchivedToggled);
        assert!(matches!(
            effects[0],
            Effect::SubscribeChatList {
                view: ListKind::Active,
                ..
            }
        ));
        assert!(!screen.view(None).archived);
    }

    #[test]
    fn the_stream_moves_a_chat_between_the_views() {
        let mut screen = screen();
        let a = item("a", NOW - HOUR, false, false);
        load(&mut screen, vec![a.clone()], None);
        let sub = screen.sub_generation;
        let mut gone = a.clone();
        gone.chat.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: gone,
        });
        assert_eq!(screen.view(None).row_count, 0);
        screen.update(Event::Changed {
            generation: sub,
            item: a,
        });
        assert_eq!(screen.view(None).row_count, 1);
    }

    #[test]
    fn mark_unread_and_read_send_effects_and_update_the_row() {
        let mut screen = screen();
        let chat = item("a", NOW - HOUR, false, false);
        let id = chat.chat.id;
        load(&mut screen, vec![chat.clone()], None);
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::MarkUnread
            }),
            [Effect::MarkChatUnread { chat_id: id }]
        );
        let mut unread = chat.chat.clone();
        unread.unread = true;
        screen.update(Event::Updated {
            chat: unread.clone(),
        });
        assert!(bare(&screen.view(None))[0].rows[0].unread);
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 'u',
                selected: Some(id)
            }),
            [Effect::MarkChatRead { chat_id: id }]
        );
        screen.update(Event::Updated { chat: chat.chat });
        assert!(!bare(&screen.view(None))[0].rows[0].unread);
        // An action the menu does not offer does nothing.
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::MarkRead
            }),
            []
        );
    }

    #[test]
    fn opening_an_unread_chat_reads_it_and_a_settled_turn_on_it_reads_again() {
        let mut screen = screen();
        let mut chat = item("a", NOW - HOUR, false, false);
        chat.chat.unread = true;
        let id = chat.chat.id;
        load(&mut screen, vec![chat.clone()], None);
        assert_eq!(
            screen.set_open_chat(Some(id)),
            [Effect::MarkChatRead { chat_id: id }]
        );
        assert_eq!(screen.set_open_chat(Some(id)), [], "nothing new");

        // A turn runs and settles: the item comes back unread; read it again.
        let sub = screen.sub_generation;
        let mut read = chat.clone();
        read.chat.unread = false;
        read.running = true;
        assert_eq!(
            screen.update(Event::Changed {
                generation: sub,
                item: read.clone()
            }),
            []
        );
        read.running = false;
        read.chat.unread = true;
        assert_eq!(
            screen.update(Event::Changed {
                generation: sub,
                item: read
            }),
            [Effect::MarkChatRead { chat_id: id }]
        );

        // Another chat settling unread is left alone.
        let other = item("b", NOW - 2 * HOUR, false, false);
        let mut unread_other = other.clone();
        unread_other.chat.unread = true;
        screen.update(Event::Changed {
            generation: sub,
            item: other,
        });
        assert_eq!(
            screen.update(Event::Changed {
                generation: sub,
                item: unread_other
            }),
            []
        );

        // Marking the open chat unread by hand sticks until the user looks away or a turn runs.
        assert_eq!(
            screen.update(Event::MarkUnreadTapped { chat_id: id }),
            [Effect::MarkChatUnread { chat_id: id }]
        );
        let mut by_hand = chat.chat.clone();
        by_hand.unread = true;
        assert_eq!(screen.update(Event::Updated { chat: by_hand }), []);
        assert_eq!(screen.set_open_chat(None), []);
        assert_eq!(
            screen.set_open_chat(Some(id)),
            [Effect::MarkChatRead { chat_id: id }]
        );
    }

    #[test]
    fn shortcuts_act_on_the_selected_row_and_respect_rename_and_enabled() {
        let mut screen = screen();
        let chat = item("a", NOW - HOUR, false, true);
        let id = chat.chat.id;
        load(&mut screen, vec![chat], None);
        let press = |screen: &mut ChatListScreen, key: char, selected: Option<ChatId>| {
            screen.update(Event::ShortcutPressed { key, selected })
        };
        assert_eq!(press(&mut screen, 'p', None), [], "nothing selected");
        assert_eq!(
            press(&mut screen, 'P', Some(id)),
            [Effect::PinChat {
                chat_id: id,
                pinned: true
            }]
        );
        assert_eq!(
            press(&mut screen, 'a', Some(id)),
            [Effect::ArchiveChat { chat_id: id }],
            "archive is allowed while a turn runs"
        );
        assert_eq!(
            press(&mut screen, 'd', Some(id)),
            [],
            "running: delete is disabled"
        );
        assert_eq!(press(&mut screen, 'z', Some(id)), []);
        assert_eq!(
            press(&mut screen, 'u', Some(id)),
            [Effect::MarkChatUnread { chat_id: id }]
        );

        // R starts the rename; shortcuts are then ignored until it ends.
        assert_eq!(press(&mut screen, 'r', Some(id)), []);
        assert_eq!(screen.view(None).renaming_id, Some(id.to_string()));
        assert_eq!(press(&mut screen, 'a', Some(id)), []);
        screen.update(Event::RenameCancelled);
        assert_eq!(screen.view(None).renaming_id, None);
        assert_eq!(press(&mut screen, 'r', Some(id)), []);
        screen.update(Event::RenameTapped {
            chat_id: id,
            title: "x".to_owned(),
        });
        assert_eq!(screen.view(None).renaming_id, None, "saving ends it");
        assert_eq!(
            press(&mut screen, 'a', Some(id)),
            [Effect::ArchiveChat { chat_id: id }]
        );

        // D deletes with the undo toast, no confirm.
        let idle = item("b", NOW - 2 * HOUR, false, false);
        let idle_id = idle.chat.id;
        screen.update(Event::Changed {
            generation: screen.sub_generation,
            item: idle,
        });
        assert_eq!(
            press(&mut screen, 'D', Some(idle_id)),
            [Effect::DeleteChat { chat_id: idle_id }]
        );
        // Offline: nothing.
        screen.set_online(false);
        assert_eq!(press(&mut screen, 'd', Some(idle_id)), []);
    }

    fn group(name: &str, order: i64) -> ChatGroup {
        ChatGroup {
            id: ChatGroupId::new_v7(),
            name: name.to_owned(),
            sort_order: order,
            pinned: false,
            thread_count: 0,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    fn grouped(title: &str, updated: i64, group: &ChatGroup) -> ChatListItem {
        let mut row = item(title, updated, false, false);
        row.chat.group_id = Some(group.id);
        row
    }

    fn with_groups(screen: &mut ChatListScreen, groups: &[ChatGroup]) {
        screen.update(Event::GroupsLoaded {
            groups: groups.to_vec(),
        });
    }

    fn group_view_of(view: &ChatListView, id: ChatGroupId) -> Option<&ChatSectionView> {
        view.sections
            .iter()
            .find(|s| s.group_id.as_deref() == Some(id.to_string().as_str()))
    }

    #[test]
    fn groups_sit_between_pinned_and_the_date_buckets_in_sort_order_empty_ones_too() {
        let mut screen = screen();
        let work = group("Work", 2);
        let home = group("Home", 1);
        let empty = group("Empty", 3);
        load(
            &mut screen,
            vec![
                item("pinned", NOW - HOUR, true, false),
                grouped("w1", NOW - 5 * HOUR, &work),
                grouped("h1", NOW - 30 * 24 * HOUR, &home),
                grouped("w2", NOW - 2 * HOUR, &work),
                item("today", NOW - 3 * HOUR, false, false),
                item("ancient", NOW - 40 * 24 * HOUR, false, false),
            ],
            None,
        );
        with_groups(&mut screen, &[work.clone(), home, empty]);
        let view = screen.view(None);
        assert_eq!(
            titles(&view),
            [
                ("Pinned".to_owned(), vec!["pinned".to_owned()]),
                ("Home".to_owned(), vec!["h1".to_owned()]),
                ("Work".to_owned(), vec!["w2".to_owned(), "w1".to_owned()]),
                ("Empty".to_owned(), Vec::new()),
                ("Today".to_owned(), vec!["today".to_owned()]),
                ("Older".to_owned(), vec!["ancient".to_owned()]),
            ]
        );
        assert_eq!(bare(&view)[2].kind, ChatSectionKind::Group);
        assert!(bare(&view)[2].group_id.is_some() && !bare(&view)[2].collapsed);
        assert_eq!(bare(&view)[0].group_id, None);
        assert!(group_view_of(&view, work.id).is_some());
        assert_eq!(view.row_count, 6);
    }

    /// The effects other than the sidebar count's ask, which follows any chat coming or going.
    fn without_counts(effects: Vec<Effect>) -> Vec<Effect> {
        effects
            .into_iter()
            .filter(|effect| !matches!(effect, Effect::CountChats { .. }))
            .collect()
    }

    #[test]
    fn a_scripts_thread_is_listed_only_while_it_needs_you() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![item("mine", NOW - HOUR, false, false)],
            None,
        );
        let mut thread = item("from a script", NOW, false, true);
        thread.chat.command_run_id = Some(ot_client::domain::AutomationRunId::new_v7());
        let mut change = |item: &ChatListItem| {
            let effects = screen.update(Event::Changed {
                generation: screen.sub_generation,
                item: item.clone(),
            });
            let held = screen.chat(item.chat.id).is_some();
            (held, !effects.is_empty())
        };
        // Not listed, and nothing is counted again for it.
        assert_eq!(change(&thread), (false, false));
        thread.attention = ChatAttention::NeedsApproval;
        assert_eq!(change(&thread), (true, true));
        thread.attention = ChatAttention::Working;
        assert_eq!(change(&thread), (false, true));
    }

    #[test]
    fn a_row_naming_an_unknown_group_is_ungrouped_until_the_groups_are_refetched() {
        let mut screen = screen();
        let ghost = group("Ghost", 0);
        load(&mut screen, vec![grouped("lost", NOW - HOUR, &ghost)], None);
        // The load's own fetch of the groups is in flight: nothing more is asked for yet.
        assert_eq!(
            titles(&screen.view(None)),
            [("Today".to_owned(), vec!["lost".to_owned()])]
        );
        screen.update(Event::GroupsLoaded { groups: Vec::new() });
        // Still unknown after that fetch, and already asked for: no loop.
        assert_eq!(
            without_counts(screen.update(Event::Changed {
                generation: screen.sub_generation,
                item: grouped("lost2", NOW - 4 * HOUR, &ghost),
            })),
            []
        );
        // A different unknown id asks again, once.
        let other = group("Other", 1);
        let effects = without_counts(screen.update(Event::Changed {
            generation: screen.sub_generation,
            item: grouped("new", NOW - 2 * HOUR, &other),
        }));
        assert_eq!(effects, [Effect::LoadChatGroups]);
        assert_eq!(
            without_counts(screen.update(Event::Changed {
                generation: screen.sub_generation,
                item: grouped("new2", NOW - 3 * HOUR, &other),
            })),
            [],
            "one fetch in flight"
        );
        screen.update(Event::GroupsLoaded {
            groups: vec![other.clone()],
        });
        let view = screen.view(None);
        assert_eq!(
            titles(&view)[0],
            (
                "Other".to_owned(),
                vec!["new".to_owned(), "new2".to_owned()]
            )
        );
        assert_eq!(
            titles(&view)[1],
            (
                "Today".to_owned(),
                vec!["lost".to_owned(), "lost2".to_owned()]
            )
        );
    }

    #[test]
    fn the_groups_are_fetched_on_every_subscribe_but_not_in_the_archived_view() {
        let mut screen = screen();
        assert!(
            screen
                .update(Event::Opened)
                .contains(&Effect::LoadChatGroups)
        );
        assert!(
            screen
                .update(Event::Refresh)
                .contains(&Effect::LoadChatGroups)
        );
        assert!(
            screen
                .update(Event::StreamEnded {
                    generation: screen.sub_generation
                })
                .contains(&Effect::LoadChatGroups)
        );
        assert!(
            !screen
                .update(Event::ArchivedToggled)
                .contains(&Effect::LoadChatGroups)
        );
        let kept = group("Kept", 0);
        screen.update(Event::ArchivedToggled);
        with_groups(&mut screen, std::slice::from_ref(&kept));
        screen.update(Event::ArchivedToggled);
        let mut archived = item("old", NOW - HOUR, false, false);
        archived.chat.archived_at = Some(UnixMillis(NOW));
        archived.chat.group_id = Some(kept.id);
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: Page {
                items: vec![archived],
                next: None,
            },
        });
        assert_eq!(
            titles(&screen.view(None)),
            [("Today".to_owned(), vec!["old".to_owned()])],
            "the archived view has no groups"
        );
    }

    #[test]
    fn a_move_is_optimistic_unpins_and_settles_with_the_daemons_chat() {
        let mut screen = screen();
        let work = group("Work", 0);
        let pinned = item("p", NOW - HOUR, true, false);
        let id = pinned.chat.id;
        load(&mut screen, vec![pinned], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        let effects = screen.update(Event::ChatMoveTapped {
            chat_id: id,
            group_id: Some(work.id),
        });
        let [Effect::SetChatGroup { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(
            effects,
            [Effect::SetChatGroup {
                token,
                chat_id: id,
                group_id: Some(work.id)
            }]
        );
        let view = screen.view(None);
        assert_eq!(titles(&view)[0], ("Work".to_owned(), vec!["p".to_owned()]));
        assert!(!bare(&view)[0].rows[0].pinned);

        let mut settled = screen
            .chat(id)
            .map(|row| row.chat.clone())
            .unwrap_or_else(|| chat("", 0, false));
        settled.title = "p!".to_owned();
        screen.update(Event::ChatMoved {
            token,
            chat: settled,
        });
        assert_eq!(titles(&screen.view(None))[0].1, ["p!"]);
        assert!(screen.rollbacks.is_empty());
        // Moving to where it already is does nothing.
        assert_eq!(
            screen.update(Event::ChatMoveTapped {
                chat_id: id,
                group_id: Some(work.id)
            }),
            []
        );
    }

    #[test]
    fn a_refused_move_goes_back_with_its_pin_and_says_why() {
        let mut screen = screen();
        let work = group("Work", 0);
        let pinned = item("p", NOW - HOUR, true, false);
        let id = pinned.chat.id;
        load(&mut screen, vec![pinned], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        let effects = screen.update(Event::ChatMoveTapped {
            chat_id: id,
            group_id: Some(work.id),
        });
        let [Effect::SetChatGroup { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        let failed = screen.update(Event::GroupFailed {
            token,
            message: Some("nope".to_owned()),
        });
        assert_eq!(
            failed,
            [Effect::Toast(Toast::error(
                "Could not update the group",
                "nope"
            ))]
        );
        let view = screen.view(None);
        assert_eq!(
            titles(&view)[0],
            ("Pinned".to_owned(), vec!["p".to_owned()])
        );
        assert!(bare(&view)[0].rows[0].pinned);
        assert_eq!(view.banner, None);
    }

    #[test]
    fn moves_need_a_known_group_a_known_chat_and_the_daemon() {
        let mut screen = screen();
        let work = group("Work", 0);
        let row = item("a", NOW - HOUR, false, false);
        let id = row.chat.id;
        load(&mut screen, vec![row], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        let unknown = ChatGroupId::new_v7();
        assert_eq!(
            screen.update(Event::ChatMoveTapped {
                chat_id: id,
                group_id: Some(unknown)
            }),
            []
        );
        assert_eq!(
            screen.update(Event::ChatMoveTapped {
                chat_id: ChatId::new_v7(),
                group_id: Some(work.id)
            }),
            []
        );
        screen.set_online(false);
        assert_eq!(
            screen.update(Event::ChatMoveTapped {
                chat_id: id,
                group_id: Some(work.id)
            }),
            []
        );
    }

    #[test]
    fn the_menu_offers_move_to_group_with_the_other_groups_new_group_and_remove() {
        let mut screen = screen();
        let work = group("Work", 0);
        let home = group("Home", 1);
        load(
            &mut screen,
            vec![
                grouped("in work", NOW - HOUR, &work),
                item("loose", NOW - 2 * HOUR, false, false),
            ],
            None,
        );
        with_groups(&mut screen, &[work.clone(), home.clone()]);
        let view = screen.view(None);
        let targets = |title: &str| -> Vec<(GroupTargetKind, Option<String>, String)> {
            let row = view
                .sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|r| r.title == title)
                .expect("row");
            let entry = row
                .actions
                .iter()
                .find(|a| a.id == RowAction::MoveToGroup)
                .expect("move to group");
            assert_eq!(entry.label, "Move to group");
            entry
                .group_targets
                .iter()
                .map(|t| (t.kind, t.group_id.clone(), t.label.clone()))
                .collect()
        };
        assert_eq!(
            targets("in work"),
            [
                (
                    GroupTargetKind::Group,
                    Some(home.id.to_string()),
                    "Home".to_owned()
                ),
                (GroupTargetKind::NewGroup, None, "New group…".to_owned()),
                (
                    GroupTargetKind::RemoveFromGroup,
                    None,
                    "Remove from group".to_owned()
                ),
            ]
        );
        let loose = targets("loose");
        assert_eq!(loose.len(), 3, "both groups and New group…, no Remove");
        assert_eq!(loose[2].0, GroupTargetKind::NewGroup);
        // The parent entry itself does nothing; its shortcut neither.
        let id = screen.rows[0].chat.id;
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::MoveToGroup
            }),
            []
        );
    }

    #[test]
    fn a_new_group_from_a_row_is_created_then_the_chat_moves_into_it() {
        let mut screen = screen();
        let row = item("a", NOW - HOUR, false, false);
        let id = row.chat.id;
        load(&mut screen, vec![row], None);
        screen.update(Event::NewGroupStarted { chat_id: Some(id) });
        assert_eq!(
            screen.view(None).new_group,
            Some(NewGroupView {
                chat_id: Some(id.to_string())
            })
        );
        // A blank name keeps the field closed and asks for nothing.
        assert_eq!(
            screen.update(Event::NewGroupSubmitted {
                name: "  ".to_owned()
            }),
            []
        );
        assert_eq!(screen.view(None).new_group, None);

        screen.update(Event::NewGroupStarted { chat_id: Some(id) });
        let effects = screen.update(Event::NewGroupSubmitted {
            name: " Ideas ".to_owned(),
        });
        let [
            Effect::CreateChatGroup {
                token,
                name,
                then_move,
            },
        ] = &effects[..]
        else {
            panic!("{effects:?}");
        };
        assert_eq!((name.as_str(), *then_move), ("Ideas", Some(id)));
        let _ = token;
        let made = group("Ideas", 0);
        let effects = screen.update(Event::GroupCreated {
            group: made.clone(),
            then_move: Some(id),
        });
        assert!(matches!(
            effects[..],
            [Effect::SetChatGroup { chat_id, group_id: Some(g), .. }] if chat_id == id && g == made.id
        ));
        assert_eq!(
            titles(&screen.view(None)),
            [("Ideas".to_owned(), vec!["a".to_owned()])]
        );

        // Too long a name says so and creates nothing.
        screen.update(Event::NewGroupStarted { chat_id: None });
        assert_eq!(
            screen.update(Event::NewGroupSubmitted {
                name: "x".repeat(CHAT_GROUP_NAME_MAX + 1)
            }),
            []
        );
        assert!(screen.view(None).banner.is_some());
        // Cancel closes the field.
        screen.update(Event::NewGroupStarted { chat_id: None });
        screen.update(Event::NewGroupCancelled);
        assert_eq!(screen.view(None).new_group, None);
    }

    #[test]
    fn rename_is_optimistic_and_rolls_back() {
        let mut screen = screen();
        let work = group("Work", 0);
        load(&mut screen, Vec::new(), None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        screen.update(Event::GroupRenameStarted { group_id: work.id });
        assert_eq!(
            screen.view(None).renaming_group_id,
            Some(work.id.to_string())
        );
        let effects = screen.update(Event::GroupRenameSubmitted {
            group_id: work.id,
            name: "Job".to_owned(),
        });
        let [Effect::RenameChatGroup { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        let view = screen.view(None);
        assert_eq!(view.renaming_group_id, None);
        assert_eq!(bare(&view)[0].title, "Job");
        screen.update(Event::GroupFailed {
            token,
            message: Some("boom".to_owned()),
        });
        assert_eq!(bare(&screen.view(None))[0].title, "Work");

        // The same name asks for nothing.
        assert_eq!(
            screen.update(Event::GroupRenameSubmitted {
                group_id: work.id,
                name: "Work".to_owned()
            }),
            []
        );
    }

    #[test]
    fn delete_ungroups_its_chats_at_once_and_a_failure_puts_them_back() {
        let mut screen = screen();
        let work = group("Work", 0);
        load(&mut screen, vec![grouped("w", NOW - HOUR, &work)], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        let effects = screen.update(Event::GroupDeleteTapped { group_id: work.id });
        let [Effect::DeleteChatGroup { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(
            titles(&screen.view(None)),
            [("Today".to_owned(), vec!["w".to_owned()])]
        );
        screen.update(Event::GroupFailed {
            token,
            message: None,
        });
        assert_eq!(
            titles(&screen.view(None)),
            [("Work".to_owned(), vec!["w".to_owned()])]
        );
        // Deleted for real: settled, nothing to undo.
        let effects = screen.update(Event::GroupDeleteTapped { group_id: work.id });
        let [Effect::DeleteChatGroup { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        screen.update(Event::GroupSettled { token });
        assert!(screen.rollbacks.is_empty());
        assert_eq!(bare(&screen.view(None)).len(), 1);
    }

    fn group_titles(screen: &ChatListScreen) -> Vec<String> {
        screen.groups.iter().map(|g| g.name.clone()).collect()
    }

    #[test]
    fn pinning_a_group_puts_it_first_and_a_drag_never_crosses_the_boundary() {
        let mut screen = screen();
        let (a, b, c) = (group("A", 0), group("B", 1), group("C", 2));
        with_groups(&mut screen, &[a.clone(), b.clone(), c.clone()]);
        let effects = screen.update(Event::GroupPinTapped { group_id: c.id });
        let [
            Effect::PinChatGroup {
                token,
                pinned: true,
                ..
            },
        ] = effects[..]
        else {
            panic!("{effects:?}");
        };
        assert_eq!(group_titles(&screen), ["C", "A", "B"]);
        // Dragging B onto C is not a pin: C stays first.
        let effects = screen.update(Event::GroupMoved {
            group_id: b.id,
            target_id: c.id,
        });
        let [Effect::ReorderChatGroups { ids, .. }] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(ids, &[c.id, b.id, a.id]);
        assert_eq!(group_titles(&screen), ["C", "B", "A"]);
        let section = screen
            .view(None)
            .sections
            .into_iter()
            .find(|s| s.title == "C");
        assert!(section.is_some_and(|s| s.pinned));
        // A refused pin goes back.
        screen.update(Event::GroupFailed {
            token,
            message: None,
        });
        assert_eq!(group_titles(&screen), ["A", "B", "C"]);
    }

    #[test]
    fn archive_all_asks_with_the_count_and_settle_all_goes_to_the_daemon() {
        let mut screen = screen();
        let mut work = group("Work", 0);
        work.thread_count = 130;
        load(&mut screen, vec![grouped("w", NOW - HOUR, &work)], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        let effects = screen.update(Event::GroupActionTapped {
            group_id: work.id,
            action: GroupBulkAction::Archive,
        });
        assert!(matches!(effects[..], [Effect::LoadChatGroups]));
        let confirm = screen.view(None).group_confirm.expect("asks first");
        assert_eq!(confirm.title, "Archive 130 threads?");
        let effects = screen.update(Event::GroupArchiveConfirmed);
        assert!(matches!(
            &effects[..],
            [Effect::BulkChats { ids, action: ChatBulkAction::Archive, from_group_id: Some(g), .. }]
                if ids.is_empty() && *g == work.id
        ));
        assert!(screen.view(None).group_confirm.is_none());
        screen.update(Event::BulkFailed {
            action: ChatBulkAction::Archive,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "x"),
        });
        // Cancelling sends nothing.
        screen.update(Event::GroupActionTapped {
            group_id: work.id,
            action: GroupBulkAction::Archive,
        });
        assert!(screen.update(Event::GroupArchiveCancelled).is_empty());
        assert!(screen.view(None).group_confirm.is_none());
        let effects = screen.update(Event::GroupActionTapped {
            group_id: work.id,
            action: GroupBulkAction::Settle,
        });
        assert!(matches!(
            &effects[..],
            [Effect::BulkChats {
                action: ChatBulkAction::Settle,
                from_group_id: Some(_),
                ..
            }]
        ));
    }

    #[test]
    fn dragging_a_group_onto_another_takes_its_place_and_failure_restores_the_order() {
        let mut screen = screen();
        let (a, b, c) = (group("A", 0), group("B", 1), group("C", 2));
        load(&mut screen, Vec::new(), None);
        with_groups(&mut screen, &[a.clone(), b.clone(), c.clone()]);
        let names = |screen: &ChatListScreen| -> Vec<String> {
            bare(&screen.view(None))
                .iter()
                .map(|s| s.title.clone())
                .collect()
        };
        let effects = screen.update(Event::GroupMoved {
            group_id: a.id,
            target_id: c.id,
        });
        assert_eq!(names(&screen), ["B", "C", "A"]);
        let [Effect::ReorderChatGroups { token, ids }] = &effects[..] else {
            panic!("{effects:?}");
        };
        assert_eq!(ids, &[b.id, c.id, a.id]);
        screen.update(Event::GroupFailed {
            token: *token,
            message: None,
        });
        assert_eq!(names(&screen), ["A", "B", "C"]);

        let effects = screen.update(Event::GroupMoved {
            group_id: c.id,
            target_id: a.id,
        });
        assert_eq!(names(&screen), ["C", "A", "B"]);
        let [Effect::ReorderChatGroups { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        // The daemon's answer wins.
        let mut answered = vec![c.clone(), b.clone(), a.clone()];
        for (n, g) in answered.iter_mut().enumerate() {
            g.sort_order = i64::try_from(n).unwrap_or(0);
        }
        screen.update(Event::GroupsReordered {
            token,
            groups: answered,
        });
        assert_eq!(names(&screen), ["C", "B", "A"]);
        assert_eq!(
            screen.update(Event::GroupMoved {
                group_id: a.id,
                target_id: a.id
            }),
            []
        );
    }

    fn in_project(title: &str, updated: i64, project: Option<(ProjectId, &str)>) -> ChatListItem {
        let mut row = item(title, updated, false, false);
        row.detail.place = Some(ChatPlace {
            project: project
                .map(|(_, name)| name.to_owned())
                .or(Some("repo".to_owned())),
            project_id: project.map(|(id, _)| id),
            branch: None,
        });
        row
    }

    #[test]
    fn the_project_grouping_makes_a_section_per_project_by_id_then_no_project() {
        let mut screen = screen();
        let (a, b, c) = (
            ProjectId::new_v7(),
            ProjectId::new_v7(),
            ProjectId::new_v7(),
        );
        load(
            &mut screen,
            vec![
                in_project("one", NOW - 1000, Some((b, "Zed"))),
                in_project("two", NOW - 2000, Some((a, "Apex"))),
                // The same name as the first: a second section, not a merge.
                in_project("three", NOW - 3000, Some((c, "Zed"))),
                in_project("four", NOW - 4000, Some((b, "Zed"))),
                in_project("loose", NOW - 5000, None),
            ],
            None,
        );
        screen.update(Event::GroupingChanged(ChatGrouping::Project));
        let view = screen.view(None);
        let kinds: Vec<(ChatSectionKind, &str, usize)> = view
            .sections
            .iter()
            .filter(|s| !s.rows.is_empty())
            .map(|s| (s.kind, s.title.as_str(), s.rows.len()))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (ChatSectionKind::Project, "Apex", 1),
                (ChatSectionKind::Project, "Zed", 2),
                (ChatSectionKind::Project, "Zed", 1),
                (ChatSectionKind::NoProject, "No project", 1),
            ]
        );
        let ids: Vec<_> = view
            .sections
            .iter()
            .filter_map(|s| s.project_id.clone())
            .collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 3);
        assert_eq!(view.sections[1].rows[0].title, "one");
    }

    #[test]
    fn a_pinned_projects_section_leads_and_archived_projects_share_the_last() {
        let mut screen = screen();
        let summary = |name: &str, pinned: bool, archived: bool| {
            let id = ProjectId::new_v7();
            ot_client::ProjectSummary {
                project: Project {
                    id,
                    name: name.to_owned(),
                    description: None,
                    abbreviation: None,
                    color: ot_client::domain::project_color_for(name),
                    avatar_version: None,
                    title_style: None,
                    commit_instructions: None,
                    created_at: UnixMillis(1),
                    updated_at: UnixMillis(1),
                    pinned_at: pinned.then_some(UnixMillis(2)),
                    archived_at: archived.then_some(UnixMillis(2)),
                },
                repository_ids: Vec::new(),
                plan_count: 0,
                activity: ot_client::PlanActivity::default(),
            }
        };
        let projects = vec![
            summary("Apex", false, false),
            summary("Old", false, true),
            summary("Zed", true, false),
        ];
        let id = |n: usize| projects[n].project.id;
        load(
            &mut screen,
            vec![
                in_project("one", NOW - 1000, Some((id(0), "Apex"))),
                in_project("two", NOW - 2000, Some((id(1), "Old"))),
                in_project("three", NOW - 3000, Some((id(2), "Zed"))),
                in_project("loose", NOW - 4000, None),
            ],
            None,
        );
        let old = id(1);
        let mut catalog = Catalog::default();
        catalog.update(crate::catalog::Event::Loaded {
            projects,
            repositories: Vec::new(),
        });
        screen.set_catalog(&catalog);
        screen.update(Event::GroupingChanged(ChatGrouping::Project));
        let view = screen.view(None);
        let sections: Vec<(&str, bool, &str)> = view
            .sections
            .iter()
            .filter(|s| !s.rows.is_empty())
            .map(|s| (s.title.as_str(), s.pinned, s.rows[0].title.as_str()))
            .collect();
        assert_eq!(
            sections,
            [
                ("Zed", true, "three"),
                ("Apex", false, "one"),
                ("No project", false, "loose"),
                ("In archived projects", false, "two"),
            ]
        );
        // The archived project's thread still names it, and only the filter's choices drop it.
        assert_eq!(
            view.sections
                .iter()
                .flat_map(|s| &s.rows)
                .find(|r| r.title == "two")
                .and_then(|r| r.project.as_deref()),
            Some("Old")
        );
        let choices: Vec<&str> = view
            .project_choices
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(choices, ["Zed", "Apex"]);
        screen.update(Event::ProjectFilterChanged(Some(old)));
        assert_eq!(
            screen.view(None).project_filter_name.as_deref(),
            Some("Old")
        );
    }

    #[test]
    fn collapsed_projects_and_the_grouping_are_saved_and_restored() {
        let mut screen = screen();
        let a = ProjectId::new_v7();
        load(
            &mut screen,
            vec![in_project("one", NOW - 1000, Some((a, "Apex")))],
            None,
        );
        screen.update(Event::GroupingChanged(ChatGrouping::Project));
        screen.update(Event::ProjectToggled { project_id: a });
        let view = screen.view(None);
        assert!(
            view.sections
                .iter()
                .any(|s| s.project_id.is_some() && s.collapsed)
        );
        let (grouping, collapsed) = screen.view_prefs();
        assert_eq!(grouping, ChatGrouping::Project);
        assert_eq!(collapsed, vec![a.to_string()]);
        // A new app session starts from the saved choice.
        let mut prefs = crate::chat_prefs::ChatPrefs::default();
        prefs.set_chat_list(grouping.key(), collapsed);
        let mut fresh = self::screen();
        fresh.restore_view_prefs(
            prefs
                .chat_grouping
                .as_deref()
                .and_then(ChatGrouping::from_key),
            &prefs.collapsed_projects,
        );
        load(
            &mut fresh,
            vec![in_project("one", NOW - 1000, Some((a, "Apex")))],
            None,
        );
        assert_eq!(fresh.view(None).grouping, ChatGrouping::Project);
        assert!(
            fresh
                .view(None)
                .sections
                .iter()
                .any(|s| s.project_id.is_some() && s.collapsed)
        );
    }

    #[test]
    fn a_collapsed_group_keeps_its_rows_and_the_flag_is_per_group() {
        let mut screen = screen();
        let (a, b) = (group("A", 0), group("B", 1));
        load(&mut screen, vec![grouped("x", NOW - HOUR, &a)], None);
        with_groups(&mut screen, &[a.clone(), b.clone()]);
        screen.update(Event::GroupToggled { group_id: a.id });
        let view = screen.view(None);
        assert!(bare(&view)[0].collapsed && !bare(&view)[1].collapsed);
        assert_eq!(bare(&view)[0].rows.len(), 1);
        screen.update(Event::GroupToggled { group_id: a.id });
        assert!(!bare(&screen.view(None))[0].collapsed);
        // Deleted groups forget their flag.
        screen.update(Event::GroupToggled { group_id: b.id });
        screen.update(Event::GroupsLoaded {
            groups: vec![a.clone()],
        });
        assert!(screen.collapsed.is_empty());
    }

    #[test]
    fn pinning_a_grouped_chat_comes_back_from_the_daemon_ungrouped() {
        let mut screen = screen();
        let work = group("Work", 0);
        let row = grouped("w", NOW - HOUR, &work);
        let id = row.chat.id;
        load(&mut screen, vec![row], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        let mut pinned = screen
            .chat(id)
            .map(|r| r.chat.clone())
            .unwrap_or_else(|| chat("", 0, true));
        pinned.pinned = true;
        pinned.group_id = None;
        screen.update(Event::Updated { chat: pinned });
        let view = screen.view(None);
        assert_eq!(bare(&view)[0].title, "Pinned");
        assert!(bare(&view)[1].rows.is_empty());
    }

    #[test]
    fn the_snapshot_keeps_the_groups_and_an_old_one_still_loads() {
        let mut first = screen();
        let work = group("Work", 0);
        load(&mut first, vec![grouped("w", NOW - HOUR, &work)], None);
        with_groups(&mut first, std::slice::from_ref(&work));
        let snapshot = first.snapshot();
        assert_eq!(snapshot.groups, std::slice::from_ref(&work));

        let json = serde_json::to_string(&snapshot).unwrap_or_default();
        let back: ChatListSnapshot = serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(back, snapshot);

        let mut restored = ChatListScreen::new(Clock::fixed(NOW));
        restored.restore(back);
        assert_eq!(
            titles(&restored.view(None)),
            [("Work".to_owned(), vec!["w".to_owned()])]
        );

        // A snapshot written before groups existed has no `groups`.
        let old: ChatListSnapshot = serde_json::from_str(r#"{"rows":[]}"#).unwrap_or_default();
        assert!(old.groups.is_empty());
        assert!(serde_json::from_str::<ChatListSnapshot>(r#"{"rows":[]}"#).is_ok());
    }

    // ----- the filter -----

    fn chat_hit(id: ChatId, title: &str, snippet: &str) -> SearchHit {
        SearchHit {
            source: SearchSource::Chat,
            id: id.to_string(),
            plan_id: None,
            task_id: None,
            project_id: None,
            title: title.to_owned(),
            snippet: snippet.to_owned(),
            matched: None,
            archived: false,
            score: 0.1,
            similarity: None,
            text_rank: Some(1),
            vector_rank: None,
        }
    }

    fn answer(hits: Vec<SearchHit>) -> SearchResults {
        SearchResults {
            mode: ot_client::domain::SearchMode::Hybrid,
            reason: None,
            model_loading: false,
            hits,
        }
    }

    fn debounce_token(effects: &[Effect]) -> u64 {
        match effects {
            [Effect::ChatFilterDebounce { token, .. }] => *token,
            other => panic!("one debounce, got {other:?}"),
        }
    }

    /// Type `text`, let the debounce fire and return the search it sent.
    fn type_and_search(screen: &mut ChatListScreen, text: &str) -> (String, u64) {
        let token = debounce_token(&screen.update(Event::FilterChanged(text.to_owned())));
        match screen
            .update(Event::FilterDebounceElapsed { token })
            .as_slice()
        {
            [
                Effect::SearchChats {
                    query, generation, ..
                },
            ] => (query.clone(), *generation),
            other => panic!("one search, got {other:?}"),
        }
    }

    fn first_rows(view: &ChatListView) -> Vec<(String, Option<String>)> {
        view.sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .map(|r| (r.title.clone(), r.snippet.clone()))
            .collect()
    }

    #[test]
    fn typing_debounces_and_only_the_newest_pause_searches() {
        let mut screen = screen();
        load(&mut screen, vec![item("alpha", NOW, false, false)], None);
        let first = debounce_token(&screen.update(Event::FilterChanged("a".to_owned())));
        let second = debounce_token(&screen.update(Event::FilterChanged("al".to_owned())));
        assert_eq!(
            screen.update(Event::FilterDebounceElapsed { token: first }),
            []
        );
        assert_eq!(
            screen.update(Event::FilterDebounceElapsed { token: second }),
            [Effect::SearchChats {
                query: "al".to_owned(),
                generation: screen.filter_generation,
                archived: false,
            }]
        );
        assert!(screen.view(None).filter_searching);
        // Unchanged text is not a change.
        assert_eq!(screen.update(Event::FilterChanged("al".to_owned())), []);
    }

    #[test]
    fn matches_replace_the_sections_best_first_with_snippets() {
        let mut screen = screen();
        let loaded = item("Loaded chat", NOW - HOUR, false, true);
        let loaded_id = loaded.chat.id;
        load(
            &mut screen,
            vec![loaded, item("Other", NOW - 2 * HOUR, false, false)],
            None,
        );
        let (query, generation) = type_and_search(&mut screen, "  needle ");
        assert_eq!(query, "needle");
        let unloaded = ChatId::new_v7();
        screen.update(Event::FilterAnswered {
            generation,
            query,
            results: answer(vec![
                chat_hit(unloaded, "Old chat", "…a needle here…"),
                chat_hit(loaded_id, "Loaded chat", "needle too"),
            ]),
        });
        let view = screen.view(None);
        assert_eq!(bare(&view).len(), 1);
        assert_eq!(bare(&view)[0].kind, ChatSectionKind::Matches);
        assert!(!view.filter_searching);
        assert_eq!(view.filter, "  needle ");
        assert_eq!(
            first_rows(&view),
            [
                ("Old chat".to_owned(), Some("…a needle here…".to_owned())),
                ("Loaded chat".to_owned(), Some("needle too".to_owned())),
            ]
        );
        // The loaded row keeps its state and menu; the unloaded one is drawn from the hit.
        let rows = &bare(&view)[0].rows;
        assert!(rows[0].actions.is_empty() && rows[0].updated_at_ms == 0);
        assert!(rows[1].running && !rows[1].actions.is_empty());
        assert!(!view.has_more && view.filter_note.is_none());
    }

    #[test]
    fn a_stale_answer_is_dropped() {
        let mut screen = screen();
        load(&mut screen, vec![item("alpha", NOW, false, false)], None);
        let (old_query, old_generation) = type_and_search(&mut screen, "old");
        // Typing on: the answer for "old" no longer matches.
        let token = debounce_token(&screen.update(Event::FilterChanged("older".to_owned())));
        screen.update(Event::FilterAnswered {
            generation: old_generation,
            query: old_query.clone(),
            results: answer(vec![chat_hit(ChatId::new_v7(), "Stale", "s")]),
        });
        assert!(screen.filter_answer.is_none());
        let effects = screen.update(Event::FilterDebounceElapsed { token });
        let [Effect::SearchChats { generation, .. }] = effects.as_slice() else {
            panic!("a search");
        };
        // An answer of an older generation for the same query is dropped too.
        screen.update(Event::FilterAnswered {
            generation: old_generation,
            query: "older".to_owned(),
            results: answer(vec![chat_hit(ChatId::new_v7(), "Stale", "s")]),
        });
        assert!(screen.filter_answer.is_none());
        screen.update(Event::FilterAnswered {
            generation: *generation,
            query: "older".to_owned(),
            results: answer(vec![chat_hit(ChatId::new_v7(), "Fresh", "f")]),
        });
        assert_eq!(first_rows(&screen.view(None))[0].0, "Fresh");
    }

    #[test]
    fn clearing_restores_the_list_and_drops_the_search_in_flight() {
        let mut screen = screen();
        load(&mut screen, vec![item("alpha", NOW, false, false)], None);
        let before = screen.view(None).sections;
        let (query, generation) = type_and_search(&mut screen, "zzz");
        assert_eq!(screen.update(Event::FilterChanged(String::new())), []);
        // The answer arrives after the clear.
        screen.update(Event::FilterAnswered {
            generation,
            query,
            results: answer(vec![chat_hit(ChatId::new_v7(), "Late", "l")]),
        });
        let view = screen.view(None);
        assert_eq!(view.sections, before);
        assert!(view.filter.is_empty() && !view.filter_searching);
        // Whitespace alone is empty too: nothing to search for.
        assert_eq!(screen.update(Event::FilterChanged("  ".to_owned())), []);
        assert!(screen.view(None).sections == before);
    }

    #[test]
    fn no_match_says_so_and_pending_shows_titles() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![
                item("Alpha beta", NOW, false, false),
                item("Gamma", NOW - HOUR, false, false),
            ],
            None,
        );
        let (query, generation) = type_and_search(&mut screen, "beta alp");
        // Until the answer: the loaded titles that hold every word, and "searching".
        let view = screen.view(None);
        assert_eq!(first_rows(&view), [("Alpha beta".to_owned(), None)]);
        assert!(view.filter_searching);
        screen.update(Event::FilterAnswered {
            generation,
            query,
            results: answer(Vec::new()),
        });
        let view = screen.view(None);
        assert!(view.sections.is_empty());
        assert_eq!(
            view.empty_message.as_deref(),
            Some("No threads match “beta alp”")
        );
    }

    #[test]
    fn offline_matches_loaded_titles_case_insensitively_without_searching() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![
                item("Fix The Build", NOW, false, false),
                item("Other", NOW - HOUR, false, false),
            ],
            None,
        );
        screen.set_online(false);
        assert_eq!(screen.update(Event::FilterChanged("BUILD".to_owned())), []);
        let view = screen.view(None);
        assert_eq!(first_rows(&view), [("Fix The Build".to_owned(), None)]);
        assert!(
            view.filter_note
                .as_deref()
                .is_some_and(|n| n.contains("Offline"))
        );
        assert!(!view.filter_searching);
    }

    #[test]
    fn a_failed_search_falls_back_to_titles_and_reconnecting_searches_again() {
        let mut screen = screen();
        load(&mut screen, vec![item("Build it", NOW, false, false)], None);
        let (query, generation) = type_and_search(&mut screen, "build");
        screen.update(Event::FilterFailed { generation, query });
        let view = screen.view(None);
        assert_eq!(first_rows(&view), [("Build it".to_owned(), None)]);
        assert!(
            view.filter_note
                .as_deref()
                .is_some_and(|n| n.contains("failed"))
        );
        // A refresh (a reconnect) searches again.
        let effects = screen.update(Event::Refresh);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::SearchChats { query, .. } if query == "build"))
        );
    }

    #[test]
    fn the_archived_view_searches_archived_chats_only_and_keeps_the_filter() {
        let mut screen = screen();
        load(&mut screen, vec![item("alpha", NOW, false, false)], None);
        let (query, generation) = type_and_search(&mut screen, "quasar");
        // Into the archived view: the filter stays and searches archived chats.
        let effects = screen.update(Event::ArchivedToggled);
        let view = screen.view(None);
        assert!(view.archived && view.can_filter);
        assert_eq!(view.filter, "quasar");
        let archived_search = effects
            .iter()
            .find_map(|effect| match effect {
                Effect::SearchChats {
                    query,
                    generation,
                    archived: true,
                } => Some((query.clone(), *generation)),
                _ => None,
            })
            .expect("an archived search");
        assert_eq!(archived_search.0, "quasar");
        // The answer of the active view's search is dropped.
        screen.update(Event::FilterAnswered {
            generation,
            query,
            results: answer(vec![chat_hit(ChatId::new_v7(), "Late", "l")]),
        });
        assert!(screen.filter_answer.is_none());
        // Only the hits marked archived are listed, each as an archived row.
        let old = ChatId::new_v7();
        screen.update(Event::FilterAnswered {
            generation: archived_search.1,
            query: archived_search.0,
            results: answer(vec![
                SearchHit {
                    archived: true,
                    ..chat_hit(old, "Old thread", "the quasar reply")
                },
                chat_hit(ChatId::new_v7(), "Live thread", "another quasar"),
            ]),
        });
        let view = screen.view(None);
        let rows: Vec<_> = view
            .sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .map(|r| (r.id.clone(), r.state))
            .collect();
        assert_eq!(rows, [(old.to_string(), ChatRowState::Archived)]);
        // Back to the chat list: it searches again, without archived chats.
        let effects = screen.update(Event::ArchivedToggled);
        assert!(effects.iter().any(|effect| matches!(
            effect,
            Effect::SearchChats { archived: false, query, .. } if query == "quasar"
        )));
        assert!(screen.filter_answer.is_none());
    }

    #[test]
    fn a_deleted_chat_leaves_the_matches() {
        let mut screen = screen();
        let doomed = item("Doomed", NOW, false, false);
        let id = doomed.chat.id;
        load(&mut screen, vec![doomed], None);
        let (query, generation) = type_and_search(&mut screen, "doom");
        screen.update(Event::FilterAnswered {
            generation,
            query,
            results: answer(vec![chat_hit(id, "Doomed", "x")]),
        });
        screen.remove(id);
        assert!(screen.view(None).sections.is_empty());
    }

    // ----- settled (plan f660f439) -----

    fn settled_item(title: &str, settled_ago: i64, by: ChatSettledBy) -> ChatListItem {
        let mut row = item(title, NOW - 10 * HOUR, false, false);
        row.chat.settled_at = Some(UnixMillis(NOW - settled_ago));
        row.chat.settled_by = Some(by);
        row
    }

    /// Open Settled and answer its first page.
    fn open_settled(screen: &mut ChatListScreen, items: Vec<ChatListItem>, next: Option<Cursor>) {
        let effects = screen.update(Event::SettledToggled);
        let [
            Effect::LoadChats {
                after: None,
                generation,
                view: ListKind::Settled,
                ..
            },
        ] = effects[..]
        else {
            panic!("{effects:?}");
        };
        screen.update(Event::SettledLoaded {
            generation,
            more: false,
            page: Page { items, next },
        });
    }

    fn settled_section(view: &ChatListView) -> &ChatSectionView {
        view.sections
            .iter()
            .find(|s| s.kind == ChatSectionKind::Settled)
            .expect("a Settled section")
    }

    fn row_titles(section: &ChatSectionView) -> Vec<&str> {
        section.rows.iter().map(|r| r.title.as_str()).collect()
    }

    fn snoozed_item(title: &str, until: Option<i64>) -> ChatListItem {
        let mut row = item(title, NOW - 10 * HOUR, false, false);
        row.chat.snoozed_at = Some(UnixMillis(NOW - HOUR));
        row.chat.snoozed_until = until.map(UnixMillis);
        row
    }

    /// Open Snoozed and answer its first page.
    fn open_snoozed(screen: &mut ChatListScreen, items: Vec<ChatListItem>, next: Option<Cursor>) {
        let effects = screen.update(Event::SnoozedToggled);
        let [
            Effect::LoadChats {
                after: None,
                generation,
                view: ListKind::Snoozed,
                ..
            },
        ] = effects[..]
        else {
            panic!("{effects:?}");
        };
        screen.update(Event::SnoozedLoaded {
            generation,
            more: false,
            page: Page { items, next },
        });
    }

    fn snoozed_section(view: &ChatListView) -> &ChatSectionView {
        view.sections
            .iter()
            .find(|s| s.kind == ChatSectionKind::Snoozed)
            .expect("a Snoozed section")
    }

    /// The chat as the daemon answers a snooze until `until`.
    fn snoozed_chat(chat: &Chat, until: Option<i64>) -> Chat {
        Chat {
            settled_at: None,
            settled_by: None,
            snoozed_at: Some(UnixMillis(NOW)),
            snoozed_until: until.map(UnixMillis),
            ..chat.clone()
        }
    }

    fn awake(chat: &Chat) -> Chat {
        Chat {
            snoozed_at: None,
            snoozed_until: None,
            ..chat.clone()
        }
    }

    #[test]
    fn snoozed_is_collapsed_by_default_soonest_first_and_pages_on_its_own() {
        for grouping in ChatGrouping::ALL {
            let mut screen = screen();
            screen.update(Event::GroupingChanged(grouping));
            let active = item("active", NOW - HOUR, false, false);
            let main = Cursor::for_chat(false, active.chat.updated_at, active.chat.id);
            load(&mut screen, vec![active], Some(main.clone()));
            let view = screen.view(None);
            let kinds: Vec<_> = view.sections.iter().map(|s| s.kind).collect();
            assert!(
                kinds.ends_with(&[ChatSectionKind::Settled, ChatSectionKind::Snoozed]),
                "{kinds:?}"
            );
            assert!(snoozed_section(&view).collapsed && snoozed_section(&view).rows.is_empty());

            let soon = snoozed_item("soon", Some(NOW + HOUR));
            let cursor = Cursor::for_chat(false, UnixMillis(NOW + 2 * HOUR), soon.chat.id);
            open_snoozed(
                &mut screen,
                vec![snoozed_item("later", Some(NOW + 2 * HOUR)), soon],
                Some(cursor.clone()),
            );
            let view = screen.view(None);
            assert_eq!(row_titles(snoozed_section(&view)), ["soon", "later"]);
            assert!(!snoozed_section(&view).collapsed && snoozed_section(&view).can_load_more);

            let generation = screen.snoozed.generation;
            assert_eq!(
                screen.update(Event::LoadMoreSnoozed),
                [Effect::LoadChats {
                    after: Some(cursor),
                    generation,
                    view: ListKind::Snoozed,
                    filter: ChatListFilter::default(),
                }]
            );
            screen.update(Event::SnoozedLoaded {
                generation,
                more: true,
                page: Page {
                    items: vec![snoozed_item("never", None)],
                    next: None,
                },
            });
            let view = screen.view(None);
            assert_eq!(
                row_titles(snoozed_section(&view)),
                ["soon", "later", "never"]
            );
            assert!(!snoozed_section(&view).has_more);
            assert!(view.has_more, "the main list keeps its own page");
            assert_eq!(screen.next, Some(main));
            assert!(screen.settled.rows.is_empty() && !screen.settled.open);
        }
    }

    #[test]
    fn the_snoozed_header_counts_what_the_daemon_counts() {
        let mut screen = screen();
        load(&mut screen, Vec::new(), None);
        assert_eq!(snoozed_section(&screen.view(None)).total, None);
        let token = screen.state_count_token;
        screen.update(Event::StateCountsLoaded {
            token,
            counts: ChatCounts {
                snoozed: 7,
                ..ChatCounts::default()
            },
        });
        assert_eq!(snoozed_section(&screen.view(None)).total, Some(7));
    }

    #[test]
    fn a_live_wake_moves_the_row_from_snoozed_to_the_top_of_active() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![item("recent", NOW - HOUR, false, false)],
            None,
        );
        let sleeping = snoozed_item("sleeping", Some(NOW));
        open_snoozed(&mut screen, vec![sleeping.clone()], None);
        let generation = screen.sub_generation;
        let mut woken = sleeping;
        woken.chat = awake(&woken.chat);
        woken.chat.woke_at = Some(UnixMillis(NOW));
        woken.chat.unread = true;
        screen.update(Event::Changed {
            generation,
            item: woken.clone(),
        });
        let view = screen.view(None);
        assert!(snoozed_section(&view).rows.is_empty());
        // Its own last turn is 10 hours old: the wake puts it on top, and it says why.
        assert_eq!(
            titles(&view),
            [(
                "Today".to_owned(),
                vec!["sleeping".to_owned(), "recent".to_owned()]
            )]
        );
        let caption =
            |view: &ChatListView| bare(view)[0].rows[0].caption.as_deref().map(str::to_owned);
        assert_eq!(caption(&view).as_deref(), Some("Snooze over"));
        woken.chat.unread = false;
        screen.update(Event::Changed {
            generation,
            item: woken,
        });
        assert_eq!(caption(&screen.view(None)), None, "read");
    }

    #[test]
    fn snooze_is_a_submenu_and_a_snoozed_row_wakes_or_changes_its_time() {
        let mut screen = screen();
        let row = item("a", NOW - HOUR, false, false);
        let id = row.chat.id;
        load(&mut screen, vec![row], None);
        let actions = |screen: &ChatListScreen| {
            let row = screen.chat(id).cloned().expect("held");
            screen.row_actions(&row)
        };
        let find =
            |actions: &[RowActionView], id: RowAction| actions.iter().find(|a| a.id == id).cloned();
        let snooze = find(&actions(&screen), RowAction::Snooze).expect("Snooze");
        assert_eq!((&*snooze.label, &*snooze.shortcut), ("Snooze", "Z"));
        assert_eq!(snooze.snooze_presets.len(), SnoozePreset::ALL.len());
        assert!(find(&actions(&screen), RowAction::Wake).is_none());

        // `Z` opens the presets as a dialog; choosing one sends the time it stands for.
        let pressed = |screen: &mut ChatListScreen| {
            screen.update(Event::ShortcutPressed {
                key: 'z',
                selected: Some(id),
            })
        };
        assert!(pressed(&mut screen).is_empty());
        let dialog = screen.view(None).snooze.expect("the dialog");
        assert_eq!(dialog.title, "Snooze “a”");
        assert!(dialog.picker.is_none());
        let until = Some(UnixMillis(NOW + HOUR));
        assert_eq!(
            screen.update(Event::SnoozeChosen {
                chat_id: Some(id),
                preset: SnoozePreset::InOneHour,
            }),
            [Effect::SnoozeChat { chat_id: id, until }]
        );
        assert!(screen.view(None).snooze.is_none());

        open_snoozed(&mut screen, Vec::new(), None);
        let chat = screen.chat(id).expect("held").chat.clone();
        screen.update(Event::ChatSnoozed {
            chat: snoozed_chat(&chat, Some(NOW + HOUR)),
        });
        let wake = find(&actions(&screen), RowAction::Wake).expect("Wake");
        assert_eq!(wake.shortcut, "Z");
        let change = find(&actions(&screen), RowAction::Snooze).expect("the presets");
        assert_eq!(change.label, "Change wake time");
        assert!(change.shortcut.is_empty() && !change.snooze_presets.is_empty());
        assert_eq!(pressed(&mut screen), [Effect::WakeChat { chat_id: id }]);
    }

    #[test]
    fn pick_a_time_snoozes_until_the_picked_time_and_not_a_past_one() {
        let mut screen = screen();
        let row = item("a", NOW - HOUR, false, false);
        let id = row.chat.id;
        load(&mut screen, vec![row], None);
        screen.update(Event::SnoozeChosen {
            chat_id: Some(id),
            preset: SnoozePreset::PickTime,
        });
        // NOW is 2027-01-15 08:00 UTC.
        screen.update(Event::SnoozeDateChanged("2027-01-15".to_owned()));
        screen.update(Event::SnoozeTimeChanged("07:59".to_owned()));
        assert!(screen.update(Event::SnoozeSaved).is_empty());
        assert!(screen.view(None).snooze.is_some(), "still open");
        screen.update(Event::SnoozeTimeChanged("08:30".to_owned()));
        assert_eq!(
            screen.update(Event::SnoozeSaved),
            [Effect::SnoozeChat {
                chat_id: id,
                until: Some(UnixMillis(NOW + HOUR / 2)),
            }]
        );
        assert!(screen.view(None).snooze.is_none());
    }

    /// Send `event` (answered by `answer`), then Undo: what the undo sends.
    fn undo_of(screen: &mut ChatListScreen, event: Event, answer: Event) -> Vec<Effect> {
        assert_eq!(screen.update(event).len(), 1);
        let effects = screen.update(answer);
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::ExpireUndo { delay, .. } if *delay == UNDO_WINDOW)),
            "{effects:?}"
        );
        screen.update(Event::UndoTapped)
    }

    #[test]
    fn undoing_a_snooze_or_a_wake_restores_what_the_chat_was() {
        let mut screen = screen();
        let active = item("active", NOW - HOUR, false, false);
        let settled = settled_item("settled", HOUR, ChatSettledBy::User);
        let snoozed = snoozed_item("snoozed", Some(NOW + 5 * HOUR));
        load(&mut screen, vec![active.clone()], None);
        open_settled(&mut screen, vec![settled.clone()], None);
        open_snoozed(&mut screen, vec![snoozed.clone()], None);
        let choose = |chat: &Chat| Event::SnoozeChosen {
            chat_id: Some(chat.id),
            preset: SnoozePreset::UntilWoken,
        };
        let answer = |chat: &Chat| Event::ChatSnoozed {
            chat: snoozed_chat(chat, None),
        };

        let chat_id = active.chat.id;
        let undo = undo_of(&mut screen, choose(&active.chat), answer(&active.chat));
        assert_eq!(undo, [Effect::WakeChat { chat_id }]);
        screen.update(Event::ChatWoken { chat: active.chat });
        assert!(screen.undo.is_none(), "the undo offers no undo");

        // A settled thread is settled again.
        let chat_id = settled.chat.id;
        let undo = undo_of(&mut screen, choose(&settled.chat), answer(&settled.chat));
        assert_eq!(undo, [Effect::SettleChat { chat_id }]);
        screen.update(Event::ChatSettled { chat: settled.chat });
        assert!(screen.undo.is_none());
        assert_eq!(row_titles(settled_section(&screen.view(None))), ["settled"]);

        // A changed wake time and a wake both go back to the old wake time.
        let chat_id = snoozed.chat.id;
        let until = snoozed.chat.snoozed_until;
        let undo = undo_of(&mut screen, choose(&snoozed.chat), answer(&snoozed.chat));
        assert_eq!(undo, [Effect::SnoozeChat { chat_id, until }]);
        screen.update(Event::ChatSnoozed {
            chat: snoozed.chat.clone(),
        });
        let undo = undo_of(
            &mut screen,
            Event::WakeTapped { chat_id, until },
            Event::ChatWoken {
                chat: awake(&snoozed.chat),
            },
        );
        assert_eq!(undo, [Effect::SnoozeChat { chat_id, until }]);
    }

    #[test]
    fn undoing_an_archive_or_a_settle_of_a_snoozed_chat_snoozes_it_again() {
        let mut screen = screen();
        let mut row = snoozed_item("a", Some(NOW + HOUR));
        row.chat.pinned = true;
        let (chat, chat_id, until) = (row.chat.clone(), row.chat.id, row.chat.snoozed_until);
        load(&mut screen, Vec::new(), None);
        open_snoozed(&mut screen, vec![row], None);
        let snooze_again = Effect::SnoozeChat { chat_id, until };

        let mut archived = awake(&chat);
        archived.archived_at = Some(UnixMillis(NOW));
        let undo = undo_of(
            &mut screen,
            Event::ArchiveTapped { chat_id },
            Event::Archived { chat: archived },
        );
        assert_eq!(undo, [Effect::UnarchiveChat { chat_id }]);
        let effects = screen.update(Event::Unarchived { chat: awake(&chat) });
        assert!(effects.contains(&snooze_again), "{effects:?}");
        screen.update(Event::ChatSnoozed { chat: chat.clone() });
        assert!(screen.undo.is_none());

        // Settling unpins too: the undo pins it, then snoozes it.
        let mut settled = awake(&chat);
        settled.pinned = false;
        settled.settled_at = Some(UnixMillis(NOW));
        let undo = undo_of(
            &mut screen,
            Event::SettleTapped { chat_id },
            Event::ChatSettled { chat: settled },
        );
        let pinned = true;
        assert_eq!(undo, [Effect::PinChat { chat_id, pinned }]);
        let effects = screen.update(Event::Updated { chat: awake(&chat) });
        assert!(effects.contains(&snooze_again), "{effects:?}");
    }

    #[test]
    fn dropping_a_row_on_snoozed_asks_until_when_and_out_of_it_wakes_first() {
        let mut screen = screen();
        let work = group("Work", 0);
        let active = item("active", NOW - HOUR, false, false);
        let snoozed = snoozed_item("snoozed", None);
        let (active_id, chat_id) = (active.chat.id, snoozed.chat.id);
        load(&mut screen, vec![active], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        open_snoozed(&mut screen, vec![snoozed.clone()], None);
        let drop_on = |screen: &mut ChatListScreen, chat_id: ChatId, target: ChatDropTarget| {
            screen.update(Event::ChatDropped { chat_id, target })
        };

        assert!(drop_on(&mut screen, active_id, ChatDropTarget::Snoozed).is_empty());
        let dialog = screen.view(None).snooze.expect("the dialog");
        assert_eq!(dialog.chat_id, Some(active_id.to_string()));
        screen.update(Event::SnoozeDialogClosed);
        assert!(drop_on(&mut screen, chat_id, ChatDropTarget::Snoozed).is_empty());
        assert!(screen.view(None).snooze.is_none(), "already there");

        let wake = [Effect::WakeChat { chat_id }];
        let woken = || Event::ChatWoken {
            chat: awake(&snoozed.chat),
        };
        let back = |screen: &mut ChatListScreen| {
            screen.update(Event::Updated {
                chat: snoozed.chat.clone(),
            });
        };
        // Active: woken, with an undo.
        assert_eq!(drop_on(&mut screen, chat_id, ChatDropTarget::Active), wake);
        screen.update(woken());
        assert!(screen.undo.is_some());
        back(&mut screen);
        // Pinned: woken, then pinned.
        assert_eq!(drop_on(&mut screen, chat_id, ChatDropTarget::Pinned), wake);
        let effects = screen.update(woken());
        let pinned = true;
        assert!(
            effects.contains(&Effect::PinChat { chat_id, pinned }),
            "{effects:?}"
        );
        back(&mut screen);
        // A group: woken, then moved into it.
        let group_id = work.id.to_string();
        let target = ChatDropTarget::Group { group_id };
        assert_eq!(drop_on(&mut screen, chat_id, target), wake);
        let effects = screen.update(woken());
        assert!(
            effects.iter().any(|e| matches!(
                e,
                Effect::SetChatGroup { chat_id: id, group_id: Some(g), .. }
                    if *id == chat_id && *g == work.id
            )),
            "{effects:?}"
        );
    }

    #[test]
    fn pinning_or_grouping_a_snoozed_row_from_its_menu_leaves_it_snoozed() {
        let mut screen = screen();
        let work = group("Work", 0);
        let row = snoozed_item("a", None);
        let (chat, chat_id) = (row.chat.clone(), row.chat.id);
        load(&mut screen, Vec::new(), None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        open_snoozed(&mut screen, vec![row], None);
        let effects = screen.update(Event::ChatMoveTapped {
            chat_id,
            group_id: Some(work.id),
        });
        let [Effect::SetChatGroup { token, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        screen.update(Event::ChatMoved {
            token,
            chat: Chat {
                group_id: Some(work.id),
                ..chat
            },
        });
        let view = screen.view(None);
        assert_eq!(row_titles(snoozed_section(&view)), ["a"]);
        assert!(bare(&view)[0].rows.is_empty(), "not in the group");
    }

    #[test]
    fn the_sections_are_pinned_groups_active_with_its_buckets_then_collapsed_settled() {
        let mut screen = screen();
        let work = group("Work", 0);
        load(
            &mut screen,
            vec![
                item("pinned", NOW - HOUR, true, false),
                grouped("grouped", NOW - 2 * HOUR, &work),
                item("today", NOW - 3 * HOUR, false, false),
                item("old", NOW - 30 * DAY_MS, false, false),
            ],
            None,
        );
        with_groups(&mut screen, &[work]);
        let view = screen.view(None);
        let kinds: Vec<_> = view.sections.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                ChatSectionKind::Pinned,
                ChatSectionKind::Group,
                ChatSectionKind::Active,
                ChatSectionKind::Today,
                ChatSectionKind::Older,
                ChatSectionKind::Settled,
                ChatSectionKind::Snoozed
            ]
        );
        // The Active header holds no rows itself; Settled starts collapsed and empty.
        assert!(view.sections[2].rows.is_empty());
        let settled = settled_section(&view);
        assert!(settled.collapsed && settled.rows.is_empty() && !settled.has_more);
        assert_eq!(settled.title, "Settled");
        // Settled chats are not counted among the active rows.
        assert_eq!(view.row_count, 4);
    }

    #[test]
    fn opening_settled_loads_it_newest_settled_first_with_captions_and_pages_on_its_own() {
        let mut screen = screen();
        load(&mut screen, vec![item("a", NOW, false, false)], None);
        let mut by_user = settled_item("by me", 4 * HOUR, ChatSettledBy::User);
        by_user.chat.group_id = Some(ChatGroupId::new_v7());
        open_settled(
            &mut screen,
            vec![
                settled_item("merged", HOUR, ChatSettledBy::PrMerged),
                settled_item("idle", 2 * HOUR, ChatSettledBy::Idle),
                by_user,
            ],
            Some(Cursor::for_chat(
                false,
                UnixMillis(NOW - 4 * HOUR),
                ChatId::new_v7(),
            )),
        );
        let view = screen.view(None);
        let settled = settled_section(&view);
        assert!(!settled.collapsed && settled.has_more && settled.can_load_more);
        assert_eq!(row_titles(settled), ["merged", "idle", "by me"]);
        assert!(settled.rows.iter().all(|r| r.settled));
        assert_eq!(
            settled.rows[0].caption.as_deref(),
            Some("Settled · PR merged")
        );
        assert_eq!(
            settled.rows[1].caption.as_deref(),
            Some("Settled · idle 7 days")
        );
        assert_eq!(settled.rows[2].caption, None, "the user settled it");
        // The main list's paging is untouched, and a settled chat never shows in its group.
        assert!(!view.has_more && view.row_count == 1);
        assert!(bare(&view).iter().all(|s| s.kind != ChatSectionKind::Group));
        // Settled pages by itself.
        let effects = screen.update(Event::LoadMoreSettled);
        let [
            Effect::LoadChats {
                after: Some(_),
                generation,
                view: ListKind::Settled,
                ..
            },
        ] = effects[..]
        else {
            panic!("{effects:?}");
        };
        assert!(settled_section(&screen.view(None)).loading_more);
        assert_eq!(screen.update(Event::LoadMoreSettled), [], "one at a time");
        screen.update(Event::SettledLoaded {
            generation,
            more: true,
            page: Page {
                items: vec![settled_item("older", 5 * HOUR, ChatSettledBy::User)],
                next: None,
            },
        });
        let view = screen.view(None);
        assert_eq!(
            row_titles(settled_section(&view)),
            ["merged", "idle", "by me", "older"]
        );
        assert!(!settled_section(&view).has_more);
        // Closing and reopening does not reload it.
        screen.update(Event::SettledToggled);
        assert!(settled_section(&screen.view(None)).collapsed);
        assert_eq!(screen.update(Event::SettledToggled), []);
    }

    #[test]
    fn a_reload_follows_settled_only_once_it_was_opened() {
        let mut screen = screen();
        let effects = screen.update(Event::Opened);
        assert_eq!(effects.len(), 4, "Settled is not loaded until it is opened");
        let generation = screen.generation;
        screen.update(Event::Loaded {
            generation,
            more: false,
            page: Page {
                items: Vec::new(),
                next: None,
            },
        });
        open_settled(&mut screen, Vec::new(), None);
        let effects = screen.update(Event::Refresh);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats {
                view: ListKind::Settled,
                after: None,
                ..
            }
        )));
        // An older answer for Settled is dropped.
        let stale = screen.settled.generation - 1;
        screen.update(Event::SettledLoaded {
            generation: stale,
            more: false,
            page: Page {
                items: vec![settled_item("stale", HOUR, ChatSettledBy::User)],
                next: None,
            },
        });
        assert!(screen.settled.rows.is_empty());
    }

    fn finished(title: &str) -> ChatListItem {
        let mut row = item(title, NOW - HOUR, false, false);
        row.detail.latest_turn = Some(TurnStatus::Completed);
        row
    }

    fn regenerate_entry(screen: &ChatListScreen, id: ChatId) -> RowActionView {
        let view = screen.view(Some(id));
        view.sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .find(|row| row.id == id.to_string())
            .and_then(|row| {
                row.actions
                    .iter()
                    .find(|a| a.id == RowAction::RegenerateTitle)
                    .cloned()
            })
            .expect("the entry")
    }

    #[test]
    fn regenerate_title_is_offered_after_a_finished_turn_and_shows_it_works() {
        let mut screen = screen();
        let done = finished("done");
        let fresh = item("fresh", NOW - 2 * HOUR, false, false);
        let (done_id, fresh_id) = (done.chat.id, fresh.chat.id);
        load(&mut screen, vec![done, fresh], None);
        let entry = regenerate_entry(&screen, done_id);
        assert_eq!(
            (entry.label.as_str(), entry.shortcut.as_str(), entry.enabled),
            ("Regenerate title", "E", true)
        );
        assert!(
            !regenerate_entry(&screen, fresh_id).enabled,
            "a thread with no finished turn has nothing to title"
        );
        assert!(
            screen
                .update(Event::ShortcutPressed {
                    key: 'e',
                    selected: Some(fresh_id)
                })
                .is_empty()
        );
        let effects = screen.update(Event::ShortcutPressed {
            key: 'e',
            selected: Some(done_id),
        });
        assert_eq!(effects, [Effect::RegenerateTitle { chat_id: done_id }]);
        let working = regenerate_entry(&screen, done_id);
        assert_eq!(working.label, "Regenerating title…");
        assert!(!working.enabled);
        assert_eq!(screen.title_regeneration(done_id), (false, true));
        // Asking again while it works starts nothing.
        assert!(
            screen
                .update(Event::RegenerateTitleTapped { chat_id: done_id })
                .is_empty()
        );
    }

    #[test]
    fn a_regenerated_title_replaces_the_row_and_a_failure_offers_retry() {
        let mut screen = screen();
        let done = finished("typed by me");
        let id = done.chat.id;
        load(&mut screen, vec![done.clone()], None);
        screen.update(Event::RegenerateTitleTapped { chat_id: id });
        let mut renamed = done.chat.clone();
        renamed.title = "Generated".to_owned();
        screen.update(Event::TitleRegenerated { chat: renamed });
        assert_eq!(
            screen.chat(id).map(|r| r.chat.title.as_str()),
            Some("Generated")
        );
        assert_eq!(screen.title_regeneration(id), (true, false));

        screen.update(Event::RegenerateTitleTapped { chat_id: id });
        let effects = screen.update(Event::TitleRegenerateFailed {
            chat_id: id,
            message: Some("text generation is off".to_owned()),
        });
        assert_eq!(screen.title_regeneration(id), (true, false));
        let [Effect::Toast(toast)] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let retry = toast.0.actions.iter().find_map(|a| match &a.action {
            crate::toasts::ToastAction::Retry { intent, target } => Some((intent, target)),
            _ => None,
        });
        assert_eq!(
            retry,
            Some((
                &Box::new(Intent::ChatRowAction {
                    chat_id: id.to_string(),
                    action: RowAction::RegenerateTitle,
                }),
                &RetryTarget::Chat(id)
            ))
        );
    }

    #[test]
    fn settle_and_reactivate_are_row_actions_with_the_archive_undo() {
        let mut screen = screen();
        let target = item("keep me", NOW - HOUR, false, false);
        let id = target.chat.id;
        load(
            &mut screen,
            vec![target.clone(), item("other", NOW - 2 * HOUR, false, false)],
            None,
        );
        // `S` is the shortcut of Settle; the menu offers it before Archive.
        let view = screen.view(Some(id));
        let actions: Vec<RowAction> = bare(&view)[0].rows[0]
            .actions
            .iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(
            actions[7..],
            [
                RowAction::Settle,
                RowAction::Snooze,
                RowAction::AutoSettle,
                RowAction::Archive,
                RowAction::Delete
            ]
        );
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 's',
                selected: Some(id)
            }),
            [Effect::SettleChat { chat_id: id }]
        );
        let mut settled = target.chat.clone();
        settled.settled_at = Some(UnixMillis(NOW));
        settled.settled_by = Some(ChatSettledBy::User);
        let effects = screen.update(Event::ChatSettled {
            chat: settled.clone(),
        });
        assert_eq!(
            effects,
            [Effect::ExpireUndo {
                token: 1,
                delay: UNDO_WINDOW
            }]
        );
        let view = screen.view(None);
        assert_eq!(view.row_count, 1, "it left Active");
        assert_eq!(view.undo.expect("undo").message, "Settled “keep me”");
        // Settled was never opened, so the row is not listed there yet.
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        // Undo reactivates it, and the answer brings it back to Active.
        screen.update(Event::SettledToggled);
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::UnsettleChat { chat_id: id }]
        );
        let mut back = settled.clone();
        back.settled_at = None;
        back.settled_by = None;
        screen.update(Event::ChatUnsettled { chat: back.clone() });
        let view = screen.view(None);
        assert_eq!(view.row_count, 2);
        assert!(view.undo.is_none(), "an undo is not undoable");
    }

    #[test]
    fn reactivate_offers_an_undo_that_settles_again() {
        let mut screen = screen();
        let row = settled_item("parked", HOUR, ChatSettledBy::Idle);
        let id = row.chat.id;
        load(&mut screen, Vec::new(), None);
        open_settled(&mut screen, vec![row.clone()], None);
        let view = screen.view(None);
        let actions = &settled_section(&view).rows[0].actions;
        assert!(
            actions
                .iter()
                .any(|a| a.id == RowAction::Reactivate && a.shortcut == "S")
        );
        assert!(actions.iter().all(|a| a.id != RowAction::Settle));
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::Reactivate
            }),
            [Effect::UnsettleChat { chat_id: id }]
        );
        let mut back = row.chat.clone();
        back.settled_at = None;
        back.settled_by = None;
        let effects = screen.update(Event::ChatUnsettled { chat: back });
        assert!(matches!(effects[..], [Effect::ExpireUndo { .. }]));
        let view = screen.view(None);
        assert_eq!(view.undo.expect("undo").message, "Reactivated “parked”");
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        assert_eq!(screen.view(None).row_count, 1);
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::SettleChat { chat_id: id }]
        );
    }

    #[test]
    fn the_auto_settle_toggle_flips_the_chat_setting() {
        let mut screen = screen();
        let row = item("a", NOW, false, false);
        let id = row.chat.id;
        load(&mut screen, vec![row.clone()], None);
        let view = screen.view(None);
        let toggle = bare(&view)[0].rows[0]
            .actions
            .iter()
            .find(|a| a.id == RowAction::AutoSettle)
            .cloned()
            .expect("the toggle");
        assert_eq!(
            (toggle.label.as_str(), toggle.shortcut.as_str()),
            ("Auto-settle", "T")
        );
        assert_eq!(toggle.checked, Some(true));
        assert_eq!(
            screen.update(Event::ActionTapped {
                chat_id: id,
                action: RowAction::AutoSettle
            }),
            [Effect::SetAutoSettle {
                chat_id: id,
                auto_settle: false
            }]
        );
        let mut off = row.chat.clone();
        off.auto_settle = false;
        screen.update(Event::Updated { chat: off });
        let view = screen.view(None);
        let toggle = bare(&view)[0].rows[0]
            .actions
            .iter()
            .find(|a| a.id == RowAction::AutoSettle)
            .cloned()
            .expect("the toggle");
        assert_eq!(toggle.checked, Some(false));
        assert_eq!(
            screen.update(Event::ShortcutPressed {
                key: 't',
                selected: Some(id)
            }),
            [Effect::SetAutoSettle {
                chat_id: id,
                auto_settle: true
            }]
        );
        screen.set_online(false);
        assert_eq!(
            screen.update(Event::AutoSettleTapped {
                chat_id: id,
                auto_settle: true
            }),
            []
        );
    }

    #[test]
    fn pinning_or_grouping_a_settled_chat_is_one_call_the_daemon_reactivates_on() {
        let mut screen = screen();
        let work = group("Work", 0);
        let row = settled_item("parked", HOUR, ChatSettledBy::User);
        let id = row.chat.id;
        load(&mut screen, Vec::new(), None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        open_settled(&mut screen, vec![row.clone()], None);
        assert_eq!(
            screen.update(Event::PinTapped {
                chat_id: id,
                pinned: true
            }),
            [Effect::PinChat {
                chat_id: id,
                pinned: true
            }]
        );
        // The daemon's answer is the reactivated, pinned chat: it leaves Settled for Pinned.
        let mut pinned = row.chat.clone();
        pinned.settled_at = None;
        pinned.settled_by = None;
        pinned.pinned = true;
        screen.update(Event::Updated { chat: pinned });
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        assert_eq!(screen.view(None).row_count, 1);
        // Into a group: one move, no reactivation first.
        screen.update(Event::ChatSettled {
            chat: row.chat.clone(),
        });
        let effects = screen.update(Event::ChatMoveTapped {
            chat_id: id,
            group_id: Some(work.id),
        });
        assert!(
            matches!(effects[..], [Effect::SetChatGroup { chat_id, group_id: Some(g), .. }] if chat_id == id && g == work.id),
            "{effects:?}"
        );
        let mut grouped = row.chat.clone();
        grouped.settled_at = None;
        grouped.settled_by = None;
        grouped.group_id = Some(work.id);
        screen.update(Event::Updated { chat: grouped });
        assert!(
            group_view_of(&screen.view(None), work.id).is_some_and(|g| row_titles(g) == ["parked"])
        );
    }

    #[test]
    fn undoing_a_settle_of_a_pinned_chat_pins_it_again() {
        let mut screen = screen();
        let target = item("pinned one", NOW - HOUR, true, false);
        let id = target.chat.id;
        load(&mut screen, vec![target.clone()], None);
        screen.update(Event::SettleTapped { chat_id: id });
        // The daemon unpins on settle.
        let mut settled = target.chat.clone();
        settled.pinned = false;
        settled.settled_at = Some(UnixMillis(NOW));
        settled.settled_by = Some(ChatSettledBy::User);
        screen.update(Event::ChatSettled { chat: settled });
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::PinChat {
                chat_id: id,
                pinned: true
            }]
        );
        // An unpinned chat's undo is a plain reactivation.
        let plain = item("plain", NOW - 2 * HOUR, false, false);
        let plain_id = plain.chat.id;
        let mut screen = self::screen();
        load(&mut screen, vec![plain.clone()], None);
        screen.update(Event::SettleTapped { chat_id: plain_id });
        let mut settled = plain.chat.clone();
        settled.settled_at = Some(UnixMillis(NOW));
        settled.settled_by = Some(ChatSettledBy::User);
        screen.update(Event::ChatSettled { chat: settled });
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::UnsettleChat { chat_id: plain_id }]
        );
    }

    /// Three pinned rows in the order a, b, c, and a fourth, unpinned one.
    fn pin_rig() -> (ChatListScreen, [ChatId; 4]) {
        let mut screen = screen();
        let mut rows = Vec::new();
        for (n, pinned) in [true, true, true, false].into_iter().enumerate() {
            let mut row = item(
                &format!("row {n}"),
                NOW - HOUR * (n as i64 + 1),
                pinned,
                false,
            );
            row.chat.pin_order = pinned.then_some(1000 * (n as i64 + 1));
            rows.push(row);
        }
        let ids = [0, 1, 2, 3].map(|n| rows[n].chat.id);
        load(&mut screen, rows, None);
        (screen, ids)
    }

    fn pinned_titles(screen: &ChatListScreen) -> Vec<String> {
        let view = screen.view(None);
        view.sections
            .iter()
            .filter(|s| s.kind == ChatSectionKind::Pinned)
            .flat_map(|s| s.rows.iter().map(|r| r.title.clone()))
            .collect()
    }

    #[test]
    fn the_pinned_section_follows_pin_order_whatever_the_rows_order() {
        let (mut screen, ids) = pin_rig();
        assert_eq!(pinned_titles(&screen), ["row 0", "row 1", "row 2"]);
        // Another client moved row 2 to the top: its change arrives on the stream.
        let mut moved = screen.chat(ids[2]).expect("row").clone();
        moved.chat.pin_order = Some(0);
        screen.update(Event::Changed {
            generation: screen.sub_generation(),
            item: moved,
        });
        assert_eq!(pinned_titles(&screen), ["row 2", "row 0", "row 1"]);
    }

    #[test]
    fn dropping_a_pinned_row_on_another_takes_its_place_and_a_refusal_puts_it_back() {
        let (mut screen, ids) = pin_rig();
        let effects = screen.update(Event::PinPlaced {
            chat_id: ids[0],
            target_id: ids[2],
        });
        assert_eq!(pinned_titles(&screen), ["row 1", "row 2", "row 0"]);
        let [
            Effect::PlacePins {
                token,
                pin,
                ids: sent,
            },
        ] = effects.as_slice()
        else {
            panic!("one effect: {effects:?}");
        };
        assert_eq!((*pin, sent.clone()), (None, vec![ids[1], ids[2], ids[0]]));
        screen.update(Event::GroupFailed {
            token: *token,
            message: Some("refused".to_owned()),
        });
        assert_eq!(pinned_titles(&screen), ["row 0", "row 1", "row 2"]);
    }

    #[test]
    fn dropping_an_unpinned_row_between_pins_pins_it_there() {
        let (mut screen, ids) = pin_rig();
        let effects = screen.update(Event::PinPlaced {
            chat_id: ids[3],
            target_id: ids[1],
        });
        assert_eq!(pinned_titles(&screen), ["row 0", "row 3", "row 1", "row 2"]);
        let [
            Effect::PlacePins {
                token,
                pin,
                ids: sent,
            },
        ] = effects.as_slice()
        else {
            panic!("one effect: {effects:?}");
        };
        assert_eq!(*pin, Some(ids[3]));
        assert_eq!(sent, &vec![ids[0], ids[3], ids[1], ids[2]]);
        screen.update(Event::GroupFailed {
            token: *token,
            message: None,
        });
        assert_eq!(pinned_titles(&screen), ["row 0", "row 1", "row 2"]);
    }

    #[test]
    fn undoing_an_unpin_pins_the_chat_back_where_it_sat() {
        let (mut screen, ids) = pin_rig();
        assert_eq!(
            screen.update(Event::PinTapped {
                chat_id: ids[1],
                pinned: false
            }),
            [Effect::PinChat {
                chat_id: ids[1],
                pinned: false
            }]
        );
        let mut unpinned = screen.chat(ids[1]).expect("row").chat.clone();
        unpinned.pinned = false;
        unpinned.pin_order = None;
        screen.update(Event::Unpinned { chat: unpinned });
        assert_eq!(pinned_titles(&screen), ["row 0", "row 2"]);
        let view = screen.view(None);
        assert_eq!(
            view.undo.as_ref().map(|u| u.message.as_str()),
            Some("Unpinned “row 1”")
        );
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::RepinChat {
                chat_id: ids[1],
                ids: vec![ids[0], ids[1], ids[2]]
            }]
        );
    }

    #[test]
    fn undoing_an_archive_of_a_settled_chat_settles_it_again() {
        let mut screen = screen();
        let row = settled_item("parked", HOUR, ChatSettledBy::Idle);
        let id = row.chat.id;
        load(&mut screen, Vec::new(), None);
        open_settled(&mut screen, vec![row.clone()], None);
        assert_eq!(
            screen.update(Event::ArchiveTapped { chat_id: id }),
            [Effect::ArchiveChat { chat_id: id }]
        );
        let mut archived = row.chat.clone();
        archived.settled_at = None;
        archived.settled_by = None;
        archived.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Archived {
            chat: archived.clone(),
        });
        assert_eq!(
            screen.update(Event::UndoTapped),
            [Effect::UnarchiveChat { chat_id: id }]
        );
        // The unarchive went through: settle it again, with no new undo offered for that.
        let mut back = archived;
        back.archived_at = None;
        assert_eq!(
            without_counts(screen.update(Event::Unarchived { chat: back.clone() })),
            [Effect::SettleChat { chat_id: id }]
        );
        let mut settled = back;
        settled.settled_at = Some(UnixMillis(NOW));
        settled.settled_by = Some(ChatSettledBy::User);
        screen.update(Event::ChatSettled { chat: settled });
        assert!(screen.view(None).undo.is_none());
        // An archive of an active chat is undone by the plain unarchive.
        let active = item("active", NOW - HOUR, false, false);
        let active_id = active.chat.id;
        let mut screen = self::screen();
        load(&mut screen, vec![active.clone()], None);
        screen.update(Event::ArchiveTapped { chat_id: active_id });
        let mut archived = active.chat.clone();
        archived.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Archived { chat: archived });
        screen.update(Event::UndoTapped);
        assert_eq!(
            without_counts(screen.update(Event::Unarchived { chat: active.chat })),
            []
        );
    }

    #[test]
    fn dropping_a_row_on_settled_settles_and_out_of_settled_reactivates() {
        let mut screen = screen();
        let work = group("Work", 0);
        let plain = item("plain", NOW - HOUR, false, false);
        let pinned = item("pinned", NOW - 2 * HOUR, true, false);
        let parked = settled_item("parked", HOUR, ChatSettledBy::User);
        let (plain_id, pinned_id, parked_id) = (plain.chat.id, pinned.chat.id, parked.chat.id);
        load(&mut screen, vec![plain, pinned], None);
        with_groups(&mut screen, std::slice::from_ref(&work));
        open_settled(&mut screen, vec![parked], None);
        // In: Settled settles; a row already there stays.
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: plain_id,
                target: ChatDropTarget::Settled
            }),
            [Effect::SettleChat { chat_id: plain_id }]
        );
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: parked_id,
                target: ChatDropTarget::Settled
            }),
            []
        );
        // Out: Active reactivates; Pinned and a group reactivate and pin or group in one call.
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: parked_id,
                target: ChatDropTarget::Active
            }),
            [Effect::UnsettleChat { chat_id: parked_id }]
        );
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: parked_id,
                target: ChatDropTarget::Pinned
            }),
            [Effect::PinChat {
                chat_id: parked_id,
                pinned: true
            }]
        );
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: parked_id,
                target: ChatDropTarget::Group {
                    group_id: work.id.to_string()
                },
            }),
            [Effect::SetChatGroup {
                token: 1,
                chat_id: parked_id,
                group_id: Some(work.id)
            }]
        );
        // An active row dropped on Active leaves Pinned.
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: pinned_id,
                target: ChatDropTarget::Active
            }),
            [Effect::PinChat {
                chat_id: pinned_id,
                pinned: false
            }]
        );
        // Offline it waits (`offline/tests.rs`); Pinned needs the daemon.
        screen.set_online(false);
        assert_eq!(
            screen.update(Event::ChatDropped {
                chat_id: plain_id,
                target: ChatDropTarget::Pinned
            }),
            []
        );
    }

    #[test]
    fn live_events_move_rows_between_active_and_settled() {
        let mut screen = screen();
        let row = item("moving", NOW - HOUR, false, false);
        let id = row.chat.id;
        load(
            &mut screen,
            vec![row.clone(), item("stay", NOW - 2 * HOUR, false, false)],
            None,
        );
        let sub = screen.sub_generation;
        // Settled is closed: the settled event only takes the row out of Active.
        let mut settled = row.chat.clone();
        settled.settled_at = Some(UnixMillis(NOW));
        settled.settled_by = Some(ChatSettledBy::PrMerged);
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                detail: Default::default(),
                chat: settled.clone(),
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert_eq!(screen.view(None).row_count, 1);
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        // Opened, the first page has it; a later event updates it in place.
        open_settled(
            &mut screen,
            vec![ChatListItem {
                detail: Default::default(),
                chat: settled.clone(),
                running: false,
                attention: ChatAttention::Idle,
            }],
            None,
        );
        assert_eq!(row_titles(settled_section(&screen.view(None))), ["moving"]);
        // Reactivated (a question reactivates a settled chat): back in Active, out of Settled.
        let mut active = settled.clone();
        active.settled_at = None;
        active.settled_by = None;
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                detail: Default::default(),
                chat: active,
                running: false,
                attention: ChatAttention::NeedsInput,
            },
        });
        assert_eq!(screen.view(None).row_count, 2);
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        // Settled again with Settled open: it appears at once, first.
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                detail: Default::default(),
                chat: settled,
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert_eq!(screen.view(None).row_count, 1);
        assert_eq!(row_titles(settled_section(&screen.view(None))), ["moving"]);
        // Archived: gone from both lists.
        let mut archived = screen.settled.rows[0].chat.clone();
        archived.archived_at = Some(UnixMillis(NOW));
        screen.update(Event::Changed {
            generation: sub,
            item: ChatListItem {
                detail: Default::default(),
                chat: archived,
                running: false,
                attention: ChatAttention::Idle,
            },
        });
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        assert!(screen.chat(id).is_none());
    }

    #[test]
    fn deleting_a_settled_chat_removes_it_and_a_failure_puts_it_back() {
        let mut screen = screen();
        let row = settled_item("parked", HOUR, ChatSettledBy::User);
        let id = row.chat.id;
        load(&mut screen, Vec::new(), None);
        open_settled(&mut screen, vec![row], None);
        assert_eq!(
            screen.update(Event::DeleteTapped { chat_id: id }),
            [Effect::DeleteChat { chat_id: id }]
        );
        assert!(settled_section(&screen.view(None)).rows.is_empty());
        screen.update(Event::DeleteFailed {
            chat_id: id,
            message: None,
        });
        assert_eq!(row_titles(settled_section(&screen.view(None))), ["parked"]);
    }

    #[test]
    fn matches_badge_a_settled_chat_loaded_or_not() {
        let mut screen = screen();
        let loaded = settled_item("Loaded settled", HOUR, ChatSettledBy::PrMerged);
        let loaded_id = loaded.chat.id;
        load(
            &mut screen,
            vec![item("Active one", NOW, false, false)],
            None,
        );
        open_settled(&mut screen, vec![loaded], None);
        let (query, generation) = type_and_search(&mut screen, "needle");
        let unloaded = settled_item("Unloaded settled", 2 * HOUR, ChatSettledBy::Idle);
        let unloaded_id = unloaded.chat.id;
        let effects = screen.update(Event::FilterAnswered {
            generation,
            query,
            results: answer(vec![
                chat_hit(loaded_id, "Loaded settled", "a"),
                chat_hit(unloaded_id, "Unloaded settled", "b"),
            ]),
        });
        // Only the chat the list has not loaded is asked about.
        assert_eq!(
            effects,
            [Effect::ResolveChatHits {
                ids: vec![unloaded_id]
            }]
        );
        let view = screen.view(None);
        assert!(view.sections[0].rows[0].settled);
        assert!(!view.sections[0].rows[1].settled, "not known yet");
        screen.update(Event::HitsResolved {
            chats: vec![unloaded.chat],
        });
        let view = screen.view(None);
        let rows = &view.sections[0].rows;
        assert!(rows[0].settled && rows[1].settled);
        assert_eq!(rows[1].caption.as_deref(), Some("Settled · idle 7 days"));
        // A settled chat stays among the matches when it changes; an archived one leaves.
        let mut archived = screen.settled.rows[0].chat.clone();
        archived.archived_at = Some(UnixMillis(NOW));
        screen.upsert(ChatListItem {
            detail: Default::default(),
            chat: archived,
            running: false,
            attention: ChatAttention::Idle,
        });
        assert_eq!(screen.view(None).sections[0].rows.len(), 1);
    }

    #[test]
    fn the_archived_view_has_no_settled_section() {
        let mut screen = screen();
        load(&mut screen, Vec::new(), None);
        open_settled(
            &mut screen,
            vec![settled_item("parked", HOUR, ChatSettledBy::User)],
            None,
        );
        screen.update(Event::ArchivedToggled);
        assert!(
            screen
                .view(None)
                .sections
                .iter()
                .all(|s| s.kind != ChatSectionKind::Settled)
        );
        assert_eq!(screen.update(Event::SettledToggled), []);
        let mut row = item("old", NOW, false, false);
        row.chat.archived_at = Some(UnixMillis(NOW));
        let effects = screen.update(Event::Opened);
        assert!(effects.iter().all(|e| !matches!(
            e,
            Effect::LoadChats {
                view: ListKind::Settled,
                ..
            }
        )));
        let _ = row;
        // Back in the list, Settled is still open and loads again.
        let effects = screen.update(Event::ArchivedToggled);
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats {
                view: ListKind::Settled,
                after: None,
                ..
            }
        )));
    }

    fn with_state(
        title: &str,
        attention: ChatAttention,
        running: bool,
        activity: Option<ChatActivity>,
        latest: Option<TurnStatus>,
    ) -> ChatListItem {
        let mut row = item(title, NOW - 1000, false, running);
        row.attention = attention;
        row.detail = ChatRowDetail {
            latest_turn: latest,
            activity,
            place: Some(ChatPlace {
                project: Some("Platform".to_owned()),
                branch: Some("feat/x".to_owned()),
                ..ChatPlace::default()
            }),
            ..ChatRowDetail::default()
        };
        row
    }

    /// The same cases `chat_states` is tested with (crates/store/tests/it/chat_states.rs): a thread
    /// whose own turn ended while a thread below it runs is Working; a prompt below still wins.
    #[test]
    fn a_thread_waiting_on_running_threads_is_working_and_says_how_many() {
        let mut parent = with_state(
            "p",
            ChatAttention::Idle,
            false,
            None,
            Some(TurnStatus::Completed),
        );
        assert_eq!(row_state(&parent), ChatRowState::Idle);
        parent.detail.running_below = 1;
        assert_eq!(row_state(&parent), ChatRowState::Working);
        let summary = row_summary(&parent, ChatRowState::Working);
        assert_eq!(summary.line, "Waiting on 1 agent");
        parent.detail.running_below = 3;
        assert_eq!(
            row_summary(&parent, row_state(&parent)).line,
            "Waiting on 3 agents"
        );
        // Its own turn is not running: Stop and the composer follow `running`, which stays false.
        assert!(!parent.running);
        // A child that needs approval makes the parent Needs you.
        parent.attention = ChatAttention::NeedsApproval;
        assert_eq!(row_state(&parent), ChatRowState::NeedsYou);
        // The last child ends: back to its own state.
        parent.attention = ChatAttention::Idle;
        parent.detail.running_below = 0;
        assert_eq!(row_state(&parent), ChatRowState::Idle);
    }

    fn row<'a>(view: &'a ChatListView, title: &str) -> &'a ChatRowView {
        view.sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .find(|r| r.title == title)
            .expect("row")
    }

    #[test]
    fn the_state_is_derived_from_attention_the_running_turn_and_the_latest_outcome() {
        let waiting = with_state("a", ChatAttention::NeedsApproval, true, None, None);
        assert_eq!(row_state(&waiting), ChatRowState::NeedsYou);
        let asking = with_state("q", ChatAttention::NeedsInput, true, None, None);
        assert_eq!(row_state(&asking), ChatRowState::NeedsYou);
        let working = with_state("w", ChatAttention::Working, true, None, None);
        assert_eq!(row_state(&working), ChatRowState::Working);
        // Running with nothing pending is working, whatever the attention says.
        let mut running = item("r", NOW, false, false);
        running.running = true;
        assert_eq!(row_state(&running), ChatRowState::Working);

        let mut failed = with_state(
            "f",
            ChatAttention::Idle,
            false,
            None,
            Some(TurnStatus::Failed),
        );
        failed.chat.unread = true;
        assert_eq!(row_state(&failed), ChatRowState::NeedsYou);
        failed.detail.latest_turn = Some(TurnStatus::Interrupted);
        assert_eq!(
            row_state(&failed),
            ChatRowState::NeedsYou,
            "lost counts too"
        );
        // Looking at it clears the failure.
        failed.chat.unread = false;
        assert_eq!(row_state(&failed), ChatRowState::Idle);

        let mut done = with_state(
            "d",
            ChatAttention::Idle,
            false,
            None,
            Some(TurnStatus::Completed),
        );
        done.chat.unread = true;
        assert_eq!(row_state(&done), ChatRowState::Idle);
        done.chat.settled_at = Some(UnixMillis(NOW));
        assert_eq!(row_state(&done), ChatRowState::Idle, "settled is idle");
        done.chat.archived_at = Some(UnixMillis(NOW));
        assert_eq!(row_state(&done), ChatRowState::Archived);
        // Archived wins over everything.
        let mut gone = waiting;
        gone.chat.archived_at = Some(UnixMillis(NOW));
        assert_eq!(row_state(&gone), ChatRowState::Archived);
    }

    #[test]
    fn a_finished_thread_with_unlooked_files_is_to_review_with_a_review_action() {
        let mut item = with_state(
            "r",
            ChatAttention::Idle,
            false,
            None,
            Some(TurnStatus::Completed),
        );
        assert_eq!(row_state(&item), ChatRowState::Idle);
        item.detail.unreviewed_files = 2;
        assert_eq!(row_state(&item), ChatRowState::ToReview);
        let summary = row_summary(&item, ChatRowState::ToReview);
        assert_eq!(summary.action, Some(ChatInlineAction::Review));
        assert_eq!(summary.lead, "Done");
        // Running, waiting, failed-and-unread and settled threads are not to review.
        let mut working = item.clone();
        working.running = true;
        assert_eq!(row_state(&working), ChatRowState::Working);
        let mut settled = item.clone();
        settled.chat.settled_at = Some(UnixMillis(NOW));
        assert_eq!(row_state(&settled), ChatRowState::Idle);
        let mut failed = item.clone();
        failed.detail.latest_turn = Some(TurnStatus::Failed);
        assert_eq!(row_state(&failed), ChatRowState::Idle);
        failed.chat.unread = true;
        assert_eq!(row_state(&failed), ChatRowState::NeedsYou);

        // Grouped by status it has a section of its own, and its tab keeps it.
        let mut screen = ChatListScreen::new(Clock::fixed(NOW));
        screen.set_online(true);
        screen.rows = vec![item.clone()];
        screen.grouping = ChatGrouping::Status;
        let kinds: Vec<_> = screen.view(None).sections.iter().map(|s| s.kind).collect();
        assert!(kinds.contains(&ChatSectionKind::ToReview));
        screen.tab = ChatTab::ToReview;
        assert!(screen.passes_filters(&item));
        let mut seen = item;
        seen.detail.unreviewed_files = 0;
        assert!(!screen.passes_filters(&seen));
        assert_eq!(ChatTab::ToReview.label(), "To review");
    }

    #[test]
    fn a_row_says_what_the_agent_does_or_asks_and_offers_the_inline_action() {
        let mut screen = screen();
        let mut failed = with_state(
            "failed",
            ChatAttention::Idle,
            false,
            ChatActivity::outcome(Some(TurnStatus::Failed), Some("boom")),
            Some(TurnStatus::Failed),
        );
        failed.chat.unread = true;
        let mut lost = with_state(
            "lost",
            ChatAttention::Idle,
            false,
            ChatActivity::outcome(Some(TurnStatus::Interrupted), None),
            Some(TurnStatus::Interrupted),
        );
        lost.chat.unread = true;
        load(
            &mut screen,
            vec![
                with_state(
                    "editing",
                    ChatAttention::Working,
                    true,
                    Some(ChatActivity::tool(
                        "Edit",
                        &serde_json::json!({"file_path": "a.rs"}),
                    )),
                    Some(TurnStatus::Running),
                ),
                with_state(
                    "approve",
                    ChatAttention::NeedsApproval,
                    true,
                    Some(ChatActivity::approval(
                        "Bash",
                        &serde_json::json!({"command": "ls"}),
                        None,
                        None,
                    )),
                    Some(TurnStatus::Running),
                ),
                with_state(
                    "ask",
                    ChatAttention::NeedsInput,
                    true,
                    Some(ChatActivity::question("Which one?")),
                    Some(TurnStatus::Running),
                ),
                failed,
                lost,
                with_state(
                    "done",
                    ChatAttention::Idle,
                    false,
                    ChatActivity::outcome(Some(TurnStatus::Completed), Some("All set")),
                    Some(TurnStatus::Completed),
                ),
            ],
            None,
        );
        let view = screen.view(None);
        let editing = row(&view, "editing");
        assert_eq!(
            (editing.state, editing.lead.as_str(), editing.line.as_str()),
            (ChatRowState::Working, "Editing", "a.rs")
        );
        assert_eq!(editing.inline_action, None);
        assert_eq!(editing.project.as_deref(), Some("Platform"));
        assert_eq!(editing.branch.as_deref(), Some("feat/x"));

        let approve = row(&view, "approve");
        assert_eq!(approve.state, ChatRowState::NeedsYou);
        assert_eq!(
            (approve.lead.as_str(), approve.line.as_str()),
            ("Approval", "Bash \u{b7} ls")
        );
        let action = approve.inline_action.clone().expect("action");
        assert_eq!(action.action, ChatInlineAction::Approve);
        assert_eq!(action.chat_id, approve.id);

        let ask = row(&view, "ask");
        assert_eq!(
            (ask.lead.as_str(), ask.line.as_str()),
            ("Question", "Which one?")
        );
        assert_eq!(
            ask.inline_action.clone().map(|a| a.action),
            Some(ChatInlineAction::Reply)
        );

        let failed = row(&view, "failed");
        assert_eq!(
            (failed.lead.as_str(), failed.line.as_str()),
            ("Failed", "boom")
        );
        assert_eq!(failed.tone, Tone::Danger);
        let lost = row(&view, "lost");
        assert_eq!(lost.lead, "Lost");
        assert_eq!(lost.tone, Tone::Danger);
        assert_eq!(lost.line, "The daemon stopped mid-turn");

        let done = row(&view, "done");
        assert_eq!(
            (done.lead.as_str(), done.line.as_str()),
            ("Done", "All set")
        );
        assert_eq!(done.inline_action, None);

        // The row's status is the state, never the command at work; a failed turn says so.
        let statuses: Vec<(&str, &str)> = ["editing", "approve", "ask", "failed", "lost", "done"]
            .iter()
            .map(|title| (*title, row(&view, title).status.as_str()))
            .collect();
        assert_eq!(
            statuses,
            [
                ("editing", "Working"),
                ("approve", "Needs you"),
                ("ask", "Needs you"),
                ("failed", "Failed"),
                ("lost", "Lost"),
                ("done", "Idle"),
            ]
        );
    }

    #[test]
    fn the_toolbar_marks_a_group_or_sort_that_is_not_the_default() {
        let mut screen = screen();
        load(&mut screen, vec![], None);
        let view = screen.view(None);
        assert!(!view.grouping_active && !view.sort_active);
        screen.update(Event::GroupingChanged(ChatGrouping::Status));
        let view = screen.view(None);
        assert!(view.grouping_active && !view.sort_active);
    }

    #[test]
    fn the_status_layout_groups_by_state_and_your_groups_stays_the_default() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![
                with_state("w", ChatAttention::Working, true, None, None),
                with_state("n", ChatAttention::NeedsApproval, true, None, None),
                with_state("i", ChatAttention::Idle, false, None, None),
            ],
            None,
        );
        assert_eq!(screen.view(None).grouping, ChatGrouping::YourGroups);
        assert_eq!(screen.view(None).grouping_options.len(), 3);
        screen.update(Event::GroupingChanged(ChatGrouping::Status));
        let view = screen.view(None);
        let kinds: Vec<_> = bare(&view).iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [
                ChatSectionKind::NeedsYou,
                ChatSectionKind::Working,
                ChatSectionKind::Idle
            ]
        );
        assert_eq!(
            titles(&view)
                .into_iter()
                .flat_map(|(_, t)| t)
                .collect::<Vec<_>>(),
            ["n", "w", "i"]
        );
    }

    #[test]
    fn the_tabs_show_counts_once_loaded_and_drop_a_stale_answer() {
        let mut screen = screen();
        let effects = screen.update(Event::Opened);
        let token = effects
            .iter()
            .find_map(|e| match e {
                Effect::CountChatStates { token, .. } => Some(*token),
                _ => None,
            })
            .expect("a count");
        let view = screen.view(None);
        assert_eq!(view.tab, ChatTab::Active, "Active is the default");
        assert_eq!(view.tabs.len(), 6);
        assert!(view.tabs.iter().all(|t| t.count.is_none()));
        assert!(view.tabs[0].selected);

        let counts = ChatCounts {
            active: 7,
            needs_you: 2,
            working: 1,
            to_review: 2,
            idle: 4,
            snoozed: 0,
            archived: 3,
        };
        screen.update(Event::StateCountsLoaded {
            token: token + 9,
            counts,
        });
        assert!(screen.view(None).tabs.iter().all(|t| t.count.is_none()));
        screen.update(Event::StateCountsLoaded { token, counts });
        let counts: Vec<_> = screen.view(None).tabs.iter().map(|t| t.count).collect();
        assert_eq!(
            counts,
            [Some(7), Some(2), Some(1), Some(2), Some(4), Some(3)]
        );
    }

    #[test]
    fn a_tab_asks_the_daemon_and_narrows_the_held_rows_meanwhile() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![
                with_state("w", ChatAttention::Working, true, None, None),
                with_state("n", ChatAttention::NeedsApproval, true, None, None),
                with_state("i", ChatAttention::Idle, false, None, None),
            ],
            None,
        );
        let effects = screen.update(Event::TabSelected(ChatTab::NeedsYou));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats { filter, view: ListKind::Active, .. }
                if filter.state == Some(ChatStateKind::NeedsYou)
        )));
        let view = screen.view(None);
        assert_eq!(view.tab, ChatTab::NeedsYou);
        let held: Vec<_> = view
            .sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(held, ["n"]);
        assert_eq!(screen.update(Event::TabSelected(ChatTab::NeedsYou)), []);

        // Archived is the archived view, with no state filter.
        let effects = screen.update(Event::TabSelected(ChatTab::Archived));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats { view: ListKind::Archived, filter, .. } if filter.state.is_none()
        )));
        // Back to Active asks for everything not archived.
        let effects = screen.update(Event::TabSelected(ChatTab::Active));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats { view: ListKind::Active, filter, .. } if filter.state.is_none()
        )));
    }

    #[test]
    fn the_title_filter_the_sort_and_the_project_go_to_the_daemon_and_recount() {
        let mut screen = screen();
        load(
            &mut screen,
            vec![
                item("Fix login", NOW - 1000, false, false),
                item("Write docs", NOW - 2000, false, false),
            ],
            Some(Cursor::for_chat(false, UnixMillis(0), ChatId::new_v7())),
        );
        let effects = screen.update(Event::TitleFilterChanged("LOGIN".to_owned()));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats { filter, after: None, .. } if filter.title.as_deref() == Some("LOGIN")
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::CountChatStates { title: Some(t), .. } if t == "LOGIN"
        )));
        let view = screen.view(None);
        assert_eq!(view.title_filter, "LOGIN");
        let held: Vec<_> = view
            .sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(held, ["Fix login"], "held rows narrow case-insensitively");

        let effects = screen.update(Event::SortChanged(ChatSort::Title));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats { filter, .. }
                if filter.sort == ChatSort::Title && filter.title.as_deref() == Some("LOGIN")
        )));
        assert_eq!(screen.view(None).sort, ChatSort::Title);
        assert_eq!(screen.update(Event::SortChanged(ChatSort::Title)), []);

        let project = ProjectId::new_v7();
        let effects = screen.update(Event::ProjectFilterChanged(Some(project)));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::LoadChats { filter, .. } if filter.project_id == Some(project)
        )));
        assert!(effects.iter().any(|e| matches!(
            e,
            Effect::CountChatStates { project_id, .. } if *project_id == Some(project)
        )));
        assert_eq!(
            screen
                .view(None)
                .sections
                .iter()
                .map(|s| s.rows.len())
                .sum::<usize>(),
            0,
            "a project cannot be checked against held rows"
        );
    }
}
