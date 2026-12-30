//! Markdown for OpenThrottle: one parser, an owned typed tree, two native renderers (ADR-23).
//!
//! [`parse`] turns Markdown into a [`Document`]: plain enums and structs that `app-core` carries in
//! its views, `ot-ffi` mirrors into Swift, and each UI renders natively. The parser
//! (pulldown-cmark) never leaks out of this crate.
//!
//! The supported subset is CommonMark plus GFM tables, task lists and strikethrough, and bare
//! `http(s)://` URLs are linked. Anything else degrades to text: raw HTML is shown literally, and
//! images become links so a renderer never fetches anything. Parsing never fails and never panics.
//!
//! Math is off by default and a choice of each device (plan 01a2c5ba decision 14): [`parse`] leaves it
//! as text, [`parse_with_math`] finds it, and [`to_mathml`] typesets one formula. A view's document
//! comes from [`parse_for_view`], which keeps what [`Document::with_math`] needs.

mod ast;
mod collapsible;
mod highlight;
mod linkify;
mod math;
mod mathml;
mod parse;
mod plain;
mod table;

pub use ast::{Block, ColumnAlignment, Document, Inline, ListItem, TableCell, TableRow};
pub use highlight::{
    CodeClass, CodeRun, SourceRun, SourceStyle, highlight, highlight_code, is_fence,
    list_marker_len,
};
pub use linkify::{UrlRun, split_url_runs};
pub use mathml::{MAX_MATH_DEPTH, MAX_TEX_BYTES, to_mathml};
pub use parse::{MAX_BLOCK_DEPTH, MAX_INLINE_DEPTH, parse, parse_for_view, parse_with_math};
pub use plain::{to_plain_text, to_spoken_text};
pub use table::to_aligned_text;

/// Whether a renderer may open `url`: only `http`, `https` and `mailto` links with no whitespace
/// or control characters. Both UIs call this, so they agree on what is clickable; a link that is
/// not safe renders as its text.
pub fn is_safe_link(url: &str) -> bool {
    const SCHEMES: [&str; 3] = ["https://", "http://", "mailto:"];
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    SCHEMES.iter().any(|scheme| {
        url.len() > scheme.len()
            && url
                .get(..scheme.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme))
    })
}

#[cfg(test)]
mod tests {
    use super::is_safe_link;

    #[test]
    fn safe_links_are_web_and_mail_only() {
        assert!(is_safe_link("https://github.com/OpenThrottle/apex/pull/5"));
        assert!(is_safe_link("HTTP://example.com"));
        assert!(is_safe_link("mailto:someone@example.com"));
        assert!(!is_safe_link("https://"));
        assert!(!is_safe_link("javascript:alert(1)"));
        assert!(!is_safe_link("file:///etc/passwd"));
        assert!(!is_safe_link("docs/decisions/README.md"));
        assert!(!is_safe_link(" https://example.com"));
        assert!(!is_safe_link("https://exa mple.com"));
        assert!(!is_safe_link("https://example.com\n"));
        assert!(!is_safe_link(""));
    }
}
