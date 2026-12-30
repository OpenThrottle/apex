//! What an attachment's preview shows (plan 01a29437), worked out from its name and bytes: the
//! type, how much of the file is needed, and the parsed content. No UI framework; the UI only
//! draws [`Content`].

pub mod csv;
pub mod pdf;
pub mod zip;

use ot_markdown::{CodeRun, Document, SourceRun};

/// What a file is previewed as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image(&'static str),
    Audio(&'static str),
    Pdf,
    Zip,
    Csv(char),
    Markdown,
    Html,
    /// Text of any other name, or a file nothing above claims.
    Other,
}

/// How much of a text file is shown.
const TEXT_BYTES: usize = 256 * 1024;
/// How much of an HTML file is drawn.
const HTML_BYTES: usize = 2 * 1024 * 1024;
const CODE_LINES: usize = 4000;
const TABLE_ROWS: usize = 500;
const TABLE_COLUMNS: usize = 50;
const ZIP_ENTRIES: usize = 1000;
const PDF_PAGES: usize = 10;

/// The kind `name` says the file is, else what `head` (its first bytes) says.
#[must_use]
pub fn kind(name: &str, head: &[u8]) -> Kind {
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Kind::Image("image/png");
    }
    if head.starts_with(&[0xff, 0xd8, 0xff]) {
        return Kind::Image("image/jpeg");
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Kind::Image("image/gif");
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP".as_slice()) {
        return Kind::Image("image/webp");
    }
    if head.starts_with(b"%PDF-") {
        return Kind::Pdf;
    }
    match extension(name).as_str() {
        "pdf" => Kind::Pdf,
        "zip" => Kind::Zip,
        "csv" => Kind::Csv(','),
        "tsv" => Kind::Csv('\t'),
        "md" | "markdown" => Kind::Markdown,
        "html" | "htm" => Kind::Html,
        "mp3" => Kind::Audio("audio/mpeg"),
        "wav" => Kind::Audio("audio/wav"),
        "m4a" => Kind::Audio("audio/mp4"),
        "aac" => Kind::Audio("audio/aac"),
        "ogg" | "oga" | "opus" => Kind::Audio("audio/ogg"),
        "flac" => Kind::Audio("audio/flac"),
        _ => Kind::Other,
    }
}

fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// How many bytes from the start of the file a preview of it reads; `None` for all of it.
#[must_use]
pub fn read_limit(name: &str, head: &[u8]) -> Option<usize> {
    match kind(name, head) {
        Kind::Image(_) | Kind::Audio(_) | Kind::Pdf | Kind::Zip => None,
        Kind::Html => Some(HTML_BYTES),
        Kind::Csv(_) | Kind::Markdown | Kind::Other => Some(TEXT_BYTES),
    }
}

/// What the preview draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Image {
        mime: &'static str,
        bytes: Vec<u8>,
    },
    Audio {
        mime: &'static str,
        bytes: Vec<u8>,
    },
    Code {
        text: String,
        /// Contiguous runs covering `text`.
        runs: Vec<CodeRun>,
    },
    Markdown {
        doc: Document,
        source: String,
        /// Contiguous runs covering `source`.
        runs: Vec<SourceRun>,
    },
    Table(csv::Table),
    /// Untrusted: draw it only in the sandboxed frame.
    Html(String),
    Pdf(pdf::Pages),
    Zip(zip::Listing),
    /// Nothing to draw: name, type and size say what there is.
    Other,
}

/// A preview: the content and what to say about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Preview {
    pub content: Content,
    /// "PDF document", "Rust source".
    pub type_label: String,
    /// Why only part is shown, or why nothing can be.
    pub note: Option<String>,
}

/// The preview of the file `name` of `total` bytes, of which `bytes` are the start: all of it, or
/// at least [`read_limit`] bytes.
#[must_use]
pub fn preview(name: &str, mut bytes: Vec<u8>, total: u64) -> Preview {
    let kind = kind(name, &bytes);
    let limit = read_limit(name, &bytes);
    if let Some(limit) = limit {
        bytes.truncate(limit);
    }
    let cut = (bytes.len() as u64) < total;
    let part = cut.then(|| {
        format!(
            "Showing the first {} of {}. Open the file to read the rest.",
            size(bytes.len() as u64),
            size(total)
        )
    });
    let done = |content, type_label: &str, note| Preview {
        content,
        type_label: type_label.to_owned(),
        note,
    };
    match kind {
        Kind::Image(mime) => done(Content::Image { mime, bytes }, "Image", None),
        Kind::Audio(mime) => done(Content::Audio { mime, bytes }, "Audio", None),
        Kind::Pdf => match pdf::pages(&bytes, PDF_PAGES) {
            Ok(pages) => {
                let note = (pages.total > pages.images.len()).then(|| {
                    format!(
                        "Showing the first {} of {} pages.",
                        pages.images.len(),
                        pages.total
                    )
                });
                done(Content::Pdf(pages), "PDF document", note)
            }
            Err(err) => {
                let message = match err {
                    pdf::PdfError::Locked => {
                        "This PDF is password-protected, so it cannot be previewed."
                    }
                    pdf::PdfError::Damaged => "This PDF could not be read. It may be damaged.",
                };
                done(Content::Other, "PDF document", Some(message.to_owned()))
            }
        },
        Kind::Zip => match zip::list(&bytes, ZIP_ENTRIES) {
            Some(listing) => {
                let note = if listing.encrypted {
                    Some(
                        "This ZIP is password-protected. Its names are listed, but its files \
                         cannot be unpacked without the password."
                            .to_owned(),
                    )
                } else {
                    (listing.total > listing.entries.len() as u64).then(|| {
                        format!(
                            "Showing the first {} of {} entries.",
                            listing.entries.len(),
                            listing.total
                        )
                    })
                };
                done(Content::Zip(listing), "ZIP archive", note)
            }
            None => done(
                Content::Other,
                "ZIP archive",
                Some("This ZIP could not be read. It may be damaged.".to_owned()),
            ),
        },
        Kind::Html => done(
            Content::Html(String::from_utf8_lossy(&bytes).into_owned()),
            "HTML page",
            part,
        ),
        Kind::Markdown | Kind::Csv(_) | Kind::Other => {
            let Some(mut text) = text(bytes, cut) else {
                return done(Content::Other, "File", None);
            };
            match kind {
                Kind::Markdown => done(
                    Content::Markdown {
                        doc: ot_markdown::parse_for_view(&text),
                        runs: ot_markdown::highlight(&text),
                        source: text,
                    },
                    "Markdown",
                    part,
                ),
                Kind::Csv(delimiter) => {
                    let table = csv::parse(&text, delimiter, TABLE_ROWS, TABLE_COLUMNS);
                    let note = if table.more_rows || table.more_columns {
                        Some(format!(
                            "Showing the first {TABLE_ROWS} rows and {TABLE_COLUMNS} columns at \
                             most. Open the file to read the rest."
                        ))
                    } else {
                        part
                    };
                    done(Content::Table(table), "Table", note)
                }
                _ => {
                    let mut note = part;
                    if let Some((end, _)) = text.match_indices('\n').nth(CODE_LINES - 1)
                        && end + 1 < text.len()
                    {
                        text.truncate(end + 1);
                        note = Some(format!(
                            "Showing the first {CODE_LINES} lines. Open the file to read the rest."
                        ));
                    }
                    let runs = ot_markdown::highlight_code(&extension(name), &text);
                    done(Content::Code { text, runs }, "Text", note)
                }
            }
        }
    }
}

/// `bytes` as text: UTF-8 with no NUL byte. A `cut` file may end inside a character.
fn text(mut bytes: Vec<u8>, cut: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    if cut
        && let Err(err) = std::str::from_utf8(&bytes)
        && err.error_len().is_none()
    {
        bytes.truncate(err.valid_up_to());
    }
    String::from_utf8(bytes).ok()
}

/// "1.2 MB", "340 KB", "12 bytes".
#[must_use]
pub fn size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        #[allow(clippy::cast_precision_loss)]
        let mb = bytes as f64 / MB as f64;
        format!("{mb:.1} MB")
    } else if bytes >= KB {
        format!("{} KB", bytes.div_ceil(KB))
    } else {
        format!("{bytes} bytes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(name: &str, bytes: &[u8]) -> Preview {
        preview(name, bytes.to_vec(), bytes.len() as u64)
    }

    #[test]
    fn each_type_is_told_apart() {
        assert!(matches!(
            of("a.png", b"\x89PNG\r\n\x1a\n").content,
            Content::Image { .. }
        ));
        assert!(matches!(
            of("a.mp3", b"ID3\0").content,
            Content::Audio {
                mime: "audio/mpeg",
                ..
            }
        ));
        assert!(matches!(
            of("a.rs", b"fn a() {}").content,
            Content::Code { .. }
        ));
        assert!(matches!(
            of("A.MD", b"# hi").content,
            Content::Markdown { .. }
        ));
        assert!(matches!(of("a.csv", b"a,b").content, Content::Table(_)));
        assert!(matches!(of("a.html", b"<p>").content, Content::Html(_)));
        assert!(matches!(
            of("a.pdf", &pdf::tests::document("hi", "")).content,
            Content::Pdf(_)
        ));
        assert!(matches!(
            of("a.zip", &zip::tests::archive(&[("a", b"1")], 0)).content,
            Content::Zip(_)
        ));
        assert!(matches!(of("a.bin", b"\0\x01").content, Content::Other));
    }

    #[test]
    fn a_damaged_pdf_and_a_locked_zip_say_so() {
        let pdf = of("a.pdf", b"%PDF-1.7\n\0garbage");
        assert_eq!(pdf.content, Content::Other);
        assert!(pdf.note.is_some_and(|n| n.contains("damaged")));
        let zip = of("a.zip", &zip::tests::archive(&[("a", b"1")], 1));
        assert!(zip.note.is_some_and(|n| n.contains("password-protected")));
    }

    #[test]
    fn a_large_text_shows_its_first_part_and_says_so() {
        let long = "é".repeat(TEXT_BYTES);
        let shown = preview("a.txt", long.clone().into_bytes(), long.len() as u64);
        let Content::Code { text, .. } = shown.content else {
            panic!("not text");
        };
        assert_eq!(text.len(), TEXT_BYTES);
        assert_eq!(
            shown.note.as_deref(),
            Some("Showing the first 256 KB of 512 KB. Open the file to read the rest.")
        );
        let lines = "x\n".repeat(CODE_LINES + 1);
        assert!(of("a.txt", lines.as_bytes()).note.is_some());
    }
}
