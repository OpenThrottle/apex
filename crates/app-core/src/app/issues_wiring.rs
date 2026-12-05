//! The app's wiring of the Issues tab (OT plan 01a2344c): opening it on a repository, pushing an
//! issue's screen, the banner's way to Settings > Issues, and linking an issue to a chat (the
//! detail's "Link to chat" menu, and a linked issue's chip opening it). The model is
//! [`crate::issues`].
//!
//! "Link to chat" offers the chats the app already holds (the chat list) whose first target is a
//! checkout of the issue's repository (the composer's checkouts). "New chat" creates a chat with
//! no turn on the repository's primary checkout (`chat.create`), links the issue, and opens it:
//! the issue goes to the agent with the chat's first prompt.

use std::cmp::Reverse;

use ot_client::domain::{Chat, ChatId, CheckoutId, CheckoutKind, RepositoryId, SettingsScope};

use super::{App, Route};
use crate::chat_prefs::WidthClass;
use crate::client::ClientFailure;
use crate::effect::Effect;
use crate::issues::{
    self, IssuesInput, IssuesView, LINK_CHAT_CHOICES_MAX, LinkChatChoiceView, LinkedChat,
};
use crate::settings::SettingsPage;

impl App {
    /// The Issues tab, on `repository_id` when given (a repository's "Issues" action).
    pub(super) fn open_issues(&mut self, repository_id: Option<&str>) -> Vec<Effect> {
        let id = match repository_id.map(str::parse::<RepositoryId>) {
            Some(Ok(id)) => Some(id),
            Some(Err(_)) => return Vec::new(),
            None => None,
        };
        self.stack = vec![Route::Issues];
        let mut effects = self.load_catalog();
        effects.extend(match id {
            Some(id) => self.issues.open_repository(id),
            None => self.issues.opened(),
        });
        effects
    }

    pub(super) fn issues_intent(&mut self, input: IssuesInput) -> Vec<Effect> {
        match input {
            IssuesInput::OpenIssue { key } => {
                let Some(repository_id) = self.issues.repository_id() else {
                    return Vec::new();
                };
                let route = Route::Issue { repository_id, key };
                match self.stack.last() {
                    Some(top) if *top == route => return Vec::new(),
                    // From another issue it replaces that one, so Back returns to the list.
                    Some(Route::Issue { .. }) => {
                        if let Some(top) = self.stack.last_mut() {
                            *top = route;
                        }
                    }
                    _ => {
                        if !matches!(self.stack.last(), Some(Route::Issues)) {
                            self.stack = vec![Route::Issues];
                        }
                        self.stack.push(route);
                    }
                }
                self.enter()
            }
            IssuesInput::OpenSettings => {
                let scope = self
                    .issues
                    .repository_id()
                    .map_or(SettingsScope::Global, SettingsScope::Repository);
                self.settings.show_issue_scope(scope);
                self.open_settings_page(SettingsPage::Issues)
            }
            IssuesInput::OpenRepository => {
                let Some(repository_id) = self.issues.repository_id() else {
                    return Vec::new();
                };
                self.stack.push(Route::Repository(repository_id));
                self.enter()
            }
            IssuesInput::LinkToChat { chat_id } => self.link_issue_to_chat(&chat_id),
            IssuesInput::LinkToNewChat => self.link_issue_to_new_chat(),
            input => self.issues.update(issues::Event::Input(input)),
        }
    }

    /// The repository a chat works in: its first target's.
    fn repository_of_chat(&self, chat: &Chat) -> Option<RepositoryId> {
        let first = chat.targets.first()?;
        self.composer
            .checkouts()
            .iter()
            .find(|c| c.id == *first)
            .map(|c| c.repository_id)
    }

    /// The "Link to chat" menu's chats for an issue of `repository_id`: the newest chats that are
    /// not archived and work in it.
    pub(super) fn link_chat_choices(&self, repository_id: RepositoryId) -> Vec<LinkChatChoiceView> {
        let mut chats: Vec<&Chat> = self
            .chat_list
            .rows()
            .iter()
            .map(|row| &row.chat)
            .filter(|chat| chat.archived_at.is_none() && chat.deleted_at.is_none())
            .filter(|chat| self.repository_of_chat(chat) == Some(repository_id))
            .collect();
        chats.sort_by_key(|chat| Reverse(chat.updated_at));
        chats
            .into_iter()
            .take(LINK_CHAT_CHOICES_MAX)
            .map(|chat| LinkChatChoiceView {
                chat_id: chat.id.to_string(),
                title: chat.title.clone(),
            })
            .collect()
    }

    fn primary_checkout(&self, repository_id: RepositoryId) -> Option<CheckoutId> {
        self.composer
            .checkouts()
            .iter()
            .find(|c| c.repository_id == repository_id && c.kind == CheckoutKind::Primary)
            .map(|c| c.id)
    }

    /// Fill the open issue's "Link to chat" menu from the chats and checkouts the app holds.
    pub(super) fn fill_issue_links(&self, view: &mut IssuesView) {
        let (Some(detail), Some((repository_id, _))) = (&mut view.detail, self.issues.open_issue())
        else {
            return;
        };
        detail.link_chat_choices = self.link_chat_choices(repository_id);
        if detail.can_link_new_chat && self.primary_checkout(repository_id).is_none() {
            detail.can_link_new_chat = false;
            detail.link_new_chat_disabled_reason = Some(if self.composer.setup_loaded() {
                "This repository has no primary checkout to start a chat in".to_owned()
            } else {
                "Loading the repository's checkouts".to_owned()
            });
        }
    }

    fn link_issue_to_chat(&mut self, chat_id: &str) -> Vec<Effect> {
        let Ok(chat_id) = chat_id.parse::<ChatId>() else {
            return Vec::new();
        };
        let Some((repository_id, _)) = self.issues.open_issue() else {
            return Vec::new();
        };
        let wanted = chat_id.to_string();
        let Some(choice) = self
            .link_chat_choices(repository_id)
            .into_iter()
            .find(|choice| choice.chat_id == wanted)
        else {
            return Vec::new();
        };
        match self.issues.start_link(choice.title) {
            Some((token, _, key)) => vec![Effect::LinkIssueToChat {
                token,
                chat_id,
                key,
            }],
            None => Vec::new(),
        }
    }

    fn link_issue_to_new_chat(&mut self) -> Vec<Effect> {
        let Some((repository_id, _)) = self.issues.open_issue() else {
            return Vec::new();
        };
        let Some(checkout_id) = self.primary_checkout(repository_id) else {
            self.issues
                .link_refused("This repository has no primary checkout to start a chat in");
            return Vec::new();
        };
        match self.issues.start_link("a new chat".to_owned()) {
            Some((token, _, key)) => vec![Effect::LinkIssueToNewChat {
                token,
                checkout_id,
                key,
            }],
            None => Vec::new(),
        }
    }

    /// A link from the browser answered: show it on the issue, and open a chat made for it.
    pub(super) fn issue_linked(
        &mut self,
        token: u64,
        result: Result<LinkedChat, ClientFailure>,
    ) -> Vec<Effect> {
        let created = result
            .as_ref()
            .ok()
            .and_then(|linked| linked.created.clone());
        let mut effects = self
            .issues
            .update(issues::Event::LinkedToChat { token, result });
        if let Some(chat) = created {
            let chat_id = chat.id;
            self.chat_list.upsert_chat(*chat, false);
            let push = self.width == WidthClass::Narrow;
            effects.extend(self.open_chat(Some(chat_id.to_string()), push));
        }
        effects
    }

    /// A linked issue's chip: the issue in the Issues browser, over its repository's list.
    pub(super) fn open_linked_issue(&mut self, repository_id: &str, key: String) -> Vec<Effect> {
        let Ok(repository_id) = repository_id.parse::<RepositoryId>() else {
            return Vec::new();
        };
        self.stack = vec![Route::Issues, Route::Issue { repository_id, key }];
        self.enter()
    }
}
