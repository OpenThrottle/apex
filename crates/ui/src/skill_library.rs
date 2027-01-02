//! Skills (plan 01a256a6): the list of every skill on this Mac with how often the agents called it
//! and how those calls ended, and a skill's page. The list is the Repositories list's chrome with
//! an inspector beside it (a sheet on a narrow window); the page's title bar (breadcrumb, previous
//! and next, Reveal in Finder, Open in editor) is the shell's, from the view's `toolbar`.
//! Every word and number comes from app-core's [`SkillLibraryView`] and [`SkillPageView`].

use std::rc::Rc;

use dioxus::prelude::*;
use ot_app_core::charts::{ProportionBar, percent};
use ot_app_core::skill_library::copy;
use ot_app_core::{
    Intent, SkillActivityView, SkillAgentBadgeView, SkillCallRowView, SkillCallsTabView,
    SkillCallsView, SkillChartView, SkillChipView, SkillCompareView, SkillCountView,
    SkillLegendView, SkillLibraryInput, SkillLibraryInspectorView, SkillLibraryRowView,
    SkillLibraryTab, SkillLibraryView, SkillPageInspectorView, SkillPageTab, SkillPageView,
    SkillRangeChoiceView, SkillReaderView, SkillRepositoriesView, SkillRepositoryRowView,
    StepDirection, Tone, UnderlineTabView,
};

use crate::changes::Hunk;
use crate::chat_list::ChoiceButton;
use crate::common::{Dot, Empty, KeyHints, Pill, Wide, send, tone};
use crate::inspector::DetailLayout;
use crate::issues::FilterBox;
use crate::open_in_tab::tab_attr;
use crate::page::{ListGroup, ListKeys};
use crate::popover_list::UnderlineTabs;
use crate::properties::Properties;
use crate::shell::ScreenBanner;
use crate::skill_detail::{SkillFile, SkillFileAction};
use crate::skills_tab::{SkillKey, SkillKeys};

/// The file a skill is read from: what "Back to SKILL.md" selects.
const SKILL_FILE: &str = "SKILL.md";

/// More days than this draw with a hairline between them.
const DENSE_DAYS: usize = 45;

fn input(input: SkillLibraryInput) {
    send(Intent::SkillLibrary { input });
}

/// The tone class of an outcome's key, the same for every bar, legend and chart.
fn outcome_tone(key: &str) -> &'static str {
    tone(match key {
        "success" => Tone::Success,
        "error" => Tone::Danger,
        "abandoned" => Tone::Warning,
        _ => Tone::Neutral,
    })
}

/// What a key on the focused row asks for: H hides or shows the skill, O opens it in the editor.
fn row_key(view: &SkillLibraryView, key: char, name: &str) -> Option<SkillLibraryInput> {
    let row = view
        .groups
        .iter()
        .flat_map(|group| &group.rows)
        .find(|row| row.name == name)?;
    match key {
        'h' if row.can_hide => Some(SkillLibraryInput::SetHidden {
            name: row.name.clone(),
            hidden: !row.hidden,
        }),
        'o' => Some(SkillLibraryInput::OpenInEditor {
            name: row.name.clone(),
        }),
        _ => None,
    }
}

/// The Skills list.
#[component]
pub fn SkillsScreen(view: SkillLibraryView) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    // The narrow window's inspector sheet.
    let mut sheet_open = use_signal(|| false);
    let groups = view.group_choices.clone();
    let sorts = view.sort_choices.clone();
    let tabs: Vec<UnderlineTabView> = view
        .tabs
        .iter()
        .map(|t| UnderlineTabView::new(t.label.clone(), t.count, t.selected).with_dot(t.tone))
        .collect();
    let tab_inputs: Vec<SkillLibraryTab> = view.tabs.iter().map(|t| t.tab).collect();
    let keys_view = view.clone();
    rsx! {
        div { class: "issues skl", "data-list-keys": "",
            ListKeys {
                onnew: |()| {},
                onrow: move |(key, name): (char, String)| {
                    if let Some(asked) = row_key(&keys_view, key, &name) {
                        input(asked);
                    }
                },
            }
            div { class: "issues-head",
                FilterBox {
                    id: "skill-library-filter",
                    label: "{view.filter_label}",
                    value: view.filter.clone(),
                    placeholder: view.filter_placeholder.clone(),
                    focus: 0_u64,
                    oncommit: |text: String| input(SkillLibraryInput::SetFilter { text }),
                }
                div { class: "plans-toolbar-actions",
                    Ranges { ranges: view.ranges.clone() }
                    ChoiceButton {
                        label: view.group_label.clone(),
                        options: groups.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = groups.get(index) {
                                input(SkillLibraryInput::SetGroupBy {
                                    group_by: choice.group_by,
                                });
                            }
                        },
                    }
                    ChoiceButton {
                        label: view.sort_label.clone(),
                        options: sorts.iter().map(|c| (c.label.clone(), c.selected)).collect::<Vec<_>>(),
                        onpick: move |index: usize| {
                            if let Some(choice) = sorts.get(index) {
                                input(SkillLibraryInput::SetSort {
                                    sort: choice.sort,
                                });
                            }
                        },
                    }
                    if !wide {
                        DetailsButton { onopen: move |()| sheet_open.set(true) }
                    }
                }
            }
            ScreenBanner { banner: view.banner.clone(), tone: view.banner_tone }
            div { class: "plans-tabs issues-tabs",
                UnderlineTabs {
                    label: copy::TABS_LABEL,
                    tabs,
                    onpick: move |index: usize| {
                        if let Some(tab) = tab_inputs.get(index) {
                            input(SkillLibraryInput::SetTab { tab: *tab });
                        }
                    },
                }
                div { class: "issues-filters",
                    for chip in view.chips.iter() {
                        FilterChip { key: "{chip.label}", chip: chip.clone() }
                    }
                }
            }
            // The inspector is the legend of the rows' bars; on a narrow window it is closed.
            if !wide && !view.inspector.outcomes.is_empty() {
                div { class: "skl-strip",
                    Legend { entries: view.inspector.outcomes.iter().map(|r| (r.key.clone(), r.label.clone())).collect::<Vec<_>>() }
                }
            }
            DetailLayout {
                open: wide || sheet_open(),
                onclose: move |()| sheet_open.set(false),
                dock: rsx! {},
                inspector: rsx! {
                    ListInspector { view: view.inspector.clone() }
                },
                if let Some(message) = &view.empty_message {
                    Empty { text: message.clone() }
                } else {
                    div { class: "skl-list",
                        // Sighted orientation only: each row names its own parts.
                        div { class: "skl-cols", aria_hidden: "true",
                            span {}
                            span { {copy::COLUMN_SKILL} }
                            span { class: "skl-where", {copy::COLUMN_WHERE} }
                            span { class: "skl-state", {copy::COLUMN_CALLS} }
                        }
                        for group in view.groups.iter() {
                            ListGroup {
                                key: "{group.label}",
                                label: group.label.clone(),
                                count: group.count,
                                note: (!group.path_hint.is_empty()).then(|| group.path_hint.clone()),
                                group_tone: Tone::Neutral,
                                show_header: group.show_header,
                                for row in group.rows.iter() {
                                    li { key: "{row.name}",
                                        SkillRow { row: row.clone() }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            KeyHints {
                hints: view.key_hints.iter().map(|h| (h.keys.clone(), h.label.clone())).collect::<Vec<_>>(),
                end: Some(view.footer.clone()),
            }
        }
    }
}

/// A filter chip: a dashed button (solid once it narrows the list, with what it narrows it to)
/// and its menu, whose first choice clears it. The menu opens on the current choice; the arrows,
/// Home and End move, Escape and Tab close it, and the button gets the keyboard back.
#[component]
fn FilterChip(chip: SkillChipView) -> Element {
    let mut open = use_signal(|| false);
    let mut button = use_signal(|| None::<Rc<MountedData>>);
    let mut close = move || {
        open.set(false);
        if let Some(button) = button.peek().clone() {
            spawn(async move {
                let _ = button.set_focus(true).await;
            });
        }
    };
    let which = chip.chip;
    rsx! {
        div {
            class: "issue-menu end",
            onkeydown: move |event| {
                if !*open.peek() {
                    if event.key() == Key::ArrowDown {
                        event.prevent_default();
                        open.set(true);
                    }
                    return;
                }
                let focus = match event.key() {
                    Key::Escape | Key::Tab => {
                        event.prevent_default();
                        event.stop_propagation();
                        close();
                        return;
                    }
                    Key::ArrowDown => "items[(at + 1) % items.length]",
                    Key::ArrowUp => "items[at < 1 ? items.length - 1 : at - 1]",
                    Key::Home => "items[0]",
                    Key::End => "items[items.length - 1]",
                    _ => return,
                };
                event.prevent_default();
                document::eval(
                    &format!(
                        "const items = [...document.querySelectorAll('.skl-chip-menu button')]; const at = items.indexOf(document.activeElement); {focus}?.focus();",
                    ),
                );
            },
            button {
                r#type: "button",
                class: if chip.value.is_some() { "issues-filter-btn active" } else { "issues-filter-btn" },
                // WebKit only tabs to a button that says so.
                tabindex: "0",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                onmounted: move |event| button.set(Some(event.data())),
                onclick: move |_| open.toggle(),
                "{chip.label}"
                if let Some(value) = &chip.value {
                    span { class: "issues-filter-value", "{value}" }
                }
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| close() }
                div {
                    class: "menu skl-chip-menu",
                    role: "menu",
                    aria_label: "{chip.label}",
                    for (at , choice) in chip.choices.iter().enumerate() {
                        button {
                            key: "{at}",
                            r#type: "button",
                            role: "menuitemradio",
                            aria_checked: "{choice.selected}",
                            onmounted: {
                                let selected = choice.selected;
                                move |event: MountedEvent| async move {
                                    if selected {
                                        let _ = event.set_focus(true).await;
                                    }
                                }
                            },
                            onclick: {
                                let key = choice.key.clone();
                                move |_| {
                                    close();
                                    input(SkillLibraryInput::SetChip {
                                        chip: which,
                                        key: key.clone(),
                                    });
                                }
                            },
                            span { class: "menu-label", "{choice.label}" }
                            if choice.selected {
                                span { class: "menu-check", aria_hidden: "true", "\u{2713}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The range, as radio buttons.
#[component]
fn Ranges(ranges: Vec<SkillRangeChoiceView>) -> Element {
    rsx! {
        div { class: "segmented", role: "radiogroup", aria_label: copy::RANGE_LABEL,
            for choice in ranges.iter() {
                {
                    let range = choice.range;
                    rsx! {
                        button {
                            key: "{choice.label}",
                            r#type: "button",
                            class: if choice.selected { "seg selected" } else { "seg" },
                            role: "radio",
                            aria_checked: "{choice.selected}",
                            onclick: move |_| input(SkillLibraryInput::SetRange { range }),
                            "{choice.label}"
                        }
                    }
                }
            }
        }
    }
}

/// Opens the inspector's sheet on a narrow window.
#[component]
fn DetailsButton(onopen: EventHandler<()>) -> Element {
    rsx! {
        button {
            r#type: "button",
            class: "btn toolbar-btn",
            "data-slot": "button",
            aria_haspopup: "dialog",
            onclick: move |_| onopen.call(()),
            {copy::DETAILS}
        }
    }
}

/// One skill in the list: a state dot, the name over what it does, where it lives, and its calls
/// over the flag (or the last call) and the agents. Clicking it or Enter opens its page.
#[component]
fn SkillRow(row: SkillLibraryRowView) -> Element {
    let name = row.name.clone();
    let key_name = row.name.clone();
    rsx! {
        div {
            class: if row.hidden { "pg-row skl-row hidden-skill" } else { "pg-row skl-row" },
            role: "link",
            tabindex: "0",
            "data-id": "{row.name}",
            "data-row-keys": "ho",
            "data-tab": tab_attr(&Intent::SkillLibrary { input: SkillLibraryInput::Open { name: name.clone() } }),
            onclick: move |_| input(SkillLibraryInput::Open { name: name.clone() }),
            onkeydown: move |event| {
                if event.key() == Key::Enter {
                    event.prevent_default();
                    input(SkillLibraryInput::Open { name: key_name.clone() });
                }
            },
            StateDot { shown: !row.hidden, label: row.state_label.clone() }
            // One column: the name over what it does.
            div { class: "skl-main",
                span { class: "skill-name", title: "{row.name}", "{row.name}" }
                if let Some(description) = &row.description {
                    span { class: "skl-desc", title: "{description}", "{description}" }
                }
            }
            span { class: "skl-where", title: "{row.location}", "{row.location}" }
            // One column: the calls and their bar, then the flag in its tone (or the last call)
            // beside the agents under it.
            div { class: "skl-state",
                div { class: "skl-calls",
                    match &row.calls {
                        SkillCallsView::Loading => rsx! {
                            span { class: "pg-muted", "\u{2026}" }
                        },
                        SkillCallsView::Unavailable { message } => rsx! {
                            span { class: "pg-muted", "{message}" }
                        },
                        SkillCallsView::Never { label } => rsx! {
                            span { class: "pg-muted", "{label}" }
                        },
                        SkillCallsView::Called { calls, bar, bar_label } => rsx! {
                            span { class: "skl-calls-n", "{calls}" }
                            OutcomeBar { bar: bar.clone(), label: bar_label.clone() }
                        },
                    }
                }
                div { class: "skl-note-line",
                    if let Some(flag) = &row.flag {
                        span {
                            class: "skl-note {tone(flag.tone)}",
                            "data-tip": row.attention_reason.clone(),
                            "{flag.label}"
                        }
                    } else {
                        span { class: "skl-note skl-last", "{row.last_called}" }
                    }
                    span {
                        class: "skl-agents",
                        role: "img",
                        aria_label: "{row.agents_label}",
                        "data-tip": "{row.agents_label}",
                        for agent in row.agents.iter() {
                            AgentSquare { key: "{agent.key}", agent: agent.clone() }
                        }
                    }
                }
            }
        }
    }
}

/// Filled when runs load the skill, a dashed outline when it is hidden.
#[component]
fn StateDot(shown: bool, label: String) -> Element {
    rsx! {
        span {
            class: if shown { "skill-dot on" } else { "skill-dot off" },
            role: "img",
            aria_label: "{label}",
            "data-tip": "{label}",
        }
    }
}

/// An agent's small square, in its colour on the Usage screen. The text beside it names it.
#[component]
fn AgentSquare(agent: SkillAgentBadgeView) -> Element {
    rsx! {
        span {
            class: "usage-swatch",
            aria_hidden: "true",
            background: "var(--ot-color-{agent.color_token})",
        }
    }
}

/// How calls ended: one flex row of segments, drawn as the Usage screen's cost bar, with every
/// outcome's count and share in a tooltip on hover or focus. In a list row the row has the focus
/// (and its tooltip shows with it); one that stands alone is `focusable`.
#[component]
fn OutcomeBar(
    bar: ProportionBar,
    /// "196 success, 6 error".
    label: String,
    #[props(default)] focusable: bool,
    /// The inspector's taller bar.
    #[props(default)]
    large: bool,
) -> Element {
    rsx! {
        div {
            class: if large { "oc large" } else { "oc" },
            role: "img",
            aria_label: "{label}",
            tabindex: if focusable { "0" },
            div { class: "oc-bar",
                for segment in bar.segments.iter().filter(|segment| segment.width > 0.0) {
                    div {
                        key: "{segment.key}",
                        class: "oc-seg {outcome_tone(&segment.key)}",
                        flex_grow: "{segment.width}",
                    }
                }
            }
            div { class: "usage-tip", aria_hidden: "true",
                for segment in bar.segments.iter() {
                    div { key: "{segment.key}", class: "usage-tip-row",
                        span { class: "usage-swatch oc-swatch {outcome_tone(&segment.key)}" }
                        span { class: "usage-tip-label", "{segment.label}" }
                        span { class: "usage-tip-value", "{segment.value}" }
                        span { class: "usage-tip-muted usage-tip-share", "{percent(segment.share)}" }
                    }
                }
            }
        }
    }
}

/// What the outcome colours stand for: each outcome's key and its text.
#[component]
fn Legend(entries: Vec<(String, String)>) -> Element {
    rsx! {
        ul { class: "oc-legend", aria_label: copy::OUTCOMES_LABEL,
            for (key , text) in entries.iter() {
                li { key: "{key}",
                    span { class: "usage-swatch oc-swatch {outcome_tone(key)}" }
                    "{text}"
                }
            }
        }
    }
}

/// The list's inspector: the totals, how the calls ended and were made, and what is worth a look.
#[component]
fn ListInspector(view: SkillLibraryInspectorView) -> Element {
    rsx! {
        div { class: "skl-insp",
            section { class: "props", aria_label: "{view.calls_heading}",
                h2 { class: "props-title", "{view.calls_heading}" }
                if let Some(calls) = &view.calls {
                    div { class: "skl-total",
                        span { class: "skl-total-n", "{calls}" }
                        if let Some(succeeded) = &view.succeeded {
                            span { class: "skl-soft", "{succeeded}" }
                        }
                    }
                }
                if let Some(detail) = &view.detail {
                    span { class: "pg-muted", "{detail}" }
                }
                if let Some(message) = &view.message {
                    span { class: "pg-muted", "{message}" }
                }
            }
            if let Some(bar) = &view.outcome_bar {
                section { class: "props", aria_label: "{view.outcomes_heading}",
                    h2 { class: "props-title", "{view.outcomes_heading}" }
                    OutcomeBar {
                        bar: bar.clone(),
                        label: view.outcome_bar_label.clone(),
                        focusable: true,
                        large: true,
                    }
                    for row in view.outcomes.iter() {
                        div { key: "{row.key}", class: "skl-count",
                            span { class: "usage-swatch oc-swatch {outcome_tone(&row.key)}" }
                            span { class: "skl-count-label", "{row.label}" }
                            span { class: "skl-count-n", "{row.count}" }
                            span { class: "skl-count-share", "{row.share_label}" }
                        }
                    }
                }
            }
            if !view.paths.is_empty() {
                section { class: "props", aria_label: "{view.paths_heading}",
                    h2 { class: "props-title", "{view.paths_heading}" }
                    Counts { rows: view.paths.clone() }
                    for row in view.agents.iter() {
                        div { key: "{row.agent.key}", class: "skl-count",
                            AgentSquare { agent: row.agent.clone() }
                            span { class: "skl-count-label", "{row.agent.label}" }
                            span { class: "skl-count-n", "{row.count}" }
                        }
                    }
                }
            }
            if !view.attention.is_empty() {
                section { class: "props", aria_label: "{view.attention_heading}",
                    h2 { class: "props-title", "{view.attention_heading}" }
                    div { class: "skl-card",
                        for entry in view.attention.iter() {
                            {
                                let name = entry.name.clone();
                                rsx! {
                                    button {
                                        key: "{entry.name}",
                                        r#type: "button",
                                        role: "link",
                                        class: "skl-look",
                                        "data-tab": tab_attr(&Intent::SkillLibrary { input: SkillLibraryInput::Open { name: name.clone() } }),
                                        onclick: move |_| input(SkillLibraryInput::Open { name: name.clone() }),
                                        span { class: "skill-name", "{entry.name}" }
                                        span { class: "skl-look-reason {tone(entry.tone)}", "{entry.reason}" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Notes { notes: view.notes.clone() }
        }
    }
}

/// How skills were called: a label and a count per way.
#[component]
fn Counts(rows: Vec<SkillCountView>) -> Element {
    rsx! {
        for row in rows.iter() {
            div { key: "{row.key}", class: "skl-count",
                span { class: "skl-count-label", "{row.label}" }
                span { class: "skl-count-n", "{row.count}" }
            }
        }
    }
}

/// Where the numbers come from.
#[component]
fn Notes(notes: Vec<String>) -> Element {
    rsx! {
        div {
            for (at , note) in notes.iter().enumerate() {
                p { key: "{at}", class: "pg-muted skl-note", "{note}" }
            }
        }
    }
}

/// A skill's page.
#[component]
pub fn SkillPageScreen(view: SkillPageView) -> Element {
    let wide: Wide = use_context();
    let wide = wide.0();
    let mut sheet_open = use_signal(|| false);
    let known = view.empty_message.is_none();
    let name = view.name.clone();
    let (hidden, can_hide) = (view.hidden, view.inspector.can_hide);
    let comparing = view.compare.is_some();
    rsx! {
        div { class: "skill-screen skl", "data-skill-keys": "detail",
            SkillKeys {
                onkey: move |key: SkillKey| match key {
                    SkillKey::Next => input(SkillLibraryInput::Step {
                        direction: StepDirection::Next,
                    }),
                    SkillKey::Previous => input(SkillLibraryInput::Step {
                        direction: StepDirection::Previous,
                    }),
                    SkillKey::Toggle(_) => {
                        if can_hide {
                            input(SkillLibraryInput::SetHidden {
                                name: name.clone(),
                                hidden: !hidden,
                            });
                        }
                    }
                    SkillKey::OpenInEditor => input(SkillLibraryInput::OpenInEditor {
                        name: name.clone(),
                    }),
                    SkillKey::Back if comparing => input(SkillLibraryInput::CloseComparison),
                    SkillKey::Back => send(Intent::Back),
                    SkillKey::Inherit(_) => {}
                },
            }
            if let Some(message) = &view.empty_message {
                Empty { text: message.clone() }
            } else {
                DetailLayout {
                    open: known && (wide || sheet_open()),
                    onclose: move |()| sheet_open.set(false),
                    dock: rsx! {},
                    inspector: rsx! {
                        PageInspector {
                            name: view.name.clone(),
                            hidden: view.hidden,
                            view: view.inspector.clone(),
                            legend: view.activity.chart.legend.clone(),
                            // The comparison is in the main column, under the sheet.
                            oncompare: move |()| sheet_open.set(false),
                        }
                    },
                    PageMain { view: view.clone(), wide, onsheet: move |()| sheet_open.set(true) }
                }
            }
        }
    }
}

/// The page's main column: the header, the tabs with the range, and the open tab.
#[component]
fn PageMain(view: SkillPageView, wide: bool, onsheet: EventHandler<()>) -> Element {
    let tabs: Vec<UnderlineTabView> = view
        .tabs
        .iter()
        .map(|t| UnderlineTabView::new(t.label.clone(), t.count, t.selected))
        .collect();
    let tab_inputs: Vec<SkillPageTab> = view.tabs.iter().map(|t| t.tab).collect();
    rsx! {
        div { class: "skl-page",
            header { class: "skill-head",
                div { class: "skill-title-row",
                    h2 { class: "h2 skill-title", "{view.name}" }
                    if !view.state_label.is_empty() {
                        Pill { label: view.state_label.clone(), tone: view.state_tone }
                    }
                }
                if let Some(description) = &view.description {
                    p { class: "pg-desc", {crate::os_words::words(&description)} }
                }
                div { class: "pg-meta",
                    for (at , item) in view.meta.iter().enumerate() {
                        span { key: "{at}", class: "{tone(item.tone)}", "{item.text}" }
                    }
                }
            }
            div { class: "pg-tabs skl-tabs",
                UnderlineTabs {
                    label: "{view.name}",
                    tabs,
                    onpick: move |index: usize| {
                        if let Some(tab) = tab_inputs.get(index) {
                            input(SkillLibraryInput::SetPageTab { tab: *tab });
                        }
                    },
                }
                // What is on these is counted over the range.
                if matches!(
                    view.tab,
                    SkillPageTab::Activity | SkillPageTab::Calls | SkillPageTab::Repositories
                ) {
                    Ranges { ranges: view.ranges.clone() }
                }
                if !wide {
                    DetailsButton { onopen: onsheet }
                }
            }
            if let Some(compare) = &view.compare {
                Compare { view: compare.clone() }
            } else {
                match view.tab {
                    SkillPageTab::Activity => rsx! {
                        Activity { view: view.activity.clone() }
                    },
                    SkillPageTab::Calls => rsx! {
                        CallsTab { view: view.calls.clone() }
                    },
                    SkillPageTab::Repositories => rsx! {
                        Repositories { view: view.repositories.clone() }
                    },
                    SkillPageTab::SkillMd | SkillPageTab::Files => rsx! {
                        if let Some(message) = &view.reader_message {
                            Empty { text: message.clone() }
                        }
                        if let Some(reader) = &view.reader {
                            Reader {
                                name: view.name.clone(),
                                show_files: view.tab == SkillPageTab::Files,
                                view: reader.clone(),
                            }
                        }
                    },
                }
            }
        }
    }
}

/// The SKILL.md and Files tabs: the skill's files (on Files) over the open one.
#[component]
fn Reader(name: String, show_files: bool, view: SkillReaderView) -> Element {
    let editor_name = name.clone();
    rsx! {
        if show_files && !view.files.is_empty() {
            div { role: "group", aria_label: copy::FILES_LABEL,
                for file in view.files.iter() {
                    {
                        let path = file.path.clone();
                        rsx! {
                            button {
                                key: "{file.path}",
                                r#type: "button",
                                class: if file.selected { "skill-file-row selected" } else { "skill-file-row" },
                                aria_current: if file.selected { "true" },
                                onclick: move |_| input(SkillLibraryInput::SelectFile { path: path.clone() }),
                                span { class: "mono skill-file-path", "{file.path}" }
                                span { class: "pg-muted", "{file.detail}" }
                            }
                        }
                    }
                }
                if let Some(note) = &view.files_note {
                    span { class: "pg-muted", "{note}" }
                }
            }
        }
        SkillFile {
            name,
            frontmatter: view.frontmatter.clone(),
            content: view.content.clone(),
            onaction: move |action: SkillFileAction| input(match action {
                SkillFileAction::SetRendered(rendered) => {
                    SkillLibraryInput::SetRendered { rendered }
                }
                SkillFileAction::BackToSkill => SkillLibraryInput::SelectFile {
                    path: SKILL_FILE.to_owned(),
                },
                SkillFileAction::OpenInEditor => SkillLibraryInput::OpenInEditor {
                    name: editor_name.clone(),
                },
            }),
        }
    }
}

/// The Activity tab: the tiles, calls per day and the recent calls.
#[component]
fn Activity(view: SkillActivityView) -> Element {
    rsx! {
        dl { class: "usage-tiles skl-tiles",
            for tile in view.tiles.iter() {
                div { key: "{tile.key}", class: "usage-tile",
                    dt { class: "field-label", "{tile.label}" }
                    dd { class: "usage-tile-value",
                        span { class: "skl-tile-value {tone(tile.tone)}", "{tile.value}" }
                        if let Some(detail) = &tile.detail {
                            span { class: "skl-tile-detail", "{detail}" }
                        }
                    }
                }
            }
        }
        CallsChart { chart: view.chart.clone() }
        section { aria_label: "{view.calls_heading}",
            div { class: "skl-calls-head",
                h2 { class: "usage-card-title", "{view.calls_heading}" }
                if let Some(label) = &view.all_calls_label {
                    button {
                        r#type: "button",
                        class: "link",
                        onclick: |_| input(SkillLibraryInput::SetPageTab {
                            tab: SkillPageTab::Calls,
                        }),
                        "{label}"
                    }
                }
            }
            if let Some(message) = &view.calls_message {
                span { class: "pg-muted", "{message}" }
            }
            CallRows { calls: view.calls.clone() }
        }
        Notes { notes: view.notes.clone() }
    }
}

/// Calls, newest first.
#[component]
fn CallRows(calls: Vec<SkillCallRowView>) -> Element {
    rsx! {
        ul { class: "skl-calls-list",
            for call in calls.iter() {
                li { key: "{call.id}",
                    CallRow { call: call.clone() }
                }
            }
        }
    }
}

/// The Calls tab: every call in the range, a page at a time.
#[component]
fn CallsTab(view: SkillCallsTabView) -> Element {
    rsx! {
        if let Some(label) = &view.offline_label {
            span { class: "pg-muted", "{label}" }
        }
        if let Some(message) = &view.message {
            Empty { text: message.clone() }
        }
        if !view.rows.is_empty() {
            CallRows { calls: view.rows.clone() }
        }
        if let Some(error) = &view.error {
            span { class: "skl-error t-danger", role: "alert", "{error}" }
        }
        if let Some(label) = &view.show_more_label {
            button {
                r#type: "button",
                class: "btn toolbar-btn skl-more",
                "data-slot": "button",
                disabled: !view.can_show_more,
                aria_busy: "{view.loading_more}",
                onclick: |_| input(SkillLibraryInput::ShowMoreCalls),
                "{label}"
                if view.loading_more {
                    span { class: "spinner", "\u{2026}" }
                }
            }
        }
    }
}

/// The Repositories tab: a row per copy of the skill.
#[component]
fn Repositories(view: SkillRepositoriesView) -> Element {
    rsx! {
        if let Some(label) = &view.offline_label {
            span { class: "pg-muted", "{label}" }
        }
        if let Some(message) = &view.message {
            span { class: "pg-muted", "{message}" }
        }
        ul { class: "skl-calls-list",
            for row in view.rows.iter() {
                li { key: "{row.path}",
                    CopyRow { row: row.clone() }
                }
            }
        }
    }
}

/// One copy: where it is, how it compares and its calls, over its folder and what can be done.
#[component]
fn CopyRow(row: SkillRepositoryRowView) -> Element {
    let action = |label: &str, asked: SkillLibraryInput, disabled: Option<String>| {
        let label = label.to_owned();
        rsx! {
            button {
                r#type: "button",
                class: "link",
                disabled: disabled.is_some(),
                "data-tip": disabled,
                onclick: move |_| input(asked.clone()),
                "{label}"
            }
        }
    };
    let path = || row.path.clone();
    rsx! {
        div { class: "skl-copy",
            div { class: "skl-copy-line",
                StateDot { shown: row.shown, label: row.state_label.clone() }
                span { class: "skl-card-label skl-copy-name", title: "{row.label}",
                    PlaceLabel { label: row.label.clone() }
                }
                if let Some(difference) = &row.difference {
                    span { class: "skl-copy-differs {tone(row.difference_tone)}", "{difference}" }
                }
                if let Some(calls) = &row.calls {
                    span { class: "skl-copy-calls", "{calls}" }
                }
            }
            div { class: "skl-copy-line skl-copy-under",
                span { class: "mono skl-card-label skl-copy-path", title: "{row.path}", "{row.path}" }
                div { class: "skl-copy-actions",
                    if row.can_compare {
                        {action(copy::COMPARE, SkillLibraryInput::CompareCopies { path: path() }, None)}
                    }
                    if let (Some(label), Some(id)) = (&row.toggle_label, &row.repository_id) {
                        {
                            action(
                                label,
                                SkillLibraryInput::SetHiddenIn {
                                    repository_id: id.clone(),
                                    hidden: row.shown,
                                },
                                row.toggle_disabled_reason.clone(),
                            )
                        }
                    }
                    {action(copy::REVEAL_IN_FINDER, SkillLibraryInput::RevealCopy { path: path() }, None)}
                    {action(copy::OPEN_IN_EDITOR, SkillLibraryInput::OpenCopyInEditor { path: path() }, None)}
                }
            }
        }
    }
}

/// "OpenThrottle / apex" with its owner muted; any other place as it is.
#[component]
fn PlaceLabel(label: String) -> Element {
    rsx! {
        if let Some((owner, repository)) = label.split_once(" / ") {
            span { class: "pg-title-owner", "{owner} / " }
            "{repository}"
        } else {
            "{label}"
        }
    }
}

/// Two copies of the skill compared, in place of the open tab: the files that differ over the
/// selected one's diff. It takes the keyboard (and the scroll) when it opens.
#[component]
fn Compare(view: SkillCompareView) -> Element {
    rsx! {
        section {
            class: "skl-compare",
            aria_label: "{view.heading}",
            tabindex: "-1",
            onmounted: move |event| async move {
                let _ = event.set_focus(true).await;
            },
            div { class: "skl-calls-head",
                h2 { class: "usage-card-title", "{view.heading}" }
                button {
                    r#type: "button",
                    class: "btn toolbar-btn",
                    "data-slot": "button",
                    onclick: |_| input(SkillLibraryInput::CloseComparison),
                    {copy::CLOSE}
                }
            }
            div { role: "group", aria_label: copy::FILES_DIFFER_LABEL,
                for file in view.files.iter() {
                    {
                        let path = file.path.clone();
                        rsx! {
                            button {
                                key: "{file.path}",
                                r#type: "button",
                                class: if file.selected { "skill-file-row selected" } else { "skill-file-row" },
                                aria_current: if file.selected { "true" },
                                onclick: move |_| input(SkillLibraryInput::CompareFile { file: path.clone() }),
                                span { class: "mono skill-file-path", "{file.path}" }
                                span { class: "pg-muted", "{file.label}" }
                            }
                        }
                    }
                }
            }
            if let Some(message) = &view.message {
                span { class: "pg-muted", role: "status", "{message}" }
            } else {
                div { class: "skl-compare-stat",
                    span { class: "diff-add", "+{view.additions}" }
                    span { class: "diff-del", "\u{2212}{view.deletions}" }
                }
                div { class: "diff skl-compare-diff", tabindex: "0", aria_label: "Diff of {view.file}",
                    for (at , hunk) in view.hunks.iter().enumerate() {
                        Hunk { key: "{at}", hunk: hunk.clone(), index: at }
                    }
                }
            }
        }
    }
}

/// Calls per day: a column per day, stacked by outcome. The geometry is the view's.
#[component]
fn CallsChart(chart: SkillChartView) -> Element {
    let dense = chart.days.len() > DENSE_DAYS;
    rsx! {
        section { class: "usage-card", aria_label: "{chart.title}",
            div { class: "skl-chart-head",
                h2 { class: "usage-card-title", "{chart.title}" }
                Legend { entries: chart.legend.iter().map(|e| (e.key.clone(), format!("{} {}", e.label, e.count))).collect::<Vec<_>>() }
            }
            if let Some(message) = &chart.message {
                span { class: "pg-muted", "{message}" }
            } else {
                div {
                    class: if dense { "skl-plot dense" } else { "skl-plot" },
                    role: "img",
                    aria_label: "{chart.label}",
                    for (at , day) in chart.days.iter().enumerate() {
                        div { key: "{at}", class: "skl-day",
                            if day.segments.is_empty() {
                                div { class: "skl-day-stub" }
                            }
                            for segment in day.segments.iter() {
                                div {
                                    key: "{segment.key}",
                                    class: "skl-day-seg {outcome_tone(&segment.key)}",
                                    bottom: "{segment.offset * 100.0}%",
                                    height: "calc({segment.height * 100.0}% - 1px)",
                                }
                            }
                            div { class: "usage-tip",
                                div { class: "usage-tip-row",
                                    span { class: "usage-tip-label", "{day.label}" }
                                    span { class: "usage-tip-value", "{day.calls}" }
                                }
                            }
                        }
                    }
                }
                div { class: "skl-axis", aria_hidden: "true",
                    for (at , label) in chart.axis_labels.iter().enumerate() {
                        span { key: "{at}", "{label}" }
                    }
                }
            }
        }
    }
}

/// One recent call; a link when apex has the thread or the run it was made in.
#[component]
fn CallRow(call: SkillCallRowView) -> Element {
    let cells = rsx! {
        span { class: "skl-call-outcome",
            Dot { tone: call.outcome_tone, active: false }
            "{call.outcome_label}"
        }
        span { class: "skl-call-title", title: "{call.title}",
            span { class: "skl-call-name", "{call.title}" }
            if let Some(note) = &call.note {
                span { class: "skl-call-muted skl-call-note", title: "{note}", "{note}" }
            }
        }
        span { class: "skl-call-muted skl-call-repo", "{call.repository.clone().unwrap_or_default()}" }
        span { class: "skl-call-muted skl-call-agent",
            AgentSquare { agent: call.agent.clone() }
            "{call.agent.label}"
        }
        span { class: "skl-call-muted skl-call-path", "{call.path_label}" }
        span { class: "skl-last", "{call.called}" }
    };
    match call.open.clone() {
        Some(intent) => rsx! {
            button {
                r#type: "button",
                role: "link",
                class: "skl-call",
                onclick: move |_| send(intent.clone()),
                {cells}
            }
        },
        None => rsx! {
            div { class: "skl-call", {cells} }
        },
    }
}

/// The page's inspector: where the skill loads, its calls by agent and by path, files and keys.
#[component]
fn PageInspector(
    name: String,
    hidden: bool,
    view: SkillPageInspectorView,
    legend: Vec<SkillLegendView>,
    oncompare: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "skl-insp",
            section { class: "props", aria_label: "{view.locations_heading}",
                h2 { class: "props-title", "{view.locations_heading}" }
                div { class: "seg-group", role: "group", aria_label: "{view.locations_heading}",
                    for (label , hide) in [(view.shown_label.clone(), false), (view.hidden_label.clone(), true)] {
                        {
                            let name = name.clone();
                            rsx! {
                                button {
                                    key: "{label}",
                                    r#type: "button",
                                    aria_pressed: "{hidden == hide}",
                                    disabled: !view.can_hide,
                                    "data-tip": view.hide_disabled_reason.clone().unwrap_or_default(),
                                    onclick: move |_| {
                                        if hidden != hide {
                                            input(SkillLibraryInput::SetHidden {
                                                name: name.clone(),
                                                hidden: hide,
                                            });
                                        }
                                    },
                                    "{label}"
                                }
                            }
                        }
                    }
                }
                if let Some(reason) = &view.hide_disabled_reason {
                    span { class: "pg-muted", "{reason}" }
                }
                if !view.locations.is_empty() {
                    div { class: "skl-card",
                        for place in view.locations.iter() {
                            div { key: "{place.label}", class: "skl-card-row",
                                StateDot { shown: place.shown, label: place.state_label.clone() }
                                span { class: "skl-card-label", title: "{place.label}",
                                    PlaceLabel { label: place.label.clone() }
                                }
                                if let Some(calls) = &place.calls {
                                    span { class: "skl-copy-calls", "{calls}" }
                                }
                            }
                        }
                    }
                }
                for copy in view.differences.iter() {
                    div { key: "{copy.path}", class: "skl-differs",
                        span { class: "pg-muted", "{copy.note}" }
                        button {
                            r#type: "button",
                            class: "link",
                            disabled: copy.compare_disabled_reason.is_some(),
                            "data-tip": copy.compare_disabled_reason.clone(),
                            onclick: {
                                let path = copy.path.clone();
                                move |_| {
                                    oncompare.call(());
                                    input(SkillLibraryInput::CompareCopies { path: path.clone() });
                                }
                            },
                            "{copy.compare_label}"
                        }
                    }
                }
                if let Some(note) = &view.differ_note {
                    span { class: "pg-muted", "{note}" }
                }
            }
            if !view.agents.is_empty() {
                section { class: "props", aria_label: "{view.agents_heading}",
                    h2 { class: "props-title", "{view.agents_heading}" }
                    for usage in view.agents.iter() {
                        div { key: "{usage.agent.key}", class: "skl-agent",
                            div { class: "skl-count",
                                AgentSquare { agent: usage.agent.clone() }
                                span { class: "skl-count-label", "{usage.agent.label}" }
                                span { class: "skl-count-n", "{usage.calls}" }
                                span { class: "skl-count-share", "{usage.share_label}" }
                            }
                            OutcomeBar {
                                bar: usage.bar.clone(),
                                label: usage.bar_label.clone(),
                                focusable: true,
                            }
                        }
                    }
                    Legend { entries: legend.iter().map(|e| (e.key.clone(), e.label.clone())).collect::<Vec<_>>() }
                }
            }
            if !view.paths.is_empty() {
                section { class: "props", aria_label: "{view.paths_heading}",
                    h2 { class: "props-title", "{view.paths_heading}" }
                    Counts { rows: view.paths.clone() }
                }
            }
            if !view.files.is_empty() {
                section { class: "props", aria_label: "{view.files_heading}",
                    h2 { class: "props-title", "{view.files_heading}" }
                    div { class: "skl-card",
                        for file in view.files.iter() {
                            div { key: "{file.path}", class: "skl-card-row",
                                span { class: "mono skl-card-label", title: "{file.path}", "{file.path}" }
                                span { class: "pg-muted", "{file.detail}" }
                            }
                        }
                    }
                    if let Some(note) = &view.files_note {
                        span { class: "pg-muted", "{note}" }
                    }
                }
            }
            Properties { title: copy::KEYS_TITLE, rows: view.keys.clone() }
        }
    }
}
