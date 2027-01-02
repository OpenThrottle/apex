//! The Repositories screen's Add menu and its sheets (Add folder, Clone, New project) and a
//! repository's Publish sheet. The model decides every label, what is enabled and why not; these
//! views draw it and send the user's inputs back.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use dioxus::prelude::*;
use ot_app_core::{
    AddAction, AddActionView, AddFolderView, AddRepositoryInput, AddRepositoryView,
    AlreadyClonedView, CloneProgressView, CloneView, FolderBrowserView, ForgeTabView,
    InitialiseView, Intent, NewProjectView, OwnerChoiceView, PublishIncompleteView, PublishInput,
    PublishView, Tone,
};

use crate::common::{Banner, Modal, Progress, Switch, open_url, send};

/// The platform's native folder panel (Add folder on the machine the daemon runs on). The shell
/// supplies one; without it the sheet reports the panel as dismissed.
#[derive(Clone)]
pub struct FolderPanel(pub Arc<dyn Fn() -> PanelFuture + Send + Sync>);

/// What a panel resolves to: the folder picked, or `None` when it was dismissed.
pub type PanelFuture = Pin<Box<dyn Future<Output = Option<String>> + Send>>;

/// The platform's native file panel for a `.code-workspace` file (a project's Import workspace),
/// shaped like [`FolderPanel`]: it resolves to the file picked, or `None` when dismissed (OT plan
/// a2a61f62).
#[derive(Clone)]
pub struct WorkspacePanel(pub Arc<dyn Fn() -> PanelFuture + Send + Sync>);

impl PartialEq for WorkspacePanel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for WorkspacePanel {}

impl std::fmt::Debug for WorkspacePanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WorkspacePanel")
    }
}

impl PartialEq for FolderPanel {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for FolderPanel {}

impl std::fmt::Debug for FolderPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("FolderPanel")
    }
}

fn add(input: AddRepositoryInput) {
    send(Intent::AddRepository { input });
}

fn publish(input: PublishInput) {
    send(Intent::Publish { input });
}

/// The Add button and its menu: one entry per action, a disabled one saying why on hover.
#[component]
pub fn AddMenu(actions: Vec<AddActionView>) -> Element {
    let mut open = use_signal(|| false);
    rsx! {
        div { class: "add-menu",
            button {
                class: "btn primary",
                "data-slot": "button",
                aria_haspopup: "menu",
                aria_expanded: "{open()}",
                onclick: move |_| open.toggle(),
                "Add"
            }
            if open() {
                div { class: "menu-backdrop", onclick: move |_| open.set(false) }
                div { class: "menu", role: "menu",
                    for item in actions.iter().cloned() {
                        button {
                            key: "{item.label}",
                            role: "menuitem",
                            disabled: !item.enabled,
                            "data-tip": item.disabled_reason.clone().unwrap_or_default(),
                            onclick: move |_| {
                                open.set(false);
                                add(AddRepositoryInput::Open { action: item.action });
                            },
                            span { class: "menu-label", "{item.label}" }
                        }
                    }
                }
            }
        }
    }
}

/// The empty list's actions, as buttons.
#[component]
pub fn EmptyActions(actions: Vec<AddActionView>) -> Element {
    rsx! {
        div { class: "actions centered",
            for item in actions.iter().cloned() {
                crate::common::ActionButton {
                    key: "{item.label}",
                    label: item.label.clone(),
                    primary: item.action == AddAction::AddFolder,
                    enabled: item.enabled,
                    reason: item.disabled_reason.clone(),
                    onclick: move |()| add(AddRepositoryInput::Open { action: item.action }),
                }
            }
        }
    }
}

/// The open Add sheet.
#[component]
pub fn AddSheet(view: AddRepositoryView) -> Element {
    match view {
        AddRepositoryView::AddFolder { view } => rsx! { AddFolderSheet { view } },
        AddRepositoryView::Clone { view } => rsx! { CloneSheet { view } },
        AddRepositoryView::NewProject { view } => rsx! { NewProjectSheet { view } },
    }
}

fn close_add() {
    add(AddRepositoryInput::Close);
}

#[component]
fn AddFolderSheet(view: AddFolderView) -> Element {
    // The newest panel request already answered: a request is one panel, however often the view
    // is drawn.
    let mut answered = use_signal(|| 0_u64);
    let panel = try_use_context::<FolderPanel>();
    use_effect(use_reactive!(|view| {
        if !view.uses_panel || view.panel_request == 0 || view.panel_request == *answered.peek() {
            return;
        }
        answered.set(view.panel_request);
        let panel = panel.clone();
        spawn(async move {
            let chosen = match panel {
                Some(panel) => (panel.0)().await,
                None => None,
            };
            add(match chosen {
                Some(path) => AddRepositoryInput::FolderChosen { path },
                None => AddRepositoryInput::FolderPanelCancelled,
            });
        });
    }));
    rsx! {
        Modal {
            title: view.title.clone(),
            onclose: move |()| close_add(),
            footer: rsx! {
                if view.adding {
                    span { class: "spinner", "Working…" }
                }
                span { class: "spacer" }
                button { class: "btn", "data-slot": "button", onclick: move |_| close_add(), "Cancel" }
                if let Some(browser) = &view.browser {
                    {
                        let path = browser.path.clone();
                        rsx! {
                            button {
                                class: "btn primary",
                                "data-slot": "button",
                                disabled: !browser.can_choose || view.adding || view.initialise.is_some(),
                                onclick: move |_| add(AddRepositoryInput::FolderChosen { path: path.clone() }),
                                "{browser.choose_label}"
                            }
                        }
                    }
                }
            },
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(initialise) = &view.initialise {
                Initialise { view: initialise.clone(), busy: view.adding }
            } else if let Some(browser) = &view.browser {
                FolderBrowser { view: browser.clone() }
            }
        }
    }
}

#[component]
fn Initialise(view: InitialiseView, busy: bool) -> Element {
    rsx! {
        div { class: "form",
            div { class: "row-title", "{view.path}" }
            p { class: "para", {crate::os_words::words(&view.message)} }
            div { class: "actions",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: busy,
                    onclick: move |_| add(AddRepositoryInput::ConfirmInitialise),
                    "{view.confirm_label}"
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    disabled: busy,
                    onclick: move |_| add(AddRepositoryInput::CancelInitialise),
                    "{view.cancel_label}"
                }
            }
        }
    }
}

#[component]
fn FolderBrowser(view: FolderBrowserView) -> Element {
    rsx! {
        div { class: "form",
            div { class: "browser-path",
                if let Some(parent) = view.parent.clone() {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        aria_label: "Parent folder",
                        onclick: move |_| add(AddRepositoryInput::BrowseTo { path: Some(parent.clone()) }),
                        "‹"
                    }
                }
                span { class: "mono path", "{view.path}" }
                if view.loading {
                    span { class: "spinner", "Working…" }
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if view.entries.is_empty() {
                if let Some(label) = &view.empty_label {
                    div { class: "empty", {crate::os_words::words(&label)} }
                }
            } else {
                ul { class: "card list browser",
                    for entry in view.entries.iter().cloned() {
                        li { key: "{entry.path}",
                            button {
                                class: "row compact",
                                disabled: !entry.can_open,
                                "data-tip": entry.error.clone().unwrap_or_default(),
                                onclick: {
                                    let path = entry.path.clone();
                                    move |_| add(AddRepositoryInput::BrowseTo { path: Some(path.clone()) })
                                },
                                div { class: "row-main",
                                    div { class: if entry.hidden { "row-title muted" } else { "row-title" },
                                        "{entry.name}"
                                        if let Some(note) = &entry.note {
                                            span { class: "tag", "{note}" }
                                        }
                                    }
                                    if let Some(error) = &entry.error {
                                        div { class: "row-sub error", "{error}" }
                                    }
                                }
                                div { class: "row-trailing", "›" }
                            }
                        }
                    }
                }
            }
            if view.truncated && let Some(label) = &view.truncated_label {
                div { class: "caption", {crate::os_words::words(&label)} }
            }
        }
    }
}

/// Forge tabs, with `no_remote` as a first choice for a flow that may stay local.
#[component]
fn ForgeTabs(
    forges: Vec<ForgeTabView>,
    loading: bool,
    no_remote: Option<(String, bool)>,
    onpick: EventHandler<Option<String>>,
) -> Element {
    rsx! {
        div { class: "form-field",
            div { class: "segmented", role: "radiogroup", aria_label: "Forge",
                if let Some((label, selected)) = no_remote {
                    button {
                        class: if selected { "seg selected" } else { "seg" },
                        role: "radio",
                        aria_checked: "{selected}",
                        onclick: move |_| onpick.call(None),
                        "{label}"
                    }
                }
                for forge in forges.iter().cloned() {
                    // The wrapper carries the reason: a disabled button takes no hover of its own.
                    span {
                        key: "{forge.id}",
                        class: "seg-tip",
                        "data-tip": forge.reason.clone().unwrap_or_default(),
                        button {
                            class: if forge.selected { "seg selected" } else { "seg" },
                            role: "radio",
                            aria_checked: "{forge.selected}",
                            disabled: !forge.enabled,
                            onclick: {
                                let id = forge.id.clone();
                                move |_| onpick.call(Some(id.clone()))
                            },
                            "{forge.name}"
                        }
                    }
                }
            }
            if loading {
                span { class: "spinner", "Working…" }
            }
        }
    }
}

/// The owner picker: `all` is Clone's "All owners" entry, which selects `None`.
#[component]
fn OwnerPicker(
    owners: Vec<OwnerChoiceView>,
    loading: bool,
    all: Option<String>,
    onpick: EventHandler<Option<String>>,
) -> Element {
    if owners.is_empty() && !loading {
        return rsx! {};
    }
    let none_selected = owners.iter().all(|owner| !owner.selected);
    rsx! {
        div { class: "form-field",
            select {
                class: "field picker full",
                aria_label: "Owner",
                onchange: move |e| {
                    let value = e.value();
                    onpick.call((!value.is_empty()).then_some(value));
                },
                if let Some(label) = all {
                    option { value: "", selected: none_selected, "{label}" }
                }
                for owner in owners.iter() {
                    option { key: "{owner.id}", value: "{owner.id}", selected: owner.selected, "{owner.label}" }
                }
            }
            if loading {
                span { class: "spinner", "Working…" }
            }
        }
    }
}

#[component]
fn Incomplete(view: PublishIncompleteView, can_open: bool, on_retry: EventHandler<()>) -> Element {
    let web_url = view.web_url.clone();
    rsx! {
        div { class: "incomplete",
            Banner { text: view.message.clone(), tone: Tone::Warning }
            if !view.finished.is_empty() {
                ul { class: "steps",
                    for step in view.finished.iter() {
                        li { key: "{step}", "✓ {step}" }
                    }
                }
            }
            div { class: "actions",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_retry,
                    onclick: move |_| on_retry.call(()),
                    if view.retrying {
                        "Working…"
                    } else {
                        "{view.retry_label}"
                    }
                }
                if can_open {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| add(AddRepositoryInput::OpenExisting),
                        "{view.open_label}"
                    }
                }
                if let Some(url) = web_url {
                    button { class: "btn", "data-slot": "button", onclick: move |_| open_url(&url), "Open on the web" }
                }
            }
        }
    }
}

#[component]
fn CloneSheet(view: CloneView) -> Element {
    let running = view.progress.is_some();
    rsx! {
        Modal {
            title: view.title.clone(),
            onclose: move |()| close_add(),
            footer: rsx! {
                if let Some(reason) = view.clone_disabled_reason.clone().filter(|_| !view.can_clone) {
                    span { class: "caption modal-reason", {crate::os_words::words(&reason)} }
                }
                span { class: "spacer" }
                button { class: "btn", "data-slot": "button", onclick: move |_| close_add(), "Cancel" }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_clone,
                    onclick: move |_| add(AddRepositoryInput::StartClone),
                    "{view.clone_label}"
                }
            },
            div { class: "form",
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(already) = &view.already {
                    Already { view: already.clone() }
                }
                ForgeTabs {
                    forges: view.forges.clone(),
                    loading: view.forges_loading,
                    no_remote: None,
                    onpick: move |forge| add(AddRepositoryInput::SelectForge { forge }),
                }
                OwnerPicker {
                    owners: view.owners.clone(),
                    loading: false,
                    all: Some(view.all_owners_label.clone()),
                    onpick: move |owner| add(AddRepositoryInput::SelectOwner { owner }),
                }
                input {
                    class: "field",
                    aria_label: "Search",
                    placeholder: "Search",
                    disabled: running,
                    initial_value: "{view.query}",
                    oninput: move |e| add(AddRepositoryInput::SetQuery { text: e.value() }),
                }
                if view.results_loading {
                    span { class: "spinner", "Working…" }
                }
                if view.results.is_empty() {
                    if let Some(message) = &view.results_message {
                        div { class: "caption", {crate::os_words::words(&message)} }
                    }
                } else {
                    ul { class: "card list results", role: "radiogroup", aria_label: "Repositories",
                        for result in view.results.iter().cloned() {
                            li { key: "{result.full_name}",
                                button {
                                    class: "row compact",
                                    role: "radio",
                                    aria_checked: "{result.selected}",
                                    disabled: running,
                                    onclick: {
                                        let owner = result.owner.clone();
                                        let name = result.name.clone();
                                        move |_| add(AddRepositoryInput::PickRepository { owner: owner.clone(), name: name.clone() })
                                    },
                                    div { class: "row-main", div { class: "row-title", "{result.full_name}" } }
                                    div { class: "row-trailing", "{result.visibility_label}" }
                                }
                            }
                        }
                    }
                }
                label { class: "form-field",
                    span { class: "field-label", "URL" }
                    input {
                        class: "field",
                        disabled: running,
                        initial_value: "{view.url}",
                        oninput: move |e| add(AddRepositoryInput::SetUrl { text: e.value() }),
                    }
                }
                Destination { value: view.destination.clone(), is_default: view.destination_is_default, disabled: running }
                if let Some(progress) = &view.progress {
                    Cloning { view: progress.clone() }
                }
            }
        }
    }
}

#[component]
fn Destination(value: String, is_default: bool, disabled: bool) -> Element {
    rsx! {
        label { class: "form-field",
            span { class: "field-label", "Destination" }
            input {
                class: "field mono",
                disabled,
                // A default shows as the placeholder, so an empty box means "the default".
                placeholder: "{value}",
                initial_value: if is_default { String::new() } else { value.clone() },
                oninput: move |e| add(AddRepositoryInput::SetDestination { text: e.value() }),
            }
        }
    }
}

#[component]
fn Cloning(view: CloneProgressView) -> Element {
    let output = view.output.join("\n");
    let tone = if view.failed {
        Tone::Danger
    } else {
        Tone::Active
    };
    rsx! {
        div { class: "clone-progress",
            div { class: if view.failed { "row-title error" } else { "row-title" }, "{view.phase}" }
            if let Some(percent) = view.percent {
                Progress { value: f32::from(percent) / 100.0, tone }
            }
            if !view.output.is_empty() {
                pre { class: "log mono", "{output}" }
            }
            if view.can_cancel || view.cancelling {
                div { class: "actions",
                    button {
                        class: "btn",
                        "data-slot": "button",
                        disabled: !view.can_cancel || view.cancelling,
                        onclick: move |_| add(AddRepositoryInput::CancelClone),
                        "Cancel clone"
                    }
                }
            }
        }
    }
}

#[component]
fn Already(view: AlreadyClonedView) -> Element {
    rsx! {
        div { class: "incomplete",
            Banner { text: view.message.clone(), tone: Tone::Warning }
            div { class: "row-sub mono path", "{view.path}" }
            div { class: "actions",
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    onclick: move |_| add(AddRepositoryInput::OpenExisting),
                    "{view.open_label}"
                }
            }
        }
    }
}

#[component]
fn NewProjectSheet(view: NewProjectView) -> Element {
    let no_remote = Some((view.no_remote_label.clone(), view.forge.is_none()));
    let remote = view.forge.is_some();
    rsx! {
        Modal {
            title: view.title.clone(),
            onclose: move |()| close_add(),
            footer: rsx! {
                if let Some(reason) = view.create_disabled_reason.clone().filter(|_| !view.can_create) {
                    span { class: "caption modal-reason", {crate::os_words::words(&reason)} }
                }
                span { class: "spacer" }
                button { class: "btn", "data-slot": "button", disabled: view.creating, onclick: move |_| close_add(), "Cancel" }
                if view.incomplete.is_none() {
                    button {
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !view.can_create || view.creating,
                        onclick: move |_| add(AddRepositoryInput::CreateProject),
                        if view.creating {
                            "Working…"
                        } else {
                            "{view.create_label}"
                        }
                    }
                }
            },
            div { class: "form",
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(incomplete) = &view.incomplete {
                    Incomplete {
                        view: incomplete.clone(),
                        can_open: true,
                        on_retry: move |()| add(AddRepositoryInput::RetryPublish),
                    }
                } else {
                    label { class: "form-field",
                        span { class: "field-label", "Name" }
                        input {
                            class: "field",
                            autofocus: true,
                            initial_value: "{view.name}",
                            oninput: move |e| add(AddRepositoryInput::SetName { text: e.value() }),
                        }
                    }
                    Destination { value: view.destination.clone(), is_default: view.destination_is_default, disabled: view.creating }
                    ForgeTabs {
                        forges: view.forges.clone(),
                        loading: view.forges_loading,
                        no_remote,
                        onpick: move |forge| add(AddRepositoryInput::SelectForge { forge }),
                    }
                    if remote {
                        OwnerPicker {
                            owners: view.owners.clone(),
                            loading: view.owners_loading,
                            all: None,
                            onpick: move |owner| add(AddRepositoryInput::SelectOwner { owner }),
                        }
                        div { class: "switch-row",
                            Switch {
                                label: view.private_label.clone(),
                                on: view.private,
                                enabled: !view.creating,
                                reason: None,
                                onchange: move |private| add(AddRepositoryInput::SetPrivate { private }),
                            }
                            span { "{view.private_label}" }
                        }
                    }
                }
            }
        }
    }
}

/// A repository's Publish button, and its sheet while open.
#[component]
pub fn PublishButton(view: PublishView) -> Element {
    rsx! {
        div { class: "action",
            button { class: "btn primary", "data-slot": "button", onclick: move |_| publish(PublishInput::Open), "{view.button_label}" }
        }
        if view.open {
            PublishSheet { view }
        }
    }
}

#[component]
fn PublishSheet(view: PublishView) -> Element {
    rsx! {
        Modal {
            title: view.title.clone(),
            onclose: move |()| publish(PublishInput::Close),
            footer: rsx! {
                if let Some(reason) = view.submit_disabled_reason.clone().filter(|_| !view.can_submit) {
                    span { class: "caption modal-reason", {crate::os_words::words(&reason)} }
                }
                span { class: "spacer" }
                button { class: "btn", "data-slot": "button", disabled: view.publishing, onclick: move |_| publish(PublishInput::Close), "Cancel" }
                if view.incomplete.is_none() {
                    button {
                        class: "btn primary",
                        "data-slot": "button",
                        disabled: !view.can_submit || view.publishing,
                        onclick: move |_| publish(PublishInput::Submit),
                        if view.publishing {
                            "Working…"
                        } else {
                            "{view.submit_label}"
                        }
                    }
                }
            },
            div { class: "form",
                if let Some(error) = &view.error {
                    Banner { text: error.clone(), tone: Tone::Danger }
                }
                if let Some(incomplete) = &view.incomplete {
                    Incomplete {
                        view: incomplete.clone(),
                        can_open: false,
                        on_retry: move |()| publish(PublishInput::Submit),
                    }
                } else {
                    ForgeTabs {
                        forges: view.forges.clone(),
                        loading: view.forges_loading,
                        no_remote: None,
                        onpick: move |forge: Option<String>| {
                            if let Some(forge) = forge {
                                publish(PublishInput::SelectForge { forge });
                            }
                        },
                    }
                    OwnerPicker {
                        owners: view.owners.clone(),
                        loading: view.owners_loading,
                        all: None,
                        onpick: move |owner| publish(PublishInput::SelectOwner { owner }),
                    }
                    label { class: "form-field",
                        span { class: "field-label", "Name" }
                        input {
                            class: "field",
                            initial_value: "{view.name}",
                            oninput: move |e| publish(PublishInput::SetName { text: e.value() }),
                        }
                    }
                    div { class: "switch-row",
                        Switch {
                            label: view.private_label.clone(),
                            on: view.private,
                            enabled: !view.publishing,
                            reason: None,
                            onchange: move |private| publish(PublishInput::SetPrivate { private }),
                        }
                        span { "{view.private_label}" }
                    }
                }
            }
        }
    }
}
