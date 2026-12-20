//! The threads of one scope, for a list embedded in another page: the Project page's and the
//! Repository page's Threads tabs (plan 01a24fee). It is deliberately small next to
//! [`crate::chat_list::ChatListScreen`]: one plain list of active threads, newest activity first,
//! paged with "Show more", and the scope's thread count. Rows read like the Threads list
//! ([`chat_list::read_only_row`]) but carry no menu, rename, pin or delete: the Threads route
//! stays the place to manage threads.
//!
//! It loads the first page of `chat.list` filtered to the scope with `chat.counts` beside it
//! ([`Effect::LoadScopedChats`]), pages on with the keyset cursor, and follows the app's chat
//! list feed: a thread it shows is updated in place, and a thread it has never seen (a new one,
//! or one that may have joined the scope) refreshes the first page after a short debounce. A
//! token on every load drops an answer that a newer load overtook.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::time::Duration;

use jiff::tz::TimeZone;
use ot_client::domain::{
    ChatCounts, ChatId, ChatListFilter, ChatListItem, ChatSort, ProjectId, RepositoryId,
};
use ot_client::{Cursor, Page};

use crate::chat_list::{ChatRowView, read_only_row};
use crate::client::ClientFailure;
use crate::effect::Effect;

/// How long the feed must stay quiet about unknown threads before the first page is read again.
pub const REFRESH_DEBOUNCE: Duration = Duration::from_millis(750);

/// Whose threads the list holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChatScope {
    /// Threads working in any repository linked to the project (`chat.list`'s `projectId`).
    Project(ProjectId),
    /// Threads with a target that is a checkout of the repository (`chat.list`'s
    /// `repositoryId`).
    Repository(RepositoryId),
}

impl ChatScope {
    /// The `chat.list` filter for the scope: the active list, newest activity first.
    #[must_use]
    pub fn filter(self) -> ChatListFilter {
        let (project_id, repository_id) = match self {
            Self::Project(id) => (Some(id), None),
            Self::Repository(id) => (None, Some(id)),
        };
        ChatListFilter {
            state: None,
            title: None,
            project_id,
            repository_id,
            sort: ChatSort::Updated,
        }
    }

    /// Where an answer for this scope goes: the page that holds the list.
    pub(crate) const fn route(self, event: Event) -> crate::app::Event {
        match self {
            Self::Project(project_id) => {
                crate::app::Event::ProjectDetail(crate::projects::Event::Threads {
                    project_id,
                    event,
                })
            }
            Self::Repository(repository_id) => {
                crate::app::Event::Repository(crate::repositories::Event::Threads {
                    repository_id,
                    event,
                })
            }
        }
    }

    /// The scope's noun in the labels: "No threads in this project yet".
    const fn noun(self) -> &'static str {
        match self {
            Self::Project(_) => "project",
            Self::Repository(_) => "repository",
        }
    }
}

/// What can happen to a scoped list.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Load the first page again (opening the page, a reconnect, after a write).
    Refresh,
    /// "Show more": the page after the last one.
    LoadMore,
    /// A page arrived; `token` echoes [`Effect::LoadScopedChats`]. `counts` comes with the first
    /// page only, and is `None` when `chat.counts` failed (the tab shows no count).
    Loaded {
        token: u64,
        more: bool,
        page: Page<ChatListItem>,
        counts: Option<ChatCounts>,
    },
    LoadFailed {
        token: u64,
        more: bool,
        failure: ClientFailure,
    },
    /// The chat list feed reported a thread (the app forwards every `chat_list::Event::Changed`).
    Changed(Box<ChatListItem>),
    /// The refresh debounce numbered `token` ran out.
    RefreshDue { token: u64 },
}

/// The embedded list, ready to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct ScopedChatsView {
    /// Active threads, newest activity first. Read-only: `actions` and `copy_actions` are empty
    /// and `can_rename`, `can_pin` and `can_delete` are false. Tapping one opens it
    /// (`Intent::OpenChat`).
    pub rows: Vec<ChatRowView>,
    /// Every thread in the scope that is not archived, settled ones included: the tab's count.
    /// `None` until `chat.counts` has answered.
    pub count: Option<u32>,
    /// The first page is loading and nothing has loaded yet: draw a placeholder.
    pub loading: bool,
    /// Nothing in scope: "No threads in this project yet". `None` while rows show, while
    /// loading, offline before anything loaded, and when the load failed.
    pub empty_label: Option<String>,
    /// More threads than the rows: draw a "Show more" button with this label.
    pub show_more_label: Option<String>,
    /// The page after the last one is loading: the button shows progress and does nothing.
    pub loading_more: bool,
    /// Why the list could not load (the first page), or why more could not.
    pub error: Option<String>,
    /// The daemon is unreachable: the rows are the last ones loaded, if any.
    pub stale: bool,
    /// What the list says offline: in place of the empty state before anything loaded, or as a
    /// note above stale rows.
    pub offline_label: Option<String>,
}

#[derive(Debug)]
pub struct ScopedChats {
    scope: ChatScope,
    /// `None` until the first page has loaded.
    rows: Option<Vec<ChatListItem>>,
    next: Option<Cursor>,
    counts: Option<ChatCounts>,
    /// Bumped by every first-page load: an answer to an older one is dropped.
    token: u64,
    loading: bool,
    loading_more: bool,
    error: Option<String>,
    online: bool,
    /// The refresh debounce in flight; a newer one replaces it.
    debounce: u64,
    /// Unknown threads the feed reported since the last refresh was asked for.
    pending: HashSet<ChatId>,
    /// Unknown threads a refresh was read for that did not come back in scope: their changes are
    /// ignored from then on. The list is newest activity first, so a thread in scope that changed
    /// is always on the first page.
    outside: HashSet<ChatId>,
    /// The threads the last refresh was asked for, judged when its answer arrives.
    asked: HashSet<ChatId>,
}

impl ScopedChats {
    #[must_use]
    pub fn new(scope: ChatScope) -> Self {
        Self {
            scope,
            rows: None,
            next: None,
            counts: None,
            token: 0,
            loading: false,
            loading_more: false,
            error: None,
            online: false,
            debounce: 0,
            pending: HashSet::new(),
            outside: HashSet::new(),
            asked: HashSet::new(),
        }
    }

    #[must_use]
    pub const fn scope(&self) -> ChatScope {
        self.scope
    }

    /// Nothing has loaded and no load is in flight: the first page was never read, or that read
    /// failed or was cut off by going offline.
    #[must_use]
    pub const fn needs_load(&self) -> bool {
        self.rows.is_none() && !self.loading
    }

    /// Going offline stops what is in flight; coming back does not load by itself: the page
    /// that holds the list sends [`Event::Refresh`] from its own reconnect.
    pub(crate) fn set_online(&mut self, online: bool) {
        self.online = online;
        if !online {
            self.loading = false;
            self.loading_more = false;
        }
    }

    fn refresh(&mut self) -> Vec<Effect> {
        if !self.online {
            return Vec::new();
        }
        self.token += 1;
        self.loading = true;
        self.loading_more = false;
        self.asked.extend(self.pending.drain());
        vec![Effect::LoadScopedChats {
            scope: self.scope,
            token: self.token,
            after: None,
        }]
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Refresh => self.refresh(),
            Event::LoadMore => {
                let Some(after) = self.next.clone() else {
                    return Vec::new();
                };
                if !self.online || self.loading || self.loading_more {
                    return Vec::new();
                }
                self.loading_more = true;
                vec![Effect::LoadScopedChats {
                    scope: self.scope,
                    token: self.token,
                    after: Some(after),
                }]
            }
            Event::Loaded {
                token,
                more,
                page,
                counts,
            } => {
                if token != self.token || (more && !self.loading_more) {
                    return Vec::new();
                }
                self.error = None;
                self.next = page.next;
                if more {
                    self.loading_more = false;
                    let rows = self.rows.get_or_insert_with(Vec::new);
                    for item in page.items {
                        if !rows.iter().any(|r| r.chat.id == item.chat.id) {
                            rows.push(item);
                        }
                    }
                } else {
                    self.loading = false;
                    for id in self.asked.drain() {
                        if !page.items.iter().any(|r| r.chat.id == id) {
                            self.outside.insert(id);
                        }
                    }
                    self.rows = Some(page.items);
                    if counts.is_some() {
                        self.counts = counts;
                    }
                }
                Vec::new()
            }
            Event::LoadFailed {
                token,
                more,
                failure,
            } => {
                if token != self.token {
                    return Vec::new();
                }
                if more {
                    self.loading_more = false;
                } else {
                    self.loading = false;
                    // Judge them again on the next refresh.
                    self.pending.extend(self.asked.drain());
                }
                self.error = failure.display();
                Vec::new()
            }
            Event::Changed(item) => self.changed(*item),
            Event::RefreshDue { token } => {
                if token != self.debounce || self.pending.is_empty() {
                    return Vec::new();
                }
                self.refresh()
            }
        }
    }

    /// A thread from the feed: one the list shows is updated in place (or leaves it once it is
    /// archived, settled, snoozed or deleted, with a refresh for the count); one never seen refreshes
    /// after the debounce.
    fn changed(&mut self, item: ChatListItem) -> Vec<Effect> {
        let Some(rows) = self.rows.as_mut() else {
            // Nothing loaded yet: the first page will carry it.
            return Vec::new();
        };
        let id = item.chat.id;
        if let Some(at) = rows.iter().position(|r| r.chat.id == id) {
            let gone = item.chat.archived_at.is_some()
                || item.chat.settled_at.is_some()
                || item.chat.snoozed_at.is_some()
                || item.chat.deleted_at.is_some();
            if gone {
                rows.remove(at);
                return self.refresh();
            }
            rows[at] = item;
            rows.sort_by_key(|r| {
                (
                    Reverse(r.chat.pinned),
                    Reverse(r.chat.listed_at().0),
                    Reverse(r.chat.id),
                )
            });
            return Vec::new();
        }
        if self.outside.contains(&id)
            || item.chat.archived_at.is_some()
            || item.chat.settled_at.is_some()
            || item.chat.snoozed_at.is_some()
            || item.chat.deleted_at.is_some()
        {
            return Vec::new();
        }
        self.pending.insert(id);
        self.debounce += 1;
        vec![Effect::ScopedChatsDebounce {
            scope: self.scope,
            token: self.debounce,
            delay: REFRESH_DEBOUNCE,
        }]
    }

    /// `now_ms`: the clock the rows' "5 min ago" reads.
    #[must_use]
    pub fn view(&self, now_ms: i64) -> ScopedChatsView {
        let rows: Vec<ChatRowView> = self
            .rows
            .iter()
            .flatten()
            // Only active threads are listed, so no wake time is written out: any zone does.
            .map(|item| read_only_row(item, now_ms, &TimeZone::UTC))
            .collect();
        let loaded = self.rows.is_some();
        let offline_label = (!self.online).then(|| {
            if loaded {
                "Offline: these threads may be out of date".to_owned()
            } else {
                "Offline: threads load once the daemon is back".to_owned()
            }
        });
        let empty_label = (loaded && rows.is_empty() && self.error.is_none())
            .then(|| format!("No threads in this {} yet", self.scope.noun()));
        ScopedChatsView {
            count: self.counts.map(|c| c.active),
            loading: self.loading && !loaded,
            empty_label,
            show_more_label: self
                .next
                .as_ref()
                .filter(|_| loaded)
                .map(|_| "Show more".to_owned()),
            loading_more: self.loading_more,
            error: self.error.clone(),
            stale: !self.online,
            offline_label,
            rows,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{
        ChatActivity, ChatActivityKind, ChatAttention, ChatPlace, TurnStatus, UnixMillis,
    };

    use super::*;
    use crate::chat_list::tests::item;
    use crate::chat_list::{ChatListScreen, ChatRowState};
    use crate::common::Clock;

    const NOW: i64 = 1_800_000_000_000;

    fn project() -> ChatScope {
        ChatScope::Project(ProjectId::new_v7())
    }

    fn online(scope: ChatScope) -> ScopedChats {
        let mut list = ScopedChats::new(scope);
        list.set_online(true);
        list
    }

    fn token_of(effects: &[Effect]) -> u64 {
        match effects {
            [Effect::LoadScopedChats { token, .. }] => *token,
            other => panic!("expected one load, got {other:?}"),
        }
    }

    fn counts(active: u32) -> ChatCounts {
        ChatCounts {
            active,
            ..ChatCounts::default()
        }
    }

    fn loaded(list: &mut ScopedChats, items: Vec<ChatListItem>, next: Option<Cursor>) {
        let token = token_of(&list.update(Event::Refresh));
        list.update(Event::Loaded {
            token,
            more: false,
            page: Page { items, next },
            counts: Some(counts(7)),
        });
    }

    fn titles(view: &ScopedChatsView) -> Vec<&str> {
        view.rows.iter().map(|r| r.title.as_str()).collect()
    }

    #[test]
    fn it_loads_the_first_page_filtered_to_the_project() {
        let project_id = ProjectId::new_v7();
        let scope = ChatScope::Project(project_id);
        let mut list = online(scope);
        assert_eq!(
            list.update(Event::Refresh),
            [Effect::LoadScopedChats {
                scope,
                token: 1,
                after: None
            }]
        );
        let filter = scope.filter();
        assert_eq!(filter.project_id, Some(project_id));
        assert_eq!((filter.state, filter.title), (None, None));
        assert_eq!(filter.sort, ChatSort::Updated);
        let view = list.view(NOW);
        assert!(view.loading);
        assert_eq!(view.empty_label, None);
    }

    #[test]
    fn each_scope_narrows_chat_list_by_its_own_id() {
        let (project, repository) = (ProjectId::new_v7(), RepositoryId::new_v7());
        let filter = ChatScope::Project(project).filter();
        assert_eq!(
            (filter.project_id, filter.repository_id),
            (Some(project), None)
        );
        let filter = ChatScope::Repository(repository).filter();
        assert_eq!(
            (filter.project_id, filter.repository_id),
            (None, Some(repository))
        );
        assert_eq!(filter.sort, ChatSort::Updated);
        let mut list = online(ChatScope::Repository(repository));
        loaded(&mut list, Vec::new(), None);
        assert_eq!(
            list.view(NOW).empty_label.as_deref(),
            Some("No threads in this repository yet")
        );
    }

    #[test]
    fn rows_read_like_the_threads_list_but_offer_nothing_to_change() {
        let mut working = item("Fix the build", NOW - 60_000, false, true);
        working.attention = ChatAttention::Working;
        working.detail.activity = Some(ChatActivity {
            kind: ChatActivityKind::Tool,
            tool: Some("Edit".to_owned()),
            text: "src/lib.rs".to_owned(),
            lost: false,
        });
        working.detail.place = Some(ChatPlace {
            project: Some("Apex".to_owned()),
            branch: Some("ot/fix".to_owned()),
            ..ChatPlace::default()
        });
        let mut done = item("", NOW - 3_600_000, false, false);
        done.detail.latest_turn = Some(TurnStatus::Completed);
        done.detail.unreviewed_files = 2;

        let mut scoped = online(project());
        loaded(&mut scoped, vec![working.clone(), done.clone()], None);
        let view = scoped.view(NOW);

        let mut threads = ChatListScreen::new(Clock::fixed(NOW));
        threads.set_online(true);
        let generation = threads
            .update(crate::chat_list::Event::Opened)
            .iter()
            .find_map(|e| match e {
                Effect::LoadChats { generation, .. } => Some(*generation),
                _ => None,
            })
            .expect("the list loads");
        threads.update(crate::chat_list::Event::Loaded {
            generation,
            more: false,
            page: Page {
                items: vec![working.clone(), done.clone()],
                next: None,
            },
        });
        let list_view = threads.view(None);
        let listed: Vec<&ChatRowView> = list_view.sections.iter().flat_map(|s| &s.rows).collect();
        for row in &view.rows {
            let theirs = listed
                .iter()
                .find(|r| r.id == row.id)
                .expect("the Threads list shows it too");
            assert_eq!(
                (
                    &row.title,
                    row.state,
                    row.tone,
                    &row.lead,
                    &row.line,
                    &row.project,
                    &row.branch,
                    &row.inline_action,
                    &row.last_activity,
                ),
                (
                    &theirs.title,
                    theirs.state,
                    theirs.tone,
                    &theirs.lead,
                    &theirs.line,
                    &theirs.project,
                    &theirs.branch,
                    &theirs.inline_action,
                    &theirs.last_activity,
                )
            );
            assert!(!theirs.actions.is_empty(), "the Threads list has a menu");
            assert!(row.actions.is_empty() && row.copy_actions.is_empty());
            assert!(!row.can_rename && !row.can_pin && !row.can_delete && !row.selected);
        }
        assert_eq!(titles(&view), ["Fix the build", "New thread"]);
        assert_eq!(view.rows[0].lead, "Editing");
        assert_eq!(view.rows[1].state, ChatRowState::ToReview);
        assert_eq!(view.count, Some(7));
    }

    #[test]
    fn show_more_pages_on_with_the_cursor() {
        let scope = project();
        let mut list = online(scope);
        let first = item("First", NOW - 1, false, false);
        let cursor = Cursor::for_chat(false, first.chat.updated_at, first.chat.id);
        loaded(&mut list, vec![first.clone()], Some(cursor.clone()));
        let view = list.view(NOW);
        assert_eq!(view.show_more_label.as_deref(), Some("Show more"));

        let effects = list.update(Event::LoadMore);
        assert_eq!(
            effects,
            [Effect::LoadScopedChats {
                scope,
                token: 1,
                after: Some(cursor)
            }]
        );
        assert!(list.view(NOW).loading_more);
        assert_eq!(list.update(Event::LoadMore), [], "one page at a time");
        list.update(Event::Loaded {
            token: 1,
            more: true,
            page: Page {
                items: vec![first, item("Second", NOW - 2, false, false)],
                next: None,
            },
            counts: None,
        });
        let view = list.view(NOW);
        assert_eq!(titles(&view), ["First", "Second"], "no row twice");
        assert_eq!(view.show_more_label, None);
        assert!(!view.loading_more);
        assert_eq!(view.count, Some(7), "a later page keeps the count");
        assert_eq!(list.update(Event::LoadMore), []);
    }

    #[test]
    fn an_answer_a_newer_load_overtook_is_dropped() {
        let mut list = online(project());
        let old = token_of(&list.update(Event::Refresh));
        let new = token_of(&list.update(Event::Refresh));
        list.update(Event::Loaded {
            token: old,
            more: false,
            page: Page {
                items: vec![item("Stale", NOW, false, false)],
                next: None,
            },
            counts: Some(counts(1)),
        });
        assert!(list.view(NOW).loading, "still waiting on the newer load");
        list.update(Event::LoadFailed {
            token: old,
            more: false,
            failure: ClientFailure::new(crate::client::FailureKind::Unreachable, "gone"),
        });
        assert_eq!(list.view(NOW).error, None);
        list.update(Event::Loaded {
            token: new,
            more: false,
            page: Page {
                items: vec![item("Fresh", NOW, false, false)],
                next: None,
            },
            counts: Some(counts(1)),
        });
        assert_eq!(titles(&list.view(NOW)), ["Fresh"]);
    }

    #[test]
    fn a_scope_with_no_threads_says_so_and_offline_says_why() {
        let mut list = ScopedChats::new(project());
        assert_eq!(list.update(Event::Refresh), [], "offline asks for nothing");
        let view = list.view(NOW);
        assert!(view.stale && view.empty_label.is_none() && !view.loading);
        assert_eq!(
            view.offline_label.as_deref(),
            Some("Offline: threads load once the daemon is back")
        );

        list.set_online(true);
        loaded(&mut list, Vec::new(), None);
        let view = list.view(NOW);
        assert_eq!(
            view.empty_label.as_deref(),
            Some("No threads in this project yet")
        );
        assert_eq!((view.offline_label, view.stale), (None, false));

        let token = token_of(&list.update(Event::Refresh));
        list.update(Event::LoadFailed {
            token,
            more: false,
            failure: ClientFailure::new(crate::client::FailureKind::Other, "boom"),
        });
        let view = list.view(NOW);
        assert_eq!(view.empty_label, None, "a failure is not an empty project");
        assert!(view.error.is_some());
    }

    #[test]
    fn the_feed_updates_a_shown_thread_in_place_and_refreshes_for_a_new_one() {
        let scope = project();
        let mut list = online(scope);
        let (a, b) = (
            item("A", NOW - 10, false, false),
            item("B", NOW - 20, false, false),
        );
        loaded(&mut list, vec![a.clone(), b.clone()], None);

        // A thread it shows: in place, newest activity first, no load.
        let mut renamed = b.clone();
        renamed.chat.title = "B renamed".to_owned();
        renamed.chat.updated_at = UnixMillis(NOW);
        assert_eq!(list.update(Event::Changed(Box::new(renamed))), []);
        assert_eq!(titles(&list.view(NOW)), ["B renamed", "A"]);

        // A new thread: a debounced refresh, and only the last debounce counts.
        let new = item("New", NOW, false, false);
        let first = list.update(Event::Changed(Box::new(new.clone())));
        let second = list.update(Event::Changed(Box::new(new.clone())));
        let token = match second.as_slice() {
            [Effect::ScopedChatsDebounce { token, delay, .. }] => {
                assert_eq!(*delay, REFRESH_DEBOUNCE);
                *token
            }
            other => panic!("expected a debounce, got {other:?}"),
        };
        assert_eq!(first.len(), 1);
        assert_eq!(list.update(Event::RefreshDue { token: token - 1 }), []);
        let refresh = list.update(Event::RefreshDue { token });
        let load = token_of(&refresh);
        // It is not in the project: from then on its changes are ignored.
        list.update(Event::Loaded {
            token: load,
            more: false,
            page: Page {
                items: vec![a.clone(), b.clone()],
                next: None,
            },
            counts: Some(counts(2)),
        });
        assert_eq!(list.update(Event::Changed(Box::new(new))), []);

        // A shown thread archived: it leaves, and the count is read again.
        let mut archived = a;
        archived.chat.archived_at = Some(UnixMillis(NOW));
        let effects = list.update(Event::Changed(Box::new(archived)));
        assert!(matches!(
            effects.as_slice(),
            [Effect::LoadScopedChats { after: None, .. }]
        ));
        assert_eq!(titles(&list.view(NOW)), ["B"]);
    }

    #[test]
    fn going_offline_keeps_the_rows_and_marks_them_stale() {
        let mut list = online(project());
        loaded(&mut list, vec![item("A", NOW, false, false)], None);
        list.set_online(false);
        let view = list.view(NOW);
        assert!(view.stale);
        assert_eq!(titles(&view), ["A"]);
        assert_eq!(
            view.offline_label.as_deref(),
            Some("Offline: these threads may be out of date")
        );
        list.set_online(true);
        assert_eq!(
            token_of(&list.update(Event::Refresh)),
            2,
            "a reconnect reloads"
        );
    }
}
