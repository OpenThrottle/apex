//! The attachment preview dialog (plan 01a29437): app-core says what is open
//! (`AttachmentPreviewView`), the content waits in its cache, and this draws it. HTML is drawn
//! only in the sandboxed frame.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::driver::Controller;
use ot_app_core::markdown::{CodeClass, SourceRun};
use ot_app_core::preview::{Content, csv::Table, size, zip::Listing};
use ot_app_core::{AttachmentPreviewView, Intent, MarkupInput};

use crate::common::{Modal, send};
use crate::markdown::Markdown;
use crate::sandbox::SandboxFrame;

fn close() {
    send(Intent::CloseAttachmentPreview);
}

/// The dialog. Escape, its Close button and the backdrop close it and put the keyboard back in
/// the composer.
#[component]
pub fn AttachmentPreviewDialog(view: AttachmentPreviewView) -> Element {
    use_drop(move || {
        document::eval("document.getElementById('composer-input')?.focus();");
    });
    let source = view.show_source;
    rsx! {
        Modal {
            title: view.title.clone(),
            wide: true,
            onclose: move |()| close(),
            footer: rsx! {
                span { class: "caption preview-detail", "{view.detail}" }
                span { class: "spacer" }
                if view.can_revert {
                    {
                        let id = view.id.clone();
                        rsx! {
                            button {
                                class: "btn",
                                "data-slot": "button",
                                "data-markup": "revert",
                                onclick: move |_| crate::markup::markup(MarkupInput::Revert { attachment_id: id.clone() }),
                                "Revert to original"
                            }
                        }
                    }
                }
                if view.can_mark_up {
                    {
                        let id = view.id.clone();
                        rsx! {
                            button {
                                class: "btn",
                                "data-slot": "button",
                                "data-markup": "start",
                                onclick: move |_| crate::markup::markup(MarkupInput::Start { attachment_id: id.clone() }),
                                "Mark up"
                            }
                        }
                    }
                }
                if view.can_show_source {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        aria_pressed: source,
                        onclick: move |_| send(Intent::ShowPreviewSource { source: !source }),
                        if source { "Rendered" } else { "Source" }
                    }
                }
                if view.can_open {
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| send(Intent::OpenPreviewedAttachment { reveal: false }),
                        "Open"
                    }
                    button {
                        class: "btn",
                        "data-slot": "button",
                        onclick: move |_| send(Intent::OpenPreviewedAttachment { reveal: true }),
                        {crate::os_words::words("Show in Finder")}
                    }
                }
                button { class: "btn primary", "data-slot": "button", onclick: move |_| close(), "Close" }
            },
            div { class: "preview-body",
                if let Some(error) = &view.error {
                    p { class: "composer-error", role: "alert", "{error}" }
                }
                if let Some(note) = &view.note {
                    p { class: "preview-note", role: "status", "{note}" }
                }
                if view.loading {
                    span { class: "spinner", "Loading the file…" }
                } else {
                    PreviewContent { key: "{view.id}", id: view.id.clone(), source }
                }
            }
        }
    }
}

fn data_url(mime: &str, bytes: &[u8]) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(bytes))
}

/// The content of the loaded preview. Its own component, so a big file is encoded only when what
/// is shown changes.
#[component]
fn PreviewContent(id: String, source: bool) -> Element {
    let Some(preview) = try_consume_context::<Controller>().and_then(|c| c.attachment_preview(&id))
    else {
        return rsx! {};
    };
    match &preview.content {
        Content::Image { mime, bytes } => rsx! {
            img { class: "preview-image", src: data_url(mime, bytes), alt: "The attached image" }
        },
        Content::Audio { mime, bytes } => rsx! {
            audio { class: "preview-audio", controls: true, src: data_url(mime, bytes) }
        },
        Content::Pdf(pages) => rsx! {
            for (n, page) in pages.images.iter().enumerate() {
                img {
                    key: "{n}",
                    class: "preview-page",
                    src: data_url("image/png", page),
                    alt: "Page {n + 1}",
                }
            }
        },
        Content::Code { text, runs } => rsx! {
            pre { class: "preview-code",
                for (n, run) in runs.iter().enumerate() {
                    span { key: "{n}", class: code_class(run.class), "{&text[run.range.clone()]}" }
                }
            }
        },
        Content::Markdown {
            doc,
            source: text,
            runs,
        } => rsx! {
            if source {
                pre { class: "preview-code",
                    for (n, run) in runs.iter().enumerate() {
                        span { key: "{n}", class: source_class(run), "{&text[run.range.clone()]}" }
                    }
                }
            } else {
                Markdown { doc: doc.clone() }
            }
        },
        Content::Table(table) => rsx! { CsvTable { table: table.clone() } },
        Content::Html(html) => rsx! {
            div { class: "preview-html",
                SandboxFrame {
                    content: html.clone(),
                    label: "Preview of the attached page",
                    on_escape: move |()| close(),
                }
            }
        },
        Content::Zip(listing) => rsx! { ZipList { listing: listing.clone() } },
        Content::Other => rsx! {
            p { class: "caption", "There is no preview of this file." }
        },
    }
}

fn code_class(class: CodeClass) -> &'static str {
    match class {
        CodeClass::Plain => "",
        CodeClass::Comment => "tok-comment",
        CodeClass::Text => "tok-text",
        CodeClass::Number => "tok-number",
        CodeClass::Keyword => "tok-keyword",
    }
}

fn source_class(run: &SourceRun) -> &'static str {
    let style = run.style;
    if style.syntax {
        "tok-comment"
    } else if style.heading > 0 || style.strong {
        "tok-strong"
    } else if style.code || style.code_block {
        "tok-text"
    } else if style.link {
        "tok-keyword"
    } else {
        ""
    }
}

#[component]
fn CsvTable(table: Table) -> Element {
    let Some((header, rows)) = table.rows.split_first() else {
        return rsx! { p { class: "caption", "The file is empty." } };
    };
    rsx! {
        div { class: "md md-table preview-table",
            table {
                thead {
                    tr {
                        for cell in header {
                            th { "{cell}" }
                        }
                    }
                }
                tbody {
                    for row in rows {
                        tr {
                            for cell in row {
                                td { "{cell}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn ZipList(listing: Listing) -> Element {
    rsx! {
        div { class: "md md-table preview-table",
            table {
                thead {
                    tr {
                        th { "Name" }
                        th { "Size" }
                    }
                }
                tbody {
                    for (n, entry) in listing.entries.iter().enumerate() {
                        tr { key: "{n}",
                            td { "{entry.name}" }
                            td { class: "preview-size",
                                if !entry.folder { "{size(entry.size)}" }
                            }
                        }
                    }
                }
            }
        }
    }
}
