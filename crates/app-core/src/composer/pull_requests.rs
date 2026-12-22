//! The `#` menu (plan 01a29437): the pull requests of the chat's repositories, newest first,
//! found by number or title. The open ones are listed when the menu opens; a query also asks each
//! forge, which finds merged and closed ones. Picking one, or pasting a pull request's URL, adds a
//! context chip. A forge that cannot be asked says how to fix it under the menu.

use std::collections::HashMap;

use ot_client::domain::{
    RepositoryId, RepositoryPullRequest, RepositoryPullRequestState, pull_request_rank,
    pull_request_url_number,
};

use crate::client::{ClientFailure, Fallible};
use crate::composer_editor::{self, MentionToken};
use crate::composer_popover::{Popover, PopoverAction, PopoverKey, PopoverSlot};
use crate::context_chips::{ContextChip, PullRequestRef};
use crate::effect::Effect;
use crate::file_icon::file_icon;

use super::{ComposerScreen, FileMentionKind, FileMentionView, MENTION_DEBOUNCE, MentionSection};

/// The most pull requests the menu lists.
const ROWS: usize = 30;

/// One row of the menu.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    repository: RepositoryId,
    pull: RepositoryPullRequest,
}

/// What a forge was asked for.
type Asked = (RepositoryId, String);

#[derive(Clone, Debug)]
enum Load {
    Loading,
    Loaded(Vec<RepositoryPullRequest>),
    Failed(String),
}

/// The open menu's query, the menu, and the answers since it opened.
#[derive(Clone, Debug, Default)]
pub(super) struct Pulls {
    menu: PopoverSlot<Entry, String>,
    loads: HashMap<Asked, Load>,
    token: u64,
}

impl Pulls {
    pub(super) fn close(&mut self) {
        self.menu.clear();
        self.token += 1;
    }
}

impl ComposerScreen {
    /// The repositories the thread works in, each once.
    fn pull_repositories(&self) -> Vec<RepositoryId> {
        let mut repositories = self.thread_repositories();
        let mut seen = Vec::new();
        repositories.retain(|id| {
            let new = !seen.contains(id);
            seen.push(*id);
            new
        });
        repositories
    }

    /// The `#` word at the caret, when its menu is wanted. An `@` or `/` word there wins.
    fn wanted_pulls(&self) -> Option<MentionToken> {
        if !self.online
            || !self.setup_loaded
            || !self.can_add_context()
            || self.cycling()
            || self.slash.get().is_some()
            || self.mention.get().is_some()
            || self.pull_repositories().is_empty()
        {
            return None;
        }
        composer_editor::pull_request_token(&self.draft, self.caret.unwrap_or(u32::MAX))
    }

    /// Bring the `#` menu in line with the draft and caret.
    pub(super) fn sync_pulls(&mut self) -> Vec<Effect> {
        let Some(token) = self.wanted_pulls() else {
            self.pulls.close();
            return Vec::new();
        };
        let anchor = token.anchor(&self.draft);
        if !self.pulls.menu.allows(anchor) {
            return Vec::new();
        }
        let query = token.query.trim().to_owned();
        let open = self.pulls.menu.get().filter(|m| m.anchor() == anchor);
        if open.is_some_and(|m| m.extra == query) {
            return Vec::new();
        }
        let mut effects = Vec::new();
        if open.is_none() {
            // Another word: ask again, so the list is as fresh as the daemon's. The open list
            // already answered stays up until then.
            self.pulls
                .loads
                .retain(|(_, asked), load| asked.is_empty() && matches!(load, Load::Loaded(_)));
            self.pulls.menu.open(Popover::new(anchor, query.clone()));
            for repository_id in self.pull_repositories() {
                self.pulls
                    .loads
                    .entry((repository_id, String::new()))
                    .or_insert(Load::Loading);
                effects.push(Effect::LoadPullRequests {
                    repository_id,
                    query: String::new(),
                });
            }
        } else if let Some(menu) = self.pulls.menu.get_mut() {
            menu.extra.clone_from(&query);
        }
        self.pulls.token += 1;
        if !query.is_empty() {
            effects.push(Effect::PullRequestDebounce {
                token: self.pulls.token,
                delay: MENTION_DEBOUNCE,
            });
        }
        self.rank_pulls();
        effects
    }

    fn load_pulls(&mut self, repository_id: RepositoryId, query: String) -> Option<Effect> {
        let asked = (repository_id, query.clone());
        if self.pulls.loads.contains_key(&asked) {
            return None;
        }
        self.pulls.loads.insert(asked, Load::Loading);
        Some(Effect::LoadPullRequests {
            repository_id,
            query,
        })
    }

    pub(super) fn pulls_debounce_elapsed(&mut self, token: u64) -> Vec<Effect> {
        let Some(query) = self
            .pulls
            .menu
            .get()
            .filter(|_| token == self.pulls.token)
            .map(|m| m.extra.clone())
        else {
            return Vec::new();
        };
        self.pull_repositories()
            .into_iter()
            .filter_map(|repository| self.load_pulls(repository, query.clone()))
            .collect()
    }

    pub(super) fn pulls_found(
        &mut self,
        repository_id: RepositoryId,
        query: String,
        result: Fallible<Vec<RepositoryPullRequest>>,
    ) {
        if let Ok(found) = &result {
            self.fill_pasted_pulls(found);
        }
        let load = match result {
            Ok(found) => Load::Loaded(found),
            // `INVALID` arrives as "invalid input: <why>"; the why is the sentence for people.
            Err(ClientFailure { message, .. }) => Load::Failed(
                message
                    .strip_prefix("invalid input: ")
                    .unwrap_or(&message)
                    .to_owned(),
            ),
        };
        self.pulls.loads.insert((repository_id, query), load);
        self.rank_pulls();
    }

    /// The rows for the open menu, keeping a row the user moved to highlighted.
    fn rank_pulls(&mut self) {
        let Some(menu) = self.pulls.menu.get() else {
            return;
        };
        let query = menu.extra.as_str();
        let held = (menu.highlighted() > 0)
            .then(|| menu.entries().get(menu.highlighted()).cloned())
            .flatten();
        let repositories = self.pull_repositories();
        let mut ranked: Vec<(u8, Entry)> = Vec::new();
        // The answers to this query first, so a row is ranked as the forge answered it now.
        let mut loads: Vec<(&Asked, &Load)> = self.pulls.loads.iter().collect();
        loads.sort_by_key(|((_, asked), _)| (asked != query, asked.clone()));
        for ((repository, asked), load) in loads {
            let Load::Loaded(found) = load else {
                continue;
            };
            if !repositories.contains(repository) {
                continue;
            }
            for pull in found {
                let rank = pull_request_rank(pull, query)
                    // The forge's search matched it in its own way.
                    .or_else(|| (asked == query && !query.is_empty()).then_some(3));
                if let Some(rank) = rank
                    && !ranked.iter().any(|(_, e)| e.pull.url == pull.url)
                {
                    let entry = Entry {
                        repository: *repository,
                        pull: pull.clone(),
                    };
                    ranked.push((rank, entry));
                }
            }
        }
        ranked.sort_by(|(a_rank, a), (b_rank, b)| {
            a_rank.cmp(b_rank).then_with(|| {
                (&b.pull.created_at, b.pull.number).cmp(&(&a.pull.created_at, a.pull.number))
            })
        });
        ranked.truncate(ROWS);
        let entries: Vec<Entry> = ranked.into_iter().map(|(_, entry)| entry).collect();
        let steps = held
            .and_then(|held| entries.iter().position(|entry| *entry == held))
            .unwrap_or(0);
        if let Some(menu) = self.pulls.menu.get_mut() {
            menu.set_entries(entries);
            for _ in 0..steps {
                menu.key(PopoverKey::Down);
            }
        }
    }

    /// The `#` menu has rows, so it takes the menu's keys.
    pub(super) fn pulls_open(&self) -> bool {
        self.pulls
            .menu
            .get()
            .is_some_and(|m| !m.entries().is_empty())
    }

    pub(super) fn pulls_key(&mut self, key: PopoverKey) {
        if let PopoverAction::Accept(index) = self.pulls.menu.key(key) {
            self.pick_pull_request(index);
        }
    }

    pub(super) fn pulls_anchor(&self) -> Option<u32> {
        self.pulls.menu.get().map(Popover::anchor)
    }

    pub(super) fn repository_name(&self, id: RepositoryId) -> Option<String> {
        self.repositories
            .iter()
            .find(|r| r.id == id)
            .map(|r| r.name.clone())
    }

    /// Put a chip for the entry at `index` in place of the `#` word.
    pub(super) fn pick_pull_request(&mut self, index: usize) {
        let Some(token) = self.wanted_pulls() else {
            return;
        };
        let Some(entry) = self
            .pulls
            .menu
            .get()
            .and_then(|m| m.entries().get(index).cloned())
        else {
            return;
        };
        let several = self.pull_repositories().len() > 1;
        let pull = PullRequestRef {
            number: entry.pull.number,
            repository: self.repository_name(entry.repository).filter(|_| several),
            title: entry.pull.title,
            branch: entry.pull.branch,
            url: entry.pull.url,
        };
        self.pulls.close();
        self.replace_with_pull_request(token.start, token.end, pull);
    }

    /// The draft's bytes `start..end` give way to the chip's token.
    fn replace_with_pull_request(&mut self, start: usize, end: usize, pull: PullRequestRef) {
        self.caret = Some(composer_editor::utf16_len(&self.draft[..start]));
        self.draft.replace_range(start..end, "");
        self.draft_revision += 1;
        self.recall.edited(&self.draft);
        self.add_context(|number| ContextChip::PullRequest {
            number,
            pull: pull.clone(),
        });
    }

    /// A pasted pull request URL: its chip now, its title and branch once a forge of the chat's
    /// repositories says.
    pub(super) fn paste_pull_request(&mut self, url: String, selection: (u32, u32)) -> Vec<Effect> {
        let Some(number) = pull_request_url_number(&url) else {
            return Vec::new();
        };
        if !self.can_add_context() {
            return Vec::new();
        }
        let start = composer_editor::byte_offset(&self.draft, selection.0);
        let end = composer_editor::byte_offset(&self.draft, selection.1);
        self.replace_with_pull_request(
            start.min(end),
            start.max(end),
            PullRequestRef {
                number,
                repository: None,
                title: String::new(),
                branch: String::new(),
                url,
            },
        );
        self.pull_repositories()
            .into_iter()
            .map(|repository_id| Effect::LoadPullRequests {
                repository_id,
                query: format!("#{number}"),
            })
            .collect()
    }

    /// Fill in the pasted chips `found` names, wherever their drafts are now.
    fn fill_pasted_pulls(&mut self, found: &[RepositoryPullRequest]) {
        let bare = |url: &str| {
            let url = url.split(['?', '#']).next().unwrap_or_default();
            url.trim_end_matches('/').to_ascii_lowercase()
        };
        let chips = self
            .attachments
            .iter_mut()
            .chain(self.stored_attachments.values_mut().flatten())
            .chain(self.new_attachments.values_mut().flatten());
        for chip in chips {
            let Some(ContextChip::PullRequest { pull, .. }) = chip.context.as_mut() else {
                continue;
            };
            if !pull.title.is_empty() {
                continue;
            }
            if let Some(known) = found.iter().find(|k| bare(&k.url) == bare(&pull.url)) {
                pull.title.clone_from(&known.title);
                pull.branch.clone_from(&known.branch);
                chip.file_name = format!("#{} {}", known.number, known.title);
            }
        }
    }

    pub(super) fn pull_views(&self) -> Vec<FileMentionView> {
        let Some(menu) = self.pulls.menu.get() else {
            return Vec::new();
        };
        let several = self.pull_repositories().len() > 1;
        menu.entries()
            .iter()
            .enumerate()
            .map(|(at, entry)| {
                let state = match entry.pull.state {
                    RepositoryPullRequestState::Open => None,
                    RepositoryPullRequestState::Merged => Some("Merged"),
                    RepositoryPullRequestState::Closed => Some("Closed"),
                };
                let repository = self.repository_name(entry.repository).filter(|_| several);
                let detail: Vec<String> = repository
                    .into_iter()
                    .chain(state.map(str::to_owned))
                    .collect();
                FileMentionView {
                    section: MentionSection::PullRequests,
                    heading: (at == 0).then(|| "Pull requests".to_owned()),
                    label: format!("#{} {}", entry.pull.number, entry.pull.title),
                    detail: detail.join(" · "),
                    kind: FileMentionKind::File,
                    icon: file_icon(""),
                    highlights: Vec::new(),
                    selected: at == menu.highlighted(),
                }
            })
            .collect()
    }

    /// The row under the `#` menu: how to fix a forge that cannot be asked, or why there is no
    /// row yet.
    pub(super) fn pull_hint(&self) -> Option<String> {
        let menu = self.pulls.menu.get()?;
        let empty = menu.entries().is_empty();
        // Words that find nothing are the message, not a search: say nothing over them.
        if empty && menu.extra.contains(char::is_whitespace) {
            return None;
        }
        let repositories = self.pull_repositories();
        let several = repositories.len() > 1;
        let mut failures: Vec<String> = Vec::new();
        let mut loading = false;
        for repository in repositories {
            let open = self.pulls.loads.get(&(repository, String::new()));
            let search = self.pulls.loads.get(&(repository, menu.extra.clone()));
            loading |= [open, search]
                .iter()
                .any(|load| matches!(load, Some(Load::Loading)));
            let failed = [search, open].into_iter().find_map(|load| match load {
                Some(Load::Failed(why)) => Some(why),
                _ => None,
            });
            if let Some(why) = failed {
                let line = match self.repository_name(repository).filter(|_| several) {
                    Some(name) => format!("{name}: {why}"),
                    None => why.clone(),
                };
                if !failures.contains(&line) {
                    failures.push(line);
                }
            }
        }
        if !failures.is_empty() {
            Some(failures.join(" · "))
        } else if !empty {
            None
        } else if loading {
            Some("Loading pull requests…".to_owned())
        } else if menu.extra.is_empty() {
            Some("No open pull requests".to_owned())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
