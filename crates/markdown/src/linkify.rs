//! Bare-URL linking. pulldown-cmark only links `<https://…>`, but 2% of real descriptions carry
//! bare URLs (ADR-23), so text runs outside links and code are split here.
//!
//! The same pass marks plan and task ids: a bare UUID in text, or an inline code span that is only
//! a UUID, becomes an [`Inline::Reference`] (OT plan 2472466d).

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
        Block::Collapsible { summary, children } => {
            linkify_inlines(summary, 0);
            children.iter_mut().for_each(linkify_block);
        }
        Block::Code { .. } | Block::Math { .. } | Block::Rule => {}
    }
}

/// `depth` counts the spans around `inlines`: a URL at the nesting cap stays text, so linking
/// never nests deeper than the parser allows.
fn linkify_inlines(inlines: &mut Vec<Inline>, depth: usize) {
    let mut out = Vec::with_capacity(inlines.len());
    for inline in inlines.drain(..) {
        match inline {
            Inline::Text { text } if depth < MAX_INLINE_DEPTH => {
                for part in split_urls(&text) {
                    match part {
                        Inline::Text { text } => out.extend(split_uuids(&text)),
                        link => out.push(link),
                    }
                }
            }
            Inline::Code { text } if is_uuid(text.trim()) => out.push(Inline::Reference {
                id: text.trim().to_ascii_lowercase(),
                text,
                code: true,
            }),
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
            | Inline::Reference { .. }
            | Inline::Math { .. }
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

/// One run of text split by [`split_url_runs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlRun<'a> {
    Text(&'a str),
    Url(&'a str),
}

/// Splits `text` into text and bare `http(s)://` URL runs, with the boundaries [`split_urls`]
/// uses (trailing punctuation and unbalanced closing brackets stay in the text). The runs
/// concatenate back to `text`; empty text gives no runs.
pub fn split_url_runs(text: &str) -> Vec<UrlRun<'_>> {
    split_urls(text)
        .iter()
        .scan(0, |at, part| {
            let len = match part {
                Inline::Text { text } => text.len(),
                Inline::Link { url, .. } => url.len(),
                _ => 0,
            };
            let run = &text[*at..*at + len];
            *at += len;
            Some(match part {
                Inline::Link { .. } => UrlRun::Url(run),
                _ => UrlRun::Text(run),
            })
        })
        .filter(|run| !matches!(run, UrlRun::Text("")))
        .collect()
}

/// The length of a canonical UUID: 8-4-4-4-12 hex digits.
const UUID_LEN: usize = 36;

/// Whether `s` is exactly a canonical UUID, hex digits in either case.
pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == UUID_LEN
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// A character that continues a UUID-like token, so a UUID next to one is part of something
/// longer (a word, a longer hex run, a hyphenated slug) and not a reference.
fn continues_token(c: char) -> bool {
    is_word_char(c) || c == '-'
}

/// Splits `text` into text and reference runs. Returns one `Text` when it has no UUID.
pub(crate) fn split_uuids(text: &str) -> Vec<Inline> {
    let mut out = Vec::new();
    let mut rest_from = 0;
    let mut i = 0;
    while i + UUID_LEN <= text.len() {
        // `get` is `None` when the range splits a character, so `i + UUID_LEN` is a boundary below.
        if let Some(id) = text.get(i..i + UUID_LEN).filter(|c| is_uuid(c))
            && !text[..i].chars().next_back().is_some_and(continues_token)
            && !text[i + UUID_LEN..]
                .chars()
                .next()
                .is_some_and(continues_token)
        {
            if i > rest_from {
                out.push(Inline::Text {
                    text: text[rest_from..i].to_owned(),
                });
            }
            out.push(Inline::Reference {
                id: id.to_ascii_lowercase(),
                text: id.to_owned(),
                code: false,
            });
            i += UUID_LEN;
            rest_from = i;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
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
    use super::{is_uuid, split_urls, split_uuids};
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

    const ID: &str = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8";

    fn references(text: &str) -> Vec<(String, String)> {
        split_uuids(text)
            .into_iter()
            .filter_map(|i| match i {
                Inline::Reference { id, text, code } => {
                    assert!(!code);
                    Some((id, text))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn recognises_canonical_uuids_only() {
        assert!(is_uuid(ID));
        assert!(is_uuid(&ID.to_ascii_uppercase()));
        assert!(!is_uuid("9be2c046-27d7-4ba8-bf99-cb7f1dcb16d"));
        assert!(!is_uuid("9be2c04627d74ba8bf99cb7f1dcb16d8"));
        assert!(!is_uuid("9be2c046_27d7-4ba8-bf99-cb7f1dcb16d8"));
        assert!(!is_uuid("zbe2c046-27d7-4ba8-bf99-cb7f1dcb16d8"));
    }

    #[test]
    fn splits_bare_uuids_out_of_text() {
        let parts = split_uuids(&format!("The parent is {ID}. Next."));
        assert_eq!(
            parts,
            [
                Inline::Text {
                    text: "The parent is ".into()
                },
                Inline::Reference {
                    id: ID.into(),
                    text: ID.into(),
                    code: false
                },
                Inline::Text {
                    text: ". Next.".into()
                },
            ]
        );
    }

    #[test]
    fn keeps_how_it_was_written_and_lowercases_the_id() {
        let upper = ID.to_ascii_uppercase();
        assert_eq!(
            references(&format!("({upper})")),
            [(ID.to_owned(), upper.clone())]
        );
    }

    #[test]
    fn leaves_uuids_inside_longer_tokens_alone() {
        assert!(references(&format!("x{ID}")).is_empty());
        assert!(references(&format!("{ID}0")).is_empty());
        assert!(references(&format!("{ID}-suffix")).is_empty());
        assert!(references(&format!("prefix-{ID}")).is_empty());
        assert!(references("9be2c046-27d7-4ba8-bf99-cb7f1dcb16dz").is_empty());
        assert_eq!(references(&format!("{ID}, {ID}")).len(), 2);
    }

    #[test]
    fn handles_multibyte_text_around_uuids() {
        assert_eq!(references(&format!("→ {ID} ←")).len(), 1);
        assert_eq!(split_uuids("ü").len(), 1);
    }
}
