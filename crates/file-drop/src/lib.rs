//! What a dropped file is, judged by its bytes. The file's name and MIME type never gate it: a
//! desktop webview labels a PNG `text/html`, so only the content tells the truth.
//!
//! - [`sniff`] names a picture's format from its magic bytes.
//! - [`classify`] sorts a file into an image, a text file that becomes a spec, or a refusal.
//! - [`classify_for_chat`] does the same for a chat composer: an image, or any UTF-8 text.
//! - [`pick`] chooses which of several dropped files to use.
//! - With the `decode` feature, [`decode`] reads and re-encodes pictures.

use ot_domain::{AttachmentMime, CONTEXT_TEXT_MAX_BYTES, check_context_body};

#[cfg(feature = "decode")]
pub mod decode;

/// Shown when nothing in a drop can be used.
pub const NOTHING_USABLE: &str = "That file can't be added here. Drop an image (PNG, JPEG, WebP, GIF, TIFF, BMP or HEIC) or a Markdown or text file.";
/// A text file over the spec body limit.
pub const TEXT_TOO_LONG: &str = "That file is too long for a spec.";
/// A `.md` or `.txt` file that is not UTF-8.
pub const NOT_TEXT: &str = "That file isn't text.";
/// A composer drop that is neither a picture nor text.
pub const CHAT_NOT_ATTACHABLE: &str = "That file can't be attached. Drop an image or a text file.";
/// A composer drop that is not valid UTF-8.
pub const CHAT_NOT_UTF8: &str =
    "That file isn't text (it isn't valid UTF-8). Drop an image or a text file.";
/// A composer drop with a NUL byte: binary.
pub const CHAT_BINARY: &str =
    "That file is binary and can't be attached. Drop an image or a text file.";
/// A composer text drop over the limit.
pub const CHAT_TEXT_TOO_LONG: &str = "That file is too long to attach (256 KiB at most).";
/// A HEIC picture on a platform with no decoder for it.
pub const HEIC_APPLE_ONLY: &str = "HEIC pictures can only be read on macOS and iOS.";

/// A picture format [`sniff`] knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Tiff,
    Bmp,
    Heic,
}

impl ImageFormat {
    /// The attachment type the chat API takes as it is; `None` for TIFF, BMP and HEIC, which are
    /// converted to PNG first.
    #[must_use]
    pub const fn attachment_mime(self) -> Option<AttachmentMime> {
        match self {
            Self::Png => Some(AttachmentMime::Png),
            Self::Jpeg => Some(AttachmentMime::Jpeg),
            Self::Webp => Some(AttachmentMime::Webp),
            Self::Gif => Some(AttachmentMime::Gif),
            Self::Tiff | Self::Bmp | Self::Heic => None,
        }
    }

    /// Whether this platform can read the format.
    #[must_use]
    pub const fn readable_here(self) -> bool {
        match self {
            Self::Heic => cfg!(any(target_os = "macos", target_os = "ios")),
            _ => true,
        }
    }
}

/// The picture format `bytes` are, from their magic bytes; `None` for anything else.
#[must_use]
pub fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
    const HEIC_BRANDS: [&[u8]; 8] = [
        b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"mif1", b"msf1",
    ];
    if bytes.starts_with(PNG) {
        Some(ImageFormat::Png)
    } else if bytes.starts_with(JPEG) {
        Some(ImageFormat::Jpeg)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()) {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        Some(ImageFormat::Tiff)
    } else if bytes.starts_with(b"BM") && bytes.len() >= 26 {
        Some(ImageFormat::Bmp)
    } else if bytes.get(4..8) == Some(b"ftyp".as_slice())
        && bytes
            .get(8..12)
            .is_some_and(|brand| HEIC_BRANDS.contains(&brand))
    {
        Some(ImageFormat::Heic)
    } else {
        None
    }
}

/// What a dropped file is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A picture: it becomes a design.
    Image(ImageFormat),
    /// A UTF-8 `.md`, `.markdown` or `.txt` file: it becomes a spec.
    Text { title: String, body: String },
    /// Neither; the sentence says why.
    Refused(&'static str),
}

impl Kind {
    /// Whether the file can be used.
    #[must_use]
    pub const fn usable(&self) -> bool {
        !matches!(self, Self::Refused(_))
    }
}

/// Sorts a file by its bytes; `name` only tells a text file from other bytes and titles a spec.
#[must_use]
pub fn classify(name: &str, bytes: &[u8]) -> Kind {
    if let Some(format) = sniff(bytes) {
        return if format.readable_here() {
            Kind::Image(format)
        } else {
            Kind::Refused(HEIC_APPLE_ONLY)
        };
    }
    let Some(title) = text_title(name) else {
        return Kind::Refused(NOTHING_USABLE);
    };
    let Ok(body) = std::str::from_utf8(bytes) else {
        return Kind::Refused(NOT_TEXT);
    };
    // A byte order mark is not part of the text.
    let body = body.strip_prefix('\u{feff}').unwrap_or(body);
    if check_context_body(body).is_err() {
        return Kind::Refused(TEXT_TOO_LONG);
    }
    Kind::Text {
        title,
        body: body.to_owned(),
    }
}

/// Sorts a file dropped on a chat composer: a picture as for [`classify`], else any UTF-8 file
/// with no NUL byte, whatever its name, as [`Kind::Text`] with the file name as `title` and the body
/// without a byte order mark.
#[must_use]
pub fn classify_for_chat(name: &str, bytes: &[u8]) -> Kind {
    if let Some(format) = sniff(bytes) {
        return if format.readable_here() {
            Kind::Image(format)
        } else {
            Kind::Refused(HEIC_APPLE_ONLY)
        };
    }
    let body = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    // The domain's check, so the daemon's upload agrees with this one.
    if AttachmentMime::classify(bytes) != Some(AttachmentMime::Text) {
        return Kind::Refused(if body.contains(&0) {
            CHAT_BINARY
        } else if std::str::from_utf8(body).is_err() {
            CHAT_NOT_UTF8
        } else {
            CHAT_NOT_ATTACHABLE
        });
    }
    if body.len() > CONTEXT_TEXT_MAX_BYTES {
        return Kind::Refused(CHAT_TEXT_TOO_LONG);
    }
    let Ok(body) = std::str::from_utf8(body) else {
        return Kind::Refused(CHAT_NOT_UTF8);
    };
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    Kind::Text {
        title: if file.is_empty() { "file" } else { file }.to_owned(),
        body: body.to_owned(),
    }
}

/// The spec title for a text file's name: the last path part without its extension. `None` when
/// the extension is not a text one.
fn text_title(name: &str) -> Option<String> {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name).trim();
    let (stem, extension) = file.rsplit_once('.')?;
    if !["md", "markdown", "txt"]
        .iter()
        .any(|ext| extension.eq_ignore_ascii_case(ext))
    {
        return None;
    }
    let stem = stem.trim();
    Some(if stem.is_empty() { "Untitled" } else { stem }.to_owned())
}

/// The outcome of a drop of several files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    /// No files: do nothing.
    Nothing,
    /// Use the file at `index`; `skipped` others were not added.
    Use { index: usize, skipped: usize },
    /// No file can be used; the sentence says so.
    Refuse(&'static str),
}

/// The first usable file of any kind, in drop order, and how many others were left out. One file
/// that cannot be used is refused with its own reason; several, with [`NOTHING_USABLE`].
#[must_use]
pub fn pick(kinds: &[Kind]) -> Pick {
    match kinds {
        [] => Pick::Nothing,
        [Kind::Refused(reason)] => Pick::Refuse(reason),
        _ => kinds
            .iter()
            .position(Kind::usable)
            .map_or(Pick::Refuse(NOTHING_USABLE), |index| Pick::Use {
                index,
                skipped: kinds.len() - 1,
            }),
    }
}

/// Names shown in a skipped-files note before the rest are counted.
const NAMED: usize = 3;

/// What a drop left out, naming each file: "Not added: shot.png. Drop one file at a time to add
/// each." A file that could not have been used anyway says so, and then the hint is left off when
/// none of them could. `skipped` holds each left-out file's name and kind, in drop order; `None`
/// when it is empty.
#[must_use]
pub fn skipped_note(skipped: &[(&str, &Kind)]) -> Option<String> {
    if skipped.is_empty() {
        return None;
    }
    let mut names: Vec<String> = skipped
        .iter()
        .take(NAMED)
        .map(|(name, kind)| {
            if kind.usable() {
                (*name).to_owned()
            } else {
                format!("{name} (can't be used here)")
            }
        })
        .collect();
    let more = skipped.len().saturating_sub(NAMED);
    if more > 0 {
        names.push(format!("{more} more"));
    }
    let list = match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let hint = if skipped.iter().any(|(_, kind)| kind.usable()) {
        " Drop one file at a time to add each."
    } else {
        ""
    };
    Some(format!("Not added: {list}.{hint}"))
}
