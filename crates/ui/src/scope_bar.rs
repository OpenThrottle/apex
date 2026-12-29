//! The scope bar under a scoped Settings page's header (Worktrees, Source control, Issues,
//! Permissions; OT plan 01a2bf4f): "Settings for" and what is chosen, in one searchable popover of
//! All repositories, the projects and the repositories; whose values show and who has their own;
//! With a linked machine, an environment choice stands in front of it, and under it the machines a
//! change passes by; the settings screen shares those through a context, as the inspector is.
//! Then "Reset to defaults" with what it falls back to. The settings screen keeps the choice.

use dioxus::prelude::*;
use ot_app_core::settings_environments::SettingsEnvironmentsView;
use ot_app_core::{Intent, PopoverItem, WorktreeScopeGroupView};

use crate::common::send;
use crate::popover_list::SearchPopover;
use crate::settings_rows::{Chevron, RowButton};

/// The environments the scoped pages edit, for the bar and the controls whose machines disagree.
#[derive(Clone, Copy)]
struct Environments(Signal<Option<SettingsEnvironmentsView>>);

/// Share the environment choice with the pages under this one.
pub(crate) fn use_environments(view: Option<SettingsEnvironmentsView>) {
    let shared = use_context_provider(|| Environments(Signal::new(None)));
    let mut signal = shared.0;
    use_effect(use_reactive!(|view| signal.set(view)));
}

fn environments() -> Option<SettingsEnvironmentsView> {
    try_consume_context::<Environments>().and_then(|shared| shared.0.read().clone())
}

/// "Mixed", when the machines disagree on the setting `key` (its layers button's key).
pub(crate) fn mixed(key: &str) -> Option<String> {
    let shared = try_consume_context::<Environments>()?;
    let view = shared.0.read();
    let view = view.as_ref()?;
    let differs = view.mixed.iter().any(|setting| setting == key);
    differs.then(|| view.mixed_label.clone())
}

/// All environments is chosen.
pub(crate) fn is_everywhere() -> bool {
    let shared = try_consume_context::<Environments>();
    shared.is_some_and(|shared| shared.0.read().as_ref().is_some_and(|view| view.all))
}

/// Why something cannot be done with all environments chosen.
pub(crate) fn action_note() -> Option<String> {
    environments().and_then(|view| view.action_note)
}

/// `scope_note`: why no project or repository can be picked.
fn items(groups: &[WorktreeScopeGroupView], scope_note: Option<&str>) -> Vec<PopoverItem> {
    groups
        .iter()
        .flat_map(|group| {
            group.options.iter().map(|option| {
                let item =
                    PopoverItem::new(&option.key, &option.label).detail(option.detail.clone());
                match (&group.heading, scope_note) {
                    (Some(heading), Some(note)) => item.group(heading).disabled(note),
                    (Some(heading), None) => item.group(heading),
                    (None, _) => item,
                }
            })
        })
        .collect()
}

#[component]
pub fn ScopeBar(
    label: String,
    groups: Vec<WorktreeScopeGroupView>,
    selected_label: String,
    enabled: bool,
    status: String,
    reset_label: String,
    /// What a reset falls back to; shown while there is something to reset.
    reset_note: String,
    can_reset: bool,
    onreset: EventHandler<()>,
) -> Element {
    let mut open = use_signal(|| false);
    let environments = environments();
    let scope_note = environments
        .as_ref()
        .and_then(|view| view.scope_note.clone());
    let selected = groups
        .iter()
        .flat_map(|group| &group.options)
        .find(|option| option.selected)
        .map(|option| option.key.clone());
    rsx! {
        div { class: "ws-scope-bar",
            if let Some(view) = &environments {
                EnvironmentPicker { view: view.clone() }
            }
            div { class: "ws-scope",
                span { class: "ws-scope-label", "{label}" }
                div { class: "ws-scope-picker",
                    button {
                        r#type: "button",
                        class: "ws-scope-btn",
                        aria_haspopup: "dialog",
                        aria_expanded: "{open()}",
                        aria_label: "{label} {selected_label}",
                        "data-tip": "{selected_label}",
                        disabled: !enabled,
                        onclick: move |_| open.toggle(),
                        span { class: "ws-scope-name", "{selected_label}" }
                        Chevron { down: true }
                    }
                    if open() && enabled {
                        SearchPopover {
                            label: "{label}",
                            heading: "{label}",
                            placeholder: "Search projects or repositories",
                            items: items(&groups, scope_note.as_deref()),
                            selected,
                            // A project's scope key (`settings_scope.rs`).
                            pin_prefix: "project:",
                            on_select: move |key: String| {
                                open.set(false);
                                send(Intent::ChooseSettingsScope { key });
                            },
                            on_close: move |()| open.set(false),
                        }
                    }
                }
            }
            div { class: "ws-scope-status", role: "status", "{status}" }
            RowButton {
                label: reset_label,
                enabled: can_reset,
                reason: Some("Pick a project or repository that has settings of its own".to_owned()),
                onclick: move |()| onreset.call(()),
            }
            if can_reset && !reset_note.is_empty() {
                div { class: "ws-scope-note", "{reset_note}" }
            }
            if let Some(view) = &environments && !view.notices.is_empty() {
                ul { class: "ws-env-notices", role: "status",
                    for notice in view.notices.iter() {
                        li { key: "{notice}", "{notice}" }
                    }
                }
            }
        }
    }
}

/// Which machine the page edits: this one, a linked one, or all of them.
#[component]
fn EnvironmentPicker(view: SettingsEnvironmentsView) -> Element {
    let mut open = use_signal(|| false);
    let selected = view.options.iter().find(|option| option.selected);
    let selected = selected.map(|option| option.key.clone());
    let items: Vec<_> = view
        .options
        .iter()
        .map(|option| PopoverItem::new(&option.key, &option.label).detail(option.detail.clone()))
        .collect();
    rsx! {
        div { class: "ws-scope ws-env",
            span { class: "ws-scope-label", "{view.label}" }
            div { class: "ws-scope-picker",
                button {
                    r#type: "button",
                    class: "ws-scope-btn ws-env-btn",
                    aria_haspopup: "dialog",
                    aria_expanded: "{open()}",
                    aria_label: "{view.label} {view.selected_label}",
                    "data-tip": "{view.selected_label}",
                    onclick: move |_| open.toggle(),
                    span { class: "ws-scope-name", "{view.selected_label}" }
                    Chevron { down: true }
                }
                if open() {
                    SearchPopover {
                        label: "{view.label}",
                        heading: "{view.label}",
                        placeholder: "Search environments",
                        items,
                        selected,
                        on_select: move |key: String| {
                            open.set(false);
                            send(Intent::ChooseSettingsEnvironment { key });
                        },
                        on_close: move |()| open.set(false),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::WorktreeScopeOptionView;

    use super::*;

    #[test]
    fn the_bar_builds_and_keeps_the_groups_and_keys_of_its_options() {
        let option = |key: &str, label: &str, selected| WorktreeScopeOptionView {
            key: key.to_owned(),
            repository_id: None,
            label: label.to_owned(),
            detail: None,
            selected,
        };
        let groups = vec![
            WorktreeScopeGroupView {
                heading: None,
                options: vec![option("all", "All repositories", false)],
            },
            WorktreeScopeGroupView {
                heading: Some("Projects".to_owned()),
                options: vec![option("project:1", "Apex", true)],
            },
        ];
        let held = items(&groups, Some("Pick one environment"));
        assert_eq!(held[0].disabled_reason, None);
        assert!(held[1].disabled_reason.is_some());
        let items = items(&groups, None);
        assert_eq!(items[0].group, None);
        assert_eq!(items[1].id, "project:1");
        assert_eq!(items[1].group.as_deref(), Some("Projects"));

        fn bar() -> Element {
            use_context_provider(|| {
                Environments(Signal::new(Some(SettingsEnvironmentsView {
                    label: "Environment".to_owned(),
                    options: Vec::new(),
                    selected_label: "All environments".to_owned(),
                    all: true,
                    scope_note: None,
                    action_note: None,
                    notices: vec!["studio is offline".to_owned()],
                    mixed: vec!["sourceControl.draft".to_owned()],
                    mixed_label: "Mixed".to_owned(),
                })))
            });
            assert_eq!(mixed("sourceControl.draft").as_deref(), Some("Mixed"));
            assert_eq!(mixed("sourceControl.remote"), None);
            rsx! {
                ScopeBar {
                    label: "Settings for".to_owned(),
                    groups: Vec::new(),
                    selected_label: "Apex".to_owned(),
                    enabled: true,
                    status: "Its own settings · 1 project has its own".to_owned(),
                    reset_label: "Reset to defaults".to_owned(),
                    reset_note: "Resetting goes back to All repositories".to_owned(),
                    can_reset: true,
                    onreset: |()| {},
                }
            }
        }
        VirtualDom::new(bar).rebuild_in_place();
    }
}
