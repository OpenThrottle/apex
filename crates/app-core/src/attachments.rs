//! Chat image attachments on the app side (plan b8f7f54e): the composer's client-side limits
//! (v1's: PNG, JPEG, GIF or WebP, at most [`MAX_TURN_ATTACHMENTS`] a turn, each at most
//! [`MAX_ATTACHMENT_BYTES`]), the chip views, and the image cache the views draw previews and
//! thumbnails from.
//!
//! The screen models never hold image bytes in their views. A chip and a sent turn's thumbnail
//! carry an `image_key`; the UI asks the cache (`Controller::attachment_image`) for its bytes. The
//! upload effect puts a picked image in the cache under the chip's key before it uploads, and
//! under the attachment's id once uploaded, so the sent turn shows it without fetching it back;
//! a turn loaded from the daemon fetches its images with `Effect::LoadAttachment`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};

use ot_client::domain::{
    Attachment, AttachmentId, AttachmentMime, MAX_ATTACHMENT_BYTES, MAX_TURN_ATTACHMENTS,
};

use crate::client::ClientFailure;
use crate::page_chips::{PageChipView, PageContext};

/// An image the user picked, pasted or dropped onto the composer, as the view read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageInput {
    /// The file's name, for the chip; a pasted image has none of its own (send `""`).
    pub file_name: String,
    /// The MIME type the picker or pasteboard gave; the bytes decide when they are recognised.
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// Where a chip's upload stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentState {
    Uploading,
    Ready,
    Failed,
}

/// One image chip above the composer's draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerAttachmentView {
    /// The chip's id: send it with `Intent::RemoveChatAttachment`.
    pub id: String,
    pub file_name: String,
    pub mime: String,
    /// "1.2 MB".
    pub size_label: String,
    pub state: AttachmentState,
    /// Why the upload failed, when it did.
    pub error: Option<String>,
    /// The key of its preview in the image cache (`Controller::attachment_image`).
    pub image_key: String,
}

/// One image a sent turn carried, for its thumbnail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnAttachmentView {
    /// The attachment's id, also its key in the image cache.
    pub id: String,
    pub file_name: String,
    pub mime: String,
    /// The image is in the cache: draw it (until then, a placeholder the size of a thumbnail).
    pub loaded: bool,
    /// It could not be fetched (cleaned up, or its file is gone): draw the name only.
    pub failed: bool,
}

/// The type an image is: what its bytes say, else the MIME type given; `None` when it is not one
/// of the four accepted.
fn image_type(image: &ImageInput) -> Option<AttachmentMime> {
    ot_file_drop::sniff(&image.bytes)
        .and_then(ot_file_drop::ImageFormat::attachment_mime)
        .or_else(|| image.mime.trim().parse().ok())
}

/// "1.2 MB", "340 KB", "12 bytes".
#[must_use]
pub fn size_label(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        #[allow(clippy::cast_precision_loss)]
        let mb = bytes as f64 / MB as f64;
        format!("{mb:.1} MB")
    } else if bytes >= KB {
        format!("{} KB", bytes.div_ceil(KB))
    } else {
        format!("{bytes} bytes")
    }
}

/// The name a chip shows: the file's, else "Pasted image".
fn display_name(image: &ImageInput) -> String {
    let name = image.file_name.trim();
    if name.is_empty() {
        "Pasted image".to_owned()
    } else {
        name.rsplit(['/', '\\']).next().unwrap_or(name).to_owned()
    }
}

/// One image of the composer's draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DraftAttachment {
    /// The chip's id, unique for the app session.
    pub local: u64,
    pub file_name: String,
    pub mime: AttachmentMime,
    pub byte_size: u64,
    pub upload: Upload,
    /// Set on a page element or page region chip (plan 01a27bad): its crop, if any, is this
    /// attachment's image.
    pub page: Option<PageContext>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Upload {
    InFlight,
    Done(AttachmentId),
    Failed(String),
    /// A page chip with no screenshot to send: its text goes alone.
    NoImage,
}

/// The image cache key of a chip that has no attachment id yet.
pub(crate) fn local_key(local: u64) -> String {
    format!("local-{local}")
}

impl DraftAttachment {
    pub(crate) fn view(&self) -> ComposerAttachmentView {
        let (state, error) = match &self.upload {
            Upload::InFlight => (AttachmentState::Uploading, None),
            Upload::Done(_) | Upload::NoImage => (AttachmentState::Ready, None),
            Upload::Failed(error) => (AttachmentState::Failed, Some(error.clone())),
        };
        ComposerAttachmentView {
            id: self.local.to_string(),
            file_name: self.file_name.clone(),
            mime: self.mime.as_str().to_owned(),
            size_label: size_label(self.byte_size),
            state,
            error,
            image_key: local_key(self.local),
        }
    }

    /// The page chip's view, when this is one.
    pub(crate) fn page_view(&self) -> Option<PageChipView> {
        let page = self.page.as_ref()?;
        let view = self.view();
        Some(PageChipView {
            id: view.id,
            kind: page.kind(),
            title: page.title(),
            detail: page.detail(),
            tip: page.tip(),
            image_key: (self.upload != Upload::NoImage).then_some(view.image_key),
            state: view.state,
            error: view.error,
        })
    }

    /// It carries an image (a picked one, or a page chip's crop): it counts towards the turn's
    /// image limit.
    pub(crate) fn has_image(&self) -> bool {
        self.upload != Upload::NoImage
    }

    pub(crate) const fn uploaded(&self) -> Option<AttachmentId> {
        match self.upload {
            Upload::Done(id) => Some(id),
            _ => None,
        }
    }

    /// Settle the upload with the daemon's answer.
    pub(crate) fn settle(&mut self, result: Result<Attachment, ClientFailure>) {
        self.upload = match result {
            Ok(attachment) => Upload::Done(attachment.id),
            Err(failure) => Upload::Failed(match failure.conflict.as_deref() {
                Some(conflict) => crate::common::conflict_message(conflict),
                None => failure
                    .display()
                    .unwrap_or_else(|| "The image could not be uploaded".to_owned()),
            }),
        };
    }
}

/// What checking a batch of images against the limits gave: the ones to upload, and the copy for
/// the ones refused (`None` when every one was taken).
pub(crate) struct Checked {
    pub accepted: Vec<(AttachmentMime, ImageInput)>,
    pub error: Option<String>,
}

/// Check `images` against the limits, `already` being how many the draft holds. The first
/// refusal's copy wins; a batch over the count limit takes the ones that fit.
pub(crate) fn check(images: Vec<ImageInput>, already: usize) -> Checked {
    let mut accepted = Vec::new();
    let mut error = None;
    for image in images {
        let name = display_name(&image);
        let refusal = if already + accepted.len() >= MAX_TURN_ATTACHMENTS {
            Some(format!(
                "A message can carry at most {MAX_TURN_ATTACHMENTS} images."
            ))
        } else if image.bytes.is_empty() {
            Some(format!("{name} is empty."))
        } else if image.bytes.len() > MAX_ATTACHMENT_BYTES {
            Some(format!(
                "{name} is {}; an image can be at most {}.",
                size_label(image.bytes.len() as u64),
                size_label(MAX_ATTACHMENT_BYTES as u64)
            ))
        } else {
            match image_type(&image) {
                Some(mime) => {
                    accepted.push((
                        mime,
                        ImageInput {
                            file_name: name,
                            ..image
                        },
                    ));
                    None
                }
                None => Some(format!(
                    "{name} is not an image this can send: attach a PNG, JPEG, GIF or WebP."
                )),
            }
        };
        if error.is_none() {
            error = refusal;
        }
    }
    Checked { accepted, error }
}

/// How many images the cache keeps before it drops the oldest: a draft's eight and the thumbnails
/// of the turns on screen, without growing for the whole session.
const CACHE_CAPACITY: usize = 64;

/// An image held for drawing: its bytes and MIME type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentImage {
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// The attachment images, in memory only, keyed by a chip's `image_key` or an attachment id.
/// Shared (`Arc`) between the driver and the UI's handle; every method is cheap. Keeps the
/// [`CACHE_CAPACITY`] most recently put.
#[derive(Debug, Default)]
pub struct AttachmentImages {
    inner: Mutex<Images>,
}

#[derive(Debug, Default)]
struct Images {
    images: HashMap<String, AttachmentImage>,
    order: VecDeque<String>,
}

impl AttachmentImages {
    fn inner(&self) -> std::sync::MutexGuard<'_, Images> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<AttachmentImage> {
        self.inner().images.get(key).cloned()
    }

    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.inner().images.contains_key(key)
    }

    pub fn put(&self, key: String, image: AttachmentImage) {
        let mut inner = self.inner();
        inner.order.retain(|k| *k != key);
        inner.order.push_back(key.clone());
        inner.images.insert(key, image);
        while inner.order.len() > CACHE_CAPACITY {
            if let Some(oldest) = inner.order.pop_front() {
                inner.images.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(name: &str, len: usize) -> ImageInput {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        bytes.resize(len.max(8), 0);
        ImageInput {
            file_name: name.to_owned(),
            mime: "image/png".to_owned(),
            bytes,
        }
    }

    #[test]
    fn the_bytes_decide_the_type_and_the_mime_is_the_fallback() {
        let checked = check(
            vec![
                ImageInput {
                    mime: "application/octet-stream".to_owned(),
                    ..png("a.png", 20)
                },
                ImageInput {
                    file_name: "b.webp".to_owned(),
                    mime: "image/webp".to_owned(),
                    bytes: b"not sniffable".to_vec(),
                },
            ],
            0,
        );
        let types: Vec<AttachmentMime> = checked.accepted.iter().map(|(m, _)| *m).collect();
        assert_eq!(types, [AttachmentMime::Png, AttachmentMime::Webp]);
        assert_eq!(checked.error, None);
    }

    #[test]
    fn other_types_empty_and_oversized_images_are_refused_with_their_name() {
        let pdf = ImageInput {
            file_name: "/Users/me/doc.pdf".to_owned(),
            mime: "application/pdf".to_owned(),
            bytes: b"%PDF-1.7".to_vec(),
        };
        let checked = check(vec![pdf], 0);
        assert!(checked.accepted.is_empty());
        assert_eq!(
            checked.error.as_deref(),
            Some("doc.pdf is not an image this can send: attach a PNG, JPEG, GIF or WebP.")
        );

        let empty = ImageInput {
            bytes: Vec::new(),
            ..png("", 0)
        };
        assert_eq!(
            check(vec![empty], 0).error.as_deref(),
            Some("Pasted image is empty.")
        );

        let big = png("big.png", MAX_ATTACHMENT_BYTES + 1);
        assert_eq!(
            check(vec![big], 0).error.as_deref(),
            Some("big.png is 10.0 MB; an image can be at most 10.0 MB.")
        );
        assert!(
            check(vec![png("max.png", MAX_ATTACHMENT_BYTES)], 0)
                .error
                .is_none()
        );
    }

    #[test]
    fn a_batch_over_the_count_takes_the_ones_that_fit() {
        let batch: Vec<ImageInput> = (0..4).map(|i| png(&format!("{i}.png"), 16)).collect();
        let checked = check(batch, MAX_TURN_ATTACHMENTS - 2);
        let names: Vec<&str> = checked
            .accepted
            .iter()
            .map(|(_, i)| i.file_name.as_str())
            .collect();
        assert_eq!(names, ["0.png", "1.png"]);
        assert_eq!(
            checked.error.as_deref(),
            Some("A message can carry at most 8 images.")
        );
    }

    #[test]
    fn sizes_read_as_bytes_kilobytes_or_megabytes() {
        assert_eq!(size_label(12), "12 bytes");
        assert_eq!(size_label(1500), "2 KB");
        assert_eq!(size_label(1_258_291), "1.2 MB");
    }

    #[test]
    fn the_cache_drops_the_oldest_beyond_its_capacity() {
        let cache = AttachmentImages::default();
        let image = |n: u8| AttachmentImage {
            mime: "image/png".to_owned(),
            bytes: vec![n],
        };
        for n in 0..=CACHE_CAPACITY {
            cache.put(format!("k{n}"), image(1));
        }
        assert!(!cache.contains("k0"));
        assert!(cache.contains("k1"));
        cache.put("k1".to_owned(), image(2));
        cache.put("extra".to_owned(), image(3));
        assert_eq!(
            cache.get("k1").map(|i| i.bytes),
            Some(vec![2]),
            "a put renews it"
        );
        assert!(!cache.contains("k2"));
    }
}
