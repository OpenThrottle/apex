//! Notes: quick unstructured thoughts, with tags.

use serde::{Deserialize, Serialize};

use crate::{NoteId, Patch, UnixMillis};

/// A note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Note {
    pub id: NoteId,
    pub content: String,
    /// The GitHub username that wrote it, when known.
    pub author: Option<String>,
    /// Sorted, without duplicates.
    pub tags: Vec<String>,
    pub created_at: UnixMillis,
    pub updated_at: UnixMillis,
}

/// What a caller supplies to create a note. The id is optional so the v1 importer can keep v1's.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewNote {
    #[serde(default)]
    pub id: Option<NoteId>,
    pub content: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// A partial update. `tags`, when present, replaces the whole set.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotePatch {
    #[serde(default)]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Patch::is_keep")]
    pub author: Patch<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}
