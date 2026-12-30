//! The page area of a window: one page, or a split (plan 01a2785b), the window's two chosen tabs side
//! by side below the one strip, each with its own header. The focused pane is the live one (the app's
//! active tab); the other is its tab as it stands, under a shield that focuses it on a click. A thread
//! beside the focused one cannot be drawn (the app has one conversation), so it shows a card to click
//! instead.
//!
//! With panel animations on (`panels.rs`), the pane that comes beside the page slides in, and the one
//! that is closed stays as it last was while it slides out. The page that is left then keeps its place
//! in the split's row (`solo`), so the end of the slide does not make it again and lose its focus.

use std::cell::RefCell;
use std::rc::Rc;

use dioxus::prelude::*;
use ot_app_core::{AppView, Intent, ScreenView, SplitView};

use crate::common::{Wide, send};
use crate::panels::{Phase, use_panel_ms, use_settle};
use crate::shell::Pane;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    First,
    Second,
}

impl Slot {
    fn other(self) -> Self {
        match self {
            Self::First => Self::Second,
            Self::Second => Self::First,
        }
    }

    fn of(split: &SplitView, tab: &str) -> Option<Self> {
        if tab == split.first {
            Some(Self::First)
        } else if tab == split.second {
            Some(Self::Second)
        } else {
            None
        }
    }

    fn tab(self, split: &SplitView) -> &String {
        match self {
            Self::First => &split.first,
            Self::Second => &split.second,
        }
    }
}

/// What the page area keeps between two views. `V` is the whole view, frozen while a pane leaves.
struct Memory<V> {
    /// The split last drawn, with its view while panels can slide and both panes showed.
    drawn: Option<(SplitView, Option<V>)>,
    active: Option<String>,
    /// The pane left over when the split was closed with a slide: the page stays there.
    solo: Option<Slot>,
    moving: Option<(Slot, Phase)>,
    /// The closed split, while one of its panes slides out.
    leaving: Option<(SplitView, V)>,
    turn: u64,
}

impl<V> Default for Memory<V> {
    fn default() -> Self {
        Self {
            drawn: None,
            active: None,
            solo: None,
            moving: None,
            leaving: None,
            turn: 0,
        }
    }
}

impl<V: Clone> Memory<V> {
    /// Take in a view: its split, its active tab. A pane slides only when the page beside it stays,
    /// so a switch to or from a tab outside the split is no slide. `can_leave` may refuse one.
    fn update(
        &mut self,
        split: Option<&SplitView>,
        active: Option<&str>,
        view: &V,
        ms: u32,
        can_leave: impl Fn(Slot, &SplitView, &V) -> bool,
    ) {
        match (self.drawn.take(), split) {
            (None, Some(split)) => {
                let stays = self
                    .active
                    .as_deref()
                    .and_then(|active| Slot::of(split, active))
                    .filter(|_| ms > 0 && !split.maximized);
                self.rest();
                if let Some(stays) = stays {
                    self.slide(stays.other(), Phase::Entering);
                }
            }
            (Some((was, frozen)), None) => {
                self.rest();
                let stays = active.and_then(|active| Slot::of(&was, active));
                if let (true, Some(stays), Some(frozen)) = (ms > 0, stays, frozen)
                    && can_leave(stays.other(), &was, &frozen)
                {
                    self.solo = Some(stays);
                    self.leaving = Some((was, frozen));
                    self.slide(stays.other(), Phase::Leaving);
                }
            }
            (Some((was, _)), Some(split))
                if split.maximized
                    || (&was.first, &was.second) != (&split.first, &split.second) =>
            {
                self.rest();
            }
            _ => {}
        }
        self.active = active.map(str::to_owned);
        self.drawn = split.map(|split| {
            let frozen = (ms > 0 && !split.maximized).then(|| view.clone());
            (split.clone(), frozen)
        });
    }

    fn slide(&mut self, slot: Slot, phase: Phase) {
        self.turn += 1;
        self.moving = Some((slot, phase));
    }

    fn rest(&mut self) {
        self.moving = None;
        self.leaving = None;
        self.solo = None;
    }

    fn settle(&mut self, turn: u64) -> bool {
        let last = turn == self.turn && self.moving.is_some();
        if last {
            self.moving = None;
            self.leaving = None;
        }
        last
    }

    fn phase(&self, slot: Slot) -> Phase {
        match self.moving {
            Some((moving, phase)) if moving == slot => phase,
            _ => Phase::Open,
        }
    }
}

/// Whether a closed pane can stay to slide out. The page's scripts take the first thread they find, so
/// a live thread cannot stay in front of the page that is left.
fn can_leave(slot: Slot, split: &SplitView, view: &AppView) -> bool {
    slot == Slot::Second
        || *slot.tab(split) != split.focused
        || !matches!(view.screen, ScreenView::Chat { .. })
}

/// The split's other pane as a whole app view: the window's, with that pane's page and header.
fn beside_view(view: &AppView, beside: ot_app_core::BesidePaneView) -> AppView {
    let mut other = view.clone();
    other.screen = beside.screen;
    other.title = beside.title;
    other.can_go_back = beside.can_go_back;
    other.can_go_history_back = beside.can_go_history_back;
    other.can_go_forward = beside.can_go_forward;
    other.problem = beside.problem;
    other.toolbar = beside.toolbar;
    // A refresh reads the focused pane's page again, never this one.
    other.refreshing = false;
    other.beside = None;
    other
}

/// The window's page, or its two when a wide window is split.
#[component]
pub(crate) fn PageArea(view: AppView) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    let ms = use_panel_ms();
    let memory = use_hook(|| Rc::new(RefCell::new(Memory::<AppView>::default())));
    let split = view.open_tabs.split.clone().filter(|_| wide);
    let active = view.open_tabs.tabs.iter().find(|tab| tab.active);
    let (turn, moving) = {
        let mut memory = memory.borrow_mut();
        if wide {
            let active = active.map(|tab| tab.id.as_str());
            memory.update(split.as_ref(), active, &view, ms, can_leave);
        } else {
            *memory = Memory {
                turn: memory.turn,
                ..Memory::default()
            };
        }
        (memory.turn, memory.moving.is_some())
    };
    {
        let memory = memory.clone();
        use_settle(turn, moving, ms, move |turn| {
            memory.borrow_mut().settle(turn)
        });
    }
    let memory = memory.borrow();
    if let Some(split) = split {
        if split.maximized {
            // ⌥⌘E: the beside pane alone, the split kept (plan 01a29ab9).
            return rsx! {
                div { class: "split maximized",
                    div { class: "pane focused", "data-pane": "{split.focused}",
                        Pane {
                            view: view.clone(),
                            open_tabs: view.open_tabs.clone(),
                            pane_actions: Some(split.focused.clone()),
                            pane_maximized: true,
                        }
                    }
                }
            };
        }
        let panes = [
            split_pane(&view, &split, Slot::First, memory.phase(Slot::First)),
            divider(),
            split_pane(&view, &split, Slot::Second, memory.phase(Slot::Second)),
        ];
        return row("split", panes.into());
    }
    let Some(solo) = memory.solo else {
        return rsx! {
            Pane { view: view.clone(), open_tabs: view.open_tabs.clone() }
        };
    };
    let id = active.map(|tab| tab.id.clone()).unwrap_or_default();
    let page = pane(solo, &id, true, Phase::Open, live_page(&view, None));
    let mut panes = vec![page];
    if let Some((split, frozen)) = &memory.leaving {
        let gone = solo.other();
        panes.push(divider());
        panes.push(split_pane(frozen, split, gone, memory.phase(gone)));
        if solo == Slot::Second {
            panes.reverse();
        }
    }
    row("split solo", panes)
}

/// The row of panes. It and [`live_page`] are written once, as Dioxus keeps an element only for the
/// same piece of `rsx!`: a pane goes on from the split to the page that is left.
fn row(class: &str, panes: Vec<Element>) -> Element {
    rsx! {
        div { class: "{class}", {panes.into_iter()} }
    }
}

/// The page of the app's active tab.
fn live_page(view: &AppView, pane_actions: Option<String>) -> Element {
    rsx! {
        Pane { view: view.clone(), open_tabs: view.open_tabs.clone(), pane_actions }
    }
}

fn divider() -> Element {
    let key = "divider";
    rsx! {
        div { key: "{key}", class: "split-divider", role: "separator", aria_orientation: "vertical" }
    }
}

/// A pane's box. Its place in the row is its key, so a pane that is closed or opened again is the same
/// element throughout.
fn pane(slot: Slot, id: &str, focused: bool, phase: Phase, content: Element) -> Element {
    let (key, side) = match slot {
        Slot::First => ("first", "left"),
        Slot::Second => ("second", "right"),
    };
    rsx! {
        div {
            key: "{key}",
            class: if focused && phase != Phase::Leaving { "pane focused" } else { "pane" },
            "data-pane": "{id}",
            "data-panel": side,
            "data-panel-state": phase.name(),
            "inert": phase.inert(),
            {content}
        }
    }
}

fn split_pane(view: &AppView, split: &SplitView, slot: Slot, phase: Phase) -> Element {
    let id = slot.tab(split).clone();
    // The right pane is the one shown beside: a subagent or side chat opens there.
    let actions = (id == split.second).then(|| id.clone());
    let focused = id == split.focused;
    let content = if focused {
        live_page(view, actions)
    } else {
        let title = view
            .open_tabs
            .tabs
            .iter()
            .find(|tab| tab.id == id)
            .map(|tab| tab.title.clone())
            .unwrap_or_default();
        let focus_id = id.clone();
        rsx! {
            if let Some(beside) = view.beside.clone() {
                Pane {
                    view: beside_view(view, *beside),
                    open_tabs: view.open_tabs.clone(),
                    pane_actions: actions,
                }
            } else {
                div { class: "pane-card",
                    div { class: "pane-card-head",
                        h1 { class: "title", "{title}" }
                        if let Some(id) = actions {
                            crate::window_tabs::PaneActions { id }
                        }
                    }
                    p { class: "muted", "Click to show this thread." }
                }
            }
            button {
                class: "pane-shield",
                aria_label: "Focus {title}",
                onclick: move |_| {
                    send(Intent::WindowTab {
                        input: ot_app_core::WindowTabInput::FocusPane { id: focus_id.clone() },
                    });
                },
            }
        }
    };
    pane(slot, &id, focused, phase, content)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(focused: &str) -> SplitView {
        SplitView {
            first: "a".to_owned(),
            second: "b".to_owned(),
            focused: focused.to_owned(),
            maximized: false,
        }
    }

    fn update(memory: &mut Memory<u8>, split: Option<&SplitView>, active: &str, ms: u32) {
        memory.update(split, Some(active), &7, ms, |_, _, _| true);
    }

    #[test]
    fn a_pane_opened_beside_the_page_slides_in_and_out_again() {
        let mut memory = Memory::default();
        update(&mut memory, None, "a", 200);
        update(&mut memory, Some(&split("b")), "b", 200);
        // Opened in front of `a`, which was the page: `b` is the new one, whichever has the focus.
        assert_eq!(memory.phase(Slot::Second), Phase::Entering);
        assert_eq!(memory.phase(Slot::First), Phase::Open);
        assert!(memory.settle(memory.turn));
        update(&mut memory, None, "a", 200);
        assert_eq!(memory.phase(Slot::Second), Phase::Leaving);
        assert_eq!(memory.leaving, Some((split("b"), 7)));
        assert_eq!(memory.solo, Some(Slot::First));
        assert!(memory.settle(memory.turn));
        // The page that is left stays where it is.
        assert!(memory.leaving.is_none() && memory.solo == Some(Slot::First));
    }

    #[test]
    fn a_pane_opened_again_while_it_leaves_turns_round() {
        let mut memory = Memory::default();
        update(&mut memory, Some(&split("a")), "a", 200);
        update(&mut memory, None, "a", 200);
        let first = memory.turn;
        update(&mut memory, Some(&split("b")), "b", 200);
        assert_eq!(memory.phase(Slot::Second), Phase::Entering);
        assert!(memory.leaving.is_none());
        assert!(!memory.settle(first));
    }

    #[test]
    fn a_split_closed_from_its_left_pane_leaves_the_right_one() {
        let mut memory = Memory::default();
        update(&mut memory, Some(&split("a")), "a", 200);
        update(&mut memory, None, "b", 200);
        assert_eq!(memory.phase(Slot::First), Phase::Leaving);
        assert_eq!(memory.solo, Some(Slot::Second));
    }

    #[test]
    fn a_switch_of_tabs_a_maximized_pane_and_zero_do_not_slide() {
        let mut memory = Memory::default();
        update(&mut memory, None, "c", 200);
        update(&mut memory, Some(&split("a")), "a", 200);
        assert!(memory.moving.is_none());
        update(&mut memory, None, "c", 200);
        assert!(memory.moving.is_none() && memory.solo.is_none());

        update(&mut memory, None, "a", 200);
        let mut maximized = split("b");
        maximized.maximized = true;
        update(&mut memory, Some(&maximized), "b", 200);
        update(&mut memory, Some(&split("b")), "b", 200);
        assert!(memory.moving.is_none());

        let mut memory = Memory::default();
        update(&mut memory, None, "a", 0);
        update(&mut memory, Some(&split("a")), "a", 0);
        assert!(memory.moving.is_none());
        update(&mut memory, None, "a", 0);
        assert!(memory.moving.is_none() && memory.solo.is_none() && memory.leaving.is_none());
    }
}
