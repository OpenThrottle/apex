//! A prompt link's draft in the composer (plan 01a29e9e): what a link may set, and nothing more.
//!
//! * A new thread's link opens a draft of its own ([`NewSlot::Link`]), never the Chats tab's
//!   draft or another link's. Its prompt, driver, model and repository come from the link
//!   ([`ComposerScreen::start_link_draft`]); access, mode, the Browser switch, attachments and
//!   toolsets start where a new thread opened by hand starts, since `Event::Opened` sets them as
//!   for any new thread and the link carries none of them. Nothing the link picks is remembered.
//! * A thread's link appends its prompt under that thread's draft, a blank line between, once
//!   the draft `otd` holds has been read, so it is never replaced
//!   ([`ComposerScreen::take_link_append`]). The app offers the undo.
//! * Either draft shows the link's notice above the composer until it is dismissed, sent or
//!   discarded. Nothing here sends.
//! * A new thread's link with a `pr` shows a chip for it ([`LinkPullView`]). Opening the draft
//!   only reads the pull request from the repository's forge (`pullRequests.list`); nothing is
//!   created, fetched or checked out. Sending the draft with the chip still there starts the
//!   thread in a new worktree on the pull request's head commit, fetched from the forge's own
//!   `refs/pull/<n>/head` first ([`ComposerScreen::link_pull_worktree`]), and otd links the pull
//!   request to the thread. A fork's pull request needs no remote added; its branch is `pr-<n>`.
//!   One that cannot be read keeps the draft on its default target and says why on the chip.
//!   Removing the chip drops the pull request. "Work on PR" opens exactly such a draft.

use ot_client::ComposerDraftTarget;
use ot_client::NewWorktree;
use ot_client::domain::{ChatId, RepositoryId, RepositoryPullRequest};

use super::{ComposerScreen, NewSlot};
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::prompt_link_resolve::PendingPullRequest;

/// Whose notice: a new thread's draft slot or a thread's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum NoticeKey {
    Slot(NewSlot),
    Chat(ChatId),
}

/// What a new thread's link set, applied each time its draft opens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LinkChoice {
    pub driver: Option<String>,
    pub model: Option<String>,
    /// The repository the draft starts in: its primary checkout, as a default, not a pick.
    pub repository: Option<RepositoryId>,
}

/// A new thread's link draft to open.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkDraft {
    pub prompt: String,
    pub choice: LinkChoice,
    pub notice: Vec<String>,
    /// Several repositories matched: open the target picker, filtered by this.
    pub pick_targets: Option<String>,
    /// The pull request the link named, in the repository it matched.
    pub pull_request: Option<PendingPullRequest>,
}

/// Where a link draft's pull request stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LinkPullState {
    /// Its forge was asked; no answer yet.
    Loading,
    /// Found, in this repository: the thread starts on `branch`.
    Ready { branch: String },
    /// Its branch is in a fork: the thread starts on `pr-<n>`, fetched from the forge's ref.
    Fork,
    /// It could not be read, for this reason: the draft keeps its default target.
    Failed(String),
}

/// A link draft's pull request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkPull {
    pub repository_id: RepositoryId,
    pub number: u64,
    pub state: LinkPullState,
}

impl LinkPull {
    /// What `pullRequests.list` is asked, for this pull request alone.
    fn query(&self) -> String {
        format!("#{}", self.number)
    }
}

/// How a link draft's pull request chip is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkPullTone {
    Loading,
    /// The thread will start on its branch.
    Ready,
    /// The draft keeps its default target: a fork, or a pull request that could not be read.
    Warning,
}

/// The chip of a pull request a prompt link named, above the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkPullView {
    /// "PR #123 · branch `feat/x`", "PR #123 is from a fork: starting on the default branch",
    /// "PR #123 could not be read: <why>", "PR #123 · reading…".
    pub label: String,
    pub tone: LinkPullTone,
    /// The remove button's name, "Remove PR #123".
    pub remove_label: String,
}

/// A thread link's prompt put under the thread's draft: what to put back on Undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkAppended {
    pub chat_id: ChatId,
    pub before: String,
    pub after: String,
}

/// `prompt` under `draft`, a blank line between when the draft holds anything.
pub(crate) fn appended(draft: &str, prompt: &str) -> String {
    if draft.trim().is_empty() {
        format!("{draft}{prompt}")
    } else {
        format!("{}\n\n{prompt}", draft.trim_end())
    }
}

impl ComposerScreen {
    pub(super) const fn notice_key(&self) -> NoticeKey {
        match self.chat_id {
            Some(chat_id) => NoticeKey::Chat(chat_id),
            None => NoticeKey::Slot(self.new_slot()),
        }
    }

    /// The link draft on show, when the composer is on one.
    pub(crate) const fn link_slot(&self) -> Option<u32> {
        if self.chat_id.is_none() {
            self.link
        } else {
            None
        }
    }

    /// The next `Event::Opened` of a new thread opens link draft `slot` (`None`: the Chats
    /// tab's own new thread).
    pub(crate) const fn open_link_slot(&mut self, slot: Option<u32>) {
        self.next_link = slot;
    }

    /// Whether a new thread is on show in the slot the next `Event::Opened` asks for.
    pub(crate) const fn shows_link_slot(&self) -> bool {
        match (self.link, self.next_link) {
            (None, None) => true,
            (Some(shown), Some(next)) => shown == next,
            _ => false,
        }
    }

    /// Make link draft `slot` and have the next `Event::Opened` of a new thread open it. It is
    /// saved to `otd` at once and never read back over.
    pub(crate) fn start_link_draft(&mut self, slot: u32, draft: LinkDraft) {
        let new = NewSlot::Link(slot);
        if !draft.prompt.is_empty() {
            self.new_drafts.insert(new, draft.prompt.clone());
        }
        self.draft_sync.start(new.target(), &draft.prompt);
        self.link_choices.insert(slot, draft.choice);
        self.link_notices.insert(NoticeKey::Slot(new), draft.notice);
        self.pick_targets = draft.pick_targets.map(|query| (slot, query));
        self.next_link = Some(slot);
    }

    /// Ask the forge for link draft `slot`'s pull request: a read and nothing more (no fetch, no
    /// branch, no worktree). Nothing to ask without one.
    pub(crate) fn read_link_pull(
        &mut self,
        slot: u32,
        pull: Option<PendingPullRequest>,
    ) -> Vec<Effect> {
        let Some(PendingPullRequest {
            repository_id,
            number,
        }) = pull
        else {
            return Vec::new();
        };
        let pull = LinkPull {
            repository_id,
            number,
            state: LinkPullState::Loading,
        };
        let effect = Effect::LoadPullRequests {
            repository_id,
            query: pull.query(),
        };
        self.link_pulls.insert(slot, pull);
        vec![effect]
    }

    /// `pullRequests.list` answered: fill in each link draft's pull request it was asked for.
    pub(super) fn link_pulls_found(
        &mut self,
        repository_id: RepositoryId,
        query: &str,
        result: &Result<Vec<RepositoryPullRequest>, ClientFailure>,
    ) {
        for pull in self.link_pulls.values_mut() {
            if pull.repository_id != repository_id
                || pull.query() != query
                || pull.state != LinkPullState::Loading
            {
                continue;
            }
            pull.state = match result {
                Ok(found) => match found.iter().find(|p| p.number == pull.number) {
                    Some(found) if found.from_fork == Some(true) => LinkPullState::Fork,
                    Some(found) if found.branch.trim().is_empty() => {
                        LinkPullState::Failed("its forge names no branch".to_owned())
                    }
                    Some(found) => LinkPullState::Ready {
                        branch: found.branch.trim().to_owned(),
                    },
                    None => LinkPullState::Failed("not found".to_owned()),
                },
                // `INVALID` arrives as "invalid input: <why>"; the why is the sentence for people.
                Err(ClientFailure { message, .. }) => LinkPullState::Failed(
                    message
                        .strip_prefix("invalid input: ")
                        .unwrap_or(message)
                        .to_owned(),
                ),
            };
        }
    }

    /// The pull request of the link draft on show.
    fn shown_link_pull(&self) -> Option<&LinkPull> {
        self.link_slot().and_then(|slot| self.link_pulls.get(&slot))
    }

    /// The chip of the link draft's pull request on show.
    pub(super) fn link_pull_view(&self) -> Option<LinkPullView> {
        let pull = self.shown_link_pull()?;
        let n = pull.number;
        let (label, tone) = match &pull.state {
            LinkPullState::Loading => (format!("PR #{n} · reading…"), LinkPullTone::Loading),
            LinkPullState::Ready { branch } => {
                (format!("PR #{n} · branch `{branch}`"), LinkPullTone::Ready)
            }
            LinkPullState::Fork => (
                format!("PR #{n} · from a fork: starting on branch `pr-{n}`"),
                LinkPullTone::Ready,
            ),
            LinkPullState::Failed(why) => (
                format!("PR #{n} could not be read: {why}. Starting on the default branch"),
                LinkPullTone::Warning,
            ),
        };
        Some(LinkPullView {
            label,
            tone,
            remove_label: format!("Remove PR #{n}"),
        })
    }

    /// The chip's remove button, and a sent or discarded link draft: the draft drops its pull
    /// request and starts on its default target.
    pub(crate) fn remove_link_pull(&mut self) {
        if let Some(slot) = self.link_slot() {
            self.link_pulls.remove(&slot);
        }
    }

    /// The worktree the link draft on show starts in: a new one of the pull request's
    /// repository, on its head branch fetched from `origin` (`origin/<branch>` is fetched first,
    /// see `NewWorktree::base`). None until the pull request is read, and for a fork or one that
    /// could not be read.
    pub(super) fn link_pull_worktree(&self) -> Option<NewWorktree> {
        if self.chat_id.is_some() {
            return None;
        }
        let pull = self.shown_link_pull()?;
        // The forge's own ref for the pull request's head serves a fork's branch too, so no
        // remote is added; it also tells otd which pull request to link to the thread.
        let branch = match &pull.state {
            LinkPullState::Ready { branch } => branch.clone(),
            LinkPullState::Fork => format!("pr-{}", pull.number),
            _ => return None,
        };
        if self.worktree_unavailable(pull.repository_id) {
            return None;
        }
        Some(NewWorktree {
            repository_id: pull.repository_id,
            base: Some(format!("refs/pull/{}/head", pull.number)),
            branch: Some(branch),
            additional_repositories: Vec::new(),
            prepared: None,
        })
    }

    /// `Event::Opened` of a link draft: what its link set, over the new thread's defaults.
    pub(super) fn apply_link_choice(&mut self) {
        let Some(slot) = self.link else {
            return;
        };
        let Some(choice) = self.link_choices.get(&slot).cloned() else {
            return;
        };
        let driver = choice
            .driver
            .filter(|d| self.capabilities.iter().any(|c| c.id == *d));
        // An agent or model the link named is a pick: a default agent does not replace it.
        let named = driver.is_some() || choice.model.is_some();
        if let Some(driver) = driver {
            self.driver = driver;
        }
        if named {
            self.note_agent_pick();
        }
        self.seeded_repository = choice.repository;
        // The driver's own model, effort and targets, then the link's model; none remembered.
        self.apply_prefs();
        if let Some(model) = choice.model {
            self.model = Some(model);
        }
        if named {
            self.note_agent_pick();
        }
        if let Some((_, query)) = self.pick_targets.take_if(|(s, _)| *s == slot) {
            self.target_picker.set_query(query);
            self.targets_open += 1;
        }
    }

    /// Leaving a link draft: keep the driver and model picked in it for when it opens again.
    pub(super) fn keep_link_choice(&mut self) {
        if let Some(slot) = self.link_slot()
            && self.new_agent.contains_key(&NewSlot::Link(slot))
            && let Some(choice) = self.link_choices.get_mut(&slot)
        {
            choice.driver = Some(self.driver.clone());
            choice.model.clone_from(&self.model);
        }
    }

    /// Put `prompt` under thread `chat_id`'s draft once it is read; `notice` shows above it.
    pub(crate) fn queue_link_append(
        &mut self,
        chat_id: ChatId,
        prompt: String,
        notice: Vec<String>,
    ) {
        self.link_append = Some((chat_id, prompt, notice));
    }

    /// The thread a link's prompt waits to be put under the draft of.
    pub(crate) fn link_append_for(&self) -> Option<ChatId> {
        self.link_append.as_ref().map(|(chat_id, _, _)| *chat_id)
    }

    /// Drop a waiting link prompt (its thread turned out archived or gone).
    pub(crate) fn drop_link_append(&mut self) {
        self.link_append = None;
    }

    /// Put the waiting link prompt under the draft of the thread on show, once what `otd` holds
    /// of it has been read (or cannot be). `None` while it waits.
    pub(crate) fn take_link_append(&mut self) -> Option<LinkAppended> {
        let (chat_id, _, _) = self.link_append.as_ref()?;
        let read = !self.online || self.draft_sync.shown_read();
        if self.chat_id != Some(*chat_id) || !read || self.sending.is_some() {
            return None;
        }
        let (chat_id, prompt, notice) = self.link_append.take()?;
        let before = self.draft.clone();
        let after = appended(&before, &prompt);
        self.set_link_text(after.clone());
        self.link_notices.insert(NoticeKey::Chat(chat_id), notice);
        Some(LinkAppended {
            chat_id,
            before,
            after,
        })
    }

    /// Undo of a link's append: the draft as it was, when nothing was typed since.
    pub(crate) fn undo_link_append(&mut self, appended: &LinkAppended) -> bool {
        let target = ComposerDraftTarget::Chat {
            chat_id: appended.chat_id,
        };
        if self.chat_id == Some(appended.chat_id) {
            if self.draft != appended.after {
                return false;
            }
            self.set_link_text(appended.before.clone());
        } else {
            let held = self
                .drafts
                .get(&appended.chat_id)
                .map_or("", String::as_str);
            if held != appended.after {
                return false;
            }
            if appended.before.is_empty() {
                self.drafts.remove(&appended.chat_id);
            } else {
                self.drafts
                    .insert(appended.chat_id, appended.before.clone());
            }
            self.note_target(target);
            self.draft_sync.urge(target);
        }
        self.link_notices.remove(&NoticeKey::Chat(appended.chat_id));
        true
    }

    /// The draft on show is now `text`, put in by the app: the field takes it, the caret at its
    /// end, and it is saved without waiting.
    fn set_link_text(&mut self, text: String) {
        self.caret = Some(crate::composer_editor::utf16_len(&text));
        self.draft = text;
        self.draft_revision += 1;
        self.error = None;
        self.note_draft();
        self.draft_sync.urge(self.draft_target());
    }

    /// The notice of the draft on show: "Opened from a link: check it before sending", then what
    /// the link lost. Empty without one.
    pub(super) fn link_notice(&self) -> Vec<String> {
        self.link_notices
            .get(&self.notice_key())
            .cloned()
            .unwrap_or_default()
    }

    /// The notice's close button.
    pub(crate) fn dismiss_link_notice(&mut self) {
        self.link_notices.remove(&self.notice_key());
    }
}

#[cfg(test)]
mod tests {
    use super::appended;

    #[test]
    fn a_prompt_goes_under_a_draft_with_a_blank_line_and_alone_in_an_empty_one() {
        assert_eq!(appended("", "fix it"), "fix it");
        assert_eq!(appended("half written", "fix it"), "half written\n\nfix it");
        assert_eq!(
            appended("half written\n", "fix it"),
            "half written\n\nfix it"
        );
    }
}
