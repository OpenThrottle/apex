//! Wire types for `chat.editFrom` (plan 01a29437): taking the conversation back to before one of
//! the user's messages and putting that message back in the composer.

use ot_domain::ComposerStashId;
use serde::{Deserialize, Serialize};

use crate::{ComposerDraft, RewindResult};

/// What `chat.editFrom` did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditFromResult {
    /// The turns were hidden. False only when the files were to be restored and could not be
    /// (`rewind` says why): nothing changed then.
    pub applied: bool,
    /// The message to put back in the composer: its text, and unsent copies of its files and
    /// chips. Empty when not applied.
    pub draft: ComposerDraft,
    /// The stash made of the draft the composer held.
    #[serde(default)]
    pub stash_id: Option<ComposerStashId>,
    /// The file rewind run in the same step.
    #[serde(default)]
    pub rewind: Option<RewindResult>,
}
