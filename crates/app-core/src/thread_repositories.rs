//! The repositories of a running thread (OT plan a2a61f62, decision 11): add more to it, and see
//! the ones that join on its next turn.
//!
//! A thread that has started gets "Add repositories". The picker lists the project's repositories
//! first and leaves out repositories whose checkout is missing, the ones already in the thread and
//! the ones already queued. Confirming queues them (`chat.addRepositories`, accepted mid-turn
//! too); each queued repository shows as a chip ("Applies next turn") with a remove button
//! (`chat.removePendingRepository`) until the daemon makes its worktree when the next turn starts.
//!
//! The model belongs to one conversation, which owns the chat row the answers replace.

use std::collections::{BTreeSet, HashSet};

use ot_client::domain::{Chat, ChatId, Checkout, Repository, RepositoryId};

use crate::catalog::Catalog;
use crate::client::ClientFailure;
use crate::common::{OFFLINE_REASON, count_of};
use crate::effect::Effect;
use crate::project_folders::missing_repositories;
use crate::toasts::Toast;

/// What the user can do. A UI sends these through `Intent::ThreadRepositories`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ThreadRepositoriesInput {
    /// "Add repositories": open the picker.
    OpenPicker,
    ClosePicker,
    /// Tick or untick a repository of the picker (`ThreadRepositoryChoiceView::id`).
    Toggle {
        repository_id: String,
    },
    /// The branch or ref the new worktrees start from. Empty is each repository's default branch.
    SetBase {
        base: String,
    },
    /// Queue the ticked repositories.
    Confirm,
    /// A chip's remove button (`ThreadRepositoryChipView::repository_id`).
    RemovePending {
        repository_id: String,
    },
}

/// What can happen.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Input(ThreadRepositoriesInput),
    /// `chat.addRepositories` answered with the chat row.
    Added {
        requested: Vec<RepositoryId>,
        outcome: Result<Chat, ClientFailure>,
    },
    /// `chat.removePendingRepository` answered with the chat row.
    PendingRemoved {
        repository_id: RepositoryId,
        outcome: Result<Chat, ClientFailure>,
    },
}

/// A repository in the thread, or queued to join it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRepositoryChipView {
    pub repository_id: String,
    pub name: String,
    /// The branch its checkout in the thread is on; none for a queued one (it has no worktree
    /// yet) and when the checkout reported none.
    pub branch: Option<String>,
    /// Queued: it joins when the next turn starts.
    pub pending: bool,
    /// "Applies next turn" for a queued one.
    pub status_label: Option<String>,
    pub can_remove: bool,
    pub remove_disabled_reason: Option<String>,
    /// Its removal is on its way.
    pub removing: bool,
}

/// A repository the picker offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRepositoryChoiceView {
    pub id: String,
    pub name: String,
    pub remote_label: Option<String>,
    pub selected: bool,
    /// It shares a project with the thread: listed first.
    pub in_project: bool,
}

/// The open picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadRepositoryPickerView {
    pub options: Vec<ThreadRepositoryChoiceView>,
    /// The base text; empty is each repository's default branch.
    pub base: String,
    pub base_placeholder: String,
    /// "Add 2 repositories".
    pub confirm_label: String,
    pub can_confirm: bool,
    pub confirm_disabled_reason: Option<String>,
    pub working: bool,
    /// "No other repositories to add" when there are none.
    pub empty_message: Option<String>,
}

/// A thread's repositories, ready to draw above the composer or in the thread's header.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadRepositoriesView {
    /// The chat has started: otherwise draw nothing.
    pub visible: bool,
    /// The repositories the thread works in now.
    pub in_thread: Vec<ThreadRepositoryChipView>,
    /// The queued ones, as chips ("Applies next turn").
    pub pending: Vec<ThreadRepositoryChipView>,
    /// Said once under the chips while any is queued.
    pub pending_note: Option<String>,
    pub add_label: String,
    pub can_add: bool,
    pub add_disabled_reason: Option<String>,
    pub picker: Option<ThreadRepositoryPickerView>,
    pub stale: bool,
}

/// What the view needs besides the model: the chat and what the app knows.
pub(crate) struct Context<'a> {
    pub chat: Option<&'a Chat>,
    pub catalog: &'a Catalog,
    pub checkouts: &'a [Checkout],
}

/// The thread's repositories model.
#[derive(Debug, Default)]
pub struct ThreadRepositories {
    chat_id: Option<ChatId>,
    online: bool,
    open: bool,
    selected: Vec<RepositoryId>,
    base: String,
    adding: bool,
    removing: BTreeSet<RepositoryId>,
}

impl ThreadRepositories {
    #[must_use]
    pub fn new(chat_id: Option<ChatId>) -> Self {
        Self {
            chat_id,
            ..Self::default()
        }
    }

    pub(crate) const fn set_chat(&mut self, chat_id: ChatId) {
        if self.chat_id.is_none() {
            self.chat_id = Some(chat_id);
        }
    }

    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.adding = false;
            self.removing.clear();
        }
    }

    fn block(&self) -> Option<String> {
        if self.chat_id.is_none() {
            Some("Send a message first".to_owned())
        } else if !self.online {
            Some(OFFLINE_REASON.to_owned())
        } else {
            None
        }
    }

    pub(crate) fn update(&mut self, event: Event, chat: Option<&Chat>) -> Vec<Effect> {
        match event {
            Event::Input(input) => self.input(input, chat),
            Event::Added { requested, outcome } => {
                self.adding = false;
                match outcome {
                    Ok(updated) => {
                        self.open = false;
                        self.selected.clear();
                        let before: HashSet<RepositoryId> = chat
                            .map(|c| c.pending_repository_ids.iter().copied().collect())
                            .unwrap_or_default();
                        let queued = u32::try_from(
                            updated
                                .pending_repository_ids
                                .iter()
                                .filter(|id| !before.contains(id) && requested.contains(id))
                                .count(),
                        )
                        .unwrap_or(0);
                        vec![Effect::Toast(if queued == 0 {
                            Toast::info("Nothing new to add")
                                .with_body("They are already in the thread or queued.")
                        } else {
                            Toast::success(format!(
                                "{} will join on the next message",
                                count_of(queued, "repository", "repositories")
                            ))
                        })]
                    }
                    Err(failure) => {
                        Toast::action_failed("Could not add the repositories", &failure)
                    }
                }
            }
            Event::PendingRemoved {
                repository_id,
                outcome,
            } => {
                self.removing.remove(&repository_id);
                match outcome {
                    Ok(_) => Vec::new(),
                    Err(failure) => {
                        Toast::action_failed("Could not remove the repository", &failure)
                    }
                }
            }
        }
    }

    fn input(&mut self, input: ThreadRepositoriesInput, chat: Option<&Chat>) -> Vec<Effect> {
        match input {
            ThreadRepositoriesInput::OpenPicker => {
                if self.block().is_none() {
                    self.open = true;
                }
                Vec::new()
            }
            ThreadRepositoriesInput::ClosePicker => {
                if !self.adding {
                    self.open = false;
                    self.selected.clear();
                }
                Vec::new()
            }
            ThreadRepositoriesInput::Toggle { repository_id } => {
                let Ok(id) = repository_id.parse::<RepositoryId>() else {
                    return Vec::new();
                };
                if !self.open || self.adding {
                    return Vec::new();
                }
                if let Some(at) = self.selected.iter().position(|r| *r == id) {
                    self.selected.remove(at);
                } else {
                    self.selected.push(id);
                }
                Vec::new()
            }
            ThreadRepositoriesInput::SetBase { base } => {
                if self.open && !self.adding {
                    self.base = base;
                }
                Vec::new()
            }
            ThreadRepositoriesInput::Confirm => {
                let (Some(chat_id), None) = (self.chat_id, self.block()) else {
                    return Vec::new();
                };
                if !self.open || self.adding || self.selected.is_empty() {
                    return Vec::new();
                }
                self.adding = true;
                let base = self.base.trim();
                vec![Effect::AddChatRepositories {
                    chat_id,
                    repository_ids: self.selected.clone(),
                    base: (!base.is_empty()).then(|| base.to_owned()),
                }]
            }
            ThreadRepositoriesInput::RemovePending { repository_id } => {
                let (Some(chat_id), None, Ok(id)) = (
                    self.chat_id,
                    self.block(),
                    repository_id.parse::<RepositoryId>(),
                ) else {
                    return Vec::new();
                };
                let queued = chat.is_some_and(|c| c.pending_repository_ids.contains(&id));
                if !queued || !self.removing.insert(id) {
                    return Vec::new();
                }
                vec![Effect::RemovePendingChatRepository {
                    chat_id,
                    repository_id: id,
                }]
            }
        }
    }

    pub(crate) fn view(&self, context: &Context<'_>) -> ThreadRepositoriesView {
        let Some(chat) = context.chat else {
            return ThreadRepositoriesView {
                visible: false,
                in_thread: Vec::new(),
                pending: Vec::new(),
                pending_note: None,
                add_label: "Add repositories".to_owned(),
                can_add: false,
                add_disabled_reason: self.block(),
                picker: None,
                stale: !self.online && self.chat_id.is_some(),
            };
        };
        let catalog = context.catalog;
        let name_of = |id: RepositoryId| {
            catalog
                .repository(id)
                .map_or_else(|| "Repository".to_owned(), |r: &Repository| r.name.clone())
        };
        let mut in_thread: Vec<RepositoryId> = Vec::new();
        for target in &chat.targets {
            if let Some(checkout) = context.checkouts.iter().find(|c| c.id == *target)
                && !in_thread.contains(&checkout.repository_id)
            {
                in_thread.push(checkout.repository_id);
            }
        }
        let block = self.block();
        let chip = |id: RepositoryId, pending: bool| {
            let removing = self.removing.contains(&id);
            let reason = if !pending {
                Some("Already in the thread".to_owned())
            } else if removing {
                Some("Removing…".to_owned())
            } else {
                block.clone()
            };
            ThreadRepositoryChipView {
                repository_id: id.to_string(),
                name: name_of(id),
                branch: (!pending)
                    .then(|| {
                        chat.targets.iter().find_map(|target| {
                            context
                                .checkouts
                                .iter()
                                .find(|c| c.id == *target && c.repository_id == id)
                                .and_then(|c| c.branch.clone())
                        })
                    })
                    .flatten(),
                pending,
                status_label: pending.then(|| "Applies next turn".to_owned()),
                can_remove: reason.is_none(),
                remove_disabled_reason: reason,
                removing,
            }
        };
        let pending: Vec<ThreadRepositoryChipView> = chat
            .pending_repository_ids
            .iter()
            .map(|id| chip(*id, true))
            .collect();
        let missing = missing_repositories(context.checkouts);
        let project_members: Vec<RepositoryId> = in_thread
            .iter()
            .flat_map(|r| catalog.projects_of(*r))
            .flat_map(|p| catalog.project_repositories(p.id))
            .map(|r| r.id)
            .collect();
        let picker = self.open.then(|| {
            let mut options: Vec<ThreadRepositoryChoiceView> = catalog
                .repositories()
                .iter()
                .filter(|r| {
                    r.archived_at.is_none()
                        && !missing.contains(&r.id)
                        && !in_thread.contains(&r.id)
                        && !chat.pending_repository_ids.contains(&r.id)
                        && context
                            .checkouts
                            .iter()
                            .any(|c| c.repository_id == r.id && c.missing_since.is_none())
                })
                .map(|r| ThreadRepositoryChoiceView {
                    id: r.id.to_string(),
                    name: r.name.clone(),
                    remote_label: r.remote_url.clone(),
                    selected: self.selected.contains(&r.id),
                    in_project: project_members.contains(&r.id),
                })
                .collect();
            options.sort_by(|a, b| {
                (!a.in_project, a.name.to_lowercase()).cmp(&(!b.in_project, b.name.to_lowercase()))
            });
            let count = u32::try_from(self.selected.len()).unwrap_or(u32::MAX);
            let confirm_block = if let Some(reason) = &block {
                Some(reason.clone())
            } else if self.adding {
                Some("Adding…".to_owned())
            } else if self.selected.is_empty() {
                Some("Choose at least one repository".to_owned())
            } else {
                None
            };
            ThreadRepositoryPickerView {
                empty_message: options
                    .is_empty()
                    .then(|| "No other repositories to add".to_owned()),
                options,
                base: self.base.clone(),
                base_placeholder: "Each repository's default branch".to_owned(),
                confirm_label: if count == 0 {
                    "Add".to_owned()
                } else {
                    format!("Add {}", count_of(count, "repository", "repositories"))
                },
                can_confirm: confirm_block.is_none(),
                confirm_disabled_reason: confirm_block,
                working: self.adding,
            }
        });
        ThreadRepositoriesView {
            visible: true,
            in_thread: in_thread.iter().map(|id| chip(*id, false)).collect(),
            pending_note: (!pending.is_empty())
                .then(|| "Queued repositories join when your next message starts.".to_owned()),
            pending,
            add_label: "Add repositories".to_owned(),
            can_add: block.is_none(),
            add_disabled_reason: block,
            picker,
            stale: !self.online,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{CheckoutId, CheckoutKind, UnixMillis};

    use super::*;
    use crate::testing;

    fn chat_with(targets: Vec<CheckoutId>, pending: Vec<RepositoryId>) -> Chat {
        let mut chat = testing::chat();
        chat.targets = targets;
        chat.pending_repository_ids = pending;
        chat
    }

    fn checkout(repository: RepositoryId, missing: bool) -> Checkout {
        let mut checkout = testing::checkout(repository, CheckoutKind::Primary);
        checkout.missing_since = missing.then_some(UnixMillis(1));
        checkout
    }

    #[test]
    fn it_has_nothing_to_add_to_before_the_chat_starts() {
        let model = ThreadRepositories::new(None);
        let catalog = Catalog::default();
        let view = model.view(&Context {
            chat: None,
            catalog: &catalog,
            checkouts: &[],
        });
        assert!(!view.visible && !view.can_add);
    }

    #[test]
    fn the_picker_lists_the_projects_repositories_first_and_leaves_out_missing_ones() {
        let (catalog, ids) = testing::catalog_with_project(&["apex", "web", "docs", "gone"], 2);
        let [apex, web, docs, gone] = ids[..] else {
            panic!("four repositories");
        };
        let checkouts = vec![
            checkout(apex, false),
            checkout(web, false),
            checkout(docs, false),
            checkout(gone, true),
        ];
        let chat = chat_with(vec![checkouts[0].id], Vec::new());
        let chat_id = chat.id;
        let mut model = ThreadRepositories::new(Some(chat_id));
        model.set_online(true);
        assert!(
            model
                .update(
                    Event::Input(ThreadRepositoriesInput::OpenPicker),
                    Some(&chat)
                )
                .is_empty()
        );
        let view = model.view(&Context {
            chat: Some(&chat),
            catalog: &catalog,
            checkouts: &checkouts,
        });
        assert_eq!(view.in_thread.len(), 1);
        assert_eq!(view.in_thread[0].name, "apex");
        let picker = view.picker.expect("picker");
        let names: Vec<&str> = picker.options.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(
            names,
            ["web", "docs"],
            "the project's first, the missing one left out"
        );
        assert!(picker.options[0].in_project && !picker.options[1].in_project);
        assert!(!picker.can_confirm);
    }

    #[test]
    fn confirming_queues_the_ticked_repositories_and_they_show_as_chips_until_removed() {
        let (catalog, ids) = testing::catalog_with_project(&["apex", "web", "docs"], 3);
        let [apex, web, docs] = ids[..] else {
            panic!("three repositories");
        };
        let checkouts = vec![
            checkout(apex, false),
            checkout(web, false),
            checkout(docs, false),
        ];
        let mut chat = chat_with(vec![checkouts[0].id], Vec::new());
        let mut model = ThreadRepositories::new(Some(chat.id));
        model.set_online(true);
        model.update(
            Event::Input(ThreadRepositoriesInput::OpenPicker),
            Some(&chat),
        );
        for repository in [web, docs] {
            model.update(
                Event::Input(ThreadRepositoriesInput::Toggle {
                    repository_id: repository.to_string(),
                }),
                Some(&chat),
            );
        }
        model.update(
            Event::Input(ThreadRepositoriesInput::SetBase {
                base: " release ".to_owned(),
            }),
            Some(&chat),
        );
        let effects = model.update(Event::Input(ThreadRepositoriesInput::Confirm), Some(&chat));
        assert_eq!(
            effects,
            [Effect::AddChatRepositories {
                chat_id: chat.id,
                repository_ids: vec![web, docs],
                base: Some("release".to_owned()),
            }]
        );
        // The answer closes the picker, toasts, and the chat row now carries the chips.
        let mut updated = chat.clone();
        updated.pending_repository_ids = vec![web, docs];
        let effects = model.update(
            Event::Added {
                requested: vec![web, docs],
                outcome: Ok(updated.clone()),
            },
            Some(&chat),
        );
        assert!(matches!(
            effects.as_slice(),
            [Effect::Toast(t)] if t.0.title == "2 repositories will join on the next message"
        ));
        chat = updated;
        let view = model.view(&Context {
            chat: Some(&chat),
            catalog: &catalog,
            checkouts: &checkouts,
        });
        assert!(view.picker.is_none());
        let names: Vec<&str> = view.pending.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["web", "docs"]);
        assert_eq!(
            view.pending[0].status_label.as_deref(),
            Some("Applies next turn")
        );
        assert!(view.pending[0].can_remove);
        assert!(view.pending_note.is_some());
        // Remove one.
        let effects = model.update(
            Event::Input(ThreadRepositoriesInput::RemovePending {
                repository_id: web.to_string(),
            }),
            Some(&chat),
        );
        assert_eq!(
            effects,
            [Effect::RemovePendingChatRepository {
                chat_id: chat.id,
                repository_id: web
            }]
        );
        assert!(
            model
                .view(&Context {
                    chat: Some(&chat),
                    catalog: &catalog,
                    checkouts: &checkouts
                })
                .pending[0]
                .removing
        );
        // A repository that is not queued is not removed.
        assert!(
            model
                .update(
                    Event::Input(ThreadRepositoriesInput::RemovePending {
                        repository_id: apex.to_string()
                    }),
                    Some(&chat)
                )
                .is_empty()
        );
        // Queued ones are not offered again.
        model.update(
            Event::PendingRemoved {
                repository_id: web,
                outcome: Ok(chat.clone()),
            },
            Some(&chat),
        );
        model.update(
            Event::Input(ThreadRepositoriesInput::OpenPicker),
            Some(&chat),
        );
        let picker = model
            .view(&Context {
                chat: Some(&chat),
                catalog: &catalog,
                checkouts: &checkouts,
            })
            .picker
            .expect("picker");
        assert!(picker.options.is_empty());
        assert_eq!(
            picker.empty_message.as_deref(),
            Some("No other repositories to add")
        );
    }

    #[test]
    fn offline_it_cannot_add_or_remove() {
        let chat = chat_with(Vec::new(), vec![RepositoryId::new_v7()]);
        let mut model = ThreadRepositories::new(Some(chat.id));
        let catalog = Catalog::default();
        let view = model.view(&Context {
            chat: Some(&chat),
            catalog: &catalog,
            checkouts: &[],
        });
        assert!(!view.can_add);
        assert_eq!(view.add_disabled_reason.as_deref(), Some(OFFLINE_REASON));
        assert!(
            model
                .update(
                    Event::Input(ThreadRepositoriesInput::OpenPicker),
                    Some(&chat)
                )
                .is_empty()
        );
    }
}
