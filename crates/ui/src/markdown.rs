//! Markdown, drawn from the `ot-markdown` tree the views carry (ADR-23): native elements, never
//! `dangerous_inner_html`. Styles are the `.md` rules in `assets/app.css`.
//!
//! A link is an `<a target="_blank">` only when `is_safe_link` says so. The desktop webview opens
//! those in the system browser; any other link is drawn as its text.

use dioxus::prelude::*;
use ot_app_core::markdown::{Block, ColumnAlignment, Document, Inline, ListItem, is_safe_link};

/// A parsed document.
#[component]
pub fn Markdown(doc: Document) -> Element {
    rsx! {
        div { class: "md", {blocks(&doc.blocks)} }
    }
}

fn blocks(blocks: &[Block]) -> Element {
    rsx! {
        for block in blocks {
            {self::block(block)}
        }
    }
}

fn block(block: &Block) -> Element {
    match block {
        Block::Heading { level, content } => {
            let content = inlines(content);
            match level {
                1 => rsx! { h1 { {content} } },
                2 => rsx! { h2 { {content} } },
                3 => rsx! { h3 { {content} } },
                4 => rsx! { h4 { {content} } },
                5 => rsx! { h5 { {content} } },
                _ => rsx! { h6 { {content} } },
            }
        }
        Block::Paragraph { content } => rsx! { p { {inlines(content)} } },
        Block::List {
            start,
            tight,
            items,
        } => {
            let class = if *tight { "tight" } else { "loose" };
            match start {
                Some(start) => rsx! {
                    ol { class, start: "{start}", {list_items(items)} }
                },
                None => rsx! {
                    ul { class, {list_items(items)} }
                },
            }
        }
        Block::Quote { blocks: quoted } => rsx! { blockquote { {blocks(quoted)} } },
        Block::Code { language, text } => rsx! {
            pre {
                code { "data-language": language.clone(), "{text}" }
            }
        },
        Block::Table {
            alignments,
            header,
            rows,
        } => {
            let align = |column: usize| {
                let side = match alignments.get(column) {
                    Some(ColumnAlignment::Left) => "left",
                    Some(ColumnAlignment::Center) => "center",
                    Some(ColumnAlignment::Right) => "right",
                    Some(ColumnAlignment::None) | None => "start",
                };
                format!("text-align: {side}")
            };
            rsx! {
                div { class: "md-table",
                    table {
                        thead {
                            tr {
                                for (column, cell) in header.cells.iter().enumerate() {
                                    th { style: align(column), {inlines(&cell.content)} }
                                }
                            }
                        }
                        tbody {
                            for row in rows {
                                tr {
                                    for (column, cell) in row.cells.iter().enumerate() {
                                        td { style: align(column), {inlines(&cell.content)} }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        Block::Rule => rsx! { hr {} },
    }
}

fn list_items(items: &[ListItem]) -> Element {
    rsx! {
        for item in items {
            match item.checked {
                Some(checked) => rsx! {
                    li { class: "task",
                        input { r#type: "checkbox", checked, disabled: true, tabindex: "-1" }
                        div { class: "task-body", {blocks(&item.blocks)} }
                    }
                },
                None => rsx! {
                    li { {blocks(&item.blocks)} }
                },
            }
        }
    }
}

fn inlines(inlines: &[Inline]) -> Element {
    rsx! {
        for inline in inlines {
            {self::inline(inline)}
        }
    }
}

fn inline(inline: &Inline) -> Element {
    match inline {
        Inline::Text { text } => rsx! { "{text}" },
        Inline::Emphasis { content } => rsx! { em { {inlines(content)} } },
        Inline::Strong { content } => rsx! { strong { {inlines(content)} } },
        Inline::Strikethrough { content } => rsx! { del { {inlines(content)} } },
        Inline::Code { text } => rsx! { code { "{text}" } },
        Inline::Link {
            url,
            title,
            content,
        } => {
            if is_safe_link(url) {
                rsx! {
                    a {
                        href: url.clone(),
                        title: title.clone().unwrap_or_else(|| url.clone()),
                        target: "_blank",
                        rel: "noopener noreferrer",
                        {inlines(content)}
                    }
                }
            } else {
                rsx! {
                    span { class: "md-unsafe-link", title: url.clone(), {inlines(content)} }
                }
            }
        }
        Inline::SoftBreak => rsx! { " " },
        Inline::HardBreak => rsx! { br {} },
    }
}
