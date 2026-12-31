//! The window's tabs (plan 01a2785b): several places open at once, each with its own back and
//! forward.
//!
//! A tab is a navigation stack, not a copy of the app. The screens stay single: the active tab
//! is `App::tab`, whose stack the screens show, and the others wait in [`WindowTabs`] with their
//! stack, history and scroll. Selecting one swaps it in and enters its stack, the way
//! `Intent::HistoryBack` enters an earlier one, so the screen reloads (drafts live in the
//! composer per chat and per plan, so they survive the swap).

use ot_client::domain::{ChatId, PlanId};

use super::open_tabs::TabWatch;
use super::saved_tabs::{load_tab, moving_tab};
use super::tab_targets::{Place, TabTarget};
use super::{App, History, Route, Tab};
use crate::detail::{self, PlanDetailScreen};
use crate::effect::Effect;
use crate::plan_layout::PlanTab;
use crate::window_group::TabDestination;
use crate::window_tabs_file::SavedTab;

/// How many closed tabs `WindowTabInput::Reopen` can bring back.
pub(super) const CLOSED_CAP: usize = 20;

/// What the user can do with the window's tabs. Ids are the strings the views carry; one that
/// does not parse, or names no open tab, is ignored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowTabInput {
    /// Open a tab on a new thread (⌘T, the strip's `+`), right after the active one, select it
    /// and focus the composer. It starts with no history.
    New,
    /// Close a tab (its close button, middle-click), or the active one when `id` is `None` (⌘W).
    /// Closing the active tab selects its right neighbour, or the left one when it was last. The
    /// last remaining tab cannot be closed.
    Close { id: Option<String> },
    /// Select a tab (a click on it).
    Select { id: String },
    /// Select by position, 1 to 9 (⌘1…⌘9): 9 is always the last tab. A position past the last
    /// tab, or 0, does nothing.
    SelectAt { position: u32 },
    /// Select the next tab (⌃Tab), wrapping round at the end.
    Next,
    /// Select the previous tab (⌃⇧Tab), wrapping round at the start.
    Previous,
    /// Bring back the most recently closed tab (⇧⌘T), at the position it had, with its stack and
    /// history, and select it.
    Reopen,
    /// Move a tab to `to` (0 is first; past the end is last). The active tab stays active.
    Move { id: String, to: u32 },
    /// Open `target` in a new tab right after the active one (⌘-click, middle-click, a row
    /// menu's Open in New Tab, ⌘↵ in the commander), with no history. In the `background` it
    /// leaves the active tab as it was, its stack, history and scroll included; otherwise the
    /// new tab is selected. A target that opens nothing (see [`TabTarget`]) adds no tab.
    Open { target: TabTarget, background: bool },
    /// Pin a tab: it moves to the end of the pinned tabs, which sit before the others. ⌘W skips
    /// a pinned tab; closing it from its menu (`Close` with its id) still works.
    Pin { id: String },
    /// Unpin a tab: it moves to the start of the other tabs.
    Unpin { id: String },
    /// Show a tab beside the current one ("Show Beside Current Tab"): a split of the two, with
    /// focus on the chosen tab. Replaces a split already there. The current tab itself, or an
    /// unknown id, does nothing.
    ShowBeside { id: String },
    /// Focus a pane of the split by its tab's id: back, forward, ⌘W and the sidebar follow it.
    FocusPane { id: String },
    /// Focus the split's other pane (the shortcut). Nothing without a split.
    FocusOtherPane,
    /// End the split: both tabs stay open and the focused one shows alone.
    EndSplit,
    /// Promote a pane of the split (its header's Promote, plan 01a29ab9): that tab is focused and
    /// the split ends, so it shows alone with its own back and forward. The other tab stays open.
    /// An id that names neither pane does nothing.
    Promote { id: String },
    /// Add a tab to the selection, or take it out (⌘-click, plan 01a29ab9). The first one adds the
    /// active tab too. A selection of fewer than two tabs is none. The active tab stays active.
    SelectMore { id: String },
    /// Select the tabs from the anchor (the tab last ⌘-clicked, else the active one) to this one
    /// (⇧-click), in strip order, in place of the selection.
    SelectRange { id: String },
    /// Close every selected tab (a tab menu's Close Selected Tabs), pinned ones included. All of
    /// them selected leaves the active one open, as the last tab cannot close. Each joins the
    /// closed tabs, so Reopen brings them back one at a time.
    CloseSelected,
    /// Close every tab but `id` and the pinned ones (Close Other Tabs), and select it.
    CloseOthers { id: String },
    /// ⌥⌘E (plan 01a29ab9). With a split: show the beside pane (the right one) alone and focused,
    /// the split kept, and back to the split when pressed again. With no split: bring back the tab
    /// last shown beside, beside the current one and maximized; nothing when there is none or it
    /// was closed.
    ToggleMaximize,
}

/// One tab: a navigation stack with its own history and scroll.
#[derive(Debug, Default)]
pub(super) struct WindowTab {
    /// Unique within the run of the app; `0` only for the placeholder of [`with_all`].
    pub(super) id: u64,
    pub(super) stack: Vec<Route>,
    /// Earlier stacks, newest last, for `Intent::HistoryBack`; see [`History`].
    pub(super) history: History,
    /// Where the page on show is scrolled, as the UI last said (`Intent::SetPageScroll`).
    pub(super) scroll_offset: i32,
    /// The stack Settings was opened from in this tab, for `Intent::LeaveSettings`; empty
    /// outside Settings.
    pub(super) settings_return: Vec<Route>,
    /// The thread this tab showed on the Threads section when it was left: `Some(None)` for a
    /// new thread, `None` when it showed no thread. The app has one conversation, so selecting
    /// the tab again puts this one back (its draft is kept per thread by the composer).
    pub(super) thread: Option<Option<ChatId>>,
    /// The prompt link draft (plan 01a29e9e) the tab's new thread is, when `thread` is
    /// `Some(None)`: selecting the tab again opens that draft, not the Chats tab's.
    pub(super) link: Option<u32>,
    /// The sub-tab this tab had on the plan its stack is on, when it was left. The app has one
    /// plan screen, so it gets this back when it next shows that plan, and this is then cleared.
    pub(super) plan_tab: Option<(PlanId, PlanTab)>,
    /// What the tab strip remembers of the tab: its last title and state.
    pub(super) watch: TabWatch,
    /// Brought back from the last launch and not moved since: a plan, thread, automation, project
    /// or repository on it that turns out gone sends it back to its list.
    pub(super) restored: bool,
    /// Pinned: sorts before the unpinned tabs, and the close-tab key skips it.
    pub(super) pinned: bool,
}

impl WindowTab {
    /// The tab a new window starts with.
    pub(super) fn first() -> Self {
        Self::on(1, vec![Route::Plans])
    }

    pub(super) fn on(id: u64, stack: Vec<Route>) -> Self {
        Self {
            id,
            // A tab not left yet shows a plan's first sub-tab, not another tab's.
            plan_tab: stack_plan(&stack).map(|plan_id| (plan_id, PlanTab::default())),
            stack,
            ..Self::default()
        }
    }

    /// The Browser pages (plan 01a27bad) the tab shows or can go back or forward to.
    fn browser_pages(&self) -> impl Iterator<Item = ChatId> + '_ {
        let history = self.history.back.iter().chain(&self.history.forward);
        let stacks = std::iter::once(&self.stack).chain(history.map(|entry| &entry.stack));
        stacks.flatten().filter_map(|route| match route {
            Route::Browser(page_id) => Some(*page_id),
            _ => None,
        })
    }

    /// `route` is gone: drop it from the history, and from the stack with everything stacked on
    /// it (a page opened from a deleted project belonged to it). A stack left empty goes back to
    /// `fallback`.
    fn forget(&mut self, route: &Route, fallback: Tab) {
        self.history.forget(route);
        if let Some(at) = self.stack.iter().position(|r| r == route) {
            self.stack.truncate(at);
            self.scroll_offset = 0;
        }
        if self.stack.is_empty() {
            self.stack.push(fallback.root());
        }
        if self.settings_return.contains(route) {
            self.settings_return.clear();
        }
    }
}

/// The plan `stack` is on: the topmost plan, task or run screen's.
pub(super) fn stack_plan(stack: &[Route]) -> Option<PlanId> {
    stack.iter().rev().find_map(|route| match route {
        Route::Detail(plan_id) | Route::Task { plan_id, .. } | Route::Run { plan_id, .. } => {
            Some(*plan_id)
        }
        _ => None,
    })
}

/// The window's tabs other than the active one, and the ones closed lately.
#[derive(Debug)]
pub(super) struct WindowTabs {
    /// Every tab but the active one, in order.
    others: Vec<WindowTab>,
    /// Where the active tab sits among all of them.
    active: usize,
    /// The id the next new tab takes.
    next_id: u64,
    /// A split (plan 01a2785b): the tab shown beside the active one. The active tab is always
    /// the focused pane, so back, forward and ⌘W act on it without knowing of the split.
    split: Option<u64>,
    /// Closed tabs, the newest last, with the position each had.
    closed: Vec<(usize, WindowTab)>,
    /// The selected tabs (⌘- and ⇧-click), in no order; fewer than two is no selection.
    selected: Vec<u64>,
    /// Where a ⇧-click's range starts: the tab last ⌘-clicked.
    anchor: Option<u64>,
    /// The split's tab shown alone (⌥⌘E): always the active one; `None` shows both panes.
    maximized: Option<u64>,
    /// The last split's beside (right) tab and its partner, for ⌥⌘E with no split.
    last_beside: Option<(u64, u64)>,
}

impl Default for WindowTabs {
    fn default() -> Self {
        Self {
            others: Vec::new(),
            active: 0,
            // `WindowTab::first` is 1.
            next_id: 2,
            split: None,
            closed: Vec::new(),
            selected: Vec::new(),
            anchor: None,
            maximized: None,
            last_beside: None,
        }
    }
}

impl WindowTabs {
    /// The tabs brought back at launch: `others` in order, the active one being at `active`.
    pub(super) fn restored(others: Vec<WindowTab>, active: usize, next_id: u64) -> Self {
        Self {
            active: active.min(others.len()),
            others,
            next_id,
            ..Self::default()
        }
    }

    /// The tab shown beside the active one, when there is a split.
    pub(super) const fn split(&self) -> Option<u64> {
        self.split
    }

    pub(super) const fn set_split(&mut self, beside: Option<u64>) {
        self.split = beside;
    }

    /// The split's tab shown alone (⌥⌘E), if one is.
    pub(super) const fn maximized(&self) -> Option<u64> {
        self.maximized
    }

    /// Whether `id` is among the selected tabs, when two or more are.
    pub(super) fn is_selected(&self, id: u64) -> bool {
        self.selected.len() > 1 && self.selected.contains(&id)
    }

    /// How many tabs are open, the active one included.
    pub(super) fn len(&self) -> usize {
        self.others.len() + 1
    }

    /// The tabs in the background, in order.
    pub(super) fn others(&self) -> impl Iterator<Item = &WindowTab> {
        self.others.iter()
    }

    /// Where the active tab sits among all of them.
    pub(super) const fn active_index(&self) -> usize {
        self.active
    }

    /// The tabs in the background.
    pub(super) fn others_mut(&mut self) -> impl Iterator<Item = &mut WindowTab> {
        self.others.iter_mut()
    }

    /// The ids of every tab, in order, the active one being `active_id`.
    pub(super) fn ids(&self, active_id: u64) -> Vec<u64> {
        let mut ids: Vec<u64> = self.others.iter().map(|t| t.id).collect();
        ids.insert(self.active, active_id);
        ids
    }
}

/// Run `f` over every tab in order, with where the active one is; `f` may reorder, add and
/// remove tabs, and moves `active` to the tab that should be active after. The active tab is
/// swapped back into `tab`.
fn with_all<R>(
    tab: &mut WindowTab,
    tabs: &mut WindowTabs,
    f: impl FnOnce(&mut Vec<WindowTab>, &mut usize, &mut WindowTabs) -> R,
) -> R {
    let mut all = std::mem::take(&mut tabs.others);
    all.insert(tabs.active, std::mem::take(tab));
    let mut active = tabs.active;
    let out = f(&mut all, &mut active, tabs);
    let active = active.min(all.len().saturating_sub(1));
    // Pinned tabs come first, each group in its own order.
    let active_id = all
        .get(active.min(all.len().saturating_sub(1)))
        .map(|t| t.id);
    all.sort_by_key(|t| !t.pinned);
    let active = active_id
        .and_then(|id| all.iter().position(|t| t.id == id))
        .unwrap_or(active)
        .min(all.len().saturating_sub(1));
    *tab = all.remove(active);
    tabs.others = all;
    tabs.active = active;
    out
}

/// Whether `input` leaves the tab selection as it is: picking more, moving, pinning, closing one
/// tab by its id and opening one in the background do; anything else that selects ends it.
const fn keeps_selection(input: &WindowTabInput) -> bool {
    matches!(
        input,
        WindowTabInput::SelectMore { .. }
            | WindowTabInput::SelectRange { .. }
            | WindowTabInput::Move { .. }
            | WindowTabInput::Pin { .. }
            | WindowTabInput::Unpin { .. }
            | WindowTabInput::Close { .. }
            | WindowTabInput::CloseSelected
            | WindowTabInput::Open {
                background: true,
                ..
            }
    )
}

impl App {
    pub(super) fn window_tab_intent(&mut self, input: WindowTabInput) -> Vec<Effect> {
        let before = self.tab.id;
        self.leave_tab_thread();
        let pending = self.keep_plan_tab();
        let mut effects = Vec::new();
        if !keeps_selection(&input) {
            self.window_tabs.selected.clear();
            self.window_tabs.anchor = None;
        }
        match input {
            WindowTabInput::New => effects = self.new_window_tab(),
            // ⌘W with a selection closes the selection, skipping pinned tabs as ⌘W does.
            WindowTabInput::Close { id: None } if self.window_tabs.selected.len() > 1 => {
                effects = self.close_selected(false);
            }
            WindowTabInput::Close { id } => {
                let id = match id {
                    None if self.tab.pinned => None,
                    None => Some(self.tab.id),
                    Some(id) => self.window_tab_id(&id),
                };
                if let Some(id) = id {
                    effects = self.close_window_tab(id);
                }
            }
            WindowTabInput::CloseSelected => effects = self.close_selected(true),
            WindowTabInput::CloseOthers { id } => {
                if let (Some(at), Some(keep)) =
                    (self.window_tab_index(&id), self.window_tab_id(&id))
                {
                    self.select_window_tab(at);
                    let ids = self.window_tabs.ids(self.tab.id);
                    let pinned = self.pinned_tabs();
                    for other in ids
                        .into_iter()
                        .filter(|t| *t != keep && !pinned.contains(t))
                    {
                        effects.extend(self.close_window_tab(other));
                    }
                }
            }
            WindowTabInput::SelectMore { id } => {
                if let Some(id) = self.window_tab_id(&id) {
                    let tabs = &mut self.window_tabs;
                    if tabs.selected.is_empty() {
                        tabs.selected.push(self.tab.id);
                    }
                    if let Some(at) = tabs.selected.iter().position(|t| *t == id) {
                        tabs.selected.remove(at);
                    } else {
                        tabs.selected.push(id);
                    }
                    tabs.anchor = Some(id);
                    if tabs.selected.len() < 2 {
                        tabs.selected.clear();
                    }
                }
            }
            WindowTabInput::SelectRange { id } => {
                if let Some(to) = self.window_tab_index(&id) {
                    let ids = self.window_tabs.ids(self.tab.id);
                    let from = self
                        .window_tabs
                        .anchor
                        .and_then(|a| ids.iter().position(|t| *t == a))
                        .unwrap_or(self.window_tabs.active);
                    let (low, high) = (from.min(to), from.max(to));
                    self.window_tabs.selected = ids[low..=high].to_vec();
                    if self.window_tabs.selected.len() < 2 {
                        self.window_tabs.selected.clear();
                    }
                }
            }
            WindowTabInput::ToggleMaximize => self.toggle_maximize(),
            WindowTabInput::Select { id } => {
                if let Some(at) = self.window_tab_index(&id) {
                    self.select_window_tab(at);
                }
            }
            WindowTabInput::SelectAt { position } => {
                let len = self.window_tabs.len();
                let at = match position {
                    9 => Some(len - 1),
                    1..=8 => usize::try_from(position - 1).ok().filter(|at| *at < len),
                    _ => None,
                };
                if let Some(at) = at {
                    self.select_window_tab(at);
                }
            }
            WindowTabInput::Next => {
                let len = self.window_tabs.len();
                self.select_window_tab((self.window_tabs.active + 1) % len);
            }
            WindowTabInput::Previous => {
                let len = self.window_tabs.len();
                self.select_window_tab((self.window_tabs.active + len - 1) % len);
            }
            WindowTabInput::Reopen => self.reopen_window_tab(),
            WindowTabInput::Open { target, background } => {
                if let Some(place) = self.place_of(&target) {
                    self.open_window_tab(place, background);
                }
            }
            WindowTabInput::ShowBeside { id } => {
                if let (Some(at), Some(chosen)) =
                    (self.window_tab_index(&id), self.window_tab_id(&id))
                    && chosen != self.tab.id
                {
                    // The chosen tab is selected below; the split then keeps the tab left.
                    self.window_tabs.split = Some(chosen);
                    self.select_window_tab(at);
                }
            }
            WindowTabInput::FocusPane { id } => {
                if let (Some(at), Some(id)) = (self.window_tab_index(&id), self.window_tab_id(&id))
                    && self.window_tabs.split == Some(id)
                {
                    self.select_window_tab(at);
                }
            }
            WindowTabInput::FocusOtherPane => {
                let beside = self.window_tabs.split.map(|id| id.to_string());
                if let Some(at) = beside.and_then(|id| self.window_tab_index(&id)) {
                    self.select_window_tab(at);
                }
            }
            WindowTabInput::EndSplit => self.window_tabs.split = None,
            WindowTabInput::Promote { id } => {
                if let (Some(at), Some(id)) = (self.window_tab_index(&id), self.window_tab_id(&id))
                    && (id == self.tab.id || self.window_tabs.split == Some(id))
                {
                    self.select_window_tab(at);
                    self.window_tabs.split = None;
                }
            }
            WindowTabInput::Pin { id } => self.set_window_tab_pinned(&id, true),
            WindowTabInput::Unpin { id } => self.set_window_tab_pinned(&id, false),
            WindowTabInput::Move { id, to } => {
                if let Some(from) = self.window_tab_index(&id) {
                    let to = usize::try_from(to).unwrap_or(usize::MAX);
                    with_all(&mut self.tab, &mut self.window_tabs, |all, active, _| {
                        let active_id = all[*active].id;
                        let moved = all.remove(from);
                        all.insert(to.min(all.len()), moved);
                        *active = all.iter().position(|t| t.id == active_id).unwrap_or(0);
                    });
                }
            }
        }
        self.reconcile_split(before);
        self.entered_if_switched(before, pending, effects)
    }

    /// The ids of the pinned tabs.
    fn pinned_tabs(&self) -> Vec<u64> {
        let others = self.window_tabs.others().filter(|t| t.pinned).map(|t| t.id);
        let active = self.tab.pinned.then_some(self.tab.id);
        others.chain(active).collect()
    }

    /// Close the selected tabs in strip order (so Reopen puts each back where it was), skipping
    /// pinned ones unless `pinned`. All of them selected keeps the active tab.
    fn close_selected(&mut self, pinned: bool) -> Vec<Effect> {
        let selected = std::mem::take(&mut self.window_tabs.selected);
        self.window_tabs.anchor = None;
        let skip = if pinned {
            Vec::new()
        } else {
            self.pinned_tabs()
        };
        let ids = self.window_tabs.ids(self.tab.id);
        let mut closing: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|t| selected.contains(t) && !skip.contains(t))
            .collect();
        if closing.len() == ids.len() {
            closing.retain(|t| *t != self.tab.id);
        }
        let mut effects = Vec::new();
        for id in closing {
            effects.extend(self.close_window_tab(id));
        }
        effects
    }

    /// ⌥⌘E: see [`WindowTabInput::ToggleMaximize`].
    fn toggle_maximize(&mut self) {
        if self.window_tabs.maximized.take().is_some() {
            return;
        }
        let ids = self.window_tabs.ids(self.tab.id);
        if let Some(beside) = self.window_tabs.split {
            // The right pane is the beside one.
            let active_at = self.window_tabs.active;
            let right = match ids.iter().position(|t| *t == beside) {
                Some(at) if at > active_at => beside,
                _ => self.tab.id,
            };
            if let Some(at) = ids.iter().position(|t| *t == right) {
                self.select_window_tab(at);
            }
            self.window_tabs.maximized = Some(right);
            return;
        }
        let Some((beside, partner)) = self.window_tabs.last_beside else {
            return;
        };
        let partner = if beside == self.tab.id {
            partner
        } else {
            self.tab.id
        };
        let (Some(at), true) = (
            ids.iter().position(|t| *t == beside),
            ids.contains(&partner) && partner != beside,
        ) else {
            return;
        };
        self.window_tabs.split = Some(partner);
        self.select_window_tab(at);
        self.window_tabs.maximized = Some(beside);
    }

    /// The active tab may be left: note the plan sub-tab on it. Returns what it was waiting to
    /// get back, for [`App::entered_if_switched`] to put back if the tab stays.
    fn keep_plan_tab(&mut self) -> Option<(PlanId, PlanTab)> {
        let on_show = self.plan_tab_on_show();
        std::mem::replace(&mut self.tab.plan_tab, on_show)
    }

    /// The sub-tab of the plan the active tab is on: the one it still waits to get back, else
    /// the plan screen's.
    pub(super) fn plan_tab_on_show(&self) -> Option<(PlanId, PlanTab)> {
        let plan_id = stack_plan(&self.tab.stack)?;
        self.tab
            .plan_tab
            .filter(|(id, _)| *id == plan_id)
            .or_else(|| {
                self.detail
                    .as_ref()
                    .filter(|detail| detail.plan_id() == plan_id)
                    .map(|detail| (plan_id, detail.tab()))
            })
    }

    /// After a change to the tabs, `before` having been active: keep the split valid. A split
    /// with a tab gone ends. The active tab is the focused pane: when it is the other pane, the
    /// panes swap; when it is neither (a tab chosen from outside), it takes the focused pane's
    /// place and the other pane stays.
    ///
    /// Then the rest that follows the tabs: a maximized pane stays so only while it is the focused
    /// tab of a split, the selection drops tabs that are gone, and a split notes its right pane
    /// for ⌥⌘E to bring back.
    fn reconcile_split(&mut self, before: u64) {
        let ids = self.window_tabs.ids(self.tab.id);
        if let Some(beside) = self.window_tabs.split {
            if !ids.contains(&beside) || beside == self.tab.id && !ids.contains(&before) {
                self.window_tabs.split = None;
            } else if beside == self.tab.id {
                self.window_tabs.split = Some(before);
            }
        }
        let tabs = &mut self.window_tabs;
        if tabs.split.is_none() || tabs.maximized != Some(self.tab.id) {
            tabs.maximized = None;
        }
        tabs.selected.retain(|t| ids.contains(t));
        if tabs.selected.len() < 2 {
            tabs.selected.clear();
        }
        if tabs.anchor.is_some_and(|a| !ids.contains(&a)) {
            tabs.anchor = None;
        }
        if let Some(beside) = tabs.split {
            let at = |id: u64| ids.iter().position(|t| *t == id);
            let active = self.tab.id;
            tabs.last_beside = Some(if at(beside) > at(active) {
                (beside, active)
            } else {
                (active, beside)
            });
        }
    }

    /// After a change to the tabs: `effects`, and when the active tab is no longer `before`,
    /// what showing the new one takes.
    fn entered_if_switched(
        &mut self,
        before: u64,
        pending: Option<(PlanId, PlanTab)>,
        mut effects: Vec<Effect>,
    ) -> Vec<Effect> {
        if self.tab.id == before {
            self.tab.plan_tab = pending;
            return effects;
        }
        effects.extend(match self.tab.thread {
            Some(thread) if matches!(self.tab.stack.last(), Some(Route::Chats | Route::Chat)) => {
                if thread.is_none() {
                    self.composer.open_link_slot(self.tab.link);
                }
                self.show_conversation(thread)
            }
            _ => Vec::new(),
        });
        effects.extend(self.enter());
        effects
    }

    /// The app as a UI draws it, with the split's other pane filled in (plan 01a2785b): that
    /// tab swapped in for a moment, so its screen is built from its own route.
    pub fn view_split(&mut self) -> super::AppView {
        let mut view = self.view();
        view.beside = self.beside_view().map(Box::new);
        view
    }

    fn beside_view(&mut self) -> Option<super::BesidePaneView> {
        let beside = self.window_tabs.split?;
        // A maximized pane hides the other one: nothing to draw there.
        if self.window_tabs.maximized.is_some() {
            return None;
        }
        let at = self
            .window_tabs
            .others
            .iter()
            .position(|t| t.id == beside)?;
        let other = &self.window_tabs.others[at];
        // The one conversation is the focused tab's: a thread beside it cannot be drawn.
        let thread = matches!(other.stack.last(), Some(Route::Chat))
            || other.thread.is_some() && matches!(other.stack.last(), Some(Route::Chats));
        if thread {
            return None;
        }
        // On the focused pane's plan, the one plan screen shows this pane's sub-tab for a moment.
        let focused = self.detail.as_ref().map(PlanDetailScreen::tab);
        let own = other.plan_tab;
        if let (Some(detail), Some((plan_id, tab))) = (&mut self.detail, own)
            && detail.plan_id() == plan_id
        {
            detail.update(detail::Event::TabPicked(tab));
        }
        std::mem::swap(&mut self.tab, &mut self.window_tabs.others[at]);
        let view = self.view();
        std::mem::swap(&mut self.tab, &mut self.window_tabs.others[at]);
        if let (Some(detail), Some(tab)) = (&mut self.detail, focused) {
            detail.update(detail::Event::TabPicked(tab));
        }
        Some(super::BesidePaneView {
            screen: view.screen,
            title: view.title,
            can_go_back: view.can_go_back,
            can_go_history_back: view.can_go_history_back,
            can_go_forward: view.can_go_forward,
            problem: view.problem,
            toolbar: view.toolbar,
        })
    }

    /// Take in a tab another window gave up (`WindowEvent::TakeTab`), with its back and
    /// forward, at position `to` (past the end is last), and select it.
    pub(super) fn take_window_tab(&mut self, saved: &SavedTab, to: u32) -> Vec<Effect> {
        let before = self.tab.id;
        self.leave_tab_thread();
        let pending = self.keep_plan_tab();
        let id = self.window_tabs.next_id;
        self.window_tabs.next_id += 1;
        let tab = load_tab(id, saved);
        let to = usize::try_from(to).unwrap_or(usize::MAX);
        with_all(&mut self.tab, &mut self.window_tabs, |all, active, _| {
            let at = to.min(all.len());
            all.insert(at, tab);
            *active = at;
        });
        self.reconcile_split(before);
        self.entered_if_switched(before, pending, Vec::new())
    }

    /// Give up the tab `id` names (the active one for `None`) to `to`, with its back and forward
    /// (`WindowEvent::MoveTabOut`). A window's last tab is swapped for a fresh one on Plans, and
    /// the window closes: a hidden primary must not come back on a tab another window now has.
    /// Nothing outside a window group.
    pub(super) fn move_tab_out(&mut self, id: Option<&str>, to: TabDestination) -> Vec<Effect> {
        if !self.window_group {
            return Vec::new();
        }
        let before = self.tab.id;
        self.leave_tab_thread();
        let pending = self.keep_plan_tab();
        let effects = self.give_up_tab(id, to);
        self.reconcile_split(before);
        self.entered_if_switched(before, pending, effects)
    }

    fn give_up_tab(&mut self, id: Option<&str>, to: TabDestination) -> Vec<Effect> {
        let id = match id {
            None => Some(self.tab.id),
            Some(id) => self.window_tab_id(id),
        };
        let Some(id) = id else {
            return Vec::new();
        };
        self.end_split_with(id);
        if self.window_tabs.len() < 2 {
            let tab = moving_tab(&self.tab, self.tab.thread);
            let fresh = self.window_tabs.next_id;
            self.window_tabs.next_id += 1;
            self.tab = WindowTab::on(fresh, vec![Route::Plans]);
            return vec![Effect::MoveTab { tab, to }, Effect::CloseWindow];
        }
        let tab = with_all(&mut self.tab, &mut self.window_tabs, |all, active, _| {
            let at = all.iter().position(|t| t.id == id)?;
            let gone = all.remove(at);
            if at < *active || (at == *active && at == all.len()) {
                *active -= 1;
            }
            Some(gone)
        });
        tab.map(|tab| {
            let thread = tab.thread;
            Effect::MoveTab {
                tab: moving_tab(&tab, thread),
                to,
            }
        })
        .into_iter()
        .collect()
    }

    /// The thread on show on the Threads section, if it is on show: the one a tab left there
    /// comes back with the tab.
    /// Note on the active tab, as it is left, the thread it shows and which link draft that is.
    pub(super) fn leave_tab_thread(&mut self) {
        self.tab.thread = self.thread_on_show();
        self.tab.link = self
            .composer
            .link_slot()
            .filter(|_| self.tab.thread == Some(None));
    }

    pub(super) fn thread_on_show(&self) -> Option<Option<ChatId>> {
        let on_threads = matches!(self.tab.stack.last(), Some(Route::Chats | Route::Chat));
        if !on_threads || self.conversation_plan.is_some() {
            return None;
        }
        self.conversation.as_ref().map(|c| c.chat_id())
    }

    /// A tab on a new thread, right after the active one, selected: what
    /// `Intent::OpenChat { chat_id: None }` shows, in a tab of its own.
    fn new_window_tab(&mut self) -> Vec<Effect> {
        // No stack yet: `open_chat` puts the Threads section on an empty one and loads its
        // list, as when a thread is opened from another section.
        self.open_window_tab(Place::on(Vec::new()), false);
        self.open_chat_focused(None, true)
    }

    /// Open the thread `chat_id` in a new tab and show it beside the current one, focused: a side
    /// chat beside its parent (plan 01a29ab9).
    pub(super) fn show_thread_beside(&mut self, chat_id: ChatId) -> Vec<Effect> {
        let id = self.window_tabs.next_id;
        let mut effects = self.window_tab_intent(WindowTabInput::Open {
            target: TabTarget::Thread {
                chat_id: Some(chat_id.to_string()),
            },
            background: true,
        });
        effects.extend(self.window_tab_intent(WindowTabInput::ShowBeside { id: id.to_string() }));
        effects
    }

    /// A tab on `place`, right after the active one; selected unless in the `background`.
    fn open_window_tab(&mut self, place: Place, background: bool) {
        let id = self.window_tabs.next_id;
        self.window_tabs.next_id += 1;
        let mut tab = WindowTab::on(id, place.stack);
        tab.thread = place.thread;
        with_all(&mut self.tab, &mut self.window_tabs, |all, active, _| {
            all.insert(*active + 1, tab);
            if !background {
                *active += 1;
            }
        });
    }

    /// Pin or unpin the tab `id` names: pinned goes to the end of the pinned tabs, unpinned to
    /// the start of the others. Does nothing when it is already so.
    fn set_window_tab_pinned(&mut self, id: &str, pinned: bool) {
        let Some(from) = self.window_tab_index(id) else {
            return;
        };
        with_all(&mut self.tab, &mut self.window_tabs, |all, active, _| {
            if all[from].pinned == pinned {
                return;
            }
            let active_id = all[*active].id;
            let mut moved = all.remove(from);
            moved.pinned = pinned;
            let at = all.iter().filter(|t| t.pinned).count();
            all.insert(at, moved);
            *active = all.iter().position(|t| t.id == active_id).unwrap_or(0);
        });
    }

    /// The tab `id` leaves the window or closes: a split it was in ends.
    fn end_split_with(&mut self, id: u64) {
        if id == self.tab.id || self.window_tabs.split == Some(id) {
            self.window_tabs.split = None;
        }
    }

    /// Close the tab `id`: it joins the closed tabs ⇧⌘T brings back. One pushed out of them for
    /// good takes its Browser pages with it, unless another tab still has them.
    fn close_window_tab(&mut self, id: u64) -> Vec<Effect> {
        if self.window_tabs.len() < 2 {
            return Vec::new();
        }
        // Closing either tab of a split ends it and leaves the other one showing.
        let partner = if id == self.tab.id {
            self.window_tabs.split
        } else {
            None
        };
        self.end_split_with(id);
        with_all(&mut self.tab, &mut self.window_tabs, |all, active, tabs| {
            let Some(at) = all.iter().position(|t| t.id == id) else {
                return Vec::new();
            };
            let closed = all.remove(at);
            if at < *active || (at == *active && at == all.len()) {
                *active -= 1;
            }
            tabs.closed.push((at, closed));
            let evicted = (tabs.closed.len() > CLOSED_CAP).then(|| tabs.closed.remove(0).1);
            if let Some(at) = partner.and_then(|p| all.iter().position(|t| t.id == p)) {
                *active = at;
            }
            let Some(evicted) = evicted else {
                return Vec::new();
            };
            let kept: std::collections::HashSet<ChatId> = all
                .iter()
                .chain(tabs.closed.iter().map(|(_, tab)| tab))
                .flat_map(WindowTab::browser_pages)
                .collect();
            let mut gone: Vec<ChatId> = evicted
                .browser_pages()
                .filter(|page| !kept.contains(page))
                .collect();
            gone.sort_unstable();
            gone.dedup();
            gone.into_iter()
                .map(|page_id| Effect::RemoveBrowserPage { page_id })
                .collect()
        })
    }

    fn reopen_window_tab(&mut self) {
        let Some((at, tab)) = self.window_tabs.closed.pop() else {
            return;
        };
        with_all(&mut self.tab, &mut self.window_tabs, |all, active, _| {
            let at = at.min(all.len());
            all.insert(at, tab);
            *active = at;
        });
    }

    fn select_window_tab(&mut self, at: usize) {
        if at != self.window_tabs.active {
            with_all(&mut self.tab, &mut self.window_tabs, |_, active, _| {
                *active = at;
            });
        }
    }

    fn window_tab_id(&self, id: &str) -> Option<u64> {
        let id = id.parse::<u64>().ok()?;
        self.window_tabs
            .ids(self.tab.id)
            .contains(&id)
            .then_some(id)
    }

    fn window_tab_index(&self, id: &str) -> Option<usize> {
        let id = id.parse::<u64>().ok()?;
        self.window_tabs
            .ids(self.tab.id)
            .iter()
            .position(|t| *t == id)
    }

    /// A deleted thread: a tab that showed it shows a new thread when it is selected again.
    pub(super) fn forget_thread_in_tabs(&mut self, chat_id: ChatId) {
        let others = self.window_tabs.others.iter_mut();
        let closed = self.window_tabs.closed.iter_mut().map(|(_, tab)| tab);
        for tab in others.chain(closed) {
            if tab.thread == Some(Some(chat_id)) {
                tab.thread = Some(None);
            }
        }
    }

    /// `route` is gone (a deleted repository or project, a loop the daemon no longer has):
    /// forget it in the history of every tab, and in the stacks of the tabs in the background.
    /// The active tab's stack is the screens' to leave.
    pub(super) fn forget_in_every_tab(&mut self, route: &Route) {
        self.tab.history.forget(route);
        if self.tab.settings_return.contains(route) {
            self.tab.settings_return.clear();
        }
        let fallback = route.tab();
        for tab in self.window_tabs.others_mut() {
            tab.forget(route, fallback);
        }
        // A closed tab is reopened as it was; one showing a gone route goes back to its list.
        for (_, tab) in &mut self.window_tabs.closed {
            tab.forget(route, fallback);
        }
    }
}

impl Tab {
    /// The screen at the bottom of the section's stack.
    pub(super) const fn root(self) -> Route {
        match self {
            Self::Plans => Route::Plans,
            Self::Projects => Route::Projects,
            Self::Repositories => Route::Repositories,
            Self::Skills => Route::Skills,
            Self::Issues => Route::Issues,
            Self::PullRequests => Route::PullRequests,
            Self::Search => Route::Search,
            Self::Usage => Route::Usage,
            Self::Loops => Route::Loops,
            Self::Settings => Route::Settings(crate::settings::SettingsPage::General),
            Self::Chats => Route::Chats,
            Self::Automations => Route::Automations,
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{ChatId, PlanId, RepositoryId, TaskId};

    use super::WindowTabInput as Input;
    use crate::app::{App, AppConfig, Event, Intent, Route, Tab, TabTarget};
    use crate::connection::ConnectionEvent;
    use crate::effect::Effect;
    use crate::window_group::{TabDestination, WindowEvent};
    use crate::window_tabs_file::SavedRoute;

    fn app() -> App {
        let mut app = App::new(AppConfig::default(), None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn intent(app: &mut App, intent: Intent) {
        app.update(Event::Intent(intent));
    }

    fn tabs(app: &mut App, input: Input) {
        intent(app, Intent::WindowTab { input });
    }

    /// The ids of the tabs in order, and where the active one is.
    fn order(app: &App) -> (Vec<u64>, usize) {
        (app.window_tabs.ids(app.tab.id), app.window_tabs.active)
    }

    /// A second tab on `target`, selected.
    fn open_here(app: &mut App, target: TabTarget) {
        let background = false;
        tabs(app, Input::Open { target, background });
    }

    fn select(app: &mut App, id: u64) {
        tabs(app, Input::Select { id: id.to_string() });
    }

    fn open_plan(app: &mut App, plan_id: PlanId) {
        let plan_id = plan_id.to_string();
        intent(app, Intent::OpenPlan { plan_id });
    }

    fn open_task(app: &mut App, plan_id: PlanId, task_id: TaskId) {
        let (plan_id, task_id) = (plan_id.to_string(), task_id.to_string());
        intent(app, Intent::OpenTask { plan_id, task_id });
    }

    fn open_section(app: &mut App, tab: Tab) {
        intent(app, Intent::OpenTab { tab });
    }

    fn pin(app: &mut App, id: u64) {
        tabs(app, Input::Pin { id: id.to_string() });
    }

    fn unpin(app: &mut App, id: u64) {
        tabs(app, Input::Unpin { id: id.to_string() });
    }

    fn four_tabs() -> App {
        let mut app = app();
        for _ in 0..3 {
            tabs(&mut app, Input::New);
        }
        select(&mut app, 1);
        app
    }

    #[test]
    fn pinning_moves_a_tab_to_the_end_of_the_pinned_group_and_unpinning_to_the_start_of_the_rest() {
        let mut app = four_tabs();
        pin(&mut app, 3);
        assert_eq!(
            order(&app),
            (vec![3, 1, 2, 4], 1),
            "the active tab stays active"
        );
        pin(&mut app, 4);
        assert_eq!(order(&app).0, vec![3, 4, 1, 2]);
        pin(&mut app, 1);
        assert_eq!(order(&app).0, vec![3, 4, 1, 2]);
        unpin(&mut app, 3);
        assert_eq!(
            order(&app).0,
            vec![4, 1, 3, 2],
            "the start of the others, after 4 and 1"
        );
        unpin(&mut app, 3);
        assert_eq!(order(&app).0, vec![4, 1, 3, 2], "already unpinned");
        let view = app.view().open_tabs;
        let pinned: Vec<bool> = view.tabs.iter().map(|t| t.pinned).collect();
        assert_eq!(pinned, [true, true, false, false]);
    }

    #[test]
    fn pinned_tabs_stay_first_when_others_open_or_move() {
        let mut app = four_tabs();
        pin(&mut app, 2);
        select(&mut app, 2);
        tabs(&mut app, Input::New);
        assert_eq!(
            order(&app).0,
            vec![2, 5, 1, 3, 4],
            "a new tab opens after the pinned ones"
        );
        tabs(
            &mut app,
            Input::Move {
                id: "4".to_owned(),
                to: 0,
            },
        );
        assert_eq!(order(&app).0, vec![2, 4, 5, 1, 3]);
        tabs(
            &mut app,
            Input::Move {
                id: "2".to_owned(),
                to: 3,
            },
        );
        assert_eq!(order(&app).0[0], 2, "a pinned tab does not leave the group");
    }

    #[test]
    fn the_close_key_skips_a_pinned_tab_but_its_menu_closes_it() {
        let mut app = four_tabs();
        pin(&mut app, 1);
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(order(&app), (vec![1, 2, 3, 4], 0));
        tabs(
            &mut app,
            Input::Close {
                id: Some("1".to_owned()),
            },
        );
        assert_eq!(order(&app).0, vec![2, 3, 4]);
    }

    #[test]
    fn a_pinned_tab_is_saved_and_comes_back_pinned() {
        let mut app = four_tabs();
        pin(&mut app, 3);
        let saved = app.saved_tabs();
        let json = serde_json::to_string(&saved).expect("saved");
        let saved = serde_json::from_str(&json).expect("loaded");
        let mut again = App::new(AppConfig::default(), None, 0);
        again.restore_tabs(saved);
        let view = again.view().open_tabs;
        let pinned: Vec<bool> = view.tabs.iter().map(|t| t.pinned).collect();
        assert_eq!(pinned, [true, false, false, false]);
    }

    fn show_beside(app: &mut App, id: u64) {
        tabs(app, Input::ShowBeside { id: id.to_string() });
    }

    fn split(app: &App) -> Option<(String, String, String)> {
        app.view()
            .open_tabs
            .split
            .map(|s| (s.first, s.second, s.focused))
    }

    fn pair(a: u64, b: u64, focused: u64) -> Option<(String, String, String)> {
        Some((a.to_string(), b.to_string(), focused.to_string()))
    }

    #[test]
    fn showing_a_tab_beside_the_current_one_splits_with_focus_on_the_chosen_one() {
        let mut app = four_tabs();
        show_beside(&mut app, 3);
        assert_eq!(split(&app), pair(1, 3, 3));
        assert_eq!(order(&app).0, vec![1, 2, 3, 4], "no tab moves");
        assert_eq!(app.tab.id, 3);
        show_beside(&mut app, 3);
        show_beside(&mut app, 99);
        assert_eq!(split(&app), pair(1, 3, 3), "itself or unknown: nothing");

        focus(&mut app, 1);
        assert_eq!(split(&app), pair(1, 3, 1));
        tabs(&mut app, Input::FocusOtherPane);
        assert_eq!(split(&app), pair(1, 3, 3));
        tabs(&mut app, Input::FocusPane { id: "2".to_owned() });
        assert_eq!(split(&app), pair(1, 3, 3), "not a pane: ignored");

        show_beside(&mut app, 4);
        assert_eq!(split(&app), pair(3, 4, 4), "replaces the split");
        tabs(&mut app, Input::EndSplit);
        assert_eq!(split(&app), None);
        assert_eq!(order(&app), (vec![1, 2, 3, 4], 3), "both stay open");
    }

    fn focus(app: &mut App, id: u64) {
        tabs(app, Input::FocusPane { id: id.to_string() });
    }

    #[test]
    fn the_sidebar_back_and_forward_follow_the_focused_pane() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        open_plan(&mut app, plan_id);
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Repositories);
        open_section(&mut app, Tab::Usage);
        select(&mut app, 1);
        show_beside(&mut app, 2);
        assert_eq!(app.view().sidebar_tab, Tab::Usage, "the chosen pane");

        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.tab.stack, [Route::Repositories], "back in pane 2 only");
        focus(&mut app, 1);
        assert_eq!(app.view().sidebar_tab, Tab::Plans);
        assert!(app.view().can_go_history_back, "pane 1's own history");
        assert!(!app.view().can_go_forward, "pane 2's forward is not its");
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);
        focus(&mut app, 2);
        assert_eq!(app.tab.stack, [Route::Repositories], "kept its place");
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(app.tab.stack, [Route::Usage]);
    }

    #[test]
    fn choosing_a_tab_outside_the_split_shows_it_in_the_focused_pane() {
        let mut app = four_tabs();
        show_beside(&mut app, 2);
        select(&mut app, 4);
        assert_eq!(split(&app), pair(1, 4, 4), "tab 4 took the focused pane, 2");
        tabs(&mut app, Input::SelectAt { position: 3 });
        assert_eq!(split(&app), pair(1, 3, 3));
        select(&mut app, 1);
        assert_eq!(split(&app), pair(1, 3, 1), "a pane: just focus");
        tabs(&mut app, Input::New);
        assert_eq!(app.tab.id, 5);
        assert_eq!(split(&app), pair(5, 3, 5), "a new tab too");
    }

    #[test]
    fn closing_either_tab_of_a_split_ends_it_and_shows_the_other() {
        let mut app = four_tabs();
        show_beside(&mut app, 3);
        // The close key acts on the focused pane (3).
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(split(&app), None);
        assert_eq!(order(&app), (vec![1, 2, 4], 0), "the other tab shows");
        assert_eq!(app.tab.id, 1);

        show_beside(&mut app, 4);
        tabs(
            &mut app,
            Input::Close {
                id: Some("1".to_owned()),
            },
        );
        assert_eq!(split(&app), None);
        assert_eq!(app.tab.id, 4, "closing the unfocused pane's partner");
        assert_eq!(order(&app).0, vec![2, 4]);

        show_beside(&mut app, 2);
        tabs(
            &mut app,
            Input::Close {
                id: Some("4".to_owned()),
            },
        );
        assert_eq!(app.tab.id, 2, "the focused pane closed from the strip");
        assert_eq!(split(&app), None);

        let mut app = four_tabs();
        show_beside(&mut app, 4);
        tabs(
            &mut app,
            Input::Close {
                id: Some("2".to_owned()),
            },
        );
        assert_eq!(split(&app), pair(1, 4, 4), "another tab: the split stays");
    }

    #[test]
    fn a_pinned_focused_pane_is_not_closed_by_the_key() {
        let mut app = four_tabs();
        pin(&mut app, 3);
        show_beside(&mut app, 3);
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(split(&app), pair(3, 1, 3), "pinned: skipped");
        assert_eq!(order(&app).0.len(), 4);
        focus(&mut app, 1);
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(split(&app), None);
        assert_eq!(app.tab.id, 3);
    }

    #[test]
    fn a_split_ends_when_one_of_its_tabs_moves_to_another_window() {
        let mut app = grouped();
        for _ in 0..2 {
            tabs(&mut app, Input::New);
        }
        show_beside(&mut app, 1);
        assert_eq!(split(&app), pair(1, 3, 1));
        move_out(&mut app, Some(3), TabDestination::NewWindow { at: None });
        assert_eq!(split(&app), None);
    }

    #[test]
    fn a_split_is_saved_and_comes_back_and_one_with_a_missing_tab_is_one_tab() {
        let mut app = four_tabs();
        show_beside(&mut app, 3);
        let saved = app.saved_tabs();
        let json = serde_json::to_string(&saved).expect("saved");
        let read: crate::window_tabs_file::SavedWindows =
            serde_json::from_str(&json).expect("loaded");
        let mut again = App::new(AppConfig::default(), None, 0);
        again.restore_tabs(read.clone());
        assert_eq!(split(&again), pair(1, 3, 3));

        let mut gone = read.clone();
        gone.windows[0].split = Some(9);
        let mut again = App::new(AppConfig::default(), None, 0);
        again.restore_tabs(gone);
        assert_eq!(split(&again), None, "no such tab");
        assert_eq!(again.view().open_tabs.count, 4);

        let mut same = read;
        let active = same.windows[0].active;
        same.windows[0].split = Some(active);
        let mut again = App::new(AppConfig::default(), None, 0);
        again.restore_tabs(same);
        assert_eq!(split(&again), None, "the active tab beside itself");

        let mut plain = four_tabs();
        assert!(
            !serde_json::to_string(&plain.saved_tabs())
                .expect("saved")
                .contains("split")
        );
        let _ = plain.take_tabs_to_save();
    }

    #[test]
    fn a_new_tab_starts_on_a_new_thread_right_after_its_opener_and_is_active() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        open_plan(&mut app, plan_id);
        tabs(&mut app, Input::New);
        assert_eq!(order(&app), (vec![1, 2], 1));
        assert_eq!(app.tab.stack, [Route::Chats, Route::Chat]);
        assert!(!app.view().can_go_history_back, "a new tab has no history");

        select(&mut app, 1);
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);
        tabs(&mut app, Input::New);
        assert_eq!(
            order(&app),
            (vec![1, 3, 2], 1),
            "right after the tab it came from"
        );
        assert_eq!(app.view().sidebar_tab, Tab::Chats);
    }

    #[test]
    fn each_tab_has_its_own_stack_and_history() {
        let mut app = app();
        let (plan_id, task_id) = (PlanId::new_v7(), TaskId::new_v7());
        open_plan(&mut app, plan_id);
        open_task(&mut app, plan_id, task_id);
        let first = app.tab.stack.clone();

        let target = TabTarget::Task {
            plan_id: plan_id.to_string(),
            task_id: task_id.to_string(),
        };
        open_here(&mut app, target);
        open_section(&mut app, Tab::Repositories);
        assert_eq!(
            app.view().sidebar_tab,
            Tab::Repositories,
            "the sidebar follows the tab"
        );
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.tab.stack, first, "back in this tab only");
        assert!(
            !app.view().can_go_history_back,
            "it was opened with no history"
        );
        assert!(app.view().can_go_forward);
        intent(&mut app, Intent::HistoryForward);
        assert_eq!(app.tab.stack, [Route::Repositories]);

        select(&mut app, 1);
        assert_eq!(app.tab.stack, first, "untouched by the other tab");
        assert_eq!(app.view().sidebar_tab, Tab::Plans);
        assert!(
            !app.view().can_go_forward,
            "the other tab's forward is not this one's"
        );
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);

        select(&mut app, 2);
        assert_eq!(app.tab.stack, [Route::Repositories], "where it was left");
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(app.tab.stack, first, "its own history is intact");
    }

    #[test]
    fn selecting_a_tab_is_no_step_in_either_history_and_puts_its_page_back_where_it_was() {
        let mut app = app();
        open_here(&mut app, TabTarget::Section { tab: Tab::Plans });
        open_section(&mut app, Tab::Search);
        intent(&mut app, Intent::SetPageScroll { offset: 300 });
        select(&mut app, 1);
        assert_eq!(app.view().page_scroll.offset, 0);
        assert!(
            !app.view().can_go_history_back,
            "the switch was not recorded"
        );
        intent(&mut app, Intent::SetPageScroll { offset: 120 });

        let seq = app.view().page_scroll.seq;
        select(&mut app, 2);
        let scroll = app.view().page_scroll;
        assert_eq!((scroll.seq, scroll.offset), (seq + 1, 300));
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(
            app.tab.stack,
            [Route::Plans],
            "its own step, from before the switch"
        );
        select(&mut app, 1);
        assert_eq!(app.view().page_scroll.offset, 120);
    }

    #[test]
    fn closing_the_active_tab_selects_its_right_neighbour_or_the_left_one_when_last() {
        let mut app = app();
        tabs(&mut app, Input::New);
        tabs(&mut app, Input::New);
        tabs(&mut app, Input::New);
        assert_eq!(order(&app), (vec![1, 2, 3, 4], 3));

        select(&mut app, 2);
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(order(&app), (vec![1, 3, 4], 1), "the right neighbour");
        tabs(
            &mut app,
            Input::Close {
                id: Some("4".to_owned()),
            },
        );
        assert_eq!(
            order(&app),
            (vec![1, 3], 1),
            "another tab: the active one stays"
        );
        tabs(
            &mut app,
            Input::Close {
                id: Some("1".to_owned()),
            },
        );
        assert_eq!(order(&app), (vec![3], 0), "one before it: still active");

        tabs(&mut app, Input::New);
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(
            order(&app),
            (vec![3], 0),
            "the last one: the left neighbour"
        );
        tabs(&mut app, Input::Close { id: None });
        tabs(
            &mut app,
            Input::Close {
                id: Some("3".to_owned()),
            },
        );
        assert_eq!(order(&app), (vec![3], 0), "the last remaining tab stays");
        tabs(
            &mut app,
            Input::Close {
                id: Some("99".to_owned()),
            },
        );
        assert_eq!(order(&app), (vec![3], 0));
    }

    #[test]
    fn reopen_brings_back_the_last_closed_tab_where_it_was_with_its_stack() {
        let mut app = app();
        let plan_id = PlanId::new_v7();
        open_here(&mut app, TabTarget::Section { tab: Tab::Plans });
        open_plan(&mut app, plan_id);
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Search);
        select(&mut app, 2);
        tabs(&mut app, Input::Close { id: None });
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(order(&app), (vec![1], 0));

        tabs(&mut app, Input::Reopen);
        assert_eq!(order(&app), (vec![1, 3], 1), "the newest closed first");
        assert_eq!(app.tab.stack, [Route::Search]);
        assert!(app.view().can_go_history_back, "with its history");
        select(&mut app, 1);
        tabs(&mut app, Input::Reopen);
        assert_eq!(
            order(&app),
            (vec![1, 2, 3], 1),
            "at its old position, selected"
        );
        assert_eq!(app.tab.stack, [Route::Plans, Route::Detail(plan_id)]);
        tabs(&mut app, Input::Reopen);
        assert_eq!(order(&app), (vec![1, 2, 3], 1), "nothing left to reopen");
    }

    #[test]
    fn select_by_position_with_nine_the_last_and_next_and_previous_wrap() {
        let mut app = app();
        for _ in 0..3 {
            tabs(&mut app, Input::New);
        }
        tabs(&mut app, Input::SelectAt { position: 1 });
        assert_eq!(order(&app).1, 0);
        tabs(&mut app, Input::SelectAt { position: 9 });
        assert_eq!(order(&app).1, 3, "9 is the last");
        tabs(&mut app, Input::SelectAt { position: 2 });
        assert_eq!(order(&app).1, 1);
        tabs(&mut app, Input::SelectAt { position: 5 });
        tabs(&mut app, Input::SelectAt { position: 0 });
        assert_eq!(order(&app).1, 1, "past the last tab, or 0: nothing");

        tabs(&mut app, Input::Previous);
        assert_eq!(order(&app).1, 0);
        tabs(&mut app, Input::Previous);
        assert_eq!(order(&app).1, 3, "wraps to the end");
        tabs(&mut app, Input::Next);
        assert_eq!(order(&app).1, 0, "wraps to the start");
        select(&mut app, 3);
        assert_eq!(order(&app).1, 2);
        select(&mut app, 42);
        assert_eq!(order(&app).1, 2, "an unknown id is ignored");
    }

    #[test]
    fn a_moved_tab_takes_its_new_place_and_the_active_one_stays_active() {
        let mut app = app();
        tabs(&mut app, Input::New);
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Usage);
        let id = "1".to_owned();
        tabs(
            &mut app,
            Input::Move {
                id: id.clone(),
                to: 9,
            },
        );
        assert_eq!(order(&app), (vec![2, 3, 1], 1), "past the end: last");
        assert_eq!(app.tab.stack, [Route::Usage]);
        tabs(
            &mut app,
            Input::Move {
                id: "3".to_owned(),
                to: 0,
            },
        );
        assert_eq!(order(&app), (vec![3, 2, 1], 0));
        assert_eq!(app.tab.stack, [Route::Usage]);
        tabs(&mut app, Input::Move { id, to: 1 });
        assert_eq!(order(&app), (vec![3, 1, 2], 0));
    }

    #[test]
    fn a_thread_draft_and_a_plan_dock_draft_survive_a_tab_switch() {
        let mut app = app();
        let (mine, other) = (ChatId::new_v7(), ChatId::new_v7());
        let plan_id = PlanId::new_v7();
        let draft = |app: &mut App, text: &str| {
            intent(
                app,
                Intent::SetChatDraft {
                    text: text.to_owned(),
                },
            );
        };
        let open_chat = |app: &mut App, id: ChatId| {
            let chat_id = Some(id.to_string());
            intent(app, Intent::OpenChat { chat_id });
        };

        open_chat(&mut app, mine);
        draft(&mut app, "half a thought");
        tabs(&mut app, Input::New);
        open_chat(&mut app, other);
        assert_eq!(app.composer.draft(), "");
        draft(&mut app, "another thread's words");
        tabs(&mut app, Input::New);
        open_plan(&mut app, plan_id);
        // The plan has no chat yet: the dock's draft is the plan's new chat's.
        app.update(Event::PlanChatLoaded {
            plan_id,
            outcome: Ok(None),
        });
        draft(&mut app, "for the plan");

        select(&mut app, 1);
        assert_eq!(app.selected_chat(), Some(mine), "the tab's own thread");
        assert_eq!(app.composer.draft(), "half a thought");
        select(&mut app, 3);
        assert_eq!(app.composer.draft(), "for the plan");
        select(&mut app, 2);
        assert_eq!(app.selected_chat(), Some(other));
        assert_eq!(app.composer.draft(), "another thread's words");
    }

    #[test]
    fn a_deleted_repository_is_forgotten_in_every_tab() {
        let mut app = app();
        let gone = RepositoryId::new_v7();
        open_section(&mut app, Tab::Repositories);
        let repository_id = gone.to_string();
        intent(&mut app, Intent::OpenRepository { repository_id });
        open_section(&mut app, Tab::Search);
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Repositories);
        let repository_id = gone.to_string();
        intent(&mut app, Intent::OpenRepository { repository_id });
        let target = TabTarget::Repository {
            repository_id: gone.to_string(),
        };
        open_here(&mut app, target);
        tabs(&mut app, Input::Close { id: None });
        select(&mut app, 1);

        app.update(Event::RepositoryWritten {
            repository_id: gone,
            outcome: Ok(None),
        });
        let shows_gone = |stack: &Vec<Route>| stack.contains(&Route::Repository(gone));
        let history = &app.tab.history;
        assert!(
            !history.back.iter().any(|entry| shows_gone(&entry.stack)),
            "gone from this tab's history"
        );
        select(&mut app, 2);
        assert_eq!(
            app.tab.stack,
            [Route::Repositories],
            "and the other tab's stack"
        );
        assert!(
            !app.tab
                .history
                .back
                .iter()
                .any(|entry| shows_gone(&entry.stack))
        );
        tabs(&mut app, Input::Reopen);
        assert_eq!(app.tab.stack, [Route::Repositories], "and a closed tab's");
    }

    /// One window of a group (plan 01a2785b).
    fn grouped() -> App {
        let config = AppConfig {
            window_group: true,
            ..AppConfig::default()
        };
        let mut app = App::new(config, None, 0);
        app.update(Event::Connection(ConnectionEvent::Connected));
        app
    }

    fn move_out(app: &mut App, id: Option<u64>, to: TabDestination) -> Vec<Effect> {
        let id = id.map(|id| id.to_string());
        app.update(Event::Window(WindowEvent::MoveTabOut { id, to }))
    }

    fn plan_route(plan_id: PlanId) -> SavedRoute {
        SavedRoute::Plan {
            plan_id: plan_id.to_string(),
        }
    }

    #[test]
    fn move_tab_to_new_window_takes_the_active_tab_with_its_back_and_forward() {
        let mut app = grouped();
        let (first, second) = (PlanId::new_v7(), PlanId::new_v7());
        open_here(&mut app, TabTarget::Section { tab: Tab::Plans });
        open_plan(&mut app, first);
        open_section(&mut app, Tab::Usage);
        open_plan(&mut app, second);
        intent(&mut app, Intent::HistoryBack);
        assert_eq!(order(&app), (vec![1, 2], 1));

        let to = TabDestination::NewWindow { at: Some((40, 60)) };
        let effects = move_out(&mut app, None, to);
        let Some(Effect::MoveTab { tab, to: went }) = effects.first() else {
            panic!("the tab moves: {effects:?}");
        };
        assert_eq!(*went, to);
        assert_eq!(tab.stack, [SavedRoute::Usage]);
        let history = tab.history.clone().unwrap_or_default();
        let backs: Vec<_> = history.back.iter().map(|s| s.stack.clone()).collect();
        assert_eq!(
            backs,
            [
                vec![SavedRoute::Plans],
                vec![SavedRoute::Plans, plan_route(first)],
            ]
        );
        let forwards: Vec<_> = history.forward.iter().map(|s| s.stack.clone()).collect();
        assert_eq!(forwards, [vec![SavedRoute::Usage, plan_route(second)]]);
        assert!(!effects.contains(&Effect::CloseWindow), "a tab is left");
        assert_eq!(order(&app), (vec![1], 0), "the tab left this window");
        assert_eq!(app.tab.stack, [Route::Plans]);

        // Taken in by another window: its back and forward come with it.
        let mut other = grouped();
        let effects = other.update(Event::Window(WindowEvent::TakeTab {
            tab: tab.clone(),
            to: 9,
        }));
        assert!(!effects.is_empty(), "the moved tab is shown");
        assert_eq!(order(&other), (vec![1, 2], 1), "at the end, selected");
        assert_eq!(other.tab.stack, [Route::Usage]);
        let view = other.view();
        assert!(view.can_go_history_back && view.can_go_forward);
        intent(&mut other, Intent::HistoryForward);
        assert_eq!(other.tab.stack, [Route::Usage, Route::Detail(second)]);
        intent(&mut other, Intent::HistoryBack);
        intent(&mut other, Intent::HistoryBack);
        assert_eq!(other.tab.stack, [Route::Plans, Route::Detail(first)]);
    }

    #[test]
    fn a_tab_dropped_on_another_window_goes_where_it_was_dropped() {
        let mut app = grouped();
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Usage);
        tabs(&mut app, Input::New);
        open_section(&mut app, Tab::Loops);
        select(&mut app, 1);
        let to = TabDestination::Window { window: 7, to: 0 };
        let effects = move_out(&mut app, Some(2), to);
        let Some(Effect::MoveTab { tab, to: went }) = effects.first() else {
            panic!("the tab moves: {effects:?}");
        };
        assert_eq!((tab.stack.clone(), *went), (vec![SavedRoute::Usage], to));
        assert_eq!(order(&app), (vec![1, 3], 0), "the active tab stays");
        assert_eq!(effects.len(), 1, "nothing to show anew here");

        let mut other = grouped();
        other.update(Event::Window(WindowEvent::TakeTab {
            tab: tab.clone(),
            to: 0,
        }));
        assert_eq!(order(&other), (vec![2, 1], 0), "first, selected");
        assert_eq!(other.tab.stack, [Route::Usage]);
    }

    #[test]
    fn moving_a_windows_last_tab_away_closes_the_window() {
        let mut app = grouped();
        let plan_id = PlanId::new_v7();
        open_plan(&mut app, plan_id);
        let effects = move_out(&mut app, None, TabDestination::NewWindow { at: None });
        let Some(Effect::MoveTab { tab, .. }) = effects.first() else {
            panic!("the tab moves: {effects:?}");
        };
        assert_eq!(tab.stack, [SavedRoute::Plans, plan_route(plan_id)]);
        assert!(effects.contains(&Effect::CloseWindow));
        assert_eq!(
            app.tab.stack,
            [Route::Plans],
            "nothing of it is left behind"
        );
        assert!(!app.view().can_go_history_back);
    }

    #[test]
    fn alone_a_tab_has_no_window_to_move_to() {
        let mut app = app();
        tabs(&mut app, Input::New);
        let effects = move_out(&mut app, None, TabDestination::NewWindow { at: None });
        assert!(effects.is_empty());
        assert_eq!(order(&app), (vec![1, 2], 1));
        let effects = move_out(&mut app, Some(9), TabDestination::NewWindow { at: None });
        assert!(effects.is_empty(), "no such tab");
    }

    fn more(app: &mut App, id: u64) {
        tabs(app, Input::SelectMore { id: id.to_string() });
    }

    fn range(app: &mut App, id: u64) {
        tabs(app, Input::SelectRange { id: id.to_string() });
    }

    fn selected(app: &App) -> Vec<u64> {
        let view = app.view().open_tabs;
        view.tabs
            .iter()
            .filter(|t| t.selected)
            .filter_map(|t| t.id.parse().ok())
            .collect()
    }

    fn maximized(app: &App) -> Option<bool> {
        app.view().open_tabs.split.map(|s| s.maximized)
    }

    #[test]
    fn command_click_adds_and_removes_tabs_and_shift_click_takes_a_range() {
        let mut app = four_tabs();
        more(&mut app, 3);
        assert_eq!(selected(&app), [1, 3], "the active tab joins");
        assert_eq!(app.tab.id, 1, "the active tab stays");
        more(&mut app, 3);
        assert!(selected(&app).is_empty(), "one tab is no selection");
        more(&mut app, 2);
        range(&mut app, 4);
        assert_eq!(selected(&app), [2, 3, 4], "from the tab last ⌘-clicked");
        select(&mut app, 3);
        assert!(selected(&app).is_empty(), "a plain click ends it");
        range(&mut app, 1);
        assert_eq!(selected(&app), [1, 2, 3], "from the active tab");
        assert_eq!(app.tab.id, 3);
    }

    #[test]
    fn close_selected_closes_exactly_those_and_reopen_brings_each_back() {
        let mut app = four_tabs();
        more(&mut app, 2);
        more(&mut app, 4);
        assert_eq!(selected(&app), [1, 2, 4]);
        tabs(&mut app, Input::CloseSelected);
        assert_eq!(order(&app).0, vec![3]);
        assert!(selected(&app).is_empty());
        tabs(&mut app, Input::Reopen);
        assert_eq!(order(&app).0, vec![3, 4]);
        tabs(&mut app, Input::Reopen);
        tabs(&mut app, Input::Reopen);
        assert_eq!(order(&app).0, vec![1, 2, 3, 4], "each back where it was");
    }

    #[test]
    fn the_close_key_closes_the_selection_but_never_the_last_tab() {
        let mut app = four_tabs();
        select(&mut app, 2);
        more(&mut app, 3);
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(
            order(&app).0,
            vec![1, 4],
            "the selection, not just the active tab"
        );

        let active = app.tab.id;
        range(&mut app, if active == 4 { 1 } else { 4 });
        assert_eq!(selected(&app), [1, 4], "every tab");
        tabs(&mut app, Input::Close { id: None });
        assert_eq!(order(&app).0, vec![active], "the active one stays");
        tabs(&mut app, Input::CloseSelected);
        assert_eq!(app.window_tabs.len(), 1);
    }

    #[test]
    fn close_other_tabs_keeps_that_one_and_the_pinned_ones() {
        let mut app = four_tabs();
        pin(&mut app, 4);
        tabs(&mut app, Input::CloseOthers { id: "2".to_owned() });
        assert_eq!(order(&app), (vec![4, 2], 1), "that tab is selected");
    }

    #[test]
    fn the_maximize_key_shows_the_beside_pane_alone_and_back() {
        let mut app = four_tabs();
        show_beside(&mut app, 3);
        focus(&mut app, 1);
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(split(&app), pair(1, 3, 3), "the beside pane, focused");
        assert_eq!(maximized(&app), Some(true));
        assert!(
            app.view_split().beside.is_none(),
            "the other pane is hidden"
        );
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(split(&app), pair(1, 3, 3));
        assert_eq!(maximized(&app), Some(false), "the split is back");

        tabs(&mut app, Input::ToggleMaximize);
        tabs(&mut app, Input::FocusOtherPane);
        assert_eq!(
            maximized(&app),
            Some(false),
            "focusing the hidden pane shows both"
        );
        tabs(&mut app, Input::ToggleMaximize);
        tabs(&mut app, Input::EndSplit);
        assert_eq!(split(&app), None);
    }

    #[test]
    fn the_maximize_key_with_no_split_brings_back_the_last_beside_tab() {
        let mut app = four_tabs();
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(split(&app), None, "none shown beside yet");

        show_beside(&mut app, 3);
        tabs(&mut app, Input::EndSplit);
        select(&mut app, 2);
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(split(&app), pair(2, 3, 3), "beside the current tab");
        assert_eq!(maximized(&app), Some(true));
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(maximized(&app), Some(false));

        tabs(&mut app, Input::Promote { id: "3".to_owned() });
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(split(&app), pair(2, 3, 3), "its partner comes back for it");
        assert_eq!(maximized(&app), Some(true));

        tabs(&mut app, Input::Close { id: None });
        assert_eq!(split(&app), None);
        tabs(&mut app, Input::ToggleMaximize);
        assert_eq!(split(&app), None, "it was closed: nothing");
    }
}
