//! A thread's Files view (plan 01a29eaa): the tree of its checkouts, a highlighted viewer with line
//! numbers and a plain text editor. One Dioxus view for every platform; what each button does, and
//! why one is off, comes from the `FilesView`.

use dioxus::prelude::*;
use ot_app_core::chat_files::WAIT_FOR_TURN;
use ot_app_core::markdown::CodeClass;
use ot_app_core::{
    ChangesInput, FileBodyView, FileIconKind, FileRowView, FilesInput, FilesView, Intent,
    OpenFileView, Tone, file_icon,
};

use crate::common::{Banner, Icon, Modal, send};
use crate::file_icon::file_icon_path;

const ICON_BACK: &str = "M15 6l-6 6 6 6";
const ICON_CHEVRON: &str = "M9 6l6 6-6 6";
const ICON_REFRESH: &str =
    "M3 12a9 9 0 0 1 15.5-6.2L21 8M21 3v5h-5M21 12a9 9 0 0 1-15.5 6.2L3 16M3 21v-5h5";

fn files(input: FilesInput) {
    send(Intent::Changes {
        input: ChangesInput::Files { input },
    });
}

/// The mark of a highlighted run, as the attachment previewer's.
pub(crate) const fn token_class(class: CodeClass) -> &'static str {
    match class {
        CodeClass::Plain => "",
        CodeClass::Comment => "tok-comment",
        CodeClass::Text => "tok-text",
        CodeClass::Number => "tok-number",
        CodeClass::Keyword => "tok-keyword",
    }
}

/// ⌘S on macOS and iOS, Ctrl+S elsewhere.
fn is_save(event: &KeyboardEvent) -> bool {
    let mods = event.modifiers();
    let held = if cfg!(any(target_os = "macos", target_os = "ios")) {
        mods.meta()
    } else {
        mods.ctrl()
    };
    held && matches!(event.key(), Key::Character(key) if key.eq_ignore_ascii_case("s"))
}

/// The view: the tree beside the open file. A narrow pane shows one of the two.
#[component]
pub fn FilesScreen(view: FilesView) -> Element {
    let has_file = view.file.is_some();
    rsx! {
        section {
            class: if has_file { "files-view has-file" } else { "files-view" },
            aria_label: "Files",
            FilesTree { view: view.clone() }
            main { class: "files-main",
                if let Some(file) = view.file.clone() {
                    FileViewer { file }
                } else {
                    div { class: "files-blank caption", "Pick a file to read or edit it." }
                }
            }
            if view.discard_prompt {
                DiscardPrompt {}
            }
        }
    }
}

#[component]
fn DiscardPrompt() -> Element {
    rsx! {
        Modal {
            title: "Discard your changes?".to_owned(),
            small: true,
            onclose: move |()| files(FilesInput::KeepEditing),
            footer: rsx! {
                span { class: "spacer" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| files(FilesInput::KeepEditing),
                    "Keep editing"
                }
                button {
                    class: "btn danger",
                    "data-slot": "button",
                    onclick: move |_| files(FilesInput::ConfirmDiscard),
                    "Discard"
                }
            },
            p { "This file has edits that are not saved." }
        }
    }
}

#[component]
fn FilesTree(view: FilesView) -> Element {
    let show = view.show_ignored;
    rsx! {
        nav { class: "files-tree", aria_label: "File tree",
            div { class: "files-tools",
                input {
                    class: "field",
                    r#type: "search",
                    placeholder: "Filter files",
                    aria_label: "Filter files",
                    value: "{view.filter}",
                    oninput: move |event| files(FilesInput::SetFilter { text: event.value() }),
                }
                button {
                    class: "icon-btn",
                    aria_label: "Refresh files",
                    "data-tip": "Refresh files",
                    onclick: move |_| files(FilesInput::Refresh),
                    Icon { d: ICON_REFRESH }
                }
            }
            button {
                class: if show { "files-ignored pressed" } else { "files-ignored" },
                role: "switch",
                aria_checked: "{show}",
                onclick: move |_| send(Intent::SetShowIgnoredFiles { show: !show }),
                span { class: "files-ignored-box", aria_hidden: "true",
                    if show {
                        Icon { d: "M5 12l5 5 9-10" }
                    }
                }
                "Show ignored files"
            }
            if let Some(error) = view.error.clone() {
                Banner { text: error, tone: Tone::Danger }
            }
            div { class: "files-list",
                for row in view.rows.iter().cloned() {
                    FileRow { key: "{row.checkout}/{row.path}", row, stale: view.stale }
                }
                if let Some(message) = view.empty_message.clone() {
                    div { class: "caption files-empty", "{message}" }
                }
                if view.loading {
                    div { class: "caption files-empty", "Reading files…" }
                }
            }
        }
    }
}

#[component]
fn FileRow(row: FileRowView, stale: bool) -> Element {
    let depth = row.depth;
    let (checkout, path) = (row.checkout.clone(), row.path.clone());
    let kind = if row.is_dir {
        FileIconKind::Folder
    } else {
        file_icon(&row.name)
    };
    let mut class = String::from("files-row");
    class.push_str(if row.is_dir { " dir" } else { " file" });
    for (on, name) in [
        (row.selected, " selected"),
        (row.ignored, " ignored"),
        (row.heading, " heading"),
        (row.expanded, " open"),
    ] {
        if on {
            class.push_str(name);
        }
    }
    rsx! {
        button {
            class,
            style: "--depth: {depth}",
            title: "{row.path}",
            aria_expanded: if row.is_dir { Some(row.expanded.to_string()) } else { None },
            aria_current: if row.selected { Some("true") } else { None },
            onclick: move |_| {
                files(if row.is_dir {
                    FilesInput::ToggleDir { checkout: checkout.clone(), path: path.clone() }
                } else {
                    FilesInput::OpenFile { checkout: checkout.clone(), path: path.clone() }
                });
            },
            if row.is_dir {
                Icon { d: ICON_CHEVRON, class: "files-chevron" }
            } else {
                span { class: "files-chevron-gap" }
            }
            Icon { d: file_icon_path(kind), class: "files-icon" }
            span { class: "files-name", "{row.name}" }
            if row.loading {
                span { class: "caption", "…" }
            }
        }
    }
}

#[component]
fn FileViewer(file: OpenFileView) -> Element {
    let save_reason = file.save_disabled_reason.clone();
    let can_save = file.editing && file.dirty && save_reason.is_none();
    rsx! {
        div { class: "file-view",
            div { class: "file-head",
                button {
                    class: "icon-btn file-back",
                    aria_label: "Back to files",
                    "data-tip": "Back to files",
                    onclick: move |_| files(FilesInput::CloseFile),
                    Icon { d: ICON_BACK }
                }
                span { class: "mono file-path", title: "{file.path}", bdi { "{file.path}" } }
                if !file.repository_name.is_empty() {
                    span { class: "caption file-repo", "{file.repository_name}" }
                }
                if file.dirty {
                    span { class: "tag", "Unsaved" }
                }
                span { class: "spacer" }
                if file.changed && !file.editing {
                    button {
                        class: "btn toolbar-btn",
                        "data-slot": "button",
                        "data-tip": "Show this file's diff",
                        onclick: move |_| send(Intent::Changes { input: ChangesInput::OpenFileDiff }),
                        "View changes"
                    }
                }
                if !file.editing {
                    button {
                        class: "btn toolbar-btn file-copy",
                        "data-slot": "button",
                        "data-tip": "Save a copy of this file",
                        onclick: move |_| files(FilesInput::SaveCopy),
                        "Save a copy"
                    }
                }
                if file.can_edit && !file.editing {
                    button {
                        class: "btn toolbar-btn file-edit",
                        "data-slot": "button",
                        onclick: move |_| files(FilesInput::StartEdit),
                        "Edit"
                    }
                }
                if file.editing {
                    button {
                        class: "btn primary file-save",
                        "data-slot": "button",
                        disabled: !can_save,
                        title: save_reason.clone().unwrap_or_default(),
                        "data-tip": save_reason.clone().unwrap_or_else(|| {
                            if ot_app_core::host_os::os().is_apple() { "Save (⌘S)".to_owned() } else { "Save (Ctrl+S)".to_owned() }
                        }),
                        onclick: move |_| files(FilesInput::Save),
                        if file.saving { "Saving…" } else { "Save" }
                    }
                    button {
                        class: "btn toolbar-btn file-done",
                        "data-slot": "button",
                        onclick: move |_| files(FilesInput::StopEdit),
                        "Done"
                    }
                }
            }
            if file.editing && save_reason.as_deref() == Some(WAIT_FOR_TURN) {
                div { class: "caption file-note", "{WAIT_FOR_TURN}: your edit is kept." }
            }
            if file.conflict {
                ConflictBar { path: file.path.clone() }
            }
            if let Some(error) = file.error.clone() {
                Banner { text: error, tone: Tone::Danger }
            }
            FileBody { file: file.clone() }
        }
    }
}

/// What can be done with the lines picked in the viewer: quote them, or comment on them. Both
/// add a chip to the thread's draft.
#[component]
fn SelectionBar(start: u32, end: u32, note: String) -> Element {
    let label = if end > start {
        format!("Lines {start}-{end}")
    } else {
        format!("Line {start}")
    };
    let has_note = !note.trim().is_empty();
    rsx! {
        div { class: "file-selection", role: "group", aria_label: "Picked lines",
            span { class: "tag file-selection-label", "{label}" }
            input {
                class: "field file-note-field",
                r#type: "text",
                placeholder: "Comment on these lines",
                aria_label: "Comment on these lines",
                value: "{note}",
                oninput: move |event| files(FilesInput::SetNote { text: event.value() }),
                onkeydown: move |event| {
                    if event.key() == Key::Enter && has_note {
                        send(Intent::Changes { input: ChangesInput::SubmitFileComment });
                    }
                },
            }
            button {
                class: "btn primary file-comment",
                "data-slot": "button",
                disabled: !has_note,
                onclick: move |_| send(Intent::Changes { input: ChangesInput::SubmitFileComment }),
                "Comment"
            }
            button {
                class: "btn toolbar-btn file-quote",
                "data-slot": "button",
                "data-tip": "Quote these lines in the message",
                onclick: move |_| send(Intent::Changes { input: ChangesInput::QuoteFileSelection }),
                "Quote"
            }
            button {
                class: "icon-btn",
                aria_label: "Clear selection",
                onclick: move |_| files(FilesInput::ClearSelection),
                Icon { d: "M6 6l12 12M18 6L6 18" }
            }
        }
    }
}

/// A save was refused because the file changed on disk.
#[component]
fn ConflictBar(path: String) -> Element {
    rsx! {
        div { class: "banner file-conflict", role: "alert",
            span { class: "file-conflict-text", "{path} changed on disk since you opened it." }
            button {
                class: "btn primary file-reload",
                "data-slot": "button",
                onclick: move |_| files(FilesInput::Reload),
                "Reload"
            }
            button {
                class: "btn",
                "data-slot": "button",
                onclick: move |_| files(FilesInput::Overwrite),
                "Overwrite"
            }
            button {
                class: "btn",
                "data-slot": "button",
                onclick: move |_| files(FilesInput::CopyMine),
                "Copy my edit"
            }
        }
    }
}

#[component]
fn FileBody(file: OpenFileView) -> Element {
    match file.body.clone() {
        FileBodyView::Loading => rsx! { div { class: "caption files-blank", "Opening…" } },
        FileBodyView::Failed(message) => rsx! { Banner { text: message, tone: Tone::Danger } },
        FileBodyView::Text { lines, more } => {
            let focus = file.focus_line;
            let picked = file.selection_start.zip(file.selection_end);
            rsx! {
                if let Some((start, end)) = picked {
                    SelectionBar { start, end, note: file.note.clone() }
                }
                div { class: "file-code mono", tabindex: "0", role: "region", aria_label: "{file.name}",
                    for line in lines {
                        div {
                            key: "{line.number}",
                            class: {
                                let mut class = String::from("file-line");
                                if focus == Some(line.number) {
                                    class.push_str(" focus");
                                }
                                if picked.is_some_and(|(a, b)| (a..=b).contains(&line.number)) {
                                    class.push_str(" picked");
                                }
                                class
                            },
                            button {
                                class: "file-no",
                                aria_label: "Select line {line.number}",
                                onclick: move |event| {
                                    files(FilesInput::SelectLine {
                                        line: line.number,
                                        extend: event.modifiers().shift(),
                                    });
                                },
                                "{line.number}"
                            }
                            span { class: "file-src",
                                for span in line.spans {
                                    span { class: token_class(span.class), "{span.text}" }
                                }
                            }
                        }
                    }
                    if more > 0 {
                        div { class: "caption file-more", "{more} more lines. Edit shows the whole file." }
                    }
                }
            }
        }
        FileBodyView::Editor { text, lines } => {
            let numbers = (1..=lines)
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            rsx! {
                div { class: "file-editor",
                    pre { class: "file-gutter mono", aria_hidden: "true", "{numbers}" }
                    textarea {
                        class: "file-text mono",
                        aria_label: "Edit {file.name}",
                        spellcheck: "false",
                        wrap: "off",
                        autocomplete: "off",
                        autocapitalize: "off",
                        rows: "{lines}",
                        value: "{text}",
                        oninput: move |event| files(FilesInput::SetText { text: event.value() }),
                        onkeydown: move |event| {
                            if is_save(&event) {
                                event.prevent_default();
                                files(FilesInput::Save);
                            }
                        },
                    }
                }
            }
        }
        FileBodyView::Image { size_label } => rsx! {
            div { class: "files-blank",
                p { "An image · {size_label}" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| files(FilesInput::Preview),
                    "Preview"
                }
            }
        },
        FileBodyView::NoPreview { size_label, note } => rsx! {
            div { class: "files-blank",
                p { "{size_label}" }
                p { class: "caption", "{note}" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    onclick: move |_| files(FilesInput::SaveCopy),
                    "Save a copy"
                }
            }
        },
    }
}
