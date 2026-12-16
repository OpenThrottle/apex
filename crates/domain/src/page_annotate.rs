//! Region annotations on a native tab (plan 01a27bad): the script that takes the page's pointer,
//! draws the regions the user drags out and reports each ([`ANNOTATE_SCRIPT`]), and what it
//! reports ([`AnnotatedRegion`]). A streamed tab needs no script: the app draws over its frames.

use serde::{Deserialize, Serialize};

/// The script, `(mode) => null`: see `page_annotate.js` for the modes.
pub const ANNOTATE_SCRIPT: &str = include_str!("page_annotate.js");

/// A region the user dragged out on a native page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotatedRegion {
    pub url: String,
    /// In the page's viewport, in CSS pixels: what a snapshot of the webview takes.
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    /// Its top left in the document, in CSS pixels.
    pub doc_x: f64,
    pub doc_y: f64,
}

/// The script called as `mode` (`listen`, `keep`, `drop` or `unlisten`): an expression for a
/// page to evaluate.
#[must_use]
pub fn annotate_expression(mode: &str) -> String {
    let mode = serde_json::to_string(mode).unwrap_or_else(|_| "\"unlisten\"".to_owned());
    format!("({})({mode})", ANNOTATE_SCRIPT.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_the_script_with_its_mode() {
        let expression = annotate_expression("keep");
        assert!(expression.starts_with('('));
        assert!(expression.contains("(mode) =>"));
        assert!(expression.ends_with(")(\"keep\")"));
    }

    #[test]
    fn reads_a_region() {
        let region: AnnotatedRegion = serde_json::from_str(
            r#"{"url":"http://localhost:5173/","x":10,"y":20,"width":300,"height":120,"docX":10,"docY":420}"#,
        )
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(region.doc_y, 420.0);
        assert_eq!(region.width, 300.0);
    }
}
