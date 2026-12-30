//! Markdown, drawn from the `ot-markdown` tree the views carry (ADR-23): native elements, and never
//! `dangerous_inner_html` but for a formula's MathML, which `to_mathml` has checked to be nothing
//! else. Styles are the `.md` rules in `assets/app.css`.
//!
//! A link is an `<a target="_blank">` only when `is_safe_link` says so; a click sends
//! `Intent::OpenLink`, whose link router picks where it opens (a thread, a Browser pane tab, the
//! system browser). Any other link is drawn as its text.

use std::borrow::Cow;
use std::collections::HashMap;

use dioxus::prelude::*;
use ot_app_core::markdown::{
    Block, ColumnAlignment, Document, Inline, ListItem, is_safe_link, to_aligned_text, to_mathml,
};
use ot_app_core::{Intent, REMOVED_CAPTURE_LABEL, ReferenceView};

use crate::appearance::RenderMath;
use crate::common::send;
use crate::open_in_tab::tab_attr;
use crate::table_copy::TableFrame;

/// The resolved references of a document by id; a reference not in it is unresolved.
type Refs<'a> = HashMap<&'a str, &'a ReferenceView>;

/// Provided by the thread: a path a reply writes (in a code span or a relative link) opens in the
/// thread's Files view (plan 01a29eaa).
#[derive(Clone, Copy)]
pub(crate) struct FileLinks;

/// Provided by the thread: the recordings the retention setting deleted (`ChatView::removed_captures`).
/// A link to one says so and opens nothing.
#[derive(Clone, Copy)]
pub(crate) struct RemovedCaptures(pub(crate) Signal<Vec<String>>);

/// Whether `path`, as a message or reply writes it, is a recording the retention setting deleted.
///
/// Asked once per link and code span, so it must not be a hook: `try_use_context` is one, and a reply
/// whose inlines change would then panic. The same goes for every context read in this file.
pub(crate) fn capture_removed(path: &str) -> bool {
    let path = path.strip_prefix("file://").unwrap_or(path);
    try_consume_context::<RemovedCaptures>()
        .is_some_and(|removed| removed.0.read().iter().any(|gone| gone == path))
}

/// Stands where a link to a deleted recording was. `written` is what a copy of the text carries.
pub(crate) fn removed_capture(path: &str, written: &str) -> Element {
    rsx! {
        span {
            class: "file-pill capture-removed",
            "data-tip": "{path}",
            span { class: "file-pill-label", "{REMOVED_CAPTURE_LABEL}" }
            span { class: "file-pill-copy", aria_hidden: "true", "{written}" }
        }
    }
}

/// A parsed document. `references` are the plan and task ids in it that resolved to a known item
/// (`PlanDetailView::references`); each draws as a link that sends `Intent::OpenReference`, and any
/// other id stays the text it was written as. Chat and other callers pass none.
#[component]
pub fn Markdown(doc: Document, references: Option<Vec<ReferenceView>>) -> Element {
    let refs: Refs = references
        .iter()
        .flatten()
        .map(|reference| (reference.id.as_str(), reference))
        .collect();
    // Read only by a document that may hold math: the others do not change with the setting.
    let math = doc.math_source.is_some()
        && try_consume_context::<RenderMath>().is_some_and(|render| (render.0)());
    let doc = if math {
        doc.with_math()
    } else {
        Cow::Borrowed(&doc)
    };
    rsx! {
        div { class: "md", {blocks(&doc.blocks, &refs)} }
    }
}

fn blocks(blocks: &[Block], refs: &Refs) -> Element {
    rsx! {
        for block in blocks {
            {self::block(block, refs)}
        }
    }
}

fn block(block: &Block, refs: &Refs) -> Element {
    match block {
        Block::Heading { level, content } => {
            let content = inlines(content, refs);
            match level {
                1 => rsx! { h1 { {content} } },
                2 => rsx! { h2 { {content} } },
                3 => rsx! { h3 { {content} } },
                4 => rsx! { h4 { {content} } },
                5 => rsx! { h5 { {content} } },
                _ => rsx! { h6 { {content} } },
            }
        }
        Block::Paragraph { content } => rsx! { p { {inlines(content, refs)} } },
        Block::List {
            start,
            tight,
            items,
        } => {
            let class = if *tight { "tight" } else { "loose" };
            match start {
                Some(start) => rsx! {
                    ol { class, start: "{start}", {list_items(items, refs)} }
                },
                None => rsx! {
                    ul { class, {list_items(items, refs)} }
                },
            }
        }
        Block::Quote { blocks: quoted } => rsx! { blockquote { {blocks(quoted, refs)} } },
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
                TableFrame { text: to_aligned_text(alignments, header, rows),
                    table {
                        thead {
                            tr {
                                for (column, cell) in header.cells.iter().enumerate() {
                                    th { style: align(column), {inlines(&cell.content, refs)} }
                                }
                            }
                        }
                        tbody {
                            for row in rows {
                                tr {
                                    for (column, cell) in row.cells.iter().enumerate() {
                                        td { style: align(column), {inlines(&cell.content, refs)} }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        // A section the author folded: closed until opened, the summary as its disclosure line.
        Block::Collapsible { summary, children } => rsx! {
            details { class: "md-fold",
                summary { {inlines(summary, refs)} }
                div { class: "md-fold-body", {blocks(children, refs)} }
            }
        },
        Block::Math { tex, source } => rsx! {
            Formula { tex: tex.clone(), source: source.clone(), display: true }
        },
        Block::Rule => rsx! { hr {} },
    }
}

/// One formula: its MathML, under its own source, which nobody sees. The source is what a selection
/// takes, a copy gives and Find in thread looks through; the MathML is what is drawn and read aloud.
/// TeX that cannot be typeset is its source, as code, with the reason as a tooltip.
#[component]
fn Formula(tex: String, source: String, display: bool) -> Element {
    let typeset = to_mathml(&tex, display);
    match (typeset, display) {
        (Ok(mathml), true) => rsx! {
            div { class: "md-math-block",
                div { class: "md-math",
                    span { class: "md-math-drawn", dangerous_inner_html: "{mathml}" }
                    span { class: "md-math-tex", aria_hidden: "true", "{source}" }
                }
            }
        },
        (Ok(mathml), false) => rsx! {
            span { class: "md-math",
                span { class: "md-math-drawn", dangerous_inner_html: "{mathml}" }
                span { class: "md-math-tex", aria_hidden: "true", "{source}" }
            }
        },
        (Err(reason), true) => rsx! {
            pre { class: "md-math-error", "data-tip": "{reason}", code { "{source}" } }
        },
        (Err(reason), false) => rsx! {
            code { class: "md-math-error", "data-tip": "{reason}", "{source}" }
        },
    }
}

fn list_items(items: &[ListItem], refs: &Refs) -> Element {
    rsx! {
        for item in items {
            match item.checked {
                Some(checked) => rsx! {
                    li { class: "task",
                        input { r#type: "checkbox", checked, disabled: true, tabindex: "-1" }
                        div { class: "task-body", {blocks(&item.blocks, refs)} }
                    }
                },
                None => rsx! {
                    li { {blocks(&item.blocks, refs)} }
                },
            }
        }
    }
}

fn inlines(inlines: &[Inline], refs: &Refs) -> Element {
    rsx! {
        for inline in inlines {
            {self::inline(inline, refs)}
        }
    }
}

fn inline(inline: &Inline, refs: &Refs) -> Element {
    match inline {
        Inline::Text { text } => rsx! { "{text}" },
        Inline::Emphasis { content } => rsx! { em { {inlines(content, refs)} } },
        Inline::Strong { content } => rsx! { strong { {inlines(content, refs)} } },
        Inline::Strikethrough { content } => rsx! { del { {inlines(content, refs)} } },
        Inline::Code { text } => {
            if capture_removed(text) {
                removed_capture(text, text)
            } else if try_consume_context::<FileLinks>().is_some()
                && ot_app_core::looks_like_path(text)
            {
                let open = Intent::OpenFilePath { path: text.clone() };
                rsx! {
                    code {
                        class: "md-file",
                        role: "link",
                        tabindex: "0",
                        "data-file-path": "{text}",
                        "data-tip": "Open in Files",
                        onclick: move |_| send(open.clone()),
                        "{text}"
                    }
                }
            } else {
                rsx! { code { "{text}" } }
            }
        }
        Inline::Link {
            url,
            title,
            content,
        } => {
            if capture_removed(url) {
                removed_capture(url, url)
            } else if let Some(chat_id) = ot_app_core::chat_ref::parse_chat_link(url) {
                // A thread's link to another thread opens it here; ⌘-click in a new tab.
                let open = Intent::OpenChat {
                    chat_id: Some(chat_id.to_string()),
                };
                rsx! {
                    button {
                        class: "md-ref",
                        r#type: "button",
                        "data-tip": title.clone().unwrap_or_else(|| "Open thread".to_owned()),
                        "data-tab": tab_attr(&open),
                        onclick: move |_| send(open.clone()),
                        {inlines(content, refs)}
                    }
                }
            } else if is_safe_link(url) {
                let open = Intent::OpenLink { url: url.clone() };
                rsx! {
                    a {
                        href: url.clone(),
                        "data-tip": title.clone().unwrap_or_else(|| url.clone()),
                        target: "_blank",
                        rel: "noopener noreferrer",
                        onclick: move |event| {
                            event.prevent_default();
                            send(open.clone());
                        },
                        {inlines(content, refs)}
                    }
                }
            } else if try_consume_context::<FileLinks>().is_some()
                && (url.starts_with('/') || ot_app_core::looks_like_path(url))
            {
                // A path as a link: `[lib.rs](crates/x/src/lib.rs#L10)`.
                let open = Intent::OpenFilePath { path: url.clone() };
                rsx! {
                    button {
                        class: "md-ref md-file-link",
                        r#type: "button",
                        "data-file-path": "{url}",
                        "data-tip": "Open in Files",
                        onclick: move |_| send(open.clone()),
                        {inlines(content, refs)}
                    }
                }
            } else {
                rsx! {
                    span { class: "md-unsafe-link", title: url.clone(), {inlines(content, refs)} }
                }
            }
        }
        // A reference that resolved is a link to its plan or task; any other is the text it was
        // written as.
        Inline::Reference { id, text, code } => match refs.get(id.as_str()) {
            Some(reference) => {
                let id = reference.id.clone();
                let label = format!("{} · {}", reference.title, reference.status_label);
                let class = if *code { "md-ref code" } else { "md-ref" };
                rsx! {
                    button {
                        class,
                        r#type: "button",
                        "data-tip": "{label}",
                        aria_label: "{text}: {label}",
                        "data-tab": tab_attr(&Intent::OpenReference { id: id.clone() }),
                        onclick: move |_| send(Intent::OpenReference { id: id.clone() }),
                        "{text}"
                    }
                }
            }
            None if *code => rsx! { code { "{text}" } },
            None => rsx! { "{text}" },
        },
        Inline::Math { tex, source } => rsx! {
            Formula { tex: tex.clone(), source: source.clone(), display: false }
        },
        Inline::SoftBreak => rsx! { " " },
        Inline::HardBreak => rsx! { br {} },
    }
}

#[cfg(test)]
mod tests {
    use dioxus::core::{Mutation, VirtualDom};
    use dioxus::prelude::*;
    use ot_app_core::markdown::{Document, parse_for_view};

    use super::Markdown;
    use crate::appearance::RenderMath;

    #[component]
    fn Page(doc: Document, on: bool) -> Element {
        let on = use_memo(move || on);
        use_context_provider(|| RenderMath(on));
        rsx! { Markdown { doc } }
    }

    /// The attribute values and the texts a page sets.
    fn drawn(source: &str, on: bool) -> (Vec<String>, Vec<String>) {
        let doc = parse_for_view(source);
        let mut dom = VirtualDom::new_with_props(Page, PageProps { doc, on });
        let (mut attributes, mut texts) = (Vec::new(), Vec::new());
        for edit in dom.rebuild_to_vec().edits {
            match edit {
                Mutation::SetAttribute { name, value, .. } => {
                    attributes.push(format!("{name}={value:?}"));
                }
                Mutation::CreateTextNode { value, .. } => texts.push(value),
                _ => {}
            }
        }
        (attributes, texts)
    }

    #[test]
    fn math_is_drawn_over_its_source_only_when_it_is_on() {
        let source = "So $E = mc^2$ holds";
        let (attributes, texts) = drawn(source, false);
        assert!(attributes.is_empty(), "{attributes:?}");
        assert_eq!(texts, [source]);
        let (attributes, texts) = drawn(source, true);
        assert!(
            attributes
                .iter()
                .any(|a| a.starts_with("dangerous_inner_html=") && a.contains("<math")),
            "{attributes:?}"
        );
        assert!(texts.contains(&"$E = mc^2$".to_owned()), "{texts:?}");
    }

    /// A reply as it streams: each step is the same message with more, or other, inlines.
    #[component]
    fn Reply(step: Signal<usize>) -> Element {
        const STEPS: [&str; 5] = [
            "Look at `a`",
            "[site](https://example.com), then `crates/ui/src/lib.rs`",
            "`a` and [lib](crates/ui/src/lib.rs) and $x$",
            "[site](https://example.com) `b` [other](https://example.com)",
            "plain",
        ];
        use_context_provider(|| super::FileLinks);
        use_context_provider(|| super::RemovedCaptures(Signal::new(Vec::new())));
        let on = use_memo(|| true);
        use_context_provider(|| RenderMath(on));
        rsx! { Markdown { doc: parse_for_view(STEPS[step()]) } }
    }

    #[test]
    fn a_reply_whose_links_and_code_change_is_drawn_again() {
        thread_local! {
            static STEP: std::cell::Cell<Option<Signal<usize>>> = const { std::cell::Cell::new(None) };
            static FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        fn root() -> Element {
            let step = use_signal(|| 0);
            STEP.set(Some(step));
            rsx! {
                ErrorBoundary {
                    handle_error: |_| {
                        FAILED.set(true);
                        rsx! {}
                    },
                    Reply { step }
                }
            }
        }
        let mut dom = VirtualDom::new(root);
        dom.rebuild_in_place();
        for next in [1, 2, 3, 4, 0, 2, 1] {
            let mut step = STEP.get().expect("mounted");
            dom.in_runtime(|| step.set(next));
            dom.render_immediate(&mut dioxus::core::NoOpMutations);
            dom.render_immediate(&mut dioxus::core::NoOpMutations);
            assert!(!FAILED.get(), "step {next} panicked while drawing");
        }
    }

    #[test]
    fn tex_that_cannot_be_typeset_is_its_source_with_the_reason() {
        let (attributes, texts) = drawn("$\\nosuch{<b>}$", true);
        assert!(texts.contains(&"$\\nosuch{<b>}$".to_owned()), "{texts:?}");
        assert!(
            attributes
                .iter()
                .any(|a| a.starts_with("data-tip=") && a.contains("cannot be typeset")),
            "{attributes:?}"
        );
        assert!(
            !attributes.iter().any(|a| a.contains("inner_html")),
            "{attributes:?}"
        );
    }
}
