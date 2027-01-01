//! The composer's side of context chips (plan 01a29437): adding a review comment, a terminal
//! excerpt or a quote from a reply, keeping its token in the draft, and a quote's comment. The chips themselves are [`crate::context_chips`].

use super::ComposerScreen;
use crate::attachments::{DraftAttachment, Upload};
use crate::composer_editor;
use crate::context_chips::{ContextChip, ContextChipView, ReplyQuote};

impl ComposerScreen {
    /// Whether a chip can be added now: not while sending, nor to a read-only thread.
    pub(crate) fn can_add_context(&self) -> bool {
        self.sending.is_none() && !self.read_only()
    }

    /// Add the chip `of` makes of the next number for its kind, with its token at the caret.
    pub(super) fn add_context(&mut self, of: impl Fn(u32) -> ContextChip) {
        if !self.can_add_context() {
            return;
        }
        let kind = of(0).kind();
        let number = 1 + self
            .attachments
            .iter()
            .filter_map(|a| match a.context.as_ref()? {
                ContextChip::ReviewComment { number, .. }
                | ContextChip::Terminal { number, .. }
                | ContextChip::Quote { number, .. }
                | ContextChip::PullRequest { number, .. } => a
                    .context
                    .as_ref()
                    .filter(|c| c.kind() == kind)
                    .map(|_| *number),
                ContextChip::Page(_) | ContextChip::Window(_) => None,
            })
            .max()
            .unwrap_or(0);
        let chip = of(number);
        if let Some(token) = chip.token() {
            self.insert_token(&token);
        }
        self.attachment_seq += 1;
        self.attachments.push(DraftAttachment {
            local: self.attachment_seq,
            file_name: chip.title(),
            mime: ot_client::domain::AttachmentMime::Text,
            byte_size: 0,
            upload: Upload::NoImage,
            context: Some(chip),
            restored: false,
            markup: None,
        });
        self.error = None;
    }

    /// A quote's chip, whose comment field takes the keyboard.
    pub(super) fn add_quote(&mut self, quote: &ReplyQuote) {
        if !self.can_add_context() {
            return;
        }
        self.add_context(|number| ContextChip::Quote {
            number,
            quote: quote.clone(),
        });
        self.quote_focus = Some(self.attachment_seq);
    }

    /// The comment typed on the quote chip `local`.
    pub(super) fn set_quote_comment(&mut self, local: u64, comment: String) {
        if self.sending.is_some() {
            return;
        }
        let chip = self.attachments.iter_mut().find(|a| a.local == local);
        if let Some(ContextChip::Quote { quote, .. }) = chip.and_then(|a| a.context.as_mut()) {
            quote.comment = comment;
            self.error = None;
        }
    }

    /// The quote chip `local`'s comment field has the keyboard now.
    pub(super) fn quote_focused(&mut self, local: u64) {
        if self.quote_focus == Some(local) {
            self.quote_focus = None;
        }
    }

    /// The draft's context chips, as drawn.
    pub(super) fn context_chip_views(&self) -> Vec<ContextChipView> {
        self.attachments
            .iter()
            .filter_map(|a| {
                let mut view = a.context_view()?;
                view.focus_comment = self.quote_focus == Some(a.local);
                view.retry = self.can_retry_window(a.local).then(|| {
                    crate::app::Intent::RetryChatAttachment {
                        attachment_id: a.local.to_string(),
                    }
                });
                Some(view)
            })
            .collect()
    }

    /// Write `token` into the draft at the caret, a space apart from the words around it.
    pub(super) fn insert_token(&mut self, token: &str) {
        let end = composer_editor::utf16_len(&self.draft);
        let caret = self.caret.unwrap_or(end).min(end);
        let (head, _) = composer_editor::splice(&self.draft, caret, end, "");
        let tail = &self.draft[head.len()..];
        let before = if head.ends_with(|c: char| !c.is_whitespace()) {
            " "
        } else {
            ""
        };
        let after = if tail.starts_with(char::is_whitespace) {
            ""
        } else {
            " "
        };
        let (draft, caret) = composer_editor::splice(
            &self.draft,
            caret,
            caret,
            &format!("{before}{token}{after}"),
        );
        self.set_draft_from_app(draft, caret);
    }

    /// Take `token` out of the draft, with the space that followed it.
    pub(super) fn remove_token(&mut self, token: &str) {
        let Some(at) = self.draft.find(token) else {
            return;
        };
        let mut end = at + token.len();
        let head = &self.draft[..at];
        if (head.is_empty() || head.ends_with(char::is_whitespace))
            && self.draft[end..].starts_with(' ')
        {
            end += 1;
        }
        let caret = composer_editor::utf16_len(head);
        let draft = format!("{head}{}", &self.draft[end..]);
        self.set_draft_from_app(draft, caret);
    }

    /// The draft changed here rather than in the field: the field has to take it.
    pub(super) fn set_draft_from_app(&mut self, draft: String, caret: u32) {
        self.recall.edited(&draft);
        self.draft = draft;
        self.caret = Some(caret);
        self.draft_revision += 1;
    }
}
