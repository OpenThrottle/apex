//! Stashed drafts (plan 01a29437): Cmd+S puts the composer's draft (text, attachments and page
//! chips) away in `otd`, and with an empty composer opens the list, newest first. The composer is
//! emptied only once `otd` has the stash, so a refusal (the list is full) loses nothing. Picking
//! one swaps it with the draft in one call, then removes it from the list.

use ot_client::domain::ComposerStashId;
use ot_client::{ComposerDraftTarget, ComposerStash, ComposerStashContent};

use super::drafts::DraftContent;
use super::{ComposerScreen, OFFLINE_REASON};
use crate::attachments::{DraftAttachment, Upload};
use crate::client::ClientFailure;
use crate::context_chips::ContextChip;
use crate::effect::Effect;

/// The most characters of a stash's first line its row carries.
const MAX_TITLE_CHARS: usize = 120;

/// One row of the stash list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashRowView {
    pub id: String,
    /// The draft's first line, else what its first chip is.
    pub title: String,
    /// "2 attachments".
    pub detail: String,
}

/// What a stash or a swap takes out of a composer once `otd` answers.
#[derive(Debug)]
struct Moving {
    target: ComposerDraftTarget,
    text: String,
    /// The chips that go into the stash.
    chips: Vec<u64>,
}

#[derive(Debug, Default)]
pub(super) struct Stashes {
    /// The user opened the list and has not closed it.
    open: bool,
    /// The list as `otd` last answered it; `None` until it has, since the last opening.
    list: Option<Vec<ComposerStash>>,
    moving: Option<Moving>,
}

impl Stashes {
    /// A stash or a swap has not been answered yet.
    pub(super) const fn busy(&self) -> bool {
        self.moving.is_some()
    }

    /// Forget a request that changed nothing.
    pub(super) fn abandon(&mut self) {
        self.moving = None;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.list = None;
    }

    pub(super) fn view(&self) -> Option<Vec<StashRowView>> {
        Some(self.list.as_ref()?.iter().map(row).collect())
    }
}

fn row(stash: &ComposerStash) -> StashRowView {
    let line = stash
        .text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_owned);
    let chip = || {
        let entry = stash.items.first()?;
        entry
            .context
            .clone()
            .map(|context| ContextChip::restored(context).title())
            .or_else(|| entry.attachment.as_ref().map(|a| a.file_name.clone()))
    };
    let title = line.or_else(chip).unwrap_or_else(|| "(blank)".to_owned());
    StashRowView {
        id: stash.id.to_string(),
        title: title.chars().take(MAX_TITLE_CHARS).collect(),
        detail: match stash.items.len() {
            0 => "No attachments".to_owned(),
            1 => "1 attachment".to_owned(),
            n => format!("{n} attachments"),
        },
    }
}

impl ComposerScreen {
    /// Whether there is anything to put away.
    fn has_draft(&self) -> bool {
        let text = super::secret_sheet::without_commands(&self.draft);
        !text.trim().is_empty() || !self.attachments.is_empty()
    }

    /// The draft as a stash holds it, and what to take out of the composer once it is stored.
    /// Refused while a chip would be left out of the stash.
    fn draft_to_stash(&self) -> Result<(ComposerStashContent, Moving), String> {
        if self
            .attachments
            .iter()
            .any(|a| a.upload == Upload::InFlight)
        {
            return Err("Wait for the attachments to finish uploading to stash".to_owned());
        }
        if self
            .attachments
            .iter()
            .any(|a| a.context.is_none() && matches!(a.upload, Upload::Failed(_)))
        {
            return Err("Remove the attachment that failed to upload to stash".to_owned());
        }
        let content = DraftContent::of(&self.draft, &self.attachments);
        Ok((
            ComposerStashContent {
                text: content.text,
                items: content.items,
            },
            Moving {
                target: self.draft_target(),
                text: self.draft.clone(),
                chips: self.attachments.iter().map(|a| a.local).collect(),
            },
        ))
    }

    /// Mark the draft as about to be replaced, returning what to stash of it first.
    pub(super) fn begin_replacing(&mut self) -> Result<Option<ComposerStashContent>, String> {
        let (content, moving) = if self.has_draft() {
            let (content, moving) = self.draft_to_stash()?;
            (Some(content), moving)
        } else {
            let moving = Moving {
                target: self.draft_target(),
                text: self.draft.clone(),
                chips: Vec::new(),
            };
            (None, moving)
        };
        self.stashes.moving = Some(moving);
        Ok(content)
    }

    /// Put `text` and `chips` where [`Self::begin_replacing`] took the draft from.
    pub(super) fn finish_replacing(&mut self, text: String, chips: Vec<DraftAttachment>) {
        if let Some(moving) = self.stashes.moving.take() {
            self.settle_stash(moving, text, chips);
        }
    }

    /// Empty the composer of what an edit put there.
    pub(super) fn clear_edited(&mut self) {
        self.draft.clear();
        self.caret = None;
        self.attachments.clear();
        let target = self.draft_target();
        self.note_target(target);
        self.draft_sync.urge(target);
    }

    /// Cmd+S: stash the draft, or open the list when there is none.
    pub(super) fn stash_key(&mut self) -> Vec<Effect> {
        if self.sending.is_some() || self.stashes.busy() || self.read_only() {
            return Vec::new();
        }
        if !self.online {
            self.error = Some(OFFLINE_REASON.to_owned());
            return Vec::new();
        }
        self.error = None;
        if !self.has_draft() {
            self.stashes.open = true;
            self.stashes.list = None;
            return vec![Effect::ListStashes];
        }
        match self.draft_to_stash() {
            Ok((content, moving)) => {
                self.stashes.moving = Some(moving);
                vec![Effect::AddStash { content }]
            }
            Err(why) => {
                self.error = Some(why);
                Vec::new()
            }
        }
    }

    /// Put stash `id` into the composer, stashing the draft there first.
    pub(super) fn pick_stash(&mut self, id: ComposerStashId) -> Vec<Effect> {
        self.stashes.close();
        if self.sending.is_some() || self.stashes.busy() || self.read_only() || !self.online {
            return Vec::new();
        }
        self.error = None;
        let (replacement, moving) = if self.has_draft() {
            match self.draft_to_stash() {
                Ok((content, moving)) => (Some(content), moving),
                Err(why) => {
                    self.error = Some(why);
                    return Vec::new();
                }
            }
        } else {
            let moving = Moving {
                target: self.draft_target(),
                text: self.draft.clone(),
                chips: Vec::new(),
            };
            (None, moving)
        };
        self.stashes.moving = Some(moving);
        vec![Effect::TakeStash { id, replacement }]
    }

    pub(super) fn delete_stash(&mut self, id: ComposerStashId) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        if let Some(list) = &mut self.stashes.list {
            list.retain(|stash| stash.id != id);
        }
        vec![Effect::DeleteStash { id }]
    }

    pub(super) fn stashes_listed(&mut self, result: Result<Vec<ComposerStash>, ClientFailure>) {
        if !self.stashes.open {
            return;
        }
        match result {
            Ok(list) => self.stashes.list = Some(list),
            Err(failure) => {
                self.stashes.close();
                self.error = Some(failure.message);
            }
        }
    }

    /// A delete failed: say so, and read the list again if it is still on screen.
    pub(super) fn stash_delete_failed(&mut self, failure: ClientFailure) -> Vec<Effect> {
        self.error = Some(failure.message);
        if self.stashes.open {
            vec![Effect::ListStashes]
        } else {
            Vec::new()
        }
    }

    pub(super) fn stash_added(&mut self, result: Result<(), ClientFailure>) {
        let Some(moving) = self.stashes.moving.take() else {
            return;
        };
        match result {
            Ok(()) => self.settle_stash(moving, String::new(), Vec::new()),
            Err(failure) => self.error = Some(failure.message),
        }
    }

    pub(super) fn stash_taken(&mut self, result: Result<ComposerStash, ClientFailure>) {
        let Some(moving) = self.stashes.moving.take() else {
            return;
        };
        match result {
            Ok(stash) => {
                let chips = self.restored_chips(stash.items);
                self.settle_stash(moving, stash.text, chips);
            }
            Err(failure) => self.error = Some(failure.message),
        }
    }

    /// Take what was stashed out of its composer and put `text` and `chips` there. Anything typed
    /// or attached since the request stays, after them.
    fn settle_stash(&mut self, moving: Moving, text: String, chips: Vec<DraftAttachment>) {
        let target = moving.target;
        let shown = target == self.draft_target();
        let (mut draft, mut held) = if shown {
            (
                std::mem::take(&mut self.draft),
                std::mem::take(&mut self.attachments),
            )
        } else {
            let (draft, held) = match target {
                ComposerDraftTarget::Chat { chat_id } => (
                    self.drafts.remove(&chat_id),
                    self.stored_attachments.remove(&chat_id),
                ),
                ComposerDraftTarget::New { .. } | ComposerDraftTarget::Link { .. } => {
                    let slot = super::NewSlot::of(target);
                    (
                        self.new_drafts.remove(&slot),
                        self.new_attachments.remove(&slot),
                    )
                }
            };
            (draft.unwrap_or_default(), held.unwrap_or_default())
        };
        if draft == moving.text {
            draft = text;
        } else if !text.is_empty() {
            draft = format!("{text}\n\n{draft}");
        }
        held.retain(|a| !moving.chips.contains(&a.local));
        held.splice(0..0, chips);
        if shown {
            // A field with text in it takes another draft only when told the app changed it.
            if draft != moving.text && !draft.is_empty() {
                self.caret = Some(crate::composer_editor::utf16_len(&draft));
                self.draft_revision += 1;
            } else {
                self.caret = None;
            }
            self.draft = draft;
            self.attachments = held;
            self.attachment_error = None;
        } else {
            match target {
                ComposerDraftTarget::Chat { chat_id } => {
                    if !draft.is_empty() {
                        self.drafts.insert(chat_id, draft);
                    }
                    if !held.is_empty() {
                        self.stored_attachments.insert(chat_id, held);
                    }
                }
                ComposerDraftTarget::New { .. } | ComposerDraftTarget::Link { .. } => {
                    let slot = super::NewSlot::of(target);
                    if !draft.is_empty() {
                        self.new_drafts.insert(slot, draft);
                    }
                    if !held.is_empty() {
                        self.new_attachments.insert(slot, held);
                    }
                }
            }
        }
        self.note_target(target);
        // The stash is stored: the draft that goes with it is not left to the debounce.
        self.draft_sync.urge(target);
    }
}

#[cfg(test)]
mod tests;
