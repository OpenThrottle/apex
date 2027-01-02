//! The preview of an attachment (plan 01a29437): a dialog over the screen, opened from a chip in
//! the composer or on a sent turn. This holds what is open and says so; `ot-preview` works out
//! the content, which waits in [`crate::attachments::AttachmentImages`]
//! (`Controller::attachment_preview`) so no view carries a file's bytes.

use ot_client::domain::{AttachmentId, ChatId, CheckoutId};

use crate::client::ClientFailure;
use crate::effect::Effect;

/// What can happen to the preview.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Open(AttachmentId),
    /// A file of a thread's checkout, from the Files view (plan 01a29eaa): read through
    /// `chat.files.bytes`, previewed as an attachment is.
    OpenFile {
        chat_id: ChatId,
        checkout_id: CheckoutId,
        path: String,
    },
    Close,
    /// Markdown's source (`true`) or rendered form.
    Source(bool),
    /// Open a copy of the file, or show it in Finder.
    External {
        reveal: bool,
    },
    /// [`Effect::LoadPreview`] answered.
    Loaded {
        generation: u64,
        result: Result<Loaded, ClientFailure>,
    },
    /// [`Effect::OpenAttachment`] failed.
    ExternalFailed(ClientFailure),
}

/// What loading a preview found, besides the content in the cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub file_name: String,
    /// "Rust source · 12 KB".
    pub detail: String,
    /// Why only part is shown, or why nothing can be.
    pub note: Option<String>,
    /// It is Markdown: the source toggle applies.
    pub markdown: bool,
}

/// The preview dialog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentPreviewView {
    /// The attachment's id, also the key of its content (`Controller::attachment_preview`).
    pub id: String,
    /// The file's name; "Attachment" until it is known.
    pub title: String,
    /// "PDF document · 1.2 MB"; empty while loading.
    pub detail: String,
    pub loading: bool,
    /// Why it could not be loaded or opened.
    pub error: Option<String>,
    pub note: Option<String>,
    pub can_show_source: bool,
    pub show_source: bool,
    /// The file can be opened and shown in Finder here (macOS).
    pub can_open: bool,
    /// It is an unsent image on the composer: Mark up is offered.
    pub can_mark_up: bool,
    /// It is marked up: Revert to original is offered.
    pub can_revert: bool,
}

#[derive(Debug)]
struct Open {
    /// The attachment; `None` for a file of a checkout, which cannot be copied out or marked up.
    id: Option<AttachmentId>,
    /// Where the content waits in the cache (`AttachmentPreviewView::id`).
    key: String,
    loaded: Option<Loaded>,
    error: Option<String>,
    source: bool,
}

#[derive(Debug, Default)]
pub struct AttachmentPreview {
    open: Option<Open>,
    /// Tells a late answer for an earlier opening from this one's.
    generation: u64,
}

impl AttachmentPreview {
    pub fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Open(id) => {
                self.generation += 1;
                self.open = Some(Open {
                    id: Some(id),
                    key: id.to_string(),
                    loaded: None,
                    error: None,
                    source: false,
                });
                return vec![Effect::LoadPreview {
                    generation: self.generation,
                    id,
                }];
            }
            Event::OpenFile {
                chat_id,
                checkout_id,
                path,
            } => {
                self.generation += 1;
                let key = format!("file:{checkout_id}:{path}");
                self.open = Some(Open {
                    id: None,
                    key: key.clone(),
                    loaded: None,
                    error: None,
                    source: false,
                });
                return vec![Effect::LoadFilePreview {
                    generation: self.generation,
                    key,
                    chat_id,
                    checkout_id,
                    path,
                }];
            }
            Event::Close => self.open = None,
            Event::Source(source) => {
                if let Some(open) = &mut self.open {
                    open.source = source;
                }
            }
            Event::External { reveal } => {
                if let Some(open) = &mut self.open
                    && let Some(id) = open.id
                {
                    open.error = None;
                    return vec![Effect::OpenAttachment { id, reveal }];
                }
            }
            Event::Loaded { generation, result } => {
                if generation == self.generation
                    && let Some(open) = &mut self.open
                {
                    match result {
                        Ok(loaded) => open.loaded = Some(loaded),
                        Err(failure) => {
                            open.error = Some(message(&failure, "The file could not be loaded."));
                        }
                    }
                }
            }
            Event::ExternalFailed(failure) => {
                if let Some(open) = &mut self.open {
                    open.error = Some(message(&failure, "The file could not be opened."));
                }
            }
        }
        Vec::new()
    }

    #[must_use]
    pub fn view(&self) -> Option<AttachmentPreviewView> {
        let open = self.open.as_ref()?;
        let loaded = open.loaded.as_ref();
        Some(AttachmentPreviewView {
            id: open.key.clone(),
            title: loaded.map_or_else(|| "Attachment".to_owned(), |l| l.file_name.clone()),
            detail: loaded.map(|l| l.detail.clone()).unwrap_or_default(),
            loading: loaded.is_none() && open.error.is_none(),
            error: open.error.clone(),
            note: loaded.and_then(|l| l.note.clone()),
            can_show_source: loaded.is_some_and(|l| l.markdown),
            show_source: open.source,
            can_open: cfg!(any(target_os = "macos", windows))
                && loaded.is_some()
                && open.id.is_some(),
            // The composer knows: the app fills these in.
            can_mark_up: false,
            can_revert: false,
        })
    }
}

fn message(failure: &ClientFailure, fallback: &str) -> String {
    failure.display().unwrap_or_else(|| fallback.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::FailureKind;

    fn loaded(name: &str) -> Loaded {
        Loaded {
            file_name: name.to_owned(),
            detail: "Text · 2 bytes".to_owned(),
            note: None,
            markdown: true,
        }
    }

    #[test]
    fn a_late_answer_for_an_earlier_opening_is_dropped() {
        let mut preview = AttachmentPreview::default();
        preview.update(Event::Open(AttachmentId::new_v7()));
        preview.update(Event::Open(AttachmentId::new_v7()));
        preview.update(Event::Loaded {
            generation: 1,
            result: Ok(loaded("old.md")),
        });
        assert!(preview.view().is_some_and(|view| view.loading));
        preview.update(Event::Loaded {
            generation: 2,
            result: Ok(loaded("new.md")),
        });
        preview.update(Event::Source(true));
        let view = preview.view();
        assert!(view.is_some_and(|v| v.title == "new.md" && v.show_source && v.can_show_source));
        preview.update(Event::Close);
        assert_eq!(preview.view(), None);
    }

    #[test]
    fn a_failure_says_why() {
        let mut preview = AttachmentPreview::default();
        preview.update(Event::Open(AttachmentId::new_v7()));
        preview.update(Event::Loaded {
            generation: 1,
            result: Err(ClientFailure::new(FailureKind::NotFound, "no such file")),
        });
        let view = preview.view();
        assert!(view.is_some_and(|v| !v.loading && v.error.is_some()));
    }
}
