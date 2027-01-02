//! Long messages: the count near the prompt limit, and a large paste kept as a text attachment
//! with an Undo that puts the text in the draft after all.

use ot_client::domain::{prompt_length_label, prompt_length_refusal};

use super::{ComposerScreen, Event, PromptLengthView};
use crate::attachments::FileInput;
use crate::composer_editor;
use crate::effect::Effect;

/// The last paste that became a file: what Undo needs. Offered while its chip is on the draft.
#[derive(Debug)]
pub(super) struct PastedText {
    /// The chip's id.
    local: u64,
    file_name: String,
    text: String,
    /// The selection the paste would have replaced, in UTF-16 units of `draft`.
    selection: (u32, u32),
    /// The draft as it was pasted into.
    draft: String,
}

impl ComposerScreen {
    /// Attach `text` as `pasted-text-<n>.txt`, leaving the draft as it is.
    pub(super) fn attach_pasted_text(
        &mut self,
        text: String,
        selection: (u32, u32),
    ) -> Vec<Effect> {
        // A `/secret` with its value is no file to upload.
        let (draft, _) =
            crate::composer_editor::splice(&self.draft, selection.0, selection.1, &text);
        if super::secret_sheet::take_typed(&draft, &self.draft).is_some() {
            return self.update(Event::DraftChanged(draft));
        }
        let next = self
            .attachments
            .iter()
            .filter_map(|a| {
                a.file_name
                    .strip_prefix("pasted-text-")?
                    .strip_suffix(".txt")?
                    .parse::<u32>()
                    .ok()
            })
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let file_name = format!("pasted-text-{next}.txt");
        let before = self.attachment_seq;
        let effects = self.update(Event::FilesAttached {
            files: vec![FileInput {
                file_name: file_name.clone(),
                mime: "text/plain".to_owned(),
                bytes: text.clone().into_bytes(),
            }],
            paste_has_text: false,
        });
        if self.attachment_seq > before {
            self.pasted = Some(PastedText {
                local: self.attachment_seq,
                file_name,
                text,
                selection,
                draft: self.draft.clone(),
            });
        }
        effects
    }

    /// Take the file off the draft and put its text where the paste would have put it: over the
    /// same selection, or at the caret once the draft has changed.
    pub(super) fn undo_pasted_text(&mut self) -> Vec<Effect> {
        if self.sending.is_some() || self.pasted_file().is_none() {
            return Vec::new();
        }
        let Some(pasted) = self.pasted.take() else {
            return Vec::new();
        };
        let effects = self.remove_attachment(pasted.local);
        self.attachment_error = None;
        let (start, end) = if pasted.draft == self.draft {
            pasted.selection
        } else {
            let caret = self
                .caret
                .unwrap_or_else(|| composer_editor::utf16_len(&self.draft));
            (caret, caret)
        };
        let (draft, caret) = composer_editor::splice(&self.draft, start, end, &pasted.text);
        self.draft = draft;
        self.caret = Some(caret);
        self.error = None;
        effects
    }

    /// The name of the pasted file Undo would take back, while its chip is on this draft.
    pub(super) fn pasted_file(&self) -> Option<String> {
        let pasted = self.pasted.as_ref()?;
        self.attachments
            .iter()
            .any(|a| a.local == pasted.local)
            .then(|| pasted.file_name.clone())
    }

    /// The characters a send would carry.
    fn prompt_chars(&self) -> usize {
        self.send_prompt().chars().count()
    }

    /// Why the draft is too long to send.
    pub(super) fn length_refusal(&self) -> Option<String> {
        prompt_length_refusal(self.prompt_chars())
    }

    /// The count, once the draft is near the limit.
    pub(super) fn length_view(&self) -> Option<PromptLengthView> {
        let chars = self.prompt_chars();
        Some(PromptLengthView {
            label: prompt_length_label(chars)?,
            refusal: prompt_length_refusal(chars),
        })
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::MAX_PROMPT_CHARS;

    use super::super::Event;
    use super::super::tests::ready;
    use crate::effect::Effect;

    #[test]
    fn a_prompt_at_the_limit_sends_and_one_more_is_refused() {
        let (mut screen, checkouts) = ready(Default::default());
        screen.update(Event::TargetToggled(checkouts[0].id));
        screen.update(Event::DraftChanged("é".repeat(MAX_PROMPT_CHARS)));
        let view = screen.view(false);
        assert!(view.can_send, "{:?}", view.send_disabled_reason);
        assert_eq!(view.prompt_length.and_then(|length| length.refusal), None);

        screen.update(Event::DraftChanged("é".repeat(MAX_PROMPT_CHARS + 1)));
        let view = screen.view(false);
        assert!(!view.can_send);
        let refusal = view.prompt_length.and_then(|length| length.refusal);
        assert_eq!(view.send_disabled_reason, refusal);
        assert!(refusal.is_some_and(|r| r.contains("120,001")));
        assert!(screen.update(Event::SendTapped).is_empty());
    }

    #[test]
    fn a_large_paste_is_a_file_and_undo_puts_it_in_the_draft() {
        let (mut screen, _) = ready(Default::default());
        screen.update(Event::DraftChanged("see  please".to_owned()));
        let text = "line\n".repeat(300);
        let effects = screen.update(Event::TextPasted {
            text: text.clone(),
            selection_start: 4,
            selection_end: 4,
        });
        assert!(
            matches!(
                effects.as_slice(),
                [Effect::UploadAttachment { file_name, .. }] if file_name == "pasted-text-1.txt"
            ),
            "{effects:?}"
        );
        let view = screen.view(false);
        assert_eq!(view.draft, "see  please");
        assert_eq!(view.pasted_file.as_deref(), Some("pasted-text-1.txt"));

        screen.update(Event::PasteUndone);
        let view = screen.view(false);
        assert_eq!(view.draft, format!("see {text} please"));
        assert!(view.attachments.is_empty());
        assert_eq!(view.pasted_file, None);
    }

    #[test]
    fn each_pasted_file_gets_the_next_number() {
        let (mut screen, _) = ready(Default::default());
        for _ in 0..2 {
            screen.update(Event::TextPasted {
                text: "x".repeat(20_000),
                selection_start: 0,
                selection_end: 0,
            });
        }
        let names: Vec<_> = screen
            .view(false)
            .attachments
            .into_iter()
            .map(|a| a.file_name)
            .collect();
        assert_eq!(names, ["pasted-text-1.txt", "pasted-text-2.txt"]);
    }
}
