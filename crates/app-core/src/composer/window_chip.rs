//! A captured window in the draft (plan 01a2bf4e): its picture uploads as an attachment, and its
//! app, title and app text go with it as one chip ([`WindowContext`]).

use ot_client::domain::{AttachmentMime, MAX_TURN_ATTACHMENTS};

use super::ComposerScreen;
use crate::attachments::{self, DraftAttachment, FileInput, Upload};
use crate::context_chips::{ContextChip, WindowContext};
use crate::effect::Effect;
use crate::snap_shot::Capture;

/// The picture's file name.
const FILE_NAME: &str = "window.png";

/// Why a draft cannot take a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowRefusal {
    Sending,
    ReadOnly,
    /// It carries as many attachments as a message can.
    Full,
}

impl WindowRefusal {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Sending => "The message is being sent.".to_owned(),
            Self::ReadOnly => "This thread is read-only.".to_owned(),
            Self::Full => {
                format!("A message can carry at most {MAX_TURN_ATTACHMENTS} attachments.")
            }
        }
    }
}

/// A window the draft did not take, handed back so it can go to another.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RefusedWindow {
    pub capture: Capture,
    pub reason: WindowRefusal,
}

impl ComposerScreen {
    /// Add `capture` as one chip, whatever the driver: one that takes no pictures gets the
    /// picture as a file. A picture no message can carry (empty, or over the size limit) is left
    /// out with the reason shown, and the rest still goes.
    pub(crate) fn add_window(&mut self, capture: Capture) -> Result<Vec<Effect>, RefusedWindow> {
        let reason = if self.sending.is_some() {
            Some(WindowRefusal::Sending)
        } else if self.read_only() {
            Some(WindowRefusal::ReadOnly)
        } else if self.image_count() >= MAX_TURN_ATTACHMENTS {
            Some(WindowRefusal::Full)
        } else {
            None
        };
        if let Some(reason) = reason {
            return Err(RefusedWindow { capture, reason });
        }
        let context = Some(ContextChip::Window(WindowContext::new(&capture)));
        let picture = FileInput {
            file_name: FILE_NAME.to_owned(),
            mime: AttachmentMime::Png.as_str().to_owned(),
            bytes: capture.png,
        };
        let checked = attachments::check(vec![picture], self.image_count());
        self.attachment_error = checked.error;
        self.attachment_seq += 1;
        let local = self.attachment_seq;
        let picture = checked.accepted.into_iter().next();
        let (mime, byte_size, upload) = match &picture {
            Some((mime, file)) => (*mime, file.bytes.len() as u64, Upload::InFlight),
            None => (AttachmentMime::Png, 0, Upload::NoImage),
        };
        self.forget_window_pictures();
        if let Some((_, file)) = &picture {
            self.window_pictures.insert(local, file.bytes.clone());
        }
        self.attachments.push(DraftAttachment {
            local,
            file_name: FILE_NAME.to_owned(),
            mime,
            byte_size,
            upload,
            context,
            restored: false,
            markup: None,
        });
        Ok(picture
            .into_iter()
            .map(|(mime, file)| Effect::UploadAttachment {
                local,
                file_name: file.file_name,
                mime,
                bytes: file.bytes,
            })
            .collect())
    }

    /// Whether what [`Self::add_window`] would answer is known: the thread and its agent are read,
    /// and nothing read back is about to replace the draft. Offline nothing more is coming, so it
    /// is as known as it gets.
    pub(crate) fn knows_draft(&self) -> bool {
        !self.online
            || (self.synced
                && (self.chat_id.is_none() || self.setup_settled())
                && self.draft_sync.shown_read()
                && !self.stashes.busy())
    }

    /// `local`'s picture failed to upload and is still here to upload again.
    pub(super) fn can_retry_window(&self, local: u64) -> bool {
        self.window_pictures.contains_key(&local)
            && self
                .attachments
                .iter()
                .any(|a| a.local == local && matches!(a.upload, Upload::Failed(_)))
    }

    /// Upload the picture of window chip `local` again.
    pub(crate) fn retry_window(&mut self, local: u64) -> Vec<Effect> {
        if self.sending.is_some() || !self.can_retry_window(local) {
            return Vec::new();
        }
        let Some(bytes) = self.window_pictures.get(&local).cloned() else {
            return Vec::new();
        };
        let Some(chip) = self.attachments.iter_mut().find(|a| a.local == local) else {
            return Vec::new();
        };
        chip.upload = Upload::InFlight;
        vec![Effect::UploadAttachment {
            local,
            file_name: chip.file_name.clone(),
            mime: chip.mime,
            bytes,
        }]
    }

    /// The upload of `local` was answered: once the picture is at the daemon it is not needed here.
    pub(super) fn settle_window_picture(&mut self, local: u64) {
        let failed = self
            .kept_chips()
            .any(|a| a.local == local && matches!(a.upload, Upload::Failed(_)));
        if !failed {
            self.window_pictures.remove(&local);
        }
    }

    /// Drop the pictures of chips no draft holds any more.
    fn forget_window_pictures(&mut self) {
        let kept: std::collections::HashSet<u64> = self.kept_chips().map(|a| a.local).collect();
        self.window_pictures.retain(|local, _| kept.contains(local));
    }

    /// The chips of every draft, on screen or not.
    fn kept_chips(&self) -> impl Iterator<Item = &DraftAttachment> {
        self.attachments
            .iter()
            .chain(self.stored_attachments.values().flatten())
            .chain(self.new_attachments.values().flatten())
    }
}

#[cfg(test)]
mod tests;
