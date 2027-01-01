//! Drafts that survive a restart (plan 01a29437): `otd` keeps each composer's text, attachments
//! and page chips. The composer reads a draft when it opens and saves what changed after
//! [`SAVE_DEBOUNCE`], at once when the user leaves it, and deletes it when it is sent or emptied.
//! The `drafts` maps stay as the app's own copy, so switching threads shows a draft at once.
//!
//! A change is noted after every app event ([`ComposerScreen::sync_drafts`]), not inside
//! [`ComposerScreen::update`], so the composer's other effects stay what they were.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ot_client::domain::{PlanId, RepositoryId};
use ot_client::{
    ComposerDraft, ComposerDraftEntry, ComposerDraftItem, ComposerDraftTarget, DraftMarkup,
};

use super::ComposerScreen;
use crate::attachments::{DraftAttachment, Markup, Upload};
use crate::context_chips::ContextChip;
use crate::effect::Effect;

/// A thread not started yet whose draft the composer keeps: in a plan's dock (or on the Chats
/// tab, `None`), or one a prompt link opened in a tab of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NewSlot {
    Plan(Option<PlanId>),
    Link(u32),
}

impl NewSlot {
    pub(super) const fn target(self) -> ComposerDraftTarget {
        match self {
            Self::Plan(plan_id) => ComposerDraftTarget::New { plan_id },
            Self::Link(slot) => ComposerDraftTarget::Link { slot },
        }
    }

    /// The slot of a new thread's `target`; a chat's has none, and counts as the Chats tab's.
    pub(super) const fn of(target: ComposerDraftTarget) -> Self {
        match target {
            ComposerDraftTarget::New { plan_id } => Self::Plan(plan_id),
            ComposerDraftTarget::Link { slot } => Self::Link(slot),
            ComposerDraftTarget::Chat { .. } => Self::Plan(None),
        }
    }
}

/// How long a change waits before it is saved, so typing is not a request per keystroke.
pub const SAVE_DEBOUNCE: Duration = Duration::from_millis(500);

/// What a saved draft holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DraftContent {
    pub text: String,
    pub items: Vec<ComposerDraftItem>,
    /// A new thread's worktree choice ([`ComposerDraft::worktree`]).
    pub worktree: Option<Vec<RepositoryId>>,
}

impl DraftContent {
    /// The saved form of a draft. A picked file still uploading (or that failed to) is left out;
    /// a page chip keeps its text meanwhile. So is a `/secret` line.
    pub(super) fn of(text: &str, attachments: &[DraftAttachment]) -> Self {
        Self {
            text: super::secret_sheet::without_commands(text).into_owned(),
            items: attachments
                .iter()
                // A marked-up copy still uploading is saved as what it replaces.
                .map(|a| match &a.markup {
                    Some(markup) if a.uploaded().is_none() => {
                        markup.previous.as_ref().unwrap_or(a)
                    }
                    _ => a,
                })
                .filter(|a| a.uploaded().is_some() || a.context.is_some())
                .map(|a| ComposerDraftItem {
                    attachment_id: a.uploaded(),
                    context: a.context.as_ref().map(ContextChip::saved),
                    markup: a.markup.as_ref().and_then(|markup| {
                        markup.original.uploaded().map(|original| DraftMarkup {
                            original_attachment_id: original,
                            marks: markup.marks.clone(),
                        })
                    }),
                })
                .collect(),
            worktree: None,
        }
    }

    fn with_worktree(mut self, worktree: Option<&Vec<RepositoryId>>) -> Self {
        self.worktree = worktree.cloned();
        self
    }
}

/// What `otd` holds, as far as the composer knows, and what is still to be saved.
#[derive(Debug, Default)]
pub(super) struct DraftSync {
    /// The last content sent to `otd` or read from it.
    saved: HashMap<ComposerDraftTarget, DraftContent>,
    /// Changed since: still to be saved.
    pending: HashMap<ComposerDraftTarget, DraftContent>,
    /// `pending` changed since the last save: a timer is wanted. A save that failed does not set
    /// it, so it is tried again with the next change or departure rather than in a loop.
    changed: bool,
    /// The armed debounce timer's token.
    armed: Option<u64>,
    token: u64,
    /// Drafts of chats just made here: `otd` has nothing of theirs to read, and a read racing
    /// the save would empty them.
    fresh: HashSet<ComposerDraftTarget>,
    /// Sent drafts, to delete without waiting.
    urgent: HashSet<ComposerDraftTarget>,
    /// A conversation has been opened: until then there is no composer to read a draft for.
    pub(super) opened: bool,
    /// The composer's target at the last sync.
    shown: Option<ComposerDraftTarget>,
    /// The draft being read, and what the composer held when it was asked for: only a part
    /// still as it was then is replaced by the answer.
    loading: Option<(ComposerDraftTarget, DraftContent)>,
    /// The shown target's draft was asked for.
    requested: bool,
}

impl DraftSync {
    /// The shown draft has been asked of `otd` and the answer is in.
    pub(super) const fn shown_read(&self) -> bool {
        self.requested && self.loading.is_none()
    }

    fn note(&mut self, target: ComposerDraftTarget, content: DraftContent) {
        let known = self
            .pending
            .get(&target)
            .or_else(|| self.saved.get(&target));
        if known.map_or_else(|| content == DraftContent::default(), |k| *k == content) {
            return;
        }
        // A draft never saved or read counts as empty: typing and erasing before the read
        // answers must not delete what `otd` holds.
        if self.saved.get(&target).cloned().unwrap_or_default() == content {
            self.pending.remove(&target);
        } else {
            self.pending.insert(target, content);
            self.changed = true;
        }
    }

    /// `target` is a chat just made, starting with `text`: save it, and read nothing for it.
    pub(super) fn start(&mut self, target: ComposerDraftTarget, text: &str) {
        self.pending.insert(
            target,
            DraftContent {
                text: text.to_owned(),
                ..DraftContent::default()
            },
        );
        self.urgent.insert(target);
        self.fresh.insert(target);
    }

    /// The draft of `target` was sent: delete it.
    pub(super) fn sent(&mut self, target: ComposerDraftTarget) {
        self.pending.insert(target, DraftContent::default());
        self.urgent.insert(target);
    }

    /// Save `target`'s change without waiting for the debounce.
    pub(super) fn urge(&mut self, target: ComposerDraftTarget) {
        self.urgent.insert(target);
    }

    pub(super) fn failed(&mut self, target: ComposerDraftTarget, content: DraftContent) {
        if self.saved.get(&target) == Some(&content) {
            self.saved.remove(&target);
            self.pending.entry(target).or_insert(content);
        }
    }

    /// The connection dropped: the timer and the read are forgotten, what is pending is kept.
    pub(super) fn offline(&mut self) {
        self.armed = None;
        self.loading = None;
        self.requested = false;
        self.changed = !self.pending.is_empty();
    }

    fn save(&mut self, target: ComposerDraftTarget) -> Option<Effect> {
        self.urgent.remove(&target);
        let content = self.pending.remove(&target)?;
        self.saved.insert(target, content.clone());
        Some(Effect::SaveDraft {
            target,
            text: content.text,
            items: content.items,
            worktree: content.worktree,
        })
    }

    fn flush(&mut self) -> Vec<Effect> {
        self.changed = false;
        self.armed = None;
        let targets: Vec<_> = self.pending.keys().copied().collect();
        targets.into_iter().filter_map(|t| self.save(t)).collect()
    }
}

impl ComposerScreen {
    pub(super) const fn draft_target(&self) -> ComposerDraftTarget {
        match self.chat_id {
            Some(chat_id) => ComposerDraftTarget::Chat { chat_id },
            None => self.new_slot().target(),
        }
    }

    /// Which new thread the composer writes when it is on none: a link's, else the plan dock's
    /// (or the Chats tab's).
    pub(super) const fn new_slot(&self) -> NewSlot {
        match self.link {
            Some(slot) => NewSlot::Link(slot),
            None => NewSlot::Plan(self.plan_id),
        }
    }

    /// What the open composer holds now.
    fn shown_content(&self) -> DraftContent {
        DraftContent::of(&self.draft, &self.attachments).with_worktree(self.worktree_pick())
    }

    /// Note what the open composer holds now.
    pub(super) fn note_draft(&mut self) {
        let content = self.shown_content();
        self.draft_sync.note(self.draft_target(), content);
    }

    /// Note a draft that is not on screen (or is): after an upload settled or an undo.
    pub(super) fn note_target(&mut self, target: ComposerDraftTarget) {
        if target == self.draft_target() {
            self.note_draft();
            return;
        }
        let (text, attachments, worktree) = match target {
            ComposerDraftTarget::Chat { chat_id } => (
                self.drafts.get(&chat_id),
                self.stored_attachments.get(&chat_id),
                None,
            ),
            ComposerDraftTarget::New { .. } | ComposerDraftTarget::Link { .. } => {
                let slot = NewSlot::of(target);
                (
                    self.new_drafts.get(&slot),
                    self.new_attachments.get(&slot),
                    self.worktree_picks.get(&slot),
                )
            }
        };
        let content = DraftContent::of(
            text.map_or("", String::as_str),
            attachments.map_or(&[], Vec::as_slice),
        )
        .with_worktree(worktree);
        self.draft_sync.note(target, content);
    }

    /// The upload of chip `local` settled: note the draft holding it, if it is not on screen.
    pub(super) fn note_stored_draft(&mut self, local: u64) {
        let holds = |list: &Vec<DraftAttachment>| list.iter().any(|a| a.local == local);
        let target = self
            .stored_attachments
            .iter()
            .find(|(_, list)| holds(list))
            .map(|(chat_id, _)| ComposerDraftTarget::Chat { chat_id: *chat_id })
            .or_else(|| {
                self.new_attachments
                    .iter()
                    .find(|(_, list)| holds(list))
                    .map(|(slot, _)| slot.target())
            });
        if let Some(target) = target {
            self.note_target(target);
        }
    }

    /// Bring `otd` in line with the drafts. The app calls this after every event; `left` says the
    /// user went somewhere else, so nothing waits for the debounce.
    pub(crate) fn sync_drafts(&mut self, left: bool) -> Vec<Effect> {
        self.note_draft();
        if !self.online {
            return Vec::new();
        }
        let target = self.draft_target();
        let moved = self.draft_sync.shown.replace(target) != Some(target);
        let mut effects = Vec::new();
        if moved || left {
            effects = self.draft_sync.flush();
        } else {
            let urgent: Vec<_> = self.draft_sync.urgent.iter().copied().collect();
            effects.extend(urgent.into_iter().filter_map(|t| self.draft_sync.save(t)));
        }
        if self.draft_sync.opened && (moved || !self.draft_sync.requested) {
            self.draft_sync.requested = true;
            // What could not be saved yet is newer than what `otd` has.
            let fresh = self.draft_sync.fresh.remove(&target);
            self.draft_sync.loading = (!fresh && !self.draft_sync.pending.contains_key(&target))
                .then(|| (target, self.shown_content()));
            if self.draft_sync.loading.is_some() {
                effects.push(Effect::LoadDraft { target });
            }
        }
        if self.draft_sync.changed
            && !self.draft_sync.pending.is_empty()
            && self.draft_sync.armed.is_none()
        {
            self.draft_sync.token += 1;
            self.draft_sync.armed = Some(self.draft_sync.token);
            effects.push(Effect::DraftDebounce {
                token: self.draft_sync.token,
                delay: SAVE_DEBOUNCE,
            });
        }
        effects
    }

    pub(super) fn save_drafts_due(&mut self, token: u64) -> Vec<Effect> {
        if self.draft_sync.armed != Some(token) || !self.online {
            return Vec::new();
        }
        self.draft_sync.flush()
    }

    /// The chips of a draft read back from `otd`, each with a new id.
    pub(super) fn restored_chips(
        &mut self,
        entries: Vec<ComposerDraftEntry>,
    ) -> Vec<DraftAttachment> {
        entries
            .into_iter()
            .map(|entry| {
                self.attachment_seq += 1;
                let local = self.attachment_seq;
                let context = entry.context.map(ContextChip::restored);
                let markup = entry.markup.map(|markup| {
                    self.attachment_seq += 1;
                    let original = markup.original;
                    Box::new(Markup {
                        marks: markup.marks,
                        previous: None,
                        original: DraftAttachment {
                            local: self.attachment_seq,
                            file_name: original.file_name,
                            mime: original.mime,
                            byte_size: original.byte_size,
                            upload: Upload::Done(original.id),
                            context: None,
                            restored: true,
                            markup: None,
                        },
                    })
                });
                match entry.attachment {
                    Some(a) => DraftAttachment {
                        local,
                        file_name: a.file_name,
                        mime: a.mime,
                        byte_size: a.byte_size,
                        upload: Upload::Done(a.id),
                        context,
                        restored: true,
                        markup,
                    },
                    None => DraftAttachment {
                        local,
                        file_name: "page".to_owned(),
                        mime: ot_client::domain::AttachmentMime::Png,
                        byte_size: 0,
                        upload: Upload::NoImage,
                        context,
                        restored: true,
                        markup: None,
                    },
                }
            })
            .collect()
    }

    /// `otd` answered a read. It replaces the text, and the chips, only where they are still as
    /// they were when the read was asked for: nothing typed, attached or picked since is
    /// overwritten.
    pub(super) fn draft_loaded(
        &mut self,
        target: ComposerDraftTarget,
        answer: Option<Option<ComposerDraft>>,
    ) {
        if self.draft_sync.loading.as_ref().map(|(t, _)| *t) != Some(target) {
            return;
        }
        let Some((_, before)) = self.draft_sync.loading.take() else {
            return;
        };
        // A failed read keeps what the composer has.
        let Some(draft) = answer else {
            return;
        };
        if target != self.draft_target() {
            return;
        }
        let (text, entries, worktree) =
            draft.map_or_else(Default::default, |d| (d.text, d.items, d.worktree));
        let stored = DraftContent {
            text: text.clone(),
            items: entries
                .iter()
                .map(|e| ComposerDraftItem {
                    attachment_id: e.attachment.as_ref().map(|a| a.id),
                    context: e.context.clone(),
                    markup: e.markup.as_ref().map(|markup| DraftMarkup {
                        original_attachment_id: markup.original.id,
                        marks: markup.marks.clone(),
                    }),
                })
                .collect(),
            worktree: worktree.clone(),
        };
        if self.worktree_pick() == before.worktree.as_ref() {
            self.set_worktree_pick(worktree);
        }
        if self.draft == before.text && self.draft != text {
            self.draft = text;
            self.caret = None;
        }
        let held = DraftContent::of(&self.draft, &self.attachments).items;
        let busy = self.sending.is_some()
            || self
                .attachments
                .iter()
                .any(|a| a.upload == Upload::InFlight);
        if held == before.items && held != stored.items && !busy {
            self.attachments = self.restored_chips(entries);
        }
        // `otd` holds this; anything the composer kept instead is noted as a change after.
        self.draft_sync.pending.remove(&target);
        self.draft_sync.saved.insert(target, stored);
    }
}

#[cfg(test)]
mod tests;
