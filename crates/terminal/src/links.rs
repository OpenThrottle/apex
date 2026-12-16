//! The local URLs a terminal prints (plan 01a27bad): a dev server's `http://localhost:5173/`, so a
//! thread can list its running dev servers and open one in its Browser pane.
//!
//! Detection reads the parsed screen, not the raw bytes: colours and cursor moves inside a URL
//! (Vite prints its port in bold) are already gone, a URL a program wrapped at the right edge is
//! joined back up, and an OSC 8 hyperlink's target is read from the cells it covers. [`local_urls`]
//! is the pure part: text and link targets in, URLs out.
//!
//! A URL is local when its host is `localhost`, a `*.localhost` name, `127.0.0.1`, `0.0.0.0` or
//! `[::1]`, over http or https. A URL is kept as printed; turning `0.0.0.0` into `localhost` to
//! open it is the client's call.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;

use crate::screen::Screen;
use crate::search::row_text;

/// The most local URLs a terminal keeps; past it the oldest go.
pub const MAX_LOCAL_URLS: usize = 8;

/// History lines read above the screen on each scan. Scans run often while output flows, and
/// what was found stays found ([`merge`]), so a dev server's banner is caught before it scrolls
/// this far.
const SCAN_HISTORY: usize = 500;

/// Every local URL in `text` and in `links` (OSC 8 targets), in the order first seen (the text's,
/// then the links'), each once. Two spellings of one URL that differ only by an empty path
/// (`http://localhost:3000` and `http://localhost:3000/`) count as one, the first kept.
#[must_use]
pub fn local_urls<'a>(text: &str, links: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut found = Vec::new();
    for url in urls_in(text) {
        if is_local_url(url) {
            push_unique(&mut found, url);
        }
    }
    for url in links.into_iter().map(str::trim) {
        if is_local_url(url) {
            push_unique(&mut found, url);
        }
    }
    found
}

/// Whether `url` is an http or https URL whose host is local (see the module docs), with at most a
/// valid port and then nothing, a path, a query or a fragment.
#[must_use]
pub fn is_local_url(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
        let Some((host, after)) = bracketed.split_once(']') else {
            return false;
        };
        if host != "::1" {
            return false;
        }
        match after {
            "" => (host, None),
            _ => match after.strip_prefix(':') {
                Some(port) => (host, Some(port)),
                None => return false,
            },
        }
    } else {
        match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        }
    };
    let port_ok = port.is_none_or(|port| {
        !port.is_empty()
            && port.len() <= 5
            && port.bytes().all(|b| b.is_ascii_digit())
            && port.parse::<u32>().is_ok_and(|p| (1..=65_535).contains(&p))
    });
    port_ok && is_local_host(host)
}

fn is_local_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    if matches!(host.as_str(), "localhost" | "127.0.0.1" | "0.0.0.0" | "::1") {
        return true;
    }
    host.strip_suffix(".localhost").is_some_and(|name| {
        !name.is_empty()
            && name.split('.').all(|label| {
                !label.is_empty()
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    })
}

/// The http and https URLs in `text`, trailing punctuation trimmed; local or not.
fn urls_in(text: &str) -> impl Iterator<Item = &str> {
    let lower = text.to_ascii_lowercase();
    let mut starts = Vec::new();
    let mut from = 0;
    while let Some(at) = lower[from..].find("http") {
        let at = from + at;
        let rest = &lower[at..];
        if rest.starts_with("http://") || rest.starts_with("https://") {
            starts.push(at);
        }
        from = at + 4;
    }
    starts.into_iter().map(move |at| trim_url(&text[at..]))
}

/// The URL `text` starts with: up to a blank, a non-ASCII character (a box's `│`) or a character
/// that never ends up in one unescaped, then without the punctuation a sentence puts after it.
fn trim_url(text: &str) -> &str {
    let end = text
        .find(|c: char| !c.is_ascii_graphic() || "<>\"'`{}|\\^".contains(c))
        .unwrap_or(text.len());
    let mut url = &text[..end];
    loop {
        let Some(last) = url.chars().last() else {
            return url;
        };
        let unbalanced = |open: char, close: char| {
            last == close && url.matches(close).count() > url.matches(open).count()
        };
        if ".,;:!?*".contains(last)
            || unbalanced('(', ')')
            || unbalanced('[', ']')
            || unbalanced('{', '}')
        {
            url = &url[..url.len() - 1];
        } else {
            return url;
        }
    }
}

/// The URL with an empty path written as none, to tell two spellings of one URL apart from two.
fn dedup_key(url: &str) -> String {
    let lower = url.to_ascii_lowercase();
    match lower.strip_suffix('/') {
        Some(bare)
            if !bare
                .split_once("://")
                .is_some_and(|(_, rest)| rest.contains('/')) =>
        {
            bare.to_owned()
        }
        _ => lower,
    }
}

fn push_unique(found: &mut Vec<String>, url: &str) {
    let key = dedup_key(url);
    if !found.iter().any(|known| dedup_key(known) == key) {
        found.push(url.to_owned());
    }
}

/// `seen` with `new` added at the end, each once, the oldest dropped past [`MAX_LOCAL_URLS`].
pub(crate) fn merge(seen: &mut Vec<String>, new: Vec<String>) {
    for url in new {
        push_unique(seen, &url);
    }
    let over = seen.len().saturating_sub(MAX_LOCAL_URLS);
    seen.drain(..over);
}

/// The local URLs on the screen and in the last [`SCAN_HISTORY`] lines above it: rows a program
/// wrapped are joined, and OSC 8 targets read from the cells.
pub(crate) fn scan(screen: &Screen) -> Vec<String> {
    let grid = screen.term().grid();
    let history = SCAN_HISTORY.min(grid.history_size());
    let first = -i32::try_from(history).unwrap_or(i32::MAX);
    let last = i32::try_from(grid.screen_lines()).unwrap_or(i32::MAX);
    let mut text = String::new();
    let mut links: Vec<String> = Vec::new();
    for line in (first..last).map(Line) {
        let row = &grid[line];
        text.push_str(&row_text(screen, line));
        let wrapped = row[grid.last_column()].flags.contains(Flags::WRAPLINE);
        if !wrapped {
            text.push('\n');
        }
        for column in 0..grid.columns() {
            if let Some(link) = row[Column(column)].hyperlink()
                && links.last().is_none_or(|last| last != link.uri())
            {
                links.push(link.uri().to_owned());
            }
        }
    }
    local_urls(&text, links.iter().map(String::as_str))
}

#[cfg(test)]
mod tests;
