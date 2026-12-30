//! A project's context (plan 3ec070a7): the Specs, Designs and Threads on the project page's
//! Context tab, the sheet that adds and edits one, and the "Add to project context" dialog a
//! thread's menu opens. The model decides every label and what is allowed; a drag is a shortcut
//! for the row menu's Move up and Move down.

use dioxus::html::FileData;
use dioxus::prelude::*;
use ot_app_core::{
    ContextAttachInput, ContextAttachView, ContextGroupView, ContextInput, ContextKind,
    ContextRowView, ContextSheetView, ContextSourceKind, Intent, ProjectContextView, StepDirection,
    Tone,
};

use crate::avatar;
use crate::badge::{Badge, BadgeSize};
use crate::common::{Banner, Checkbox, Icon, Modal, Pill, Segmented, Switch, send};
use crate::context_preview::ContextPreview;
use crate::drop_zone::use_drop_zone;

const ICON_MORE: &str = "M5 12h.01M12 12h.01M19 12h.01";

fn context(input: ContextInput) {
    send(Intent::ProjectContext { input });
}

fn attach(input: ContextAttachInput) {
    send(Intent::ContextAttach { input });
}

/// The item a drag holds, and its kind: it drops only among its own.
type Held = Signal<Option<(ContextKind, String)>>;

/// A picture's preview for the sheet: the picture a drop or the file input just filled in. The
/// model never hands pixels back, and a drop can arrive before the sheet is drawn.
pub(crate) static PICTURE_PREVIEW: GlobalSignal<Option<String>> = Signal::global(|| None);

/// How many other files the drop that filled the sheet left out ("1 other file was not added.").
/// The tab sets it before it opens the sheet, so the sheet shows it; the sheet clears it when it
/// closes or another drag starts.
static DROP_NOTE: GlobalSignal<Option<String>> = Signal::global(|| None);

/// What a drop on the tab or a sheet came to: the file to use, ready to put in a sheet.
enum Dropped {
    Design { bytes: Vec<u8>, data_url: String },
    Spec { title: String, body: String },
}

/// Reads the dropped files, judges each by its bytes and picks the first usable one. The error is
/// the sentence to show; the `Ok` note says how many others were left out.
async fn route(files: Vec<FileData>) -> Result<(Dropped, Option<String>), String> {
    const TOO_LARGE: &str = "That file is too large to read.";
    let mut kinds = Vec::with_capacity(files.len());
    let mut contents = Vec::with_capacity(files.len());
    for file in &files {
        if file.size() > ot_file_drop::decode::MAX_INPUT_BYTES as u64 {
            kinds.push(ot_file_drop::Kind::Refused(TOO_LARGE));
            contents.push(Vec::new());
            continue;
        }
        let bytes = file
            .read_bytes()
            .await
            .map(|bytes| bytes.to_vec())
            .unwrap_or_default();
        kinds.push(ot_file_drop::classify(&file.name(), &bytes));
        contents.push(bytes);
    }
    match ot_file_drop::pick(&kinds) {
        ot_file_drop::Pick::Nothing => Err(String::new()),
        ot_file_drop::Pick::Refuse(message) => Err(message.to_owned()),
        ot_file_drop::Pick::Use { index, .. } => {
            let names: Vec<String> = files.iter().map(FileData::name).collect();
            let left_out: Vec<(&str, &ot_file_drop::Kind)> = names
                .iter()
                .zip(&kinds)
                .enumerate()
                .filter(|(i, _)| *i != index)
                .map(|(_, (name, kind))| (name.as_str(), kind))
                .collect();
            let note = ot_file_drop::skipped_note(&left_out);
            match kinds.swap_remove(index) {
                ot_file_drop::Kind::Text { title, body } => {
                    Ok((Dropped::Spec { title, body }, note))
                }
                _ => {
                    let bytes = contents.swap_remove(index);
                    let picture = crate::runtime()
                        .spawn_blocking(move || crate::avatar::prepare_design(&bytes))
                        .await
                        .map_err(|_| "That image could not be prepared.".to_owned())??;
                    let data_url = picture.data_url();
                    Ok((
                        Dropped::Design {
                            bytes: picture.bytes,
                            data_url,
                        },
                        note,
                    ))
                }
            }
        }
    }
}

/// The Context tab: the three groups. The whole tab takes a dropped file: a picture opens Add
/// design, a Markdown or text file opens Add spec. While a sheet is open it takes the drop itself.
#[component]
pub(crate) fn ProjectContext(view: ProjectContextView) -> Element {
    let held: Held = use_signal(|| None);
    let menu = use_signal(|| None::<String>);
    let zone = use_drop_zone();
    let mut refusal = use_signal(|| None::<String>);
    let sheet_open = view.sheet.is_some();
    let enabled = view.can_add && !sheet_open;
    // A sheet opening clears the tab's refusal; a drop's note moves into the sheet (`DROP_NOTE`).
    use_effect(use_reactive!(|sheet_open| {
        if sheet_open {
            refusal.set(None);
        }
    }));
    rsx! {
        section {
            class: zone.class("ctx"),
            "data-text-menu": "true",
            aria_label: "Project context",
            // A file from Finder; a drag that began on one of the rows is a move, not this.
            ondragover: move |event: DragEvent| {
                zone.over(&event, enabled && held.peek().is_none());
                if refusal.peek().is_some() {
                    refusal.set(None);
                }
            },
            ondragleave: move |_| zone.leave(),
            ondrop: move |event: DragEvent| {
                if held.peek().is_some() {
                    zone.leave();
                    return;
                }
                let Some(files) = zone.dropped(&event, enabled) else {
                    return;
                };
                spawn(async move {
                    match route(files).await {
                        Ok((dropped, skipped)) => {
                            refusal.set(None);
                            *DROP_NOTE.write() = skipped;
                            match dropped {
                                Dropped::Design { bytes, data_url } => {
                                    *PICTURE_PREVIEW.write() = Some(data_url);
                                    context(ContextInput::OpenAdd { kind: ContextKind::Design });
                                    context(ContextInput::SetImage { bytes });
                                }
                                Dropped::Spec { title, body } => {
                                    context(ContextInput::OpenAdd { kind: ContextKind::Spec });
                                    context(ContextInput::SetTitle { text: title });
                                    context(ContextInput::SetBody { text: body });
                                }
                            }
                        }
                        Err(message) if message.is_empty() => {}
                        Err(message) => refusal.set(Some(message)),
                    }
                });
            },
            p { class: "pg-muted ctx-intro",
                "What every plan in this project starts from. Specs come first in a plan's prompts, then designs, then threads, each in this order."
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
            if let Some(message) = refusal() {
                div { class: "ctx-error", role: "alert", "{message}" }
            }
            if view.loading {
                span { class: "spinner", "Loading context…" }
            } else {
                for group in view.groups.iter() {
                    Group {
                        key: "{group.label}",
                        group: group.clone(),
                        can_add: view.can_add,
                        add_disabled_reason: view.add_disabled_reason.clone(),
                        held,
                        menu,
                    }
                }
            }
        }
    }
}

/// The sheet and the delete question, drawn at the page's root: the main column is a CSS
/// container, which would hold a fixed overlay inside it.
#[component]
pub(crate) fn ContextDialogs(view: ProjectContextView) -> Element {
    rsx! {
            if let Some(sheet) = &view.sheet {
                Sheet { key: "{sheet.seq}", view: sheet.clone() }
            }
            if let Some(confirm) = &view.delete_confirm {
                Modal {
                    title: confirm.title.clone(),
                    small: true,
                    onclose: move |()| context(ContextInput::CancelDelete),
                    footer: rsx! {
                        span { class: "spacer" }
                        button {
                            class: "btn",
                            "data-slot": "button",
                            onclick: move |_| context(ContextInput::CancelDelete),
                            "Cancel"
                        }
                        button {
                            class: "btn danger",
                            "data-slot": "button",
                            onclick: move |_| context(ContextInput::ConfirmDelete),
                            "{confirm.confirm_label}"
                        }
                    },
                    p { class: "para", "{confirm.message}" }
                }
            }
    }
}

#[component]
fn Group(
    group: ContextGroupView,
    can_add: bool,
    add_disabled_reason: Option<String>,
    held: Held,
    menu: Signal<Option<String>>,
) -> Element {
    let mut held = held;
    let kind = group.kind;
    let drop_class = if held
        .read()
        .as_ref()
        .is_some_and(|(dragged, _)| *dragged == kind)
    {
        "ctx-rows droppable"
    } else {
        "ctx-rows"
    };
    rsx! {
        section { class: "pg-card ctx-group", aria_label: "{group.label}",
            div { class: "pg-card-head",
                h2 { class: "pg-card-title", "{group.label}" }
                span { class: "pg-muted", "{group.count}" }
                span { class: "spacer" }
                button {
                    r#type: "button",
                    class: "link",
                    disabled: !can_add,
                    "data-tip": add_disabled_reason.unwrap_or_default(),
                    onclick: move |_| context(ContextInput::OpenAdd { kind }),
                    "{group.add_label}"
                }
            }
            div {
                class: "{drop_class}",
                // Past the rows: to the end of the group.
                ondragover: move |event: DragEvent| {
                    if held.peek().as_ref().is_some_and(|(dragged, _)| *dragged == kind) {
                        event.prevent_default();
                    }
                },
                ondrop: move |event: DragEvent| {
                    // Not our own row: a file from Finder, left for the tab to take.
                    if held.peek().is_none() {
                        return;
                    }
                    event.prevent_default();
                    event.stop_propagation();
                    if let Some((dragged, item_id)) = held.write().take()
                        && dragged == kind
                    {
                        context(ContextInput::Move { item_id, before: None });
                    }
                },
                if group.rows.is_empty() {
                    span { class: "pg-muted ctx-empty", "{group.empty_label}" }
                }
                for row in group.rows.iter() {
                    Row { key: "{row.id}", row: row.clone(), kind, held, menu }
                }
            }
        }
    }
}

/// One item: its title over where it comes from, its badges ("Added by agent" first),
/// "Feed into plans" and the menu.
#[component]
fn Row(
    row: ContextRowView,
    kind: ContextKind,
    held: Held,
    menu: Signal<Option<String>>,
) -> Element {
    let mut held = held;
    let mut menu = menu;
    let id = row.id.clone();
    let menu_open = menu.read().as_deref() == Some(id.as_str());
    let dragged = held.read().as_ref().is_some_and(|(_, item)| *item == id);
    let class = match (dragged, row.feeds_plans, row.preview.is_some()) {
        (true, _, _) => "ctx-row dragged",
        (false, true, false) => "ctx-row",
        (false, false, false) => "ctx-row off",
        (false, true, true) => "ctx-row has-preview",
        (false, false, true) => "ctx-row off has-preview",
    };
    let detail = match &row.detail {
        Some(detail) => format!("{} \u{b7} {detail}", row.source_label),
        None => row.source_label.clone(),
    };
    rsx! {
        div {
            class: "{class}",
            draggable: row.can_edit,
            ondragstart: {
                let id = id.clone();
                move |event: DragEvent| {
                    let _ = event.data_transfer().set_data("text/plain", &id);
                    event.data_transfer().set_effect_allowed("move");
                    held.set(Some((kind, id.clone())));
                }
            },
            ondragend: move |_| held.set(None),
            ondragover: move |event: DragEvent| {
                if held.peek().as_ref().is_some_and(|(dragged, _)| *dragged == kind) {
                    event.prevent_default();
                }
            },
            ondrop: {
                let id = id.clone();
                move |event: DragEvent| {
                    // Not our own row: a file from Finder, left for the tab to take.
                    if held.peek().is_none() {
                        return;
                    }
                    event.prevent_default();
                    event.stop_propagation();
                    if let Some((dragged, item_id)) = held.write().take()
                        && dragged == kind
                    {
                        context(ContextInput::Move { item_id, before: Some(id.clone()) });
                    }
                }
            },
            button {
                r#type: "button",
                class: "ctx-row-main",
                disabled: !row.can_edit,
                "data-tip": row.disabled_reason.clone().unwrap_or_default(),
                onclick: {
                    let item_id = id.clone();
                    move |_| context(ContextInput::OpenEdit { item_id: item_id.clone() })
                },
                span { class: "ctx-row-title", "{row.title}" }
                span { class: "ctx-row-detail", "{detail}" }
                if let Some(problem) = &row.problem {
                    span { class: "ctx-row-detail error", "{problem}" }
                }
            }
            span { class: "ctx-row-badges",
                if let Some(added_by) = &row.added_by {
                    Pill { label: added_by.clone(), tone: Tone::Neutral }
                }
                for badge in row.badges.iter() {
                    Pill { key: "{badge.label}", label: badge.label.clone(), tone: badge.tone }
                }
            }
            span { class: "ctx-row-feed",
                span { class: "pg-muted", aria_hidden: "true", "Feed into plans" }
                Switch {
                    label: format!("Feed {} into plans", row.title),
                    on: row.feeds_plans,
                    enabled: row.can_edit,
                    reason: row.disabled_reason.clone(),
                    onchange: {
                        let item_id = id.clone();
                        move |on| context(ContextInput::SetItemFeedsPlans { item_id: item_id.clone(), on })
                    },
                }
            }
            span { class: "ctx-row-more",
                button {
                    r#type: "button",
                    class: "icon-btn",
                    aria_label: "Actions for {row.title}",
                    aria_haspopup: "menu",
                    aria_expanded: "{menu_open}",
                    onclick: {
                        let id = id.clone();
                        move |_| menu.set(if menu_open { None } else { Some(id.clone()) })
                    },
                    Icon { d: ICON_MORE }
                }
                if menu_open {
                    RowMenu { row: row.clone(), menu }
                }
            }
            if let Some(preview) = row.preview.clone() {
                ContextPreview { preview }
            }
        }
    }
}

#[component]
fn RowMenu(row: ContextRowView, menu: Signal<Option<String>>) -> Element {
    let mut menu = menu;
    let mut choose = move |input: ContextInput| {
        menu.set(None);
        context(input);
    };
    let id = row.id.clone();
    let step = |direction| ContextInput::MoveBy {
        item_id: id.clone(),
        direction,
    };
    let (up, down) = (step(StepDirection::Previous), step(StepDirection::Next));
    let edit = ContextInput::OpenEdit {
        item_id: id.clone(),
    };
    let refresh = ContextInput::Refresh {
        item_id: id.clone(),
    };
    let cancel = ContextInput::CancelRefresh {
        item_id: id.clone(),
    };
    let delete = ContextInput::AskDelete {
        item_id: id.clone(),
    };
    rsx! {
        div { class: "menu-backdrop", onclick: move |_| menu.set(None) }
        div {
            class: "menu",
            role: "menu",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    menu.set(None);
                }
            },
            button {
                role: "menuitem",
                disabled: !row.can_edit,
                onclick: move |_| choose(edit.clone()),
                span { class: "menu-label", "Edit" }
            }
            if let Some(open) = &row.open {
                button {
                    role: "menuitem",
                    onclick: {
                        let intent = open.intent.clone();
                        move |_| {
                            menu.set(None);
                            send(intent.clone());
                        }
                    },
                    span { class: "menu-label", "{open.label}" }
                }
            }
            if row.can_cancel_refresh {
                button {
                    role: "menuitem",
                    onclick: move |_| choose(cancel.clone()),
                    span { class: "menu-label", "Stop summarizing" }
                }
            } else if let Some(label) = &row.refresh_label {
                button {
                    role: "menuitem",
                    disabled: !row.can_refresh,
                    onclick: move |_| choose(refresh.clone()),
                    span { class: "menu-label", "{label}" }
                }
            }
            button {
                role: "menuitem",
                disabled: !row.can_move_up,
                onclick: move |_| choose(up.clone()),
                span { class: "menu-label", "Move up" }
            }
            button {
                role: "menuitem",
                disabled: !row.can_move_down,
                onclick: move |_| choose(down.clone()),
                span { class: "menu-label", "Move down" }
            }
            hr {}
            button {
                class: "danger",
                role: "menuitem",
                disabled: !row.can_edit,
                onclick: move |_| choose(delete.clone()),
                span { class: "menu-label", "Delete…" }
            }
        }
    }
}

/// The add and edit sheet. Every field is uncontrolled: the view lags typing by a frame, and
/// setting the value again would move the caret.
#[component]
fn Sheet(view: ContextSheetView) -> Element {
    let sources: Vec<ContextSourceKind> = view.sources.iter().map(|s| s.source).collect();
    let zone = use_drop_zone();
    let mut refusal = use_signal(|| None::<String>);
    let fillable = !view.loading
        && view.source == ContextSourceKind::Authored
        && matches!(view.kind, ContextKind::Spec | ContextKind::Design);
    let takes_picture = view.takes_image;
    use_drop(|| {
        if DROP_NOTE.peek().is_some() {
            *DROP_NOTE.write() = None;
        }
    });
    rsx! {
        Modal {
            title: view.heading.clone(),
            focus: ".ctx-focus".to_owned(),
            onclose: move |()| context(ContextInput::CloseSheet),
            footer: rsx! {
                if let Some(reason) = &view.save_disabled_reason {
                    span { class: "caption modal-reason", "{reason}" }
                } else {
                    span { class: "spacer" }
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| context(ContextInput::CloseSheet),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_save,
                    onclick: move |_| context(ContextInput::Save),
                    "{view.save_label}"
                }
            },
            if view.loading {
                span { class: "spinner", "Loading…" }
            } else {
                div {
                    class: zone.class("form ctx-sheet-drop"),
                    ondragover: move |event: DragEvent| {
                        zone.over(&event, true);
                        if refusal.peek().is_some() {
                            refusal.set(None);
                        }
                        if DROP_NOTE.peek().is_some() {
                            *DROP_NOTE.write() = None;
                        }
                    },
                    ondragleave: move |_| zone.leave(),
                    ondrop: move |event: DragEvent| {
                        let Some(files) = zone.dropped(&event, true) else {
                            return;
                        };
                        if !fillable {
                            refusal.set(Some("This sheet can't take a dropped file.".to_owned()));
                            return;
                        }
                        spawn(async move {
                            match route(files).await {
                                Ok((Dropped::Design { bytes, data_url }, note)) if takes_picture => {
                                    refusal.set(None);
                                    *DROP_NOTE.write() = note;
                                    *PICTURE_PREVIEW.write() = Some(data_url);
                                    context(ContextInput::SetImage { bytes });
                                }
                                Ok((Dropped::Spec { body, .. }, note)) if !takes_picture => {
                                    refusal.set(None);
                                    *DROP_NOTE.write() = note;
                                    context(ContextInput::SetBody { text: body });
                                }
                                Ok((Dropped::Design { .. }, _)) => refusal.set(Some(
                                    "This sheet takes a Markdown or text file, not a picture.".to_owned(),
                                )),
                                Ok((Dropped::Spec { .. }, _)) => refusal.set(Some(
                                    "This sheet takes a picture, not a text file.".to_owned(),
                                )),
                                Err(message) if message.is_empty() => {}
                                Err(message) => refusal.set(Some(message)),
                            }
                        });
                    },
                    if let Some(message) = refusal() {
                        div { class: "ctx-error", role: "alert", "{message}" }
                    }
                    if let Some(message) = DROP_NOTE() {
                        div { class: "ctx-note", role: "status", "{message}" }
                    }
                    label { class: "form-field",
                        span { class: "field-label", "Title" }
                        input {
                            class: "field ctx-focus",
                            placeholder: "{view.name_placeholder}",
                            initial_value: "{view.name}",
                            oninput: move |e| context(ContextInput::SetTitle { text: e.value() }),
                        }
                    }
                    if !view.sources.is_empty() {
                        Segmented {
                            label: "Where it comes from",
                            items: view.sources.iter().map(|s| (s.label.clone(), s.selected)).collect::<Vec<_>>(),
                            onpick: move |index: usize| {
                                if let Some(source) = sources.get(index) {
                                    context(ContextInput::SetSource { source: *source });
                                }
                            },
                        }
                    }
                    match view.source {
                        ContextSourceKind::Authored => rsx! {
                            Body {
                                label: if view.takes_image { "Description" } else { "Markdown" },
                                text: view.body.clone(),
                            }
                            if view.takes_image {
                                Picture { view: view.clone() }
                            }
                        },
                        ContextSourceKind::RepoFile => rsx! {
                            FileFields { view: view.clone() }
                        },
                        ContextSourceKind::Url => rsx! {
                            label { class: "form-field",
                                span { class: "field-label", "Web address" }
                                input {
                                    class: "field",
                                    r#type: "url",
                                    placeholder: "https://",
                                    spellcheck: "false",
                                    autocapitalize: "none",
                                    initial_value: "{view.url}",
                                    oninput: move |e| context(ContextInput::SetUrl { text: e.value() }),
                                }
                                if let Some(status) = &view.url_status {
                                    span { class: "caption", role: "status", "{status}" }
                                }
                            }
                        },
                        // A visual is attached from a thread; its sheet has no fields to fill.
                        ContextSourceKind::Visual => rsx! {},
                        ContextSourceKind::Thread if view.shows_summary => rsx! {
                            Body { label: "Summary", text: view.body.clone() }
                        },
                        ContextSourceKind::Thread => rsx! {
                            ChatPicker { view: view.clone() }
                        },
                    }
                    Checkbox {
                        label: "Feed into plans",
                        checked: view.feeds_plans,
                        enabled: !view.saving,
                        onchange: move |on| context(ContextInput::SetFeedsPlans { on }),
                    }
                    if let Some(error) = &view.error {
                        Banner { text: error.clone(), tone: Tone::Danger }
                    }
                }
            }
        }
    }
}

/// The markdown editor.
#[component]
fn Body(label: String, text: String) -> Element {
    rsx! {
        label { class: "form-field",
            span { class: "field-label", "{label}" }
            textarea {
                class: "field area ctx-body",
                rows: "12",
                initial_value: "{text}",
                oninput: move |e| context(ContextInput::SetBody { text: e.value() }),
            }
        }
    }
}

/// A design's picture, scaled down here before it is sent.
#[component]
fn Picture(view: ContextSheetView) -> Element {
    // A picture picked here and not saved yet: the model does not hand pixels back.
    let mut note = use_signal(|| None::<String>);
    let mut preparing = use_signal(|| false);
    let busy = preparing() || view.saving;
    rsx! {
        div { class: "form-field",
            span { class: "field-label", "Picture" }
            if view.image_pending && let Some(src) = PICTURE_PREVIEW() {
                img { class: "ctx-picture", src: "{src}", alt: "The picture picked" }
            }
            div { class: "colour-row",
                label { class: if busy { "btn file disabled" } else { "btn file" }, "data-slot": "button",
                    "Choose image…"
                    input {
                        r#type: "file",
                        accept: "image/png,image/jpeg,image/webp,image/gif,image/tiff,image/bmp,image/heic",
                        disabled: busy,
                        onchange: move |e| {
                            let Some(file) = e.files().into_iter().next() else {
                                return;
                            };
                            preparing.set(true);
                            spawn(async move {
                                match avatar::pick(file, avatar::prepare_design).await {
                                    Ok(picture) => {
                                        *PICTURE_PREVIEW.write() = Some(picture.data_url());
                                        note.set(None);
                                        context(ContextInput::SetImage { bytes: picture.bytes });
                                    }
                                    Err(message) => note.set(Some(message)),
                                }
                                preparing.set(false);
                            });
                        },
                    }
                }
                if view.can_remove_image {
                    button {
                        r#type: "button",
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| {
                            *PICTURE_PREVIEW.write() = None;
                            context(ContextInput::RemoveImage);
                        },
                        "Remove picture"
                    }
                }
            }
            if preparing() {
                span { class: "spinner", "Preparing the picture…" }
            } else if let Some(label) = &view.image_label {
                span { class: "caption", "{label}" }
            }
            if let Some(note) = note() {
                span { class: "caption error", "{note}" }
            }
        }
    }
}

/// The repository, and the path with the files it matches.
#[component]
fn FileFields(view: ContextSheetView) -> Element {
    rsx! {
        label { class: "form-field",
            span { class: "field-label", "Repository" }
            select {
                class: "field picker full",
                value: view.repository_id.clone().unwrap_or_default(),
                onchange: move |e| context(ContextInput::SetRepository { repository_id: e.value() }),
                if view.repository_id.is_none() {
                    option { value: "", selected: true, "Choose a repository" }
                }
                for repo in view.repositories.iter() {
                    option {
                        key: "{repo.id}",
                        value: "{repo.id}",
                        selected: view.repository_id.as_deref() == Some(repo.id.as_str()),
                        "{repo.name}"
                    }
                }
            }
            if view.repositories.is_empty() {
                span { class: "caption", "This project has no linked repository." }
            }
        }
        div { class: "form-field",
            label { class: "field-label", r#for: "context-path", "File" }
            // Keyed by the epoch, so a picked file replaces what was typed.
            for epoch in [view.path_epoch] {
                input {
                    key: "{epoch}",
                    id: "context-path",
                    class: "field mono",
                    placeholder: "docs/spec.md",
                    spellcheck: "false",
                    autocapitalize: "none",
                    initial_value: "{view.path}",
                    oninput: move |e| context(ContextInput::SetPath { text: e.value() }),
                }
            }
            if !view.path_matches.is_empty() {
                div { class: "ctx-choices", role: "listbox", aria_label: "Matching files",
                    for path in view.path_matches.iter() {
                        button {
                            key: "{path}",
                            r#type: "button",
                            class: "ctx-choice mono",
                            role: "option",
                            aria_selected: "false",
                            onclick: {
                                let path = path.clone();
                                move |_| context(ContextInput::PickPath { path: path.clone() })
                            },
                            "{path}"
                        }
                    }
                }
            }
            span { class: "caption", "Read from the branch a plan runs on, each time it runs." }
        }
    }
}

/// The threads by title, one picked.
#[component]
fn ChatPicker(view: ContextSheetView) -> Element {
    rsx! {
        div { class: "form-field",
            label { class: "field-label", r#for: "context-thread", "Thread" }
            input {
                id: "context-thread",
                class: "field",
                placeholder: "Filter by title",
                oninput: move |e| context(ContextInput::SetChatFilter { text: e.value() }),
            }
            div { class: "ctx-choices", role: "radiogroup", aria_label: "Threads",
                if let Some(label) = &view.chats_label {
                    span { class: "pg-muted ctx-empty", "{label}" }
                }
                for chat in view.chats.iter() {
                    button {
                        key: "{chat.id}",
                        r#type: "button",
                        class: if chat.selected { "ctx-choice selected" } else { "ctx-choice" },
                        role: "radio",
                        aria_checked: "{chat.selected}",
                        onclick: {
                            let chat_id = chat.id.clone();
                            move |_| context(ContextInput::PickChat { chat_id: chat_id.clone() })
                        },
                        "{chat.title}"
                    }
                }
            }
        }
    }
}

/// The "Add to project context" dialog: pick the project a thread is added to.
#[component]
pub(crate) fn ContextAttach(view: ContextAttachView) -> Element {
    rsx! {
        Modal {
            title: view.heading.clone(),
            onclose: move |()| attach(ContextAttachInput::Close),
            footer: rsx! {
                if let Some(reason) = &view.confirm_disabled_reason {
                    span { class: "caption modal-reason", "{reason}" }
                } else {
                    span { class: "spacer" }
                }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| attach(ContextAttachInput::Close),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    disabled: !view.can_confirm,
                    onclick: move |_| attach(ContextAttachInput::Confirm),
                    "{view.confirm_label}"
                }
            },
            p { class: "para", "{view.message}" }
            if let Some(empty) = &view.empty_message {
                span { class: "pg-muted", "{empty}" }
            } else {
                div { class: "ctx-choices", role: "radiogroup", aria_label: "Project",
                    for project in view.projects.iter() {
                        button {
                            key: "{project.id}",
                            r#type: "button",
                            class: if project.selected { "ctx-choice selected" } else { "ctx-choice" },
                            role: "radio",
                            aria_checked: "{project.selected}",
                            onclick: {
                                let project_id = project.id.clone();
                                move |_| attach(ContextAttachInput::Pick { project_id: project_id.clone() })
                            },
                            Badge { badge: project.badge.clone(), size: BadgeSize::Medium }
                            span { "{project.name}" }
                        }
                    }
                }
            }
            if let Some(error) = &view.error {
                Banner { text: error.clone(), tone: Tone::Danger }
            }
        }
    }
}
