//! Collapsible sections, found in the source before pulldown-cmark sees it.
//!
//! Linear writes them as `+++ Title` ... `+++`, GitHub as `<details><summary>Title</summary>` ...
//! `</details>`. Neither is CommonMark (the second is raw HTML, which would show literally), and
//! their content is Markdown, so [`split`] cuts the source at the section's lines and the caller
//! parses the inside recursively. Only lines at the top level of the source (indented at most three
//! spaces, outside a fenced code block) open a section, and a section with no closing line is left
//! alone, so it renders exactly as it did before.

use crate::ast::Inline;

/// Collapsibles nest at most this deep; a deeper one stays as text.
pub(crate) const MAX_DEPTH: usize = 4;

/// What [`split`] found in a source.
pub(crate) enum Piece<'a> {
    /// Source for the ordinary parser.
    Text(&'a str),
    Section {
        /// The title's Markdown source.
        title: String,
        /// The Markdown inside.
        body: String,
    },
}

/// Cuts `source` into ordinary text and collapsible sections. A source with no section comes back
/// as one `Text`.
pub(crate) fn split(source: &str) -> Vec<Piece<'_>> {
    let lines: Vec<(usize, &str)> = line_starts(source);
    let mut pieces = Vec::new();
    let mut text_from = 0;
    let mut i = 0;
    let mut fence = None;
    while i < lines.len() {
        let line = lines[i].1;
        if update_fence(&mut fence, line) || fence.is_some() {
            i += 1;
            continue;
        }
        if let Some((end, title, body)) = section_at(&lines, i, source) {
            if lines[i].0 > text_from {
                pieces.push(Piece::Text(&source[text_from..lines[i].0]));
            }
            pieces.push(Piece::Section { title, body });
            text_from = lines.get(end + 1).map_or(source.len(), |l| l.0);
            i = end + 1;
        } else {
            i += 1;
        }
    }
    if text_from < source.len() {
        pieces.push(Piece::Text(&source[text_from..]));
    }
    pieces
}

/// A title as inlines: its Markdown, one line, with any HTML tags dropped.
pub(crate) fn title_inlines(
    title: &str,
    parse_inline: impl Fn(&str) -> Vec<Inline>,
) -> Vec<Inline> {
    let flat = strip_tags(title)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let inlines = if flat.is_empty() {
        Vec::new()
    } else {
        parse_inline(&flat)
    };
    if inlines.is_empty() {
        vec![Inline::Text {
            text: "Details".to_owned(),
        }]
    } else {
        inlines
    }
}

fn line_starts(source: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut at = 0;
    for line in source.split_inclusive('\n') {
        out.push((at, line.trim_end_matches(['\n', '\r'])));
        at += line.len();
    }
    out
}

/// The section that opens on line `i`: the line it closes on, its title and its body.
fn section_at(lines: &[(usize, &str)], i: usize, source: &str) -> Option<(usize, String, String)> {
    let line = lines[i].1;
    if indent(line) > 3 {
        return None;
    }
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("+++")
        && rest.starts_with([' ', '\t'])
        && !rest.trim().is_empty()
    {
        let end = linear_close(lines, i)?;
        let body = slice(lines, i + 1, end, source);
        return Some((end, rest.trim().to_owned(), body));
    }
    if is_details_open(trimmed) {
        let end = details_close(lines, i)?;
        let all = slice(lines, i, end + 1, source);
        let all = all.trim();
        let inner = all.strip_suffix("</details>")?;
        let inner = inner[inner.find('>')? + 1..].trim_start();
        let (title, body) = split_summary(inner);
        return Some((end, title, body));
    }
    None
}

fn slice(lines: &[(usize, &str)], from: usize, to: usize, source: &str) -> String {
    let start = lines.get(from).map_or(source.len(), |l| l.0);
    let stop = lines.get(to).map_or(source.len(), |l| l.0);
    source[start..stop.max(start)].to_owned()
}

fn linear_close(lines: &[(usize, &str)], open: usize) -> Option<usize> {
    let mut depth = 1;
    let mut fence = None;
    for (j, (_, line)) in lines.iter().enumerate().skip(open + 1) {
        if update_fence(&mut fence, line) || fence.is_some() || indent(line) > 3 {
            continue;
        }
        let trimmed = line.trim();
        if trimmed == "+++" {
            depth -= 1;
            if depth == 0 {
                return Some(j);
            }
        } else if trimmed.starts_with("+++ ") || trimmed.starts_with("+++\t") {
            depth += 1;
        }
    }
    None
}

fn details_close(lines: &[(usize, &str)], open: usize) -> Option<usize> {
    let mut depth: i64 = 0;
    let mut fence = None;
    for (j, (_, line)) in lines.iter().enumerate().skip(open) {
        if j > open && (update_fence(&mut fence, line) || fence.is_some()) {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        depth += count_opens(&lower) as i64 - lower.matches("</details>").count() as i64;
        if depth <= 0 {
            return (depth == 0 && lower.trim_end().ends_with("</details>")).then_some(j);
        }
    }
    None
}

/// `<details>` tags in a lower-case line, with or without attributes.
fn count_opens(lower: &str) -> usize {
    lower
        .match_indices("<details")
        .filter(|(at, _)| {
            lower[at + "<details".len()..].starts_with(|c: char| c == '>' || c.is_whitespace())
        })
        .count()
}

fn is_details_open(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("<details")
        && lower["<details".len()..].starts_with(|c: char| c == '>' || c.is_whitespace())
        && lower.contains('>')
}

/// `<summary>Title</summary>rest` into the title and the rest. No summary gives GitHub's default.
fn split_summary(inner: &str) -> (String, String) {
    let lower = inner.to_ascii_lowercase();
    if lower.starts_with("<summary")
        && lower["<summary".len()..].starts_with(|c: char| c == '>' || c.is_whitespace())
        && let Some(open_end) = inner.find('>')
        && let Some(close) = lower.find("</summary>")
        && close > open_end
    {
        return (
            inner[open_end + 1..close].to_owned(),
            inner[close + "</summary>".len()..].to_owned(),
        );
    }
    (String::new(), inner.to_owned())
}

fn strip_tags(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '<' if !in_tag
                && chars
                    .peek()
                    .is_some_and(|n| n.is_ascii_alphabetic() || *n == '/') =>
            {
                in_tag = true;
            }
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn indent(line: &str) -> usize {
    line.chars().take_while(|c| *c == ' ').count()
}

/// Tracks fenced code blocks. Returns true on the line that opens or closes one.
fn update_fence(fence: &mut Option<(char, usize)>, line: &str) -> bool {
    if indent(line) > 3 {
        return false;
    }
    let trimmed = line.trim();
    let Some(marker) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~') else {
        return false;
    };
    let run = trimmed.chars().take_while(|c| *c == marker).count();
    if run < 3 {
        return false;
    }
    match *fence {
        None => {
            *fence = Some((marker, run));
            true
        }
        Some((open, len))
            if open == marker && run >= len && trimmed.chars().all(|c| c == marker) =>
        {
            *fence = None;
            true
        }
        Some(_) => false,
    }
}
