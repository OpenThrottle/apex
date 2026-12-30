//! The Pull requests page's filter row: one line at every width and text size. A filter at its
//! default shows only its name and a set one its value too; those that do not fit move, last
//! first, into a More filters menu, and State and Sort always stay.
//!
//! The row is measured rather than folded by container queries. The text size is a variable
//! (`--ot-text-scale`), which a container query cannot read. `em` breakpoints could follow it, but
//! not what the row holds: how wide it is depends on which filters are set and to what, and More
//! has to know which filters it holds to count the active ones. So a hidden copy of every button
//! ([`Probe`]) is watched at its natural width, which the fold itself never changes.

use dioxus::prelude::*;
use ot_app_core::{Intent, PullRequestMenuView, PullRequestsInput};
use serde::Deserialize;

use crate::common::{Icon, send};
use crate::page::ICON_CHEVRON;

fn input(input: PullRequestsInput) {
    send(Intent::PullRequests { input });
}

const MORE: &str = "More filters";
const CLEAR: &str = "Clear filters";

/// Sends the row's widths whenever it or one of the probe's buttons changes size: the window, the
/// text size, a font or a chosen value.
const MEASURE: &str = r"
let row = null;
while (!(row = document.querySelector('.prs-filters'))) {
  await new Promise((resolve) => requestAnimationFrame(resolve));
}
const probes = [...row.querySelectorAll('.prs-probe > *')];
const measure = () => {
  const style = getComputedStyle(row);
  const inner = row.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
  if (!row.isConnected || inner <= 0) return;
  const held = row.contains(document.activeElement);
  dioxus.send({
    inner,
    gap: parseFloat(style.columnGap) || 0,
    buttons: probes.map((el) => el.getBoundingClientRect().width),
  });
  // A button that had the keyboard may have just moved into More, or out of it.
  if (held) setTimeout(() => {
    if (document.activeElement !== document.body) return;
    row.querySelector('[data-menu=more] > button, [data-menu=state] > button')?.focus();
  }, 100);
};
const observer = new ResizeObserver(measure);
observer.observe(row);
probes.forEach((el) => observer.observe(el));
await new Promise(() => {});
";

/// Places the menu that just opened and gives its chosen (or first) item the keyboard; `at` is
/// the selector of another item to start on.
fn open_menu(at: Option<&str>) {
    let at = at.unwrap_or("[aria-checked=true]");
    document::eval(&format!(
        "{} requestAnimationFrame(() => {{
           const pop = document.querySelector('.prs-pop');
           if (!pop) return;
           pop.__otPreferred = 'bottom';
           window.__otPlaceAll();
           (pop.querySelector('{at}') || pop.querySelector('[role^=menuitem]'))?.focus();
         }});",
        crate::popover_place::core_js()
    ));
}

/// Moves the keyboard `delta` items along the open menu, wrapping; `None` goes to an end.
fn step(delta: Option<i32>, last: bool) {
    let next = match delta {
        Some(delta) => format!("(at + ({delta}) + items.length) % items.length"),
        None if last => "items.length - 1".to_owned(),
        None => "0".to_owned(),
    };
    document::eval(&format!(
        "const items = [...document.querySelectorAll('.prs-pop [role^=menuitem]')];
         const at = Math.max(0, items.indexOf(document.activeElement));
         items[{next}]?.focus();"
    ));
}

/// Gives the keyboard back to the button that opened the menu.
fn focus_button(menu: &str) {
    document::eval(&format!(
        "requestAnimationFrame(() => document.querySelector('.prs-filters [data-menu={menu}] > button')?.focus());"
    ));
}

/// The row as last measured. `buttons` are the probe's widths, in its order: State, the filters
/// that can move, Sort, More filters, Clear filters.
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct RowWidths {
    inner: f64,
    gap: f64,
    buttons: Vec<f64>,
}

/// Kept while the page is away, so it comes back with the row already folded.
static WIDTHS: GlobalSignal<Option<RowWidths>> = Signal::global(|| None);

/// What the row has room for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fit {
    /// How many of the filters stay in the row; the rest are in More.
    shown: usize,
    /// Clear filters is in the row, not in More.
    clear: bool,
}

/// The most filters that fit on the line, the last ones leaving first. Clear filters follows only
/// when it does not fit with every filter gone.
fn fit(widths: &RowWidths, can_clear: bool) -> Fit {
    let gap = widths.gap;
    let [state, filters @ .., sort, more, clear] = widths.buttons.as_slice() else {
        return Fit {
            shown: 0,
            clear: true,
        };
    };
    let fixed = state + gap + sort + if can_clear { gap + clear } else { 0.0 };
    let count = filters.len();
    let fits = |shown: usize| {
        let filters: f64 = filters.iter().take(shown).map(|w| w + gap).sum();
        let more = if shown < count { more + gap } else { 0.0 };
        fixed + filters + more <= widths.inner
    };
    match (0..=filters.len()).rev().find(|shown| fits(*shown)) {
        Some(shown) => Fit { shown, clear: true },
        None => Fit {
            shown: 0,
            clear: !can_clear,
        },
    }
}

/// The filters, Sort and Clear filters, on one line.
#[component]
pub(crate) fn FilterRow(menus: Vec<PullRequestMenuView>, can_clear: bool) -> Element {
    use_future(|| async {
        let mut listener = document::eval(MEASURE);
        while let Ok(widths) = listener.recv::<RowWidths>().await {
            if WIDTHS.peek().as_ref() != Some(&widths) {
                *WIDTHS.write() = Some(widths);
            }
        }
    });
    let find = |id: &str| menus.iter().find(|m| m.id == id).cloned();
    let (state, sort) = (find("state"), find("sort"));
    let filters: Vec<PullRequestMenuView> = menus
        .iter()
        .filter(|m| m.id != "state" && m.id != "sort")
        .cloned()
        .collect();
    let Fit { shown, clear } = WIDTHS.read().as_ref().map_or(
        Fit {
            shown: 0,
            clear: true,
        },
        |widths| fit(widths, can_clear),
    );
    let folded: Vec<PullRequestMenuView> = filters.iter().skip(shown).cloned().collect();
    rsx! {
        div { class: "prs-filters", role: "group", aria_label: "Filters",
            Probe { state: state.clone(), filters: filters.clone(), sort: sort.clone() }
            if let Some(menu) = state {
                FilterMenu { menu }
            }
            for menu in filters.iter().take(shown) {
                FilterMenu { key: "{menu.id}", menu: menu.clone() }
            }
            if !folded.is_empty() {
                MoreMenu { menus: folded, clear: can_clear && !clear }
            }
            if let Some(menu) = sort {
                FilterMenu { menu }
            }
            if can_clear && clear {
                button {
                    r#type: "button",
                    class: "issues-filter-btn clear",
                    onclick: |_| input(PullRequestsInput::ClearFilters),
                    "{CLEAR}"
                }
            }
        }
    }
}

/// Every button the row can hold, at its natural width and never seen: what [`MEASURE`] reads.
#[component]
fn Probe(
    state: Option<PullRequestMenuView>,
    filters: Vec<PullRequestMenuView>,
    sort: Option<PullRequestMenuView>,
) -> Element {
    rsx! {
        div { class: "prs-probe", aria_hidden: "true",
            for menu in state.iter().chain(&filters).chain(&sort) {
                span { key: "{menu.id}", class: "btn toolbar-btn prs-filter-btn", "data-slot": "button",
                    FilterLabel { menu: menu.clone() }
                }
            }
            span { class: "btn toolbar-btn prs-filter-btn", "data-slot": "button",
                "{MORE}"
                span { class: "prs-filter-count", "{filters.len()}" }
            }
            span { class: "issues-filter-btn clear", "{CLEAR}" }
        }
    }
}

/// A filter's name and, once it is set, its value.
#[component]
fn FilterLabel(menu: PullRequestMenuView) -> Element {
    rsx! {
        if menu.active {
            span { class: "prs-filter-name", "{menu.label}:" }
            span { class: "prs-filter-value", "{menu.short_value()}" }
        } else {
            span { class: "prs-filter-name", "{menu.label}" }
        }
    }
}

/// A filter or Sort: a button with its name and value, and its choices.
#[component]
fn FilterMenu(menu: PullRequestMenuView) -> Element {
    let mut open = use_signal(|| false);
    let full = menu.full_label();
    let id = menu.id.clone();
    let close = use_callback(move |()| {
        open.set(false);
        focus_button(&id);
    });
    rsx! {
        div { class: "prs-filter", "data-menu": "{menu.id}",
            button {
                r#type: "button",
                class: if menu.active { "btn toolbar-btn prs-filter-btn active" } else { "btn toolbar-btn prs-filter-btn" },
                "data-slot": "button",
                aria_haspopup: "menu",
                aria_expanded: "{open}",
                aria_label: "{full}",
                "data-tip": "{full}",
                onclick: move |_| open.toggle(),
                FilterLabel { menu: menu.clone() }
            }
            if open() {
                MenuPanel { label: menu.label.clone(), page: menu.id.clone(), on_close: close, on_back: close,
                    Choices { menu: menu.clone(), on_done: close }
                }
            }
        }
    }
}

/// The filters the row has no room for: a list of them, then the chosen one's options in the same
/// panel, so nothing opens beside it where a narrow window has no room.
#[component]
fn MoreMenu(
    menus: Vec<PullRequestMenuView>,
    /// Clear filters is here too.
    clear: bool,
) -> Element {
    let mut open = use_signal(|| false);
    // The filter whose options are on show, and the one just left.
    let mut picked = use_signal(|| None::<String>);
    let mut left = use_signal(|| None::<String>);
    let close = use_callback(move |()| {
        open.set(false);
        focus_button("more");
    });
    let back = use_callback(move |()| left.set(picked.take()));
    // Both pages below are one panel to Dioxus, which points a handler it was given at the next one
    // in place: `close` and `back` go in closures, or `close` itself would become `back`.
    let active = menus.iter().filter(|m| m.active).count();
    let name = match active {
        0 => MORE.to_owned(),
        n => format!("{MORE}, {n} active"),
    };
    let shown = picked().and_then(|id| menus.iter().find(|m| m.id == id).cloned());
    rsx! {
        div { class: "prs-filter", "data-menu": "more",
            button {
                r#type: "button",
                class: if active > 0 { "btn toolbar-btn prs-filter-btn active" } else { "btn toolbar-btn prs-filter-btn" },
                "data-slot": "button",
                aria_haspopup: "menu",
                aria_expanded: "{open}",
                aria_label: "{name}",
                onclick: move |_| {
                    picked.set(None);
                    left.set(None);
                    open.toggle();
                },
                "{MORE}"
                if active > 0 {
                    span { class: "prs-filter-count", "{active}" }
                }
            }
            if open() {
                if let Some(menu) = shown {
                    MenuPanel { label: menu.label.clone(), page: menu.id.clone(), on_close: move |()| close.call(()), on_back: move |()| back.call(()),
                        button {
                            r#type: "button",
                            role: "menuitem",
                            class: "prs-pop-back",
                            aria_label: "Back to {MORE}",
                            onclick: move |_| back.call(()),
                            Icon { d: ICON_CHEVRON }
                            span { class: "menu-label", "{menu.label}" }
                        }
                        Choices { menu: menu.clone(), on_done: move |()| close.call(()) }
                    }
                } else {
                    MenuPanel {
                        label: MORE,
                        page: "more",
                        focus: left().map(|id| format!("[data-filter={id}]")),
                        on_close: move |()| close.call(()),
                        on_back: move |()| close.call(()),
                        for menu in menus.iter() {
                            button {
                                key: "{menu.id}",
                                r#type: "button",
                                role: "menuitem",
                                aria_haspopup: "menu",
                                aria_label: "{menu.full_label()}",
                                title: "{menu.full_label()}",
                                "data-filter": "{menu.id}",
                                onclick: {
                                    let id = menu.id.clone();
                                    move |_| picked.set(Some(id.clone()))
                                },
                                span { class: "menu-label", "{menu.label}" }
                                span { class: if menu.active { "prs-pop-value active" } else { "prs-pop-value" },
                                    "{menu.short_value()}"
                                }
                                Icon { d: ICON_CHEVRON }
                            }
                        }
                        if clear {
                            hr {}
                            button {
                                r#type: "button",
                                role: "menuitem",
                                onclick: move |_| {
                                    input(PullRequestsInput::ClearFilters);
                                    close.call(());
                                },
                                "{CLEAR}"
                            }
                        }
                    }
                }
            }
        }
    }
}

/// An open menu under its button, kept inside the window: the arrows, Home and End move along it,
/// Escape and Left go back, Tab and a click outside close it.
#[component]
fn MenuPanel(
    label: String,
    /// Which list this is. The panel is redrawn in place when More goes from its filters to one of
    /// them, so a change places it and moves the keyboard as opening it does.
    page: String,
    /// The item to start on, when it is not the chosen one.
    focus: Option<String>,
    on_close: EventHandler<()>,
    on_back: EventHandler<()>,
    children: Element,
) -> Element {
    use_effect(use_reactive!(|(page, focus)| {
        let _ = page;
        open_menu(focus.as_deref());
    }));
    rsx! {
        div { class: "menu-backdrop", onclick: move |_| on_close.call(()) }
        div {
            class: "menu prs-pop",
            role: "menu",
            aria_label: "{label}",
            "data-place": "anchor",
            onkeydown: move |event| {
                match event.key() {
                    Key::ArrowDown => step(Some(1), false),
                    Key::ArrowUp => step(Some(-1), false),
                    Key::Home => step(None, false),
                    Key::End => step(None, true),
                    Key::Escape | Key::ArrowLeft => on_back.call(()),
                    Key::Tab => on_close.call(()),
                    _ => return,
                }
                event.prevent_default();
                event.stop_propagation();
            },
            {children}
        }
    }
}

/// A menu's options; picking one sends it and closes the menu.
#[component]
fn Choices(menu: PullRequestMenuView, on_done: EventHandler<()>) -> Element {
    rsx! {
        for (at , option) in menu.options.iter().enumerate() {
            button {
                key: "{at}",
                r#type: "button",
                role: "menuitemradio",
                aria_checked: "{option.selected}",
                title: "{option.label}",
                onclick: {
                    let pick = option.input.clone();
                    move |_| {
                        input(pick.clone());
                        on_done.call(());
                    }
                },
                span { class: "menu-label", "{option.label}" }
                if option.selected {
                    span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// State 50, four filters of 100, Sort 50, More 80, Clear 60, 10 between them.
    fn row(inner: f64) -> RowWidths {
        RowWidths {
            inner,
            gap: 10.0,
            buttons: vec![50.0, 100.0, 100.0, 100.0, 100.0, 50.0, 80.0, 60.0],
        }
    }

    #[test]
    fn filters_leave_the_row_from_the_last_and_clear_goes_after_them() {
        let shown = |inner, can_clear| {
            let Fit { shown, clear } = fit(&row(inner), can_clear);
            (shown, clear)
        };
        // Everything takes 550, and 620 with Clear.
        assert_eq!(shown(550.0, false), (4, true));
        assert_eq!(shown(620.0, true), (4, true));
        // One leaves, and More's 90 takes two filters' room at once near the edge.
        assert_eq!(shown(549.0, false), (3, true));
        assert_eq!(shown(529.0, false), (2, true));
        assert_eq!(shown(619.0, true), (3, true));
        // State, More, Sort and Clear take 270.
        assert_eq!(shown(270.0, true), (0, true));
        assert_eq!(shown(269.0, true), (0, false));
        assert_eq!(shown(100.0, false), (0, true));
    }
}
