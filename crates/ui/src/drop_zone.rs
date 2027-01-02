//! The Dioxus side of dropping files: the `dropping` state and class, dragover and dragleave, an
//! empty `files()` ignored, and reading the bytes. It hands the dropped files back; each caller
//! decides what they become. What a file is comes from its bytes (`ot-file-drop`), never from the
//! name or MIME type the webview reports.

use dioxus::html::{DragData, FileData, HasFileData as _};
use dioxus::prelude::*;
use ot_app_core::FileInput;
use ot_app_core::domain::MAX_ATTACHMENT_BYTES;
use ot_file_drop::sniff;

/// A drop target's state: whether a drag is over it.
#[derive(Clone, Copy)]
pub(crate) struct DropZone {
    dragging: Signal<bool>,
}

/// A drop target's state, for one element.
pub(crate) fn use_drop_zone() -> DropZone {
    DropZone {
        dragging: use_signal(|| false),
    }
}

impl DropZone {
    /// The class for the target's element: `base`, plus `dropping` while a drag is over it.
    pub(crate) fn class(self, base: &str) -> String {
        if (self.dragging)() {
            format!("{base} dropping")
        } else {
            base.to_owned()
        }
    }

    /// For `ondragover`: marks the target as accepting a drop while `enabled`.
    pub(crate) fn over(mut self, event: &Event<DragData>, enabled: bool) {
        if enabled {
            event.prevent_default();
            if !(self.dragging)() {
                self.dragging.set(true);
            }
        }
    }

    /// For `ondragleave`.
    pub(crate) fn leave(mut self) {
        self.dragging.set(false);
    }

    /// For `ondrop`: the dropped files, or `None` when not `enabled` or the drop holds no files.
    pub(crate) fn dropped(
        mut self,
        event: &Event<DragData>,
        enabled: bool,
    ) -> Option<Vec<FileData>> {
        self.dragging.set(false);
        if !enabled {
            return None;
        }
        event.prevent_default();
        let files = if cfg!(windows) {
            crate::page_drop::files(event)
        } else {
            event.files()
        };
        (!files.is_empty()).then_some(files)
    }
}

/// Reads picked or dropped files for `Intent::AttachChatFiles`; app-core checks their size and
/// count. A file that cannot be read is left out. A TIFF, BMP or HEIC, which
/// the chat API does not take, is converted to PNG off the UI thread; if that fails the original
/// goes on, and app-core refuses it.
pub(crate) async fn read_files(files: Vec<FileData>) -> Vec<FileInput> {
    let mut images = Vec::with_capacity(files.len());
    for file in files {
        // A file over the limit is not read: app-core only needs to see that it is too large to
        // refuse it, so it gets that many zeros.
        if file.size() > MAX_ATTACHMENT_BYTES as u64 {
            images.push(FileInput {
                file_name: file.name(),
                mime: String::new(),
                bytes: vec![0; MAX_ATTACHMENT_BYTES + 1],
            });
            continue;
        }
        let Ok(bytes) = file.read_bytes().await else {
            continue;
        };
        let mut image = FileInput {
            file_name: file.name(),
            mime: file.content_type().unwrap_or_default(),
            bytes: bytes.to_vec(),
        };
        if sniff(&image.bytes).is_some_and(|format| format.attachment_mime().is_none()) {
            let source = std::mem::take(&mut image.bytes);
            let (bytes, converted) = crate::runtime()
                .spawn_blocking(
                    move || match ot_file_drop::decode::convert_to_png(&source) {
                        Ok(png) => (png, true),
                        Err(_) => (source, false),
                    },
                )
                .await
                .unwrap_or_default();
            image.bytes = bytes;
            if converted {
                image.mime = "image/png".to_owned();
                image.file_name = png_name(&image.file_name);
            }
        }
        images.push(image);
    }
    images
}

/// `name` with a `.png` extension.
fn png_name(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    format!("{stem}.png")
}

/// Reads files dropped on a thread's row and hands them to `Intent::AttachFilesToChat`, which
/// opens the thread and attaches them to its draft.
pub(crate) fn attach_to_chat(chat_id: String, files: Vec<FileData>) {
    spawn(async move {
        let files = read_files(files).await;
        if !files.is_empty() {
            crate::common::send(ot_app_core::Intent::AttachFilesToChat { chat_id, files });
        }
    });
}
