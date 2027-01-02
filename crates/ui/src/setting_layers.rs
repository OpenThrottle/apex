//! The layers button beside every scoped setting, and the inheritance inspector it opens (OT plan
//! 01a2bf4f): the setting's chain with the layer in effect, who has a value of their own (a click
//! shows that scope), and Reset all. Drawn from `SettingInspectorView`; the settings screen shares
//! the open one with the rows through a context, so a row needs only its setting's key.

use dioxus::prelude::*;
use ot_app_core::Intent;
use ot_app_core::setting_inspector::{SettingInspectorInput, SettingInspectorView};

use crate::common::{Icon, send};

const ICON_LAYERS: &str = "M12 3 3 8l9 5 9-5-9-5zM3 12.5l9 5 9-5M3 17l9 5 9-5";

/// The open inspector, for the row whose button it hangs from.
#[derive(Clone, Copy)]
struct Inspector(Signal<Option<SettingInspectorView>>);

/// Share the screen's inspector with the rows under it.
pub(crate) fn use_inspector(view: Option<SettingInspectorView>) {
    let shared = use_context_provider(|| Inspector(Signal::new(None)));
    let mut signal = shared.0;
    use_effect(use_reactive!(|view| signal.set(view)));
}

fn input(input: SettingInspectorInput) {
    send(Intent::SettingInspector { input });
}

/// Give the keyboard back to the button once the popover is gone.
fn return_focus(setting: &str) {
    let key = serde_json::to_string(setting).unwrap_or_default();
    document::eval(&format!(
        "requestAnimationFrame(() => requestAnimationFrame(() => document.querySelector('.ws-layers-btn[data-setting-key=' + JSON.stringify({key}) + ']')?.focus()));"
    ));
}

/// `setting` is the key the inspector opens with, `label` the row's.
#[component]
pub(crate) fn LayersButton(setting: String, label: String) -> Element {
    // Only this row's own popover redraws it.
    let shared = try_use_context::<Inspector>();
    let key = use_memo(use_reactive!(|setting| {
        shared.and_then(|s| s.0.read().clone().filter(|view| view.key == setting))
    }));
    let open = key.read().clone();
    let expanded = open.is_some();
    let opened = setting.clone();
    let title = label.clone();
    rsx! {
        div { class: "ws-layers",
            if let Some(mixed) = crate::scope_bar::mixed(&setting) {
                span { class: "ws-mixed", "{mixed}" }
            }
            button {
                r#type: "button",
                class: "icon-btn ws-layers-btn",
                "data-setting-key": "{setting}",
                "data-tip": "Where this value comes from",
                aria_label: "Where the value of {label} comes from",
                aria_haspopup: "dialog",
                aria_expanded: "{expanded}",
                onclick: move |_| {
                    input(if expanded {
                        SettingInspectorInput::Close
                    } else {
                        SettingInspectorInput::Open {
                            key: opened.clone(),
                            label: title.clone(),
                        }
                    });
                },
                Icon { d: ICON_LAYERS }
            }
            if let Some(view) = open {
                LayersPopover { view }
            }
        }
    }
}

#[component]
fn LayersPopover(view: SettingInspectorView) -> Element {
    let close = {
        let key = view.key.clone();
        use_callback(move |()| {
            input(SettingInspectorInput::Close);
            return_focus(&key);
        })
    };
    // The popover grows when its values arrive or it asks to confirm: keep it on screen.
    let shape = (
        view.layers.len(),
        view.overrides.len(),
        view.confirm.is_some(),
        view.machines.len() + view.skipped.len(),
    );
    use_effect(use_reactive!(|shape| {
        let _ = shape;
        crate::popover_place::place_anchored();
    }));
    let reason = view.reset_disabled_reason.clone().unwrap_or_default();
    rsx! {
        div { class: "menu-backdrop", onclick: move |_| close.call(()) }
        div {
            class: "popover ws-layers-popover",
            "data-place": "anchor",
            "data-prefer": "bottom",
            role: "dialog",
            aria_label: "Where the value of {view.title} comes from",
            aria_busy: "{view.loading}",
            tabindex: "-1",
            // Tab then goes through the overrides and Reset all.
            onmounted: move |event| async move {
                let _ = event.set_focus(true).await;
            },
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    event.prevent_default();
                    event.stop_propagation();
                    close.call(());
                }
            },
            h3 { class: "h2", "{view.title}" }
            if view.loading {
                div { class: "caption", role: "status", "Loading…" }
            }
            if let Some(error) = &view.error {
                div { class: "ws-error", role: "alert", "{error}" }
            }
            if !view.machines.is_empty() || !view.skipped.is_empty() {
                MachineValues { view: view.clone() }
            }
            if !view.layers.is_empty() {
                ol { class: "ws-layer-list", aria_label: "Layers, the narrowest first",
                    for (index, layer) in view.layers.iter().enumerate() {
                        li {
                            key: "{index}",
                            class: if layer.in_effect { "ws-layer in-effect" } else { "ws-layer" },
                            aria_current: if layer.in_effect { "true" },
                            span { class: "ws-layer-name",
                                "{layer.label}"
                                if let Some(name) = &layer.name {
                                    span { class: "ws-layer-scope", " {name}" }
                                }
                            }
                            span { class: if layer.is_set { "ws-layer-value" } else { "ws-layer-value unset" },
                                "{layer.value}"
                            }
                            if layer.in_effect {
                                span { class: "ws-layer-mark", "{view.in_effect_label}" }
                            }
                        }
                    }
                }
                if let Some(note) = &view.project_note {
                    div { class: "caption", "{note}" }
                }
                div { class: "ws-overrides",
                    div { class: "popover-group-label", "{view.overrides_heading}" }
                    for row in view.overrides.iter() {
                        {
                            let key = row.key.clone();
                            let setting = view.key.clone();
                            rsx! {
                                button {
                                    key: "{row.key}",
                                    r#type: "button",
                                    class: "popover-row ws-override",
                                    aria_label: "Show {row.kind} {row.name}, {row.value}",
                                    aria_current: if row.current { "true" },
                                    onclick: move |_| {
                                        // The page's scope moves there, which closes this.
                                        send(Intent::ChooseSettingsScope { key: key.clone() });
                                        return_focus(&setting);
                                    },
                                    span { class: "ws-layer-name",
                                        "{row.kind}"
                                        span { class: "ws-layer-scope", " {row.name}" }
                                    }
                                    span { class: "ws-layer-value", "{row.value}" }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(confirm) = &view.confirm {
                div { class: "popover-footer ws-layers-confirm", role: "alertdialog", aria_label: "{confirm.message}",
                    div { class: "caption", "{confirm.message}" }
                    div { class: "ws-inline",
                        button {
                            r#type: "button",
                            class: "btn",
                            "data-slot": "button",
                            onclick: |_| input(SettingInspectorInput::CancelReset),
                            onmounted: move |event| async move {
                                let _ = event.set_focus(true).await;
                            },
                            "{confirm.cancel_label}"
                        }
                        button {
                            r#type: "button",
                            class: "btn danger ws-layers-reset",
                            "data-slot": "button",
                            onclick: |_| input(SettingInspectorInput::ConfirmReset),
                            "{confirm.confirm_label}"
                        }
                    }
                }
            } else if !view.overrides.is_empty() {
                div { class: "popover-footer",
                    button {
                        r#type: "button",
                        class: "btn ws-layers-reset",
                        "data-slot": "button",
                        disabled: !view.can_reset,
                        "data-tip": "{reason}",
                        onclick: |_| input(SettingInspectorInput::ResetAll),
                        "{view.reset_label}"
                    }
                }
            }
        }
    }
}

/// With All environments chosen: who has which value, and "Apply to all" on each.
#[component]
fn MachineValues(view: SettingInspectorView) -> Element {
    rsx! {
        ul { class: "ws-layer-list", aria_label: "Environments by value",
            for group in view.machines.iter() {
                {
                    let environment = group.environment.clone();
                    rsx! {
                        li { key: "{group.environment}", class: "ws-layer",
                            span { class: "ws-machine-names", "{group.names}" }
                            span { class: "ws-layer-value", "{group.value}" }
                            if group.can_apply {
                                button {
                                    r#type: "button",
                                    class: "btn ws-apply-all",
                                    "data-slot": "button",
                                    aria_label: "{view.apply_label}: {group.value}",
                                    onclick: move |_| input(SettingInspectorInput::ApplyToAll {
                                        environment: environment.clone(),
                                    }),
                                    "{view.apply_label}"
                                }
                            }
                        }
                    }
                }
            }
            for skipped in view.skipped.iter() {
                li { key: "{skipped}", class: "ws-layer",
                    span { class: "ws-machine-names ws-layer-scope", "{skipped}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ot_app_core::setting_inspector::{
        SettingInspectorConfirmView, SettingLayerView, SettingMachinesView, SettingOverrideView,
    };

    use super::*;

    #[test]
    fn a_button_builds_with_and_without_its_popover() {
        fn page() -> Element {
            use_inspector(None);
            rsx! {
                LayersButton { setting: "sourceControl.draft", label: "Drafts" }
                LayersPopover {
                    view: SettingInspectorView {
                        key: "sourceControl.draft".to_owned(),
                        title: "Drafts".to_owned(),
                        layers: vec![SettingLayerView {
                            label: "Project".to_owned(),
                            name: Some("Apex".to_owned()),
                            value: "On".to_owned(),
                            is_set: true,
                            in_effect: true,
                        }],
                        in_effect_label: "In effect".to_owned(),
                        project_note: Some("Two projects".to_owned()),
                        loading: false,
                        overrides_heading: "Set for 1 project".to_owned(),
                        overrides: vec![SettingOverrideView {
                            key: "project:1".to_owned(),
                            kind: "Project".to_owned(),
                            name: "Apex".to_owned(),
                            value: "On".to_owned(),
                            current: true,
                        }],
                        reset_label: "Reset all".to_owned(),
                        can_reset: true,
                        reset_disabled_reason: None,
                        confirm: Some(SettingInspectorConfirmView {
                            message: "Remove it from 1 project?".to_owned(),
                            confirm_label: "Reset 1 project".to_owned(),
                            cancel_label: "Cancel".to_owned(),
                        }),
                        error: Some("Refused".to_owned()),
                        machines: vec![SettingMachinesView {
                            environment: "this".to_owned(),
                            value: "On".to_owned(),
                            names: "MacBook, studio".to_owned(),
                            can_apply: true,
                        }],
                        skipped: vec!["attic: offline".to_owned()],
                        apply_label: "Apply to all".to_owned(),
                    },
                }
            }
        }
        VirtualDom::new(page).rebuild_in_place();
    }
}
