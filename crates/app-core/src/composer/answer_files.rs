//! Files attached to the answer of an agent's question (plan 01a29437): chips per question of a
//! card, picked, pasted or dropped as the composer's are and uploaded the same way. The answer
//! sends their ids ([`ComposerScreen::answer_attachments`]).

use std::collections::{BTreeMap, HashMap};

use ot_client::domain::{AttachmentId, ChatTurnId, MAX_TURN_ATTACHMENTS, QuestionAttachments};

use super::ComposerScreen;
use crate::attachments::{self, ComposerAttachmentView, DraftAttachment, FileInput, Upload};
use crate::effect::Effect;

/// The files of one question card.
#[derive(Debug, Default)]
struct CardFiles {
    /// Each question's chips, in the order attached.
    questions: BTreeMap<String, Vec<DraftAttachment>>,
    /// Why the last files were refused, and for which question.
    error: Option<(String, String)>,
}

/// The chips of the question cards, by turn and request.
#[derive(Debug, Default)]
pub(super) struct AnswerFiles(HashMap<(ChatTurnId, String), CardFiles>);

impl AnswerFiles {
    pub(super) fn chips(&self) -> impl Iterator<Item = &DraftAttachment> {
        self.0
            .values()
            .flat_map(|card| card.questions.values().flatten())
    }

    pub(super) fn chips_mut(&mut self) -> impl Iterator<Item = &mut DraftAttachment> {
        self.0
            .values_mut()
            .flat_map(|card| card.questions.values_mut().flatten())
    }
}

impl ComposerScreen {
    /// Check `files` against the limits and upload the ones taken as chips of `question`.
    pub(super) fn attach_answer_files(
        &mut self,
        turn_id: ChatTurnId,
        request_id: String,
        question: String,
        files: Vec<FileInput>,
    ) -> Vec<Effect> {
        if !self.online || files.is_empty() {
            return Vec::new();
        }
        let card = self
            .answer_files
            .0
            .entry((turn_id, request_id))
            .or_default();
        // The limit is for the whole answer.
        let already = card.questions.values().map(Vec::len).sum::<usize>();
        let checked = attachments::check(files, already.min(MAX_TURN_ATTACHMENTS));
        card.error = checked.error.map(|error| (question.clone(), error));
        let chips = card.questions.entry(question).or_default();
        checked
            .accepted
            .into_iter()
            .map(|(mime, file)| {
                self.attachment_seq += 1;
                let local = self.attachment_seq;
                chips.push(DraftAttachment {
                    local,
                    file_name: file.file_name.clone(),
                    mime,
                    byte_size: file.bytes.len() as u64,
                    upload: Upload::InFlight,
                    context: None,
                    restored: false,
                    markup: None,
                });
                Effect::UploadAttachment {
                    local,
                    file_name: file.file_name,
                    mime,
                    bytes: file.bytes,
                }
            })
            .collect()
    }

    /// Take the chip `local` off its question, stopping its upload if it is still going.
    pub(super) fn remove_answer_file(
        &mut self,
        turn_id: ChatTurnId,
        request_id: String,
        local: u64,
    ) -> Vec<Effect> {
        let Some(card) = self.answer_files.0.get_mut(&(turn_id, request_id)) else {
            return Vec::new();
        };
        card.error = None;
        let mut uploading = false;
        for chips in card.questions.values_mut() {
            uploading |= chips
                .iter()
                .any(|a| a.local == local && a.upload == Upload::InFlight);
            chips.retain(|a| a.local != local);
        }
        self.upload_progress.remove(&local);
        if uploading {
            vec![Effect::CancelAttachmentUpload { local }]
        } else {
            Vec::new()
        }
    }

    /// Drop a card's files, as when its question is declined.
    pub(crate) fn discard_answer_files(
        &mut self,
        turn_id: ChatTurnId,
        request_id: &str,
    ) -> Vec<Effect> {
        let Some(card) = self
            .answer_files
            .0
            .remove(&(turn_id, request_id.to_owned()))
        else {
            return Vec::new();
        };
        card.questions
            .values()
            .flatten()
            .filter(|a| a.upload == Upload::InFlight)
            .map(|a| Effect::CancelAttachmentUpload { local: a.local })
            .collect()
    }

    /// The ids an answer to the card sends; `None` while a file is uploading or has failed, when
    /// it cannot be answered without leaving one out.
    pub(crate) fn answer_attachments(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
    ) -> Option<QuestionAttachments> {
        let Some(card) = self.answer_files.0.get(&(turn_id, request_id.to_owned())) else {
            return Some(QuestionAttachments::new());
        };
        card.questions
            .iter()
            .filter(|(_, chips)| !chips.is_empty())
            .map(|(question, chips)| {
                let ids: Option<Vec<AttachmentId>> =
                    chips.iter().map(DraftAttachment::uploaded).collect();
                ids.map(|ids| (question.clone(), ids))
            })
            .collect()
    }

    /// The chips of `question` and why the last files for it were refused.
    pub(crate) fn answer_file_views(
        &self,
        turn_id: ChatTurnId,
        request_id: &str,
        question: &str,
    ) -> (Vec<ComposerAttachmentView>, Option<String>) {
        let Some(card) = self.answer_files.0.get(&(turn_id, request_id.to_owned())) else {
            return (Vec::new(), None);
        };
        let chips = card
            .questions
            .get(question)
            .into_iter()
            .flatten()
            .map(|chip| {
                let mut view = chip.view();
                view.progress = self.upload_progress.get(&chip.local).copied();
                view
            })
            .collect();
        let error = card
            .error
            .as_ref()
            .filter(|(of, _)| of == question)
            .map(|(_, error)| error.clone());
        (chips, error)
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{Attachment, AttachmentMime, UnixMillis};

    use super::super::{Event, tests::ready};
    use super::*;
    use crate::chat_prefs::ChatPrefs;

    #[test]
    fn a_cards_files_upload_and_the_answer_waits_for_them() {
        let (mut screen, _) = ready(ChatPrefs::default());
        let turn = ChatTurnId::new_v7();
        let attached = screen.update(Event::AnswerFilesAttached {
            turn_id: turn,
            request_id: "q1".to_owned(),
            question: "Which?".to_owned(),
            files: vec![FileInput {
                file_name: "notes.md".to_owned(),
                mime: String::new(),
                bytes: b"blue".to_vec(),
            }],
        });
        let [Effect::UploadAttachment { local, .. }] = attached.as_slice() else {
            panic!("one upload: {attached:?}");
        };
        assert_eq!(screen.answer_attachments(turn, "q1"), None, "uploading");
        assert_eq!(screen.view(false).attachments, [], "not the composer's");
        let id = AttachmentId::new_v7();
        screen.update(Event::AttachmentUploaded {
            local: *local,
            result: Ok(Attachment {
                id,
                mime: AttachmentMime::Text,
                byte_size: 4,
                file_name: "notes.md".to_owned(),
                created_at: UnixMillis(1),
                turn_id: None,
            }),
        });
        assert_eq!(
            screen.answer_attachments(turn, "q1"),
            Some(QuestionAttachments::from([("Which?".to_owned(), vec![id])]))
        );
        let (chips, error) = screen.answer_file_views(turn, "q1", "Which?");
        assert_eq!((chips[0].file_name.as_str(), error), ("notes.md", None));
        screen.update(Event::AnswerFileRemoved {
            turn_id: turn,
            request_id: "q1".to_owned(),
            local: *local,
        });
        assert_eq!(
            screen.answer_attachments(turn, "q1"),
            Some(QuestionAttachments::new())
        );
    }
}
