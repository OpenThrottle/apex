//! The glyph and tone each `FileIconKind` draws with: line icons in the `Icon` style (24×24,
//! 2px round stroke), a page outline with a mark inside for files and a folder for folders.
//! app-core decides the kind from the path; nothing here looks at an extension.

use dioxus::prelude::*;
use ot_app_core::FileIconKind;

/// A page with a folded corner: every file icon starts from it.
const PAGE: &str = "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5";

/// The SVG path data for `kind`.
pub(crate) fn file_icon_path(kind: FileIconKind) -> &'static str {
    match kind {
        FileIconKind::Folder => {
            "M3 6a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"
        }
        FileIconKind::File => PAGE,
        // A cog.
        FileIconKind::Rust => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M12 13a2 2 0 1 0 0 4a2 2 0 0 0 0-4zM12 11v1M12 18v1M8.5 15h1M14.5 15h1"
        ),
        // A T.
        FileIconKind::TypeScript => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M9 12h6M12 12v6"
        ),
        // A J.
        FileIconKind::JavaScript => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M14 12v4a2 2 0 0 1-4 0"
        ),
        // A swoosh.
        FileIconKind::Swift => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M8.5 13c2 2.2 4.5 3.7 7 4c-1.2-1.2-2-2.7-2.3-4.5"
        ),
        // M and a down arrow.
        FileIconKind::Markdown => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M8 18v-6l2 2.5l2-2.5v6M15 12v6M13.5 16.5l1.5 1.5l1.5-1.5"
        ),
        // Braces.
        FileIconKind::Json => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M10 11.5c-.8 0-1.2.4-1.2 1.2v1.1c0 .6-.4 1.2-1 1.2c.6 0 1 .6 1 1.2v1.1c0 .8.4 1.2 1.2 1.2",
            "M14 11.5c.8 0 1.2.4 1.2 1.2v1.1c0 .6.4 1.2 1 1.2c-.6 0-1 .6-1 1.2v1.1c0 .8-.4 1.2-1.2 1.2"
        ),
        // Two sliders.
        FileIconKind::Config => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M8 13h8M8 17h8M10 11.5v3M14 15.5v3"
        ),
        // A hash.
        FileIconKind::Css => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M10.5 11.5l-1 7M14.5 11.5l-1 7M8.5 13.5h7M8 16.5h7"
        ),
        // Angle brackets.
        FileIconKind::Html => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M10 12.5l-2.5 2.5l2.5 2.5M14 12.5l2.5 2.5l-2.5 2.5"
        ),
        // A database cylinder.
        FileIconKind::Sql => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M8.5 12.5c0 .8 1.6 1.5 3.5 1.5s3.5-.7 3.5-1.5s-1.6-1.5-3.5-1.5s-3.5.7-3.5 1.5v5",
            "c0 .8 1.6 1.5 3.5 1.5s3.5-.7 3.5-1.5v-5"
        ),
        // A prompt.
        FileIconKind::Shell => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M8.5 12.5l2.5 2.5l-2.5 2.5M12.5 18h3.5"
        ),
        // A mountain and a sun.
        FileIconKind::Image => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M8 18l3-3.5l2 2l1.5-1.5l1.5 3M10 12h.01"
        ),
        // A padlock.
        FileIconKind::Lock => concat!(
            "M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8zM14 3v5h5",
            "M9 15h6v3.5H9zM10.5 15v-1.5a1.5 1.5 0 0 1 3 0V15"
        ),
    }
}

/// The CSS classes for `kind`: `file-icon` and its tone modifier (the tones are in `app.css`).
pub(crate) fn file_icon_class(kind: FileIconKind) -> &'static str {
    match kind {
        FileIconKind::Folder => "file-icon file-icon--folder",
        FileIconKind::Rust => "file-icon file-icon--rust",
        FileIconKind::TypeScript => "file-icon file-icon--typescript",
        FileIconKind::JavaScript => "file-icon file-icon--javascript",
        FileIconKind::Swift => "file-icon file-icon--swift",
        FileIconKind::Markdown => "file-icon file-icon--markdown",
        FileIconKind::Json => "file-icon file-icon--json",
        FileIconKind::Config => "file-icon file-icon--config",
        FileIconKind::Css => "file-icon file-icon--css",
        FileIconKind::Html => "file-icon file-icon--html",
        FileIconKind::Sql => "file-icon file-icon--sql",
        FileIconKind::Shell => "file-icon file-icon--shell",
        FileIconKind::Image => "file-icon file-icon--image",
        FileIconKind::Lock => "file-icon file-icon--lock",
        FileIconKind::File => "file-icon file-icon--file",
    }
}

/// The icon for a file kind, in the shared `Icon` line style. `class` adds the caller's own.
#[component]
pub(crate) fn FileIcon(kind: FileIconKind, class: Option<&'static str>) -> Element {
    rsx! {
        svg {
            class: "icon {file_icon_class(kind)} {class.unwrap_or_default()}",
            view_box: "0 0 24 24",
            fill: "none",
            stroke: "currentColor",
            stroke_width: "2",
            stroke_linecap: "round",
            stroke_linejoin: "round",
            "aria-hidden": "true",
            path { d: file_icon_path(kind) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KINDS: [FileIconKind; 15] = [
        FileIconKind::Folder,
        FileIconKind::Rust,
        FileIconKind::TypeScript,
        FileIconKind::JavaScript,
        FileIconKind::Swift,
        FileIconKind::Markdown,
        FileIconKind::Json,
        FileIconKind::Config,
        FileIconKind::Css,
        FileIconKind::Html,
        FileIconKind::Sql,
        FileIconKind::Shell,
        FileIconKind::Image,
        FileIconKind::Lock,
        FileIconKind::File,
    ];

    #[test]
    fn every_kind_has_its_own_glyph_and_class() {
        let mut paths: Vec<&str> = KINDS.iter().map(|&k| file_icon_path(k)).collect();
        paths.sort_unstable();
        paths.dedup();
        assert_eq!(paths.len(), KINDS.len());
        for kind in KINDS {
            assert!(file_icon_class(kind).starts_with("file-icon file-icon--"));
            if kind != FileIconKind::Folder {
                assert!(file_icon_path(kind).starts_with(PAGE), "{kind:?}");
            }
        }
    }
}
