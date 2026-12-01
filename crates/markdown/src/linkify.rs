//! Bare-URL linking. pulldown-cmark only links `<https://…>`, but 2% of real descriptions carry
//! bare URLs (ADR-23), so text runs outside links and code are split here.

use crate::ast::{Block, Document, Inline, ListItem, TableRow};
use crate::parse::MAX_INLINE_DEPTH;

const SCHEMES: [&str; 2] = ["https://", "http://"];

/// Links every bare `http(s)://` URL in the document's text, leaving links and code alone.
pub(crate) fn linkify_document(doc: &mut Document) {
    doc.blocks.iter_mut().for_each(linkify_block);
}

fn linkify_block(block: &mut Block) {
    match block {
        Block::Heading { content, .. } | Block::Paragraph { content } => {
            linkify_inlines(content, 0)
        }
        Block::List { items, .. } => items
            .iter_mut()
            .flat_map(|ListItem { blocks, .. }| blocks.iter_mut())
            .for_each(linkify_block),
        Block::Quote { blocks } => blocks.iter_mut().for_each(linkify_block),
        Block::Table { header, rows, .. } => std::iter::once(header)
            .chain(rows.iter_mut())
            .flat_map(|TableRow { cells }| cells.iter_mut())
            .for_each(|cell| linkify_inlines(&mut cell.content, 0)),
        Block::Code { .. } | Block::Rule => {}
    }
}

/// `depth` counts the spans around `inlines`: a URL at the nesting cap stays text, so linking
/// never nests deeper than the parser allows.
fn linkify_inlines(inlines: &mut Vec<Inline>, depth: usize) {
    let mut out = Vec::with_capacity(inlines.len());
    for inline in inlines.drain(..) {
        match inline {
            Inline::Text { text } if depth < MAX_INLINE_DEPTH => out.extend(split_urls(&text)),
            Inline::Emphasis { mut content } => {
                linkify_inlines(&mut content, depth + 1);
                out.push(Inline::Emphasis { content });
            }
            Inline::Strong { mut content } => {
                linkify_inlines(&mut content, depth + 1);
                out.push(Inline::Strong { content });
            }
            Inline::Strikethrough { mut content } => {
                linkify_inlines(&mut content, depth + 1);
                out.push(Inline::Strikethrough { content });
            }
            other @ (Inline::Text { .. }
            | Inline::Code { .. }
            | Inline::Link { .. }
            | Inline::SoftBreak
            | Inline::HardBreak) => out.push(other),
        }
    }
    *inlines = out;
}

/// Splits `text` into text and link runs. Returns one `Text` when it has no URL.
pub(crate) fn split_urls(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut rest_from = 0;
    let mut search_from = 0;
    while let Some((start, end)) = next_url(text, search_from) {
        if start > rest_from {
            out.push(Inline::Text {
                text: text[rest_from..start].to_owned(),
            });
        }
        let url = text[start..end].to_owned();
        out.push(Inline::Link {
            content: vec![Inline::Text { text: url.clone() }],
            url,
            title: None,
        });
        rest_from = end;
        search_from = end;
    }
    if rest_from < text.len() || out.is_empty() {
        out.push(Inline::Text {
            text: text[rest_from..].to_owned(),
        });
    }
    out
}

/// The byte range of the next bare URL at or after `from`.
fn next_url(text: &str, from: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < bytes.len() {
        let at_word_start = i == 0 || !text[..i].chars().next_back().is_some_and(is_word_char);
        if at_word_start && let Some(scheme_len) = scheme_at(text, i) {
            let tail = &text[i + scheme_len..];
            let len = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '`' | '"'))
                .unwrap_or(tail.len());
            let url = trim_url(&text[i..i + scheme_len + len]);
            let host_ok = url[scheme_len..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric());
            if host_ok {
                return Some((i, i + url.len()));
            }
            i += scheme_len;
            continue;
        }
        // Step to the next character boundary.
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn scheme_at(text: &str, i: usize) -> Option<usize> {
    SCHEMES.iter().find_map(|scheme| {
        text.get(i..i + scheme.len())
            .filter(|s| s.eq_ignore_ascii_case(scheme))
            .map(|_| scheme.len())
    })
}

/// Drops trailing punctuation that belongs to the sentence, not the URL, and a closing bracket
/// that has no opening partner inside the URL (`(see https://x.y/z)`).
fn trim_url(mut url: &str) -> &str {
    loop {
        let Some(last) = url.chars().next_back() else {
            return url;
        };
        let trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '~' => true,
            ')' => url.matches(')').count() > url.matches('(').count(),
            ']' => url.matches(']').count() > url.matches('[').count(),
            _ => false,
        };
        if !trim {
            return url;
        }
        url = &url[..url.len() - last.len_utf8()];
    }
}

#[cfg(test)]
mod tests {
    use super::split_urls;
    use crate::ast::Inline;

    fn urls(text: &str) -> Vec<String> {
        split_urls(text)
            .into_iter()
            .filter_map(|i| match i {
                Inline::Link { url, .. } => Some(url),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn finds_urls_and_trims_sentence_punctuation() {
        assert_eq!(
            urls("See https://github.com/OpenThrottle/apex/pull/5."),
            ["https://github.com/OpenThrottle/apex/pull/5"]
        );
        assert_eq!(
            urls("(docs: https://en.wikipedia.org/wiki/Rust_(programming_language))"),
            ["https://en.wikipedia.org/wiki/Rust_(programming_language)"]
        );
        assert_eq!(
            urls("a http://a.b, then HTTPS://C.D!"),
            ["http://a.b", "HTTPS://C.D"]
        );
        assert_eq!(
            urls("x https://a.b/c?d=1&e=2#f y"),
            ["https://a.b/c?d=1&e=2#f"]
        );
    }

    #[test]
    fn leaves_non_urls_alone() {
        assert!(urls("nohttps://a.b").is_empty());
        assert!(urls("https:// spaced").is_empty());
        assert!(urls("https://").is_empty());
        assert!(urls("plain text").is_empty());
        assert_eq!(
            split_urls("plain"),
            [Inline::Text {
                text: "plain".into()
            }]
        );
    }

    #[test]
    fn keeps_the_text_around_a_url() {
        let parts = split_urls("before https://a.b after");
        assert_eq!(parts.len(), 3);
        assert_eq!(
            parts[0],
            Inline::Text {
                text: "before ".into()
            }
        );
        assert_eq!(
            parts[2],
            Inline::Text {
                text: " after".into()
            }
        );
    }

    #[test]
    fn handles_multibyte_text() {
        assert_eq!(urls("→ https://ä.example/ü ←"), ["https://ä.example/ü"]);
        assert_eq!(urls("éhttps://a.b"), Vec::<String>::new());
    }
}
