//! Prompt links (plan 01a29e9e): a link opens a prefilled draft and never sends anything.
//!
//! * `openthrottle://new?prompt=…` opens a new tab on a new thread whose draft is its own
//!   (`ComposerDraftTarget::Link`), so a draft already written, the Chats tab's or another
//!   link's, is left as it is. Its `repo`, `provider` and `model` are matched against the
//!   composer's setup ([`crate::prompt_link_resolve`]), so a link waits until that is read. Its
//!   `pr` is read from the repository's forge for the draft's chip, and nothing else happens
//!   until the draft is sent (see `composer::prompt_link`).
//! * `openthrottle://chat/<uuid>?prompt=…` opens that thread and puts the prompt under its draft
//!   once the draft is read, with a toast whose Undo takes it back. An archived thread, or one
//!   this daemon has not got, gets a toast and no prompt.

use super::{App, Intent, WindowTabInput};
use crate::chat_list::UNDO_WINDOW;
use crate::composer::{self, LinkChoice, LinkDraft};
use crate::effect::Effect;
use crate::link_router::{PromptLink, PromptTarget};
use crate::prompt_link_resolve::{self, PendingPullRequest, PromptLinkCatalog, RepoChoice};
use ot_toast::ToastDuration;

use crate::toasts::{Toast, ToastAction};

impl App {
    /// Open prompt link `link`; `in_app` when it was clicked in the app, so a thread opens in
    /// this tab as a thread link does, else where a link the system hands over opens it.
    pub(super) fn open_prompt_link(&mut self, link: PromptLink, in_app: bool) -> Vec<Effect> {
        match link.target {
            PromptTarget::New { .. } if !self.composer.setup_settled() => {
                self.prompt_links.push(link);
                self.composer.update(composer::Event::LoadSetup)
            }
            PromptTarget::New { .. } => self.open_new_link_draft(&link),
            PromptTarget::Thread(chat_id) => {
                let archived = self
                    .chat_list
                    .chat(chat_id)
                    .is_some_and(|row| row.chat.archived_at.is_some());
                if archived {
                    return vec![archived_toast()];
                }
                self.composer.queue_link_append(
                    chat_id,
                    link.prompt,
                    prompt_link_resolve::notice_head(link.stripped),
                );
                if in_app {
                    self.intent(Intent::OpenChat {
                        chat_id: Some(chat_id.to_string()),
                    })
                } else {
                    self.open_thread_link(chat_id, None)
                }
            }
        }
    }

    /// A new tab on a new thread holding the link's draft, which nothing else shares.
    fn open_new_link_draft(&mut self, link: &PromptLink) -> Vec<Effect> {
        let default_driver = self.composer.new_thread_driver();
        let catalog = PromptLinkCatalog {
            repositories: self.catalog.repositories(),
            drivers: self.composer.capabilities(),
            default_driver: &default_driver,
        };
        let Some(resolved) = prompt_link_resolve::resolve(link, &catalog) else {
            return Vec::new();
        };
        let pick_targets = match (&resolved.repo, &link.target) {
            (RepoChoice::Ambiguous(_), PromptTarget::New { repo, .. }) => repo.clone(),
            _ => None,
        };
        let repository = match resolved.repo {
            RepoChoice::One(id) => Some(id),
            RepoChoice::Default | RepoChoice::Ambiguous(_) => None,
        };
        self.link_slot += 1;
        let slot = self.link_slot;
        let pull_request = resolved.pull_request;
        self.composer.start_link_draft(
            slot,
            LinkDraft {
                notice: resolved.notice_lines(),
                prompt: resolved.prompt,
                choice: LinkChoice {
                    driver: resolved.driver,
                    model: resolved.model,
                    repository,
                },
                pick_targets,
                pull_request,
            },
        );
        // The pull request is only read now; its worktree is made when the draft is sent.
        let mut effects = self.composer.read_link_pull(slot, pull_request);
        effects.extend(self.window_tab_intent(WindowTabInput::New));
        effects
    }

    /// After an event: the new-thread links that waited for the composer's setup, once it is in.
    pub(super) fn prompt_links_due(&mut self) -> Vec<Effect> {
        if (self.prompt_links.is_empty() && self.work_on_pulls.is_empty())
            || !self.composer.setup_settled()
        {
            return Vec::new();
        }
        let mut effects: Vec<Effect> = std::mem::take(&mut self.prompt_links)
            .into_iter()
            .flat_map(|link| self.open_new_link_draft(&link))
            .collect();
        for pull in std::mem::take(&mut self.work_on_pulls) {
            effects.extend(self.open_work_on_draft(pull));
        }
        effects
    }

    /// Work on a pull request: a new tab on a new thread, empty, whose worktree is made on the
    /// pull request's head when the first message is sent (the draft's `pr` chip does it).
    pub(super) fn work_on_pull_request(&mut self, repository_id: &str, number: u64) -> Vec<Effect> {
        let Ok(repository_id) = repository_id.parse() else {
            return Vec::new();
        };
        let pull = PendingPullRequest {
            repository_id,
            number,
        };
        if self.composer.setup_settled() {
            self.open_work_on_draft(pull)
        } else {
            self.work_on_pulls.push(pull);
            self.composer.update(composer::Event::LoadSetup)
        }
    }

    fn open_work_on_draft(&mut self, pull: PendingPullRequest) -> Vec<Effect> {
        self.link_slot += 1;
        let slot = self.link_slot;
        self.composer.start_link_draft(
            slot,
            LinkDraft {
                notice: Vec::new(),
                prompt: String::new(),
                choice: LinkChoice {
                    driver: None,
                    model: None,
                    repository: Some(pull.repository_id),
                },
                pick_targets: None,
                pull_request: Some(pull),
            },
        );
        let mut effects = self.composer.read_link_pull(slot, Some(pull));
        effects.extend(self.window_tab_intent(WindowTabInput::New));
        effects
    }

    /// After the drafts are synced: a thread link's prompt goes under the thread's draft once
    /// the thread is on show, known, and its draft read.
    pub(super) fn link_append_sync(&mut self) -> Vec<Effect> {
        let Some(chat_id) = self.composer.link_append_for() else {
            return Vec::new();
        };
        if let Some(conversation) = &self.conversation
            && conversation.chat_id() == Some(chat_id)
        {
            if conversation.is_not_found() {
                self.composer.drop_link_append();
                return self.toasts_now(vec![Effect::Toast(
                    Toast::info("Prompt not added")
                        .with_body("This thread is not here.")
                        .with_key("link-prompt"),
                )]);
            }
            match conversation.chat() {
                None => return Vec::new(),
                Some(chat) if chat.archived_at.is_some() => {
                    self.composer.drop_link_append();
                    return self.toasts_now(vec![archived_toast()]);
                }
                Some(_) => {}
            }
        }
        let Some(appended) = self.composer.take_link_append() else {
            return Vec::new();
        };
        self.discard_token += 1;
        let token = self.discard_token;
        self.link_undo = Some((token, appended));
        let mut effects = self.composer.sync_drafts(false);
        effects.push(Effect::Toast(
            Toast::info("Prompt added to the draft")
                .with_action("Undo", ToastAction::UndoLinkPrompt { token }, true)
                .with_duration(ToastDuration::After(UNDO_WINDOW))
                .with_key("link-prompt"),
        ));
        self.toasts_now(effects)
    }

    /// The Undo of the link prompt numbered `token`, while it is still the last one.
    pub(super) fn undo_link_prompt(&mut self, token: u64) -> Vec<Effect> {
        match self.link_undo.take() {
            Some((held, appended)) if held == token => {
                if self.composer.undo_link_append(&appended) {
                    Vec::new()
                } else {
                    vec![Effect::Toast(
                        Toast::info("Prompt not taken back")
                            .with_body("The draft was changed since.")
                            .with_key("link-prompt"),
                    )]
                }
            }
            other => {
                self.link_undo = other;
                Vec::new()
            }
        }
    }

    /// `effects` with their toasts queued, for what runs after the event's toasts were.
    fn toasts_now(&mut self, mut effects: Vec<Effect>) -> Vec<Effect> {
        self.resolve_toasts(&mut effects);
        effects
    }
}

fn archived_toast() -> Effect {
    Effect::Toast(
        Toast::info("Prompt not added")
            .with_body("This thread is archived. Unarchive it to write in it.")
            .with_key("link-prompt"),
    )
}

#[cfg(test)]
mod tests;
