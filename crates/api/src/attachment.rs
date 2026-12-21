//! Wire types for chat image attachments (plan b8f7f54e).

use ot_domain::{Attachment, AttachmentMime, MAX_INLINE_ATTACHMENT_BYTES, WorkArtifact};
use serde::{Deserialize, Serialize};

use crate::Base64Bytes;

/// The largest JSON-RPC message, either way, the daemon and `ot-client` accept: room for an
/// attachment of [`MAX_INLINE_ATTACHMENT_BYTES`] as base64 (4 characters per 3 bytes) and the JSON
/// around it. jsonrpsee's own default (10 MiB) would refuse the largest image before
/// `attachment.upload` could answer `ATTACHMENT_TOO_LARGE`.
pub const MAX_RPC_MESSAGE_BYTES: u32 = 16 * 1024 * 1024;

const _: () = assert!(
    MAX_INLINE_ATTACHMENT_BYTES.div_ceil(3) * 4 + 64 * 1024 < MAX_RPC_MESSAGE_BYTES as usize
);

/// What `attachment.get` returns: the image's record and its bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentData {
    pub attachment: Attachment,
    pub data: Base64Bytes,
}

/// What `ledger.screenshot` returns: a `screenshot` artifact, its image type and its bytes, for
/// showing it on its task (plan 01a26736). A screenshot is at most [`MAX_SCREENSHOT_BYTES`](ot_domain::MAX_SCREENSHOT_BYTES).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotData {
    pub artifact: WorkArtifact,
    pub mime: AttachmentMime,
    pub data: Base64Bytes,
}
