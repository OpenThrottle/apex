//! Wire types for composer drafts (plan 01a29437): what is typed in a composer and not yet sent,
//! kept by `otd` so it survives a restart and every client sees it.

use ot_domain::{
    Attachment, AttachmentId, ChatId, ComposerStashId, PlanId, RepositoryId, UnixMillis,
};
use serde::{Deserialize, Serialize};

/// The most chips one saved draft holds.
pub const MAX_DRAFT_ITEMS: usize = 150;

/// Whose draft: a thread's, or that of a thread not started yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum ComposerDraftTarget {
    Chat {
        chat_id: ChatId,
    },
    /// A thread not started yet: in the dock of `plan_id`, or on the Chats tab with none.
    New {
        #[serde(default)]
        plan_id: Option<PlanId>,
    },
    /// A thread not started yet that a prompt link opened (plan 01a29e9e), in a tab of its own
    /// beside the Chats tab's. `slot` is the app's, numbered from 1 within its run, so a later
    /// run's link draft replaces an old one of the same number.
    Link {
        slot: u32,
    },
}

/// What a context chip says: a page element or region, a line of a diff with its comment, an
/// excerpt of a terminal, a quote from a reply, a pull request or a captured window. `number` is the one in the chip's `[Comment 1]`,
/// `[Terminal 1]` or `[Quote 1]` token in the draft.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum DraftContext {
    Element {
        url: String,
        selector: String,
        text: String,
        outer_html: String,
    },
    Region {
        url: String,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
        note: String,
    },
    ReviewComment {
        number: u32,
        path: String,
        line: u32,
        removed: bool,
        repository: Option<String>,
        line_text: String,
        comment: String,
        /// The commit (short sha) the line is in, when it is not the branch's diff.
        #[serde(default)]
        commit: Option<String>,
        /// The last line of a range, for a comment on a file's lines.
        #[serde(default)]
        end_line: Option<u32>,
        /// The lines are a file's from the Files view, not a diff's.
        #[serde(default)]
        in_file: bool,
    },
    Terminal {
        number: u32,
        name: String,
        text: String,
        /// How many characters the limit cut off.
        cut: u32,
    },
    Quote {
        number: u32,
        /// The turn whose reply was quoted.
        turn_id: String,
        /// The start of the message that reply answers.
        message: String,
        text: String,
        comment: String,
        /// `path:start-end`, for lines of a file rather than a reply.
        #[serde(default)]
        source: Option<String>,
    },
    PullRequest {
        number: u32,
        /// The forge's number for it.
        pull_request: u64,
        repository: Option<String>,
        /// Empty, with `branch`, when the forge has not said.
        title: String,
        branch: String,
        url: String,
    },
    /// A captured window (plan 01a2bf4e); its picture is the chip's attachment.
    Window {
        app_name: String,
        title: String,
        /// Its accessibility text, when it was read.
        #[serde(default)]
        text: Option<String>,
        /// The text was longer than what is kept.
        #[serde(default)]
        text_cut: bool,
    },
}

/// The color of one mark on an image.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MarkColor {
    #[default]
    Red,
    Yellow,
    Green,
    Blue,
    Black,
    White,
}

/// One mark drawn on an image, in the image's own pixels from its top left.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum MarkShape {
    Pen {
        points: Vec<(i32, i32)>,
    },
    Arrow {
        from: (i32, i32),
        to: (i32, i32),
    },
    Rect {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    /// `x`, `y` is the text's top left.
    Text {
        x: i32,
        y: i32,
        text: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub color: MarkColor,
    pub shape: MarkShape,
}

/// What a marked-up chip keeps until it is sent: the image as it was, and the marks, so they can
/// be edited again or taken off.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftMarkup {
    pub original_attachment_id: AttachmentId,
    pub marks: Vec<Mark>,
}

/// [`DraftMarkup`] as read back, with the original's record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftMarkupEntry {
    pub original: Attachment,
    pub marks: Vec<Mark>,
}

/// One chip of a draft as saved: an attachment, a context chip, or a page chip with its crop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraftItem {
    #[serde(default)]
    pub attachment_id: Option<AttachmentId>,
    #[serde(default, alias = "page")]
    pub context: Option<DraftContext>,
    /// Set when `attachment_id` is a marked-up copy of another attachment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markup: Option<DraftMarkup>,
}

/// One chip of a draft as read back, with its attachment's record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraftEntry {
    #[serde(default)]
    pub attachment: Option<Attachment>,
    #[serde(default, alias = "page")]
    pub context: Option<DraftContext>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub markup: Option<DraftMarkupEntry>,
}

/// What `composer.draft.get` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerDraft {
    pub text: String,
    /// The chips, in the order attached.
    pub items: Vec<ComposerDraftEntry>,
    /// The worktree choice of a thread not started yet: the repositories its new worktree is made
    /// of, the primary first; empty for the checkout. `None` until the user has said, so the
    /// default thread mode decides (plan 01a2bf50).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<Vec<RepositoryId>>,
}

/// The most stashes kept (plan 01a29437). One more is refused; none is dropped to make room.
pub const MAX_COMPOSER_STASHES: usize = 100;

/// A composer's content being stashed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerStashContent {
    pub text: String,
    pub items: Vec<ComposerDraftItem>,
}

/// A draft the user put away, as read back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposerStash {
    pub id: ComposerStashId,
    pub text: String,
    /// The chips, in the order attached.
    pub items: Vec<ComposerDraftEntry>,
    pub stashed_at: UnixMillis,
}
