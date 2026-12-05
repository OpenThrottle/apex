//! A project's folders on its detail screen (OT plan a2a61f62): the root and external folders it
//! looks for repositories in, Add folder, Import workspace, Rescan, the remove confirmation and
//! the result of the last add or import. The model decides every label and what is allowed; the
//! native panels are the shell's (`FolderPanel`, `WorkspacePanel`), opened whenever a request
//! counter in the view changes.

use dioxus::prelude::*;
use ot_app_core::{FolderInput, FolderResultView, FolderRowView, Intent, ProjectFoldersView, Tone};

use crate::common::{Banner, Empty, Modal, send};
use crate::repository_sheets::{FolderPanel, WorkspacePanel};

fn folders(input: FolderInput) {
    send(Intent::ProjectFolders { input });
}

/// The folders section: heading, list, actions, and the dialogs they raise.
#[component]
pub fn ProjectFolders(view: ProjectFoldersView) -> Element {
    // The newest request already answered: a request is one panel, however often the view is drawn.
    let mut add_answered = use_signal(|| 0_u64);
    let mut import_answered = use_signal(|| 0_u64);
    let mut typed = use_signal(String::new);
    let folder_panel = try_use_context::<FolderPanel>();
    let workspace_panel = try_use_context::<WorkspacePanel>();
    use_effect(use_reactive!(|view| {
        if !view.uses_panel {
            return;
        }
        if view.add_panel_request != 0 && view.add_panel_request != *add_answered.peek() {
            add_answered.set(view.add_panel_request);
            let panel = folder_panel.clone();
            spawn(async move {
                let chosen = match panel {
                    Some(panel) => (panel.0)().await,
                    None => None,
                };
                folders(match chosen {
                    Some(path) => FolderInput::FolderChosen { path },
                    None => FolderInput::PanelCancelled,
                });
            });
        }
        if view.import_panel_request != 0 && view.import_panel_request != *import_answered.peek() {
            import_answered.set(view.import_panel_request);
            let panel = workspace_panel.clone();
            spawn(async move {
                let chosen = match panel {
                    Some(panel) => (panel.0)().await,
                    None => None,
                };
                folders(match chosen {
                    Some(path) => FolderInput::WorkspaceChosen { path },
                    None => FolderInput::PanelCancelled,
                });
            });
        }
    }));
    let add_tip = if view.can_add {
        String::new()
    } else {
        view.add_disabled_reason.clone().unwrap_or_default()
    };
    let rescan_tip = if view.can_rescan {
        String::new()
    } else {
        view.rescan_disabled_reason.clone().unwrap_or_default()
    };
    let path = typed();
    let has_path = !path.trim().is_empty();
    rsx! {
        h3 { class: "section", "Folders" }
        div { class: "folders",
            if view.loading {
                div { class: "caption", "Loading folders…" }
            } else if view.folders.is_empty() {
                Empty { text: view.empty_message.clone().unwrap_or_else(|| "No folders yet".to_owned()) }
            } else {
                ul { class: "card list", aria_label: "Project folders",
                    for row in view.folders.iter() {
                        FolderRow { key: "{row.id}", row: row.clone() }
                    }
                }
                div { class: "caption", "{view.folders_label}" }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(result) = &view.result {
                FolderResult { result: result.clone() }
            }
            if !view.uses_panel {
                // Not on the daemon's machine: no native panel, so the path is typed.
                input {
                    class: "field",
                    r#type: "text",
                    aria_label: "Folder or workspace path",
                    placeholder: "/path/to/folder or workspace.code-workspace",
                    spellcheck: "false",
                    value: "{path}",
                    oninput: move |e| typed.set(e.value()),
                }
            }
            div { class: "actions",
                button {
                    class: "btn",
                    disabled: !view.can_add || (!view.uses_panel && !has_path),
                    title: "{add_tip}",
                    onclick: {
                        let path = path.clone();
                        let uses_panel = view.uses_panel;
                        move |_| {
                            if uses_panel {
                                folders(FolderInput::AddFolder);
                            } else {
                                folders(FolderInput::FolderChosen { path: path.trim().to_owned() });
                            }
                        }
                    },
                    "Add folder"
                }
                button {
                    class: "btn",
                    disabled: !view.can_import || (!view.uses_panel && !has_path),
                    title: "{add_tip}",
                    onclick: {
                        let path = path.clone();
                        let uses_panel = view.uses_panel;
                        move |_| {
                            if uses_panel {
                                folders(FolderInput::ImportWorkspace);
                            } else {
                                folders(FolderInput::WorkspaceChosen { path: path.trim().to_owned() });
                            }
                        }
                    },
                    "Import workspace"
                }
                button {
                    class: "btn",
                    disabled: !view.can_rescan,
                    title: "{rescan_tip}",
                    onclick: move |_| folders(FolderInput::Rescan),
                    "Rescan"
                }
                if let Some(working) = &view.working {
                    span { class: "spinner", "{working}" }
                }
            }
            if !view.can_add && let Some(reason) = &view.add_disabled_reason {
                div { class: "caption", "{reason}" }
            }
            if let Some(confirm) = &view.remove_confirm {
                Modal {
                    title: "Remove folder".to_owned(),
                    small: true,
                    onclose: move |()| folders(FolderInput::CancelRemoveFolder),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            class: "btn",
                            onclick: move |_| folders(FolderInput::CancelRemoveFolder),
                            "Cancel"
                        }
                        button {
                            class: "btn danger",
                            onclick: move |_| folders(FolderInput::ConfirmRemoveFolder),
                            "{confirm.confirm_label}"
                        }
                    },
                    div { class: "row-title", "{confirm.path}" }
                    p { class: "para", "{confirm.message}" }
                }
            }
        }
    }
}

#[component]
fn FolderRow(row: FolderRowView) -> Element {
    let id = row.id.clone();
    let tip = if row.can_remove {
        String::new()
    } else {
        row.remove_disabled_reason.clone().unwrap_or_default()
    };
    rsx! {
        li { class: "row compact split",
            div { class: "row-main",
                div { class: "row-title", title: "{row.path}",
                    span { class: "mono", "{row.path}" }
                    span { class: "tag", "{row.kind_label}" }
                }
                if let Some(label) = &row.repositories_label {
                    div { class: "row-sub", "{label}" }
                }
            }
            button {
                class: "btn danger",
                disabled: !row.can_remove,
                title: "{tip}",
                aria_label: "Remove folder {row.path}",
                onclick: move |_| folders(FolderInput::RemoveFolder { folder_id: id.clone() }),
                "Remove"
            }
        }
    }
}

/// What the last add or import did: its summary, the folders it refused and its warnings.
#[component]
fn FolderResult(result: FolderResultView) -> Element {
    rsx! {
        div { class: "card pad folder-result", role: "status",
            div { class: "row-title", "{result.title}" }
            p { class: "para", "{result.summary}" }
            if !result.refused.is_empty() {
                ul { class: "folder-refused",
                    for refusal in result.refused.iter() {
                        li { key: "{refusal.path}",
                            span { class: "mono", "{refusal.path}" }
                            span { class: "caption warn", "{refusal.reason}" }
                        }
                    }
                }
            }
            for warning in result.warnings.iter() {
                div { class: "caption warn", "{warning}" }
            }
            div { class: "actions",
                button { class: "btn", onclick: move |_| folders(FolderInput::DismissResult), "Dismiss" }
            }
        }
    }
}
