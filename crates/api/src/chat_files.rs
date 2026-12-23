//! Wire types for the Files view of a thread: `chat.files.list`, `.read`, `.write` and `.bytes`
//! (plan 01a29eaa, decisions 5 and 10 to 14). Every path is relative to a checkout of the thread
//! and resolved by the daemon, never the client.

use ot_domain::AttachmentMime;
use serde::{Deserialize, Serialize};

use crate::{Base64Bytes, FileKind};

/// The largest text file `chat.files.read` returns as text; a larger one is
/// [`ChatFileContent::TooLarge`].
pub const CHAT_FILE_TEXT_MAX: u64 = 1024 * 1024;

/// One entry of a folder `chat.files.list` listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFileEntry {
    /// The entry's name.
    pub name: String,
    /// Its path relative to the checkout, with `/` separators.
    pub path: String,
    /// A file or a folder; a symlink is listed as what it points at, or as a file when it
    /// points nowhere.
    pub kind: FileKind,
    /// A file's size in bytes; `None` for a folder.
    pub size: Option<u64>,
    /// Git ignores it. Only set when the listing asked for ignored entries.
    pub ignored: bool,
}

/// What `chat.files.list` returns: one folder's entries, folders first, then by name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFileList {
    /// The folder listed: empty for the checkout's root.
    pub dir: String,
    pub entries: Vec<ChatFileEntry>,
}

/// What `chat.files.read` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChatFileContent {
    /// UTF-8 text of at most [`CHAT_FILE_TEXT_MAX`] bytes. `fingerprint` goes back to
    /// `chat.files.write`.
    #[serde(rename_all = "camelCase")]
    Text {
        text: String,
        fingerprint: String,
        size: u64,
    },
    /// A PNG, JPEG, GIF or WebP image of any size: its bytes come from `chat.files.bytes`.
    #[serde(rename_all = "camelCase")]
    Image { size: u64, mime: AttachmentMime },
    /// Any other file that is not text.
    #[serde(rename_all = "camelCase")]
    Binary { size: u64, mime: AttachmentMime },
    /// Text or a file larger than [`CHAT_FILE_TEXT_MAX`]: only its size, and the bytes to save.
    #[serde(rename_all = "camelCase")]
    TooLarge { size: u64, mime: AttachmentMime },
}

/// What `chat.files.write` returns.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFileWritten {
    /// The saved file's new fingerprint.
    pub fingerprint: String,
    pub size: u64,
}

/// What `chat.files.bytes` returns: a piece of a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatFileChunk {
    /// The whole file's size.
    pub size: u64,
    /// Where `data` starts.
    pub offset: u64,
    /// At most `ATTACHMENT_CHUNK_BYTES` from `offset`; empty at or past the end.
    pub data: Base64Bytes,
}
