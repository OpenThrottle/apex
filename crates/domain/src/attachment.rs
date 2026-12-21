//! Chat attachments (plan b8f7f54e, ported from v1's attachment store): what one is, the limits,
//! and how a type is told from the bytes themselves. Any file may be attached (plan 01a29437);
//! the type decides how a turn hands it to the agent.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::{AttachmentId, ChatTurnId, UnixMillis};

/// The folder attachment files go in when nothing else is set (`attachments.location`). Global
/// only. Stored and reported with its `~` unexpanded; the user of the value expands it with
/// [`crate::expand_home`].
pub const DEFAULT_ATTACHMENTS_ROOT: &str = "~/.openthrottle/attachments";

/// The largest file that may be attached.
pub const MAX_ATTACHMENT_BYTES: usize = 50 * 1024 * 1024;

/// The largest file `attachment.upload` and `attachment.get` carry in one message; a larger one
/// is uploaded in chunks (`attachment.uploadBegin`).
pub const MAX_INLINE_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;

/// The largest piece one `attachment.uploadChunk` carries, and what `ot-client`'s callers send.
pub const ATTACHMENT_CHUNK_BYTES: usize = 1024 * 1024;

/// The largest screenshot artifact kept (v1's image limit).
pub const MAX_SCREENSHOT_BYTES: usize = 10 * 1024 * 1024;

/// The most attachments one turn may send.
pub const MAX_TURN_ATTACHMENTS: usize = 100;

/// The longest side of an image handed to a driver; a larger one is scaled down.
pub const DRIVER_IMAGE_MAX_SIDE: u32 = 2000;

/// The most bytes of an image handed to a driver; a larger one is scaled down.
pub const DRIVER_IMAGE_MAX_BYTES: usize = 5 * 1024 * 1024;

/// The name prefix of a per-turn folder a turn's files are staged into, inside the
/// attachments folder (so a hard link never crosses a file system). The cleanup pass deletes one
/// a crash left behind.
pub const TURN_STAGING_PREFIX: &str = ".turn-";

/// How old an attachment no turn references gets before the cleanup pass deletes it.
pub const ATTACHMENT_MAX_AGE_DAYS: u32 = 30;

/// The longest display name kept, in characters; a longer one is cut.
pub const MAX_ATTACHMENT_NAME_CHARS: usize = 255;

/// What an attachment is, always told from the bytes (never the client's claim). Stored and sent
/// as the MIME text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentMime {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/gif")]
    Gif,
    #[serde(rename = "image/webp")]
    Webp,
    /// A UTF-8 text file with no NUL byte (plan 01a27582), inlined into the prompt at send time.
    #[serde(rename = "text/plain")]
    Text,
    /// Any other file (plan 01a29437): handed to the agent as the path of a staged copy.
    #[serde(rename = "application/octet-stream")]
    File,
}

impl AttachmentMime {
    pub const ALL: [Self; 6] = [
        Self::Png,
        Self::Jpeg,
        Self::Gif,
        Self::Webp,
        Self::Text,
        Self::File,
    ];

    /// The stored and wire form.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Text => "text/plain",
            Self::File => "application/octet-stream",
        }
    }

    /// The file extension the stored file gets.
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Text => "txt",
            Self::File => "bin",
        }
    }

    /// Whether this is an image (a driver takes it as one), as opposed to any other file.
    #[must_use]
    pub const fn is_image(self) -> bool {
        !matches!(self, Self::Text | Self::File)
    }

    /// What `bytes` are: an image by its magic bytes, else text (valid UTF-8, no NUL byte), else
    /// some other file. A PDF or ZIP is never text, however much of it reads as such.
    #[must_use]
    pub fn classify(bytes: &[u8]) -> Self {
        if let Some(image) = Self::sniff(bytes) {
            return image;
        }
        let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let binary = body.starts_with(b"%PDF-") || body.starts_with(b"PK\x03\x04");
        if !binary && !body.contains(&0) && std::str::from_utf8(body).is_ok() {
            Self::Text
        } else {
            Self::File
        }
    }

    /// The type `bytes` are, from their magic bytes; `None` for anything else.
    #[must_use]
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
        if bytes.starts_with(PNG) {
            Some(Self::Png)
        } else if bytes.starts_with(JPEG) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

/// A MIME text that is not one of [`AttachmentMime`]'s.
#[derive(Debug, thiserror::Error)]
#[error(
    "unsupported attachment type {0:?}: use image/png, image/jpeg, image/gif, image/webp, text/plain or application/octet-stream"
)]
pub struct AttachmentMimeError(String);

impl FromStr for AttachmentMime {
    type Err = AttachmentMimeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mime| mime.as_str() == s)
            .ok_or_else(|| AttachmentMimeError(s.to_owned()))
    }
}

impl fmt::Display for AttachmentMime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An uploaded file. The bytes live in a file of the attachments folder, never in the database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub id: AttachmentId,
    pub mime: AttachmentMime,
    pub byte_size: u64,
    /// The name the client gave it, for people; never a path.
    pub file_name: String,
    pub created_at: UnixMillis,
    /// The turn that sent it; `None` until it is sent. An attachment no turn references is
    /// deleted once it is [`ATTACHMENT_MAX_AGE_DAYS`] old.
    pub turn_id: Option<ChatTurnId>,
}

/// A display name made safe to keep: its last path component (a client may send a path), control
/// characters dropped, trimmed and cut to [`MAX_ATTACHMENT_NAME_CHARS`]. `image` when nothing is
/// left (`file` for a text file, see [`attachment_file_name`]).
#[must_use]
pub fn attachment_name(name: &str) -> String {
    attachment_file_name(name, "image")
}

/// [`attachment_name`] with `fallback` for a name with nothing left.
#[must_use]
pub fn attachment_file_name(name: &str, fallback: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_ATTACHMENT_NAME_CHARS)
        .collect();
    let clean = clean.trim();
    // `.` and `..` name folders, not files.
    if clean.is_empty() || clean == "." || clean == ".." {
        fallback.to_owned()
    } else {
        clean.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_the_four_types_from_magic_bytes() {
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0];
        assert_eq!(AttachmentMime::sniff(&png), Some(AttachmentMime::Png));
        assert_eq!(
            AttachmentMime::sniff(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(AttachmentMime::Jpeg)
        );
        assert_eq!(
            AttachmentMime::sniff(b"GIF89a.."),
            Some(AttachmentMime::Gif)
        );
        assert_eq!(AttachmentMime::sniff(b"GIF87a"), Some(AttachmentMime::Gif));
        assert_eq!(
            AttachmentMime::sniff(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(AttachmentMime::Webp)
        );
    }

    #[test]
    fn rejects_everything_else() {
        assert_eq!(AttachmentMime::sniff(b""), None);
        assert_eq!(AttachmentMime::sniff(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(AttachmentMime::sniff(b"RIFF"), None);
        assert_eq!(AttachmentMime::sniff(b"%PDF-1.7"), None);
        assert_eq!(AttachmentMime::sniff(&[0x89, b'P', b'N', b'G']), None);
    }

    #[test]
    fn mime_round_trips_as_text() -> Result<(), AttachmentMimeError> {
        for mime in AttachmentMime::ALL {
            assert_eq!(mime.as_str().parse::<AttachmentMime>()?, mime);
        }
        assert!("image/svg+xml".parse::<AttachmentMime>().is_err());
        Ok(())
    }

    #[test]
    fn classifies_images_text_and_other_files() {
        assert_eq!(AttachmentMime::classify(b"hello\n"), AttachmentMime::Text);
        assert_eq!(
            AttachmentMime::classify(b"\xEF\xBB\xBFhi"),
            AttachmentMime::Text
        );
        for other in [
            b"a\0b".as_slice(),
            &[0xff, 0xfe, 0x41],
            b"%PDF-1.7 plain",
            b"PK\x03\x04",
        ] {
            assert_eq!(AttachmentMime::classify(other), AttachmentMime::File);
        }
        assert_eq!(AttachmentMime::classify(b"GIF89a.."), AttachmentMime::Gif);
        assert!(!AttachmentMime::File.is_image());
        assert!(!AttachmentMime::Text.is_image());
        assert!(AttachmentMime::Png.is_image());
    }

    #[test]
    fn names_keep_only_the_last_component() {
        assert_eq!(attachment_name("/Users/me/shot.png"), "shot.png");
        assert_eq!(attachment_name("C:\\pics\\a b.jpg"), "a b.jpg");
        assert_eq!(attachment_name("  x\u{0}y.gif "), "xy.gif");
        assert_eq!(attachment_name("dir/"), "image");
        assert_eq!(attachment_name("../../x"), "x");
        assert_eq!(attachment_name("a/.."), "image");
        assert_eq!(attachment_name(""), "image");
        assert_eq!(attachment_file_name("", "file"), "file");
        assert_eq!(
            attachment_name(&"a".repeat(400)).chars().count(),
            MAX_ATTACHMENT_NAME_CHARS
        );
    }
}
