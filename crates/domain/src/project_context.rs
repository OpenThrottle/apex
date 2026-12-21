//! Project context (plan 3ec070a7, extends ADR-25): the specs, designs and threads a project feeds
//! into the prompts of its plans. A project sets the default per item (`feeds_plans`); a plan can
//! exclude a default item or include another one ([`PlanContextOverride`]).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{
    AttachmentMime, AvatarMime, ChatId, ContextItemId, Patch, PlanId, ProjectId, RepositoryId,
    UnixMillis, check_url,
};

/// The largest markdown body or URL snapshot, in bytes of UTF-8.
pub const CONTEXT_TEXT_MAX_BYTES: usize = 256 * 1024;

/// The largest thread summary, in bytes of UTF-8.
pub const CONTEXT_SUMMARY_MAX_BYTES: usize = 16 * 1024;

/// The largest design image.
pub const CONTEXT_IMAGE_MAX_BYTES: usize = 2 * 1024 * 1024;

/// A context enum's stored text that is not one of its values.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a {what}: {value:?}")]
pub struct ContextParseError {
    what: &'static str,
    value: String,
}

/// The stored and wire text of a fieldless enum, both ways.
macro_rules! text_enum {
    ($name:ident, $what:literal, $($variant:ident => $text:literal),+ $(,)?) => {
        impl $name {
            /// The stored and wire form.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text),+
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = ContextParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok(Self::$variant),)+
                    other => Err(ContextParseError { what: $what, value: other.to_owned() }),
                }
            }
        }
    };
}

/// What a context item is. The order is the order the prompt lists them in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextKind {
    /// What to build.
    Spec,
    /// How it should look or work.
    Design,
    /// A chat, fed in as a summary.
    Thread,
}

text_enum!(ContextKind, "context kind", Spec => "spec", Design => "design", Thread => "thread");

impl ContextKind {
    /// Whether an item of this kind may come from `source`: a thread is always a chat, and a spec
    /// or design never is; a visual is a design only.
    #[must_use]
    pub const fn allows(self, source: ContextSourceKind) -> bool {
        match source {
            ContextSourceKind::Thread => matches!(self, Self::Thread),
            ContextSourceKind::Visual => matches!(self, Self::Design),
            _ => !matches!(self, Self::Thread),
        }
    }
}

/// Which [`ContextSource`] an item has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextSourceKind {
    Authored,
    RepoFile,
    Url,
    Thread,
    /// A kept `show_visual` (plan 01a2785b's follow-up, plan-owned designs).
    Visual,
}

text_enum!(
    ContextSourceKind, "context source",
    Authored => "authored", RepoFile => "repoFile", Url => "url", Thread => "thread",
    Visual => "visual",
);

/// Who an item belongs to: a project, or one plan. Every item has exactly one owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextOwner {
    /// In the project's library: it feeds its plans by default or not, and each plan can include
    /// or exclude it.
    Project { project_id: ProjectId },
    /// Always reaches this plan and no other; deleted with it, and works without a project.
    Plan { plan_id: PlanId },
}

impl ContextOwner {
    #[must_use]
    pub const fn project_id(self) -> Option<ProjectId> {
        match self {
            Self::Project { project_id } => Some(project_id),
            Self::Plan { .. } => None,
        }
    }

    #[must_use]
    pub const fn plan_id(self) -> Option<PlanId> {
        match self {
            Self::Plan { plan_id } => Some(plan_id),
            Self::Project { .. } => None,
        }
    }
}

impl From<ProjectId> for ContextOwner {
    fn from(project_id: ProjectId) -> Self {
        Self::Project { project_id }
    }
}

impl From<PlanId> for ContextOwner {
    fn from(plan_id: PlanId) -> Self {
        Self::Plan { plan_id }
    }
}

/// Where a stored item's content comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextSource {
    /// Markdown written in OT.
    Authored {
        /// Empty when a design is only an image.
        body: String,
        /// Whether a design has an image; its bytes are read separately.
        has_image: bool,
    },
    /// A file of a repository, read from the run's worktree at run time.
    RepoFile {
        /// `None` once the repository was deleted: the file is then missing.
        repository_id: Option<RepositoryId>,
        path: String,
    },
    /// A web page. Runs read the snapshot and never fetch.
    Url {
        url: String,
        /// The text of the last successful fetch, made at `fetched_at`.
        snapshot: Option<String>,
        fetched_at: Option<UnixMillis>,
        /// Why the last fetch failed; a successful one clears it. A snapshot from before stays.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fetch_error: Option<String>,
    },
    /// A chat, which may have been deleted since.
    Thread {
        chat_id: ChatId,
        /// `None` until it was first summarized, at `summarized_at`.
        summary: Option<String>,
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
    /// A kept visual, by the id of its `visuals` row (the SHA-256 of its HTML), so the HTML is
    /// stored once. Fixed when attached: a revised visual is another row.
    Visual { visual_id: String },
}

impl ContextSource {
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

    /// Check the source's own limits.
    ///
    /// # Errors
    /// The first limit it breaks.
    pub fn validate(&self) -> Result<(), ContextError> {
        match self {
            Self::Authored { body, .. } => check_context_body(body),
            Self::RepoFile { path, .. } => check_context_path(path),
            Self::Url { url, snapshot, .. } => {
                check_context_url(url)?;
                snapshot.as_deref().map_or(Ok(()), check_context_snapshot)
            }
            Self::Thread { summary, .. } => {
                summary.as_deref().map_or(Ok(()), check_context_summary)
            }
            Self::Visual { visual_id } => check_context_visual_id(visual_id),
        }
    }
}

/// Who created a context item (plan 01a26736, decision 7). otd sets it from the caller's tier,
/// never from an argument; items made before it was recorded count as the user's.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ContextCreator {
    /// The user, in an app or the CLI.
    #[default]
    User,
    /// An agent, through its tool server (`ot-mcp`).
    Agent {
        /// The plan its run was working on, when otd knows it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_id: Option<PlanId>,
        /// The chat it was answering in, when otd knows it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_id: Option<ChatId>,
    },
}

/// The stored text of [`ContextCreator`]'s variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContextCreatorKind {
    User,
    Agent,
}

text_enum!(ContextCreatorKind, "context creator", User => "user", Agent => "agent");

impl ContextCreator {
    #[must_use]
    pub const fn kind(self) -> ContextCreatorKind {
        match self {
            Self::User => ContextCreatorKind::User,
            Self::Agent { .. } => ContextCreatorKind::Agent,
        }
    }

    #[must_use]
    pub const fn is_agent(self) -> bool {
        matches!(self, Self::Agent { .. })
    }
}

/// A spec, design or thread in a project's library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextItem {
    pub id: ContextItemId,
    pub owner: ContextOwner,
    pub kind: ContextKind,
    pub title: String,
    pub source: ContextSource,
    /// Whether the project's plans get this item unless they exclude it. Always off for a
    /// plan-owned item, which reaches its plan regardless.
    pub feeds_plans: bool,
    /// Who added it.
    #[serde(default)]
    pub created_by: ContextCreator,
    /// Ascending within its owner.
    pub sort_order: i64,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

impl ContextItem {
    /// The project that owns it; `None` for a plan-owned item.
    #[must_use]
    pub const fn project_id(&self) -> Option<ProjectId> {
        self.owner.project_id()
    }

    /// Check the title, the kind and source pairing, and the source's limits.
    ///
    /// # Errors
    /// The first rule it breaks.
    pub fn validate(&self) -> Result<(), ContextError> {
        check_context_title(&self.title)?;
        check_pairing(self.kind, self.source.kind())?;
        self.source.validate()?;
        match self.source {
            ContextSource::Authored {
                has_image: true, ..
            } if self.kind != ContextKind::Design => Err(ContextError::ImageNeedsDesign),
            _ => Ok(()),
        }
    }
}

/// The part of a [`ContextSource`] a caller supplies. The rest (an image, a snapshot, a summary)
/// is filled in once the item exists.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum NewContextSource {
    Authored {
        #[serde(default)]
        body: String,
    },
    RepoFile {
        repository_id: RepositoryId,
        path: String,
    },
    Url {
        url: String,
    },
    Thread {
        chat_id: ChatId,
    },
    /// A kept visual by its `visuals` id.
    Visual {
        visual_id: String,
    },
}

impl NewContextSource {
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

const fn yes() -> bool {
    true
}

/// What a caller supplies to add an item; it goes after its owner's last one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewContextItem {
    pub owner: ContextOwner,
    pub kind: ContextKind,
    pub title: String,
    pub source: NewContextSource,
    /// On unless the caller says otherwise. A plan-owned item has none: it must be off.
    #[serde(default = "yes")]
    pub feeds_plans: bool,
}

impl NewContextItem {
    /// Check the title, the kind and source pairing, and the source's limits.
    ///
    /// # Errors
    /// The first rule it breaks.
    pub fn validate(&self) -> Result<(), ContextError> {
        // A visual's title may be left blank: it then takes the visual's own.
        if !matches!(self.source, NewContextSource::Visual { .. }) || !self.title.trim().is_empty()
        {
            check_context_title(&self.title)?;
        }
        check_pairing(self.kind, self.source.kind())?;
        match &self.source {
            NewContextSource::Visual { visual_id } => check_context_visual_id(visual_id),
            NewContextSource::Authored { body } => check_context_body(body),
            NewContextSource::RepoFile { path, .. } => check_context_path(path),
            NewContextSource::Url { url } => check_context_url(url),
            NewContextSource::Thread { .. } => Ok(()),
        }
    }
}

/// A partial update: what is absent stays. An item keeps its kind and its source's type, so a
/// field of another source's is refused ([`ContextItemPatch::validate`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextItemPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feeds_plans: Option<bool>,
    /// Authored: the markdown; `Clear` empties it.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub body: Patch<String>,
    /// Repo file: the repository it is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_id: Option<RepositoryId>,
    /// Repo file: the path in the repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// URL: the address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Thread: the summary, edited by hand; `Clear` removes it.
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub summary: Patch<String>,
}

impl ContextItemPatch {
    /// Check the new values, and that each belongs to the item's `source`.
    ///
    /// # Errors
    /// The first rule it breaks.
    pub fn validate(&self, source: ContextSourceKind) -> Result<(), ContextError> {
        let fields = [
            ("body", !self.body.is_keep(), ContextSourceKind::Authored),
            (
                "repositoryId",
                self.repository_id.is_some(),
                ContextSourceKind::RepoFile,
            ),
            ("path", self.path.is_some(), ContextSourceKind::RepoFile),
            ("url", self.url.is_some(), ContextSourceKind::Url),
            (
                "summary",
                !self.summary.is_keep(),
                ContextSourceKind::Thread,
            ),
        ];
        for (field, present, owner) in fields {
            if present && owner != source {
                return Err(ContextError::WrongField {
                    field,
                    source_kind: source,
                });
            }
        }
        if let Some(title) = &self.title {
            check_context_title(title)?;
        }
        if let Patch::Set(body) = &self.body {
            check_context_body(body)?;
        }
        if let Some(path) = &self.path {
            check_context_path(path)?;
        }
        if let Some(url) = &self.url {
            check_context_url(url)?;
        }
        if let Patch::Set(summary) = &self.summary {
            check_context_summary(summary)?;
        }
        Ok(())
    }
}

/// The most characters a prompt's project context takes: the items' headings and text, with the
/// markers of what was cut. The section's introduction and its list of items left out are extra.
pub const CONTEXT_BUDGET: usize = 32_000;

/// The least text worth including of an item that has to be cut; with less room it is left out.
const CONTEXT_MIN_CUT: usize = 200;

/// The most characters of an item's title a prompt shows; a longer one ends in "…".
pub const CONTEXT_TITLE_MAX: usize = 120;

/// The most characters [`context_name`] returns: the longest kind, then a title at its most.
pub const CONTEXT_NAME_MAX: usize = "Design: ".len() + CONTEXT_TITLE_MAX;

/// The heading of an item in a prompt: "Spec: Remote access", its title on one line and at most
/// [`CONTEXT_TITLE_MAX`] characters.
#[must_use]
pub fn context_name(kind: ContextKind, title: &str) -> String {
    let kind = match kind {
        ContextKind::Spec => "Spec",
        ContextKind::Design => "Design",
        ContextKind::Thread => "Thread",
    };
    let mut title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() > CONTEXT_TITLE_MAX {
        title = title.chars().take(CONTEXT_TITLE_MAX - 1).collect();
        title.truncate(title.trim_end().len());
        title.push('…');
    }
    format!("{kind}: {title}")
}

/// What a prompt says before an item's text. `stale`: a thread went on after its summary.
#[must_use]
pub fn context_heading(name: &str, stale: bool) -> String {
    let note = if stale {
        "\n(summary may be out of date)\n"
    } else {
        ""
    };
    format!("\n## {name}\n{note}")
}

/// What ends the text of an item that was cut to fit.
#[must_use]
pub fn context_cut_marker(dropped: usize, total: usize) -> String {
    format!("\n\n[cut to fit: {dropped} of {total} characters are not shown]")
}

/// How much of an item a prompt has room for. `used` is what it takes of the room, in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextFit {
    Whole {
        used: usize,
    },
    /// Only the first `keep` characters of its text.
    Cut {
        keep: usize,
        used: usize,
    },
    /// Too little of it would be left.
    Out,
}

/// The code fence an item's text sits in, in a prompt: three backticks, or one more than the
/// longest run of backticks in `text`, so nothing in the text can close it (plan 01a26736,
/// decision 8). A cut only shortens the text, so the whole text's fence fits any cut of it.
#[must_use]
pub fn context_fence(text: &str) -> String {
    let longest = text
        .split(|c| c != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    "`".repeat(longest.max(2) + 1)
}

/// How an item of `text` characters under a heading of `heading` fits in `room`, its text in a
/// fence of `fence` backticks. An item is written as its heading, a line end, the fence, its text
/// and the fence again, each on its own line; a cut item's marker follows the closing fence.
#[must_use]
pub fn fit_context(heading: usize, fence: usize, text: usize, room: usize) -> ContextFit {
    let frame = heading + 4 + 2 * fence;
    let Some(room) = room.checked_sub(frame) else {
        return ContextFit::Out;
    };
    if text <= room {
        return ContextFit::Whole { used: frame + text };
    }
    let marker = |dropped| context_cut_marker(dropped, text).chars().count();
    // No real marker is longer than the one that drops everything.
    match room.checked_sub(marker(text)) {
        Some(keep) if keep >= CONTEXT_MIN_CUT => ContextFit::Cut {
            keep,
            used: frame + keep + marker(text - keep),
        },
        _ => ContextFit::Out,
    }
}

/// How a plan departs from its project's default for an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContextOverrideMode {
    /// Leave out an item that feeds plans.
    Exclude,
    /// Pin an item that does not.
    Include,
}

text_enum!(
    ContextOverrideMode, "context override mode",
    Exclude => "exclude", Include => "include",
);

/// One plan's exception for one item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanContextOverride {
    pub item_id: ContextItemId,
    pub mode: ContextOverrideMode,
}

/// A context item that cannot be saved. Each message names the field.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ContextError {
    #[error("title: a context item needs one")]
    TitleBlank,
    #[error("source: a {kind} cannot have a {source_kind} source")]
    Pairing {
        kind: ContextKind,
        source_kind: ContextSourceKind,
    },
    #[error("{field}: not a field of a {source_kind} source")]
    WrongField {
        field: &'static str,
        source_kind: ContextSourceKind,
    },
    #[error("{field}: {bytes} bytes; the most is {max}")]
    TooLarge {
        field: &'static str,
        bytes: usize,
        max: usize,
    },
    #[error("path: {0:?} is not a path inside the repository (relative, / separated, no `..`)")]
    Path(String),
    #[error("url: {0:?} is not an http or https URL")]
    Url(String),
    #[error("visualId: {0:?} is not the id of a kept visual (64 lowercase hex digits)")]
    VisualId(String),
    #[error("image: use a PNG, JPEG or WebP")]
    ImageType,
    #[error("image: only a design has one")]
    ImageNeedsDesign,
}

fn check_pairing(kind: ContextKind, source_kind: ContextSourceKind) -> Result<(), ContextError> {
    if kind.allows(source_kind) {
        Ok(())
    } else {
        Err(ContextError::Pairing { kind, source_kind })
    }
}

fn check_size(field: &'static str, bytes: usize, max: usize) -> Result<(), ContextError> {
    if bytes <= max {
        Ok(())
    } else {
        Err(ContextError::TooLarge { field, bytes, max })
    }
}

/// Check that a title is not blank.
///
/// # Errors
/// [`ContextError::TitleBlank`].
pub fn check_context_title(title: &str) -> Result<(), ContextError> {
    if title.trim().is_empty() {
        Err(ContextError::TitleBlank)
    } else {
        Ok(())
    }
}

/// Check an authored body against [`CONTEXT_TEXT_MAX_BYTES`].
///
/// # Errors
/// [`ContextError::TooLarge`].
pub fn check_context_body(body: &str) -> Result<(), ContextError> {
    check_size("body", body.len(), CONTEXT_TEXT_MAX_BYTES)
}

/// Check a URL snapshot against [`CONTEXT_TEXT_MAX_BYTES`].
///
/// # Errors
/// [`ContextError::TooLarge`].
pub fn check_context_snapshot(snapshot: &str) -> Result<(), ContextError> {
    check_size("snapshot", snapshot.len(), CONTEXT_TEXT_MAX_BYTES)
}

/// Check a thread summary against [`CONTEXT_SUMMARY_MAX_BYTES`].
///
/// # Errors
/// [`ContextError::TooLarge`].
pub fn check_context_summary(summary: &str) -> Result<(), ContextError> {
    check_size("summary", summary.len(), CONTEXT_SUMMARY_MAX_BYTES)
}

/// Check that `path` stays inside a repository: relative, `/` separated, every part a real name
/// (so no `..`, `.` or empty part), and nothing Windows would read as a drive or separator. This
/// is about the text only; a symlink can still lead out, so a reader must check that too.
///
/// # Errors
/// [`ContextError::Path`].
pub fn check_context_path(path: &str) -> Result<(), ContextError> {
    let drive = path.as_bytes().get(1) == Some(&b':');
    let ok = !drive
        && !path.contains(|c: char| c == '\\' || c.is_control())
        && path
            .split('/')
            .all(|part| !matches!(part.trim(), "" | "." | ".."));
    if ok {
        Ok(())
    } else {
        Err(ContextError::Path(path.to_owned()))
    }
}

/// Check that `id` can be a kept visual's id.
///
/// # Errors
/// [`ContextError::VisualId`].
pub fn check_context_visual_id(id: &str) -> Result<(), ContextError> {
    if crate::is_visual_record_id(id) {
        Ok(())
    } else {
        Err(ContextError::VisualId(id.to_owned()))
    }
}

/// Check that `url` is an `http` or `https` URL with a host.
///
/// # Errors
/// [`ContextError::Url`].
pub fn check_context_url(url: &str) -> Result<(), ContextError> {
    check_url(url).map_err(|_| ContextError::Url(url.to_owned()))
}

/// Check a design's image against [`CONTEXT_IMAGE_MAX_BYTES`] and give its type, told from the
/// bytes themselves.
///
/// # Errors
/// [`ContextError::TooLarge`] or [`ContextError::ImageType`].
pub fn check_context_image(bytes: &[u8]) -> Result<AvatarMime, ContextError> {
    check_size("image", bytes.len(), CONTEXT_IMAGE_MAX_BYTES)?;
    match AttachmentMime::sniff(bytes) {
        Some(AttachmentMime::Png) => Ok(AvatarMime::Png),
        Some(AttachmentMime::Jpeg) => Ok(AvatarMime::Jpeg),
        Some(AttachmentMime::Webp) => Ok(AvatarMime::Webp),
        Some(AttachmentMime::Gif | AttachmentMime::Text | AttachmentMime::File) | None => {
            Err(ContextError::ImageType)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn authored(body: &str) -> NewContextSource {
        NewContextSource::Authored {
            body: body.to_owned(),
        }
    }

    fn repo_file(path: &str) -> NewContextSource {
        NewContextSource::RepoFile {
            repository_id: RepositoryId::new_v7(),
            path: path.to_owned(),
        }
    }

    fn url(url: &str) -> NewContextSource {
        NewContextSource::Url {
            url: url.to_owned(),
        }
    }

    fn thread() -> NewContextSource {
        NewContextSource::Thread {
            chat_id: ChatId::new_v7(),
        }
    }

    fn check(kind: ContextKind, source: NewContextSource) -> Result<(), ContextError> {
        NewContextItem {
            owner: ProjectId::new_v7().into(),
            kind,
            title: "Title".to_owned(),
            source,
            feeds_plans: true,
        }
        .validate()
    }

    fn item(kind: ContextKind, source: ContextSource) -> ContextItem {
        ContextItem {
            id: ContextItemId::new_v7(),
            owner: ProjectId::new_v7().into(),
            kind,
            title: "Title".to_owned(),
            source,
            feeds_plans: true,
            created_by: ContextCreator::User,
            sort_order: 1000,
            created_at: UnixMillis(1),
            updated_at: UnixMillis(2),
        }
    }

    fn too_large(result: &Result<(), ContextError>, name: &str) -> bool {
        matches!(result, Err(ContextError::TooLarge { field, .. }) if *field == name)
    }

    #[test]
    fn items_are_camel_case_and_round_trip() -> Result<(), serde_json::Error> {
        let chat_id = ChatId::new_v7();
        let repository_id = RepositoryId::new_v7();
        let cases = [
            (
                ContextKind::Design,
                ContextSource::Authored {
                    body: "# Hi".to_owned(),
                    has_image: true,
                },
                json!({"type": "authored", "body": "# Hi", "hasImage": true}),
            ),
            (
                ContextKind::Spec,
                ContextSource::RepoFile {
                    repository_id: Some(repository_id),
                    path: "docs/a.md".to_owned(),
                },
                json!({"type": "repoFile", "repositoryId": repository_id, "path": "docs/a.md"}),
            ),
            (
                ContextKind::Spec,
                ContextSource::Url {
                    url: "https://example.com".to_owned(),
                    snapshot: None,
                    fetched_at: Some(UnixMillis(5)),
                    fetch_error: Some("HTTP 503".to_owned()),
                },
                json!({"type": "url", "url": "https://example.com", "snapshot": null,
                       "fetchedAt": 5, "fetchError": "HTTP 503"}),
            ),
            (
                ContextKind::Design,
                ContextSource::Visual {
                    visual_id: "ab".repeat(32),
                },
                json!({"type": "visual", "visualId": "ab".repeat(32)}),
            ),
            (
                ContextKind::Thread,
                ContextSource::Thread {
                    chat_id,
                    summary: Some("s".to_owned()),
                    summarized_at: Some(UnixMillis(6)),
                    stale: true,
                    source_deleted: false,
                    summarizing: true,
                    summary_error: Some("e".to_owned()),
                },
                json!({"type": "thread", "chatId": chat_id, "summary": "s", "summarizedAt": 6,
                       "stale": true, "sourceDeleted": false, "summarizing": true,
                       "summaryError": "e"}),
            ),
        ];
        for (kind, source, wire) in cases {
            assert_eq!(source.kind().as_str(), wire["type"]);
            let item = item(kind, source);
            let value = serde_json::to_value(&item)?;
            assert_eq!(value["source"], wire);
            assert_eq!(value["kind"], kind.as_str());
            assert_eq!(
                value["owner"]["type"], "project",
                "the owner is tagged project or plan"
            );
            for field in ["feedsPlans", "sortOrder", "createdAt"] {
                assert!(value.get(field).is_some(), "{field}");
            }
            assert_eq!(serde_json::from_value::<ContextItem>(value)?, item);
            assert_eq!(item.validate(), Ok(()));
        }
        Ok(())
    }

    #[test]
    fn a_visual_is_a_design_with_a_visual_id_and_an_owner_is_a_project_or_a_plan() {
        let visual = |visual_id: &str| NewContextSource::Visual {
            visual_id: visual_id.to_owned(),
        };
        let id = "ab".repeat(32);
        assert_eq!(check(ContextKind::Design, visual(&id)), Ok(()));
        for kind in [ContextKind::Spec, ContextKind::Thread] {
            assert!(matches!(
                check(kind, visual(&id)),
                Err(ContextError::Pairing { .. })
            ));
        }
        for bad in ["", "AB", &"a".repeat(63)] {
            assert_eq!(
                check(ContextKind::Design, visual(bad)),
                Err(ContextError::VisualId(bad.to_owned()))
            );
        }
        // A visual may leave its title for the visual's own.
        let untitled = NewContextItem {
            title: " ".to_owned(),
            ..NewContextItem {
                owner: ProjectId::new_v7().into(),
                kind: ContextKind::Design,
                title: String::new(),
                source: visual(&id),
                feeds_plans: false,
            }
        };
        assert_eq!(untitled.validate(), Ok(()));
        let plan = PlanId::new_v7();
        let owner = ContextOwner::from(plan);
        assert_eq!((owner.plan_id(), owner.project_id()), (Some(plan), None));
        assert_eq!(
            serde_json::to_value(owner).ok(),
            Some(json!({"type": "plan", "planId": plan}))
        );
    }

    #[test]
    fn the_creator_is_tagged_and_defaults_to_the_user() -> Result<(), serde_json::Error> {
        let plan_id = PlanId::new_v7();
        let agent = ContextCreator::Agent {
            plan_id: Some(plan_id),
            chat_id: None,
        };
        let value = serde_json::to_value(agent)?;
        assert_eq!(value, json!({"type": "agent", "planId": plan_id}));
        assert_eq!(serde_json::from_value::<ContextCreator>(value)?, agent);
        assert_eq!(
            serde_json::to_value(ContextCreator::User)?,
            json!({"type": "user"})
        );
        // An item from before the creator was recorded reads as the user's.
        let mut value = serde_json::to_value(item(
            ContextKind::Spec,
            ContextSource::Authored {
                body: String::new(),
                has_image: false,
            },
        ))?;
        if let Some(fields) = value.as_object_mut() {
            fields.remove("createdBy");
        }
        let old: ContextItem = serde_json::from_value(value)?;
        assert_eq!(old.created_by, ContextCreator::User);
        assert_eq!(ContextCreatorKind::Agent.as_str(), "agent");
        assert_eq!("user".parse(), Ok(ContextCreatorKind::User));
        Ok(())
    }

    #[test]
    fn inputs_round_trip_and_feed_plans_by_default() -> Result<(), serde_json::Error> {
        let new: NewContextItem = serde_json::from_value(json!({
            "owner": {"type": "project", "projectId": ProjectId::new_v7()}, "kind": "thread", "title": "T",
            "source": {"type": "thread", "chatId": ChatId::new_v7()},
        }))?;
        assert!(new.feeds_plans);
        for source in [authored("b"), repo_file("a"), url("http://a"), thread()] {
            let new = NewContextItem {
                source,
                ..new.clone()
            };
            let value = serde_json::to_value(&new)?;
            assert_eq!(value["source"]["type"], new.source.kind().as_str());
            assert_eq!(serde_json::from_value::<NewContextItem>(value)?, new);
        }

        let patch: ContextItemPatch =
            serde_json::from_value(json!({"feedsPlans": false, "summary": null}))?;
        assert_eq!(patch.summary, Patch::Clear);
        assert_eq!(patch.body, Patch::Keep);
        assert_eq!(
            serde_json::to_value(&patch)?,
            json!({"feedsPlans": false, "summary": null})
        );

        let item_id = ContextItemId::new_v7();
        for mode in [ContextOverrideMode::Exclude, ContextOverrideMode::Include] {
            let plan = PlanContextOverride { item_id, mode };
            let value = serde_json::to_value(plan)?;
            assert_eq!(value, json!({"itemId": item_id, "mode": mode.as_str()}));
            assert_eq!(serde_json::from_value::<PlanContextOverride>(value)?, plan);
            assert_eq!(mode.as_str().parse(), Ok(mode));
        }
        assert!("pin".parse::<ContextOverrideMode>().is_err());
        Ok(())
    }

    #[test]
    fn a_thread_is_a_chat_and_nothing_else_is() {
        for kind in [ContextKind::Spec, ContextKind::Design] {
            for source in [authored(""), repo_file("a.md"), url("https://a.b")] {
                assert_eq!(check(kind, source), Ok(()));
            }
            assert!(matches!(
                check(kind, thread()),
                Err(ContextError::Pairing { .. })
            ));
        }
        assert_eq!(check(ContextKind::Thread, thread()), Ok(()));
        for source in [authored(""), repo_file("a.md"), url("https://a.b")] {
            assert!(matches!(
                check(ContextKind::Thread, source),
                Err(ContextError::Pairing { .. })
            ));
        }
    }

    #[test]
    fn bodies_and_snapshots_stop_at_256_kb_of_utf8() {
        let most = "a".repeat(CONTEXT_TEXT_MAX_BYTES);
        let over = format!("{most}a");
        // Half as many characters, but still one byte over.
        let wide = format!("{}a", "é".repeat(CONTEXT_TEXT_MAX_BYTES / 2));
        assert_eq!(check(ContextKind::Spec, authored(&most)), Ok(()));
        assert!(too_large(
            &check(ContextKind::Spec, authored(&over)),
            "body"
        ));
        assert!(too_large(
            &check(ContextKind::Spec, authored(&wide)),
            "body"
        ));

        let page = |snapshot: &str| {
            item(
                ContextKind::Spec,
                ContextSource::Url {
                    url: "https://a.b".to_owned(),
                    snapshot: Some(snapshot.to_owned()),
                    fetched_at: None,
                    fetch_error: None,
                },
            )
            .validate()
        };
        assert_eq!(page(&most), Ok(()));
        assert!(too_large(&page(&over), "snapshot"));
    }

    #[test]
    fn summaries_stop_at_16_kb() {
        let chat = |summary: String| {
            item(
                ContextKind::Thread,
                ContextSource::Thread {
                    chat_id: ChatId::new_v7(),
                    summary: Some(summary),
                    summarized_at: None,
                    stale: false,
                    source_deleted: false,
                    summarizing: false,
                    summary_error: None,
                },
            )
            .validate()
        };
        assert_eq!(chat("a".repeat(CONTEXT_SUMMARY_MAX_BYTES)), Ok(()));
        assert!(too_large(
            &chat("a".repeat(CONTEXT_SUMMARY_MAX_BYTES + 1)),
            "summary"
        ));
    }

    #[test]
    fn paths_stay_inside_the_repository() {
        for ok in ["README.md", "docs/a b.md", ".github/x.yml", "a..b/c...md"] {
            assert_eq!(check(ContextKind::Spec, repo_file(ok)), Ok(()), "{ok}");
        }
        for bad in [
            "",
            " ",
            "/etc/passwd",
            "..",
            "../a",
            "a/../b",
            "a/..",
            "./a",
            "a//b",
            "a/",
            "a\\b",
            "..\\a",
            "C:/a",
            "a\0b",
            "a\nb",
        ] {
            assert_eq!(
                check(ContextKind::Spec, repo_file(bad)),
                Err(ContextError::Path(bad.to_owned()))
            );
        }
    }

    #[test]
    fn urls_are_http_or_https() {
        for ok in ["http://a.b", "https://a.b/c?d=e#f", "http://localhost:80/"] {
            assert_eq!(check(ContextKind::Design, url(ok)), Ok(()), "{ok}");
        }
        for bad in [
            "",
            "a.b",
            "ftp://a.b",
            "file:///etc/passwd",
            "javascript:1",
            "https://",
        ] {
            assert_eq!(
                check(ContextKind::Design, url(bad)),
                Err(ContextError::Url(bad.to_owned()))
            );
        }
    }

    #[test]
    fn images_are_png_jpeg_or_webp_of_at_most_2_mb_on_a_design() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        assert_eq!(check_context_image(&png), Ok(AvatarMime::Png));
        assert_eq!(
            check_context_image(b"\xff\xd8\xff\xe0"),
            Ok(AvatarMime::Jpeg)
        );
        assert_eq!(
            check_context_image(b"RIFF\0\0\0\0WEBP"),
            Ok(AvatarMime::Webp)
        );
        for bad in [b"GIF89a".as_slice(), b"<svg/>", b""] {
            assert_eq!(check_context_image(bad), Err(ContextError::ImageType));
        }
        png.resize(CONTEXT_IMAGE_MAX_BYTES, 0);
        assert_eq!(check_context_image(&png), Ok(AvatarMime::Png));
        png.push(0);
        assert!(too_large(&check_context_image(&png).map(drop), "image"));

        let source = ContextSource::Authored {
            body: String::new(),
            has_image: true,
        };
        assert_eq!(
            item(ContextKind::Spec, source).validate(),
            Err(ContextError::ImageNeedsDesign)
        );
    }

    #[test]
    fn a_title_is_not_blank() {
        let mut blank = item(
            ContextKind::Spec,
            ContextSource::Authored {
                body: String::new(),
                has_image: false,
            },
        );
        blank.title = " \n".to_owned();
        assert_eq!(blank.validate(), Err(ContextError::TitleBlank));
    }

    #[test]
    fn a_patch_keeps_to_its_source_and_the_limits() {
        use ContextSourceKind::{Authored, RepoFile, Thread, Url};
        let all = [Authored, RepoFile, Url, Thread];
        let cases = [
            (
                Authored,
                ContextItemPatch {
                    body: Patch::Clear,
                    ..Default::default()
                },
            ),
            (
                RepoFile,
                ContextItemPatch {
                    path: Some("a.md".to_owned()),
                    ..Default::default()
                },
            ),
            (
                RepoFile,
                ContextItemPatch {
                    repository_id: Some(RepositoryId::new_v7()),
                    ..Default::default()
                },
            ),
            (
                Url,
                ContextItemPatch {
                    url: Some("https://a.b".to_owned()),
                    ..Default::default()
                },
            ),
            (
                Thread,
                ContextItemPatch {
                    summary: Patch::Clear,
                    ..Default::default()
                },
            ),
        ];
        for (owner, patch) in cases {
            for source in all {
                let result = patch.validate(source);
                if source == owner {
                    assert_eq!(result, Ok(()));
                } else {
                    assert!(matches!(result, Err(ContextError::WrongField { .. })));
                }
            }
        }

        let bad = [
            (
                Authored,
                ContextItemPatch {
                    title: Some(String::new()),
                    ..Default::default()
                },
            ),
            (
                Authored,
                ContextItemPatch {
                    body: Patch::Set("a".repeat(CONTEXT_TEXT_MAX_BYTES + 1)),
                    ..Default::default()
                },
            ),
            (
                RepoFile,
                ContextItemPatch {
                    path: Some("../a".to_owned()),
                    ..Default::default()
                },
            ),
            (
                Url,
                ContextItemPatch {
                    url: Some("ftp://a".to_owned()),
                    ..Default::default()
                },
            ),
            (
                Thread,
                ContextItemPatch {
                    summary: Patch::Set("a".repeat(CONTEXT_SUMMARY_MAX_BYTES + 1)),
                    ..Default::default()
                },
            ),
        ];
        for (source, patch) in bad {
            assert!(patch.validate(source).is_err(), "{source}");
        }
        for source in all {
            assert_eq!(ContextItemPatch::default().validate(source), Ok(()));
            assert_eq!(source.as_str().parse(), Ok(source));
        }
    }
}
