//! Wire types for project context (plan 3ec070a7, extends ADR-25): `project.context.*` and
//! `plan.context.*`.

use ot_domain::{
    AvatarMime, ChatId, ContextCreator, ContextItem, ContextItemId, ContextKind, ContextOwner,
    ContextSource, ContextSourceKind, PlanContextOverride, PlanId, RepositoryId, UnixMillis,
};
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// A context item without its text, which lists leave out: a library of the largest items would
/// not fit in one message. `project.context.get` has the text.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextItemSummary {
    pub id: ContextItemId,
    /// The project or the one plan the item belongs to.
    pub owner: ContextOwner,
    pub kind: ContextKind,
    pub title: String,
    pub source: ContextSourceSummary,
    /// How many characters of text a plan's prompt gets from it. `None` for a file, which is read
    /// when a run starts, and for a URL or thread that has no text yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_chars: Option<u64>,
    /// Whether the project's plans get this item unless they exclude it.
    pub feeds_plans: bool,
    /// Who added it.
    #[serde(default)]
    pub created_by: ContextCreator,
    /// Ascending within a project.
    pub sort_order: i64,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// What an agent's tool server knows of the work its agent is doing (`OT_PLAN_ID` and
/// `OT_CHAT_ID` in its environment), sent with `project.context.create` so the item records where
/// it came from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWork {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<PlanId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<ChatId>,
}

/// A [`ContextSource`] whose text is replaced by its size in bytes of UTF-8.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextSourceSummary {
    Authored {
        body_bytes: u64,
        has_image: bool,
    },
    RepoFile {
        /// `None` once the repository was deleted: the file is then missing.
        repository_id: Option<RepositoryId>,
        path: String,
    },
    Url {
        url: String,
        /// `None` until it was first fetched, at `fetched_at`.
        snapshot_bytes: Option<u64>,
        fetched_at: Option<UnixMillis>,
        /// Why the last fetch failed; a successful one clears it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fetch_error: Option<String>,
    },
    Thread {
        chat_id: ChatId,
        /// `None` until it was first summarized, at `summarized_at`.
        summary_bytes: Option<u64>,
        summarized_at: Option<UnixMillis>,
        /// The chat got new turns after the summary.
        stale: bool,
        /// The chat was deleted: the summary stays, but cannot be made again.
        source_deleted: bool,
        /// A job is writing a summary.
        summarizing: bool,
        /// Why the last job wrote none.
        summary_error: Option<String>,
    },
    /// A kept visual, by the id of its `visuals` row.
    Visual {
        visual_id: String,
    },
}

impl ContextSourceSummary {
    #[must_use]
    pub const fn kind(&self) -> ContextSourceKind {
        match self {
            Self::Authored { .. } => ContextSourceKind::Authored,
            Self::RepoFile { .. } => ContextSourceKind::RepoFile,
            Self::Url { .. } => ContextSourceKind::Url,
            Self::Thread { .. } => ContextSourceKind::Thread,
            Self::Visual { .. } => ContextSourceKind::Visual,
        }
    }
}

fn bytes(text: &str) -> u64 {
    u64::try_from(text.len()).unwrap_or(u64::MAX)
}

impl From<ContextSource> for ContextSourceSummary {
    fn from(source: ContextSource) -> Self {
        match source {
            ContextSource::Authored { body, has_image } => Self::Authored {
                body_bytes: bytes(&body),
                has_image,
            },
            ContextSource::RepoFile {
                repository_id,
                path,
            } => Self::RepoFile {
                repository_id,
                path,
            },
            ContextSource::Url {
                url,
                snapshot,
                fetched_at,
                fetch_error,
            } => Self::Url {
                url,
                snapshot_bytes: snapshot.as_deref().map(bytes),
                fetched_at,
                fetch_error,
            },
            ContextSource::Thread {
                chat_id,
                summary,
                summarized_at,
                stale,
                source_deleted,
                summarizing,
                summary_error,
            } => Self::Thread {
                chat_id,
                summary_bytes: summary.as_deref().map(bytes),
                summarized_at,
                stale,
                source_deleted,
                summarizing,
                summary_error,
            },
            ContextSource::Visual { visual_id } => Self::Visual { visual_id },
        }
    }
}

impl From<ContextItem> for ContextItemSummary {
    fn from(item: ContextItem) -> Self {
        let text = match &item.source {
            ContextSource::Authored { body, .. } => Some(body),
            ContextSource::RepoFile { .. } => None,
            ContextSource::Url { snapshot, .. } => snapshot.as_ref(),
            ContextSource::Thread { summary, .. } => summary.as_ref(),
            ContextSource::Visual { .. } => None,
        };
        let text_chars =
            text.map(|text| u64::try_from(text.trim().chars().count()).unwrap_or(u64::MAX));
        Self {
            text_chars,
            id: item.id,
            owner: item.owner,
            kind: item.kind,
            title: item.title,
            source: item.source.into(),
            feeds_plans: item.feeds_plans,
            created_by: item.created_by,
            sort_order: item.sort_order,
            created_at: item.created_at,
            updated_at: item.updated_at,
        }
    }
}

/// What `project.context.image` returns: a design's image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextImage {
    pub mime: AvatarMime,
    pub data: Base64Bytes,
}

/// What the `plan.context.*` methods return: what a plan's prompts get, and how that departs
/// from its project's default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanContext {
    /// The plan's own items (oldest first), then its project's `feedsPlans` items, minus those
    /// the plan excludes, plus those it includes, in the project's order. A plan with no project
    /// has only its own.
    pub items: Vec<ContextItemSummary>,
    /// The plan's overrides of its project's items, in the project's order.
    pub overrides: Vec<PlanContextOverride>,
}
