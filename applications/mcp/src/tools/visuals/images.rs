//! Local images in a visual's HTML, inlined as `data:` URLs (plan 01a2344c's follow-up).
//!
//! The sandbox a visual renders in has no file or network access, so a local path would show as a
//! broken image. ot-mcp reads each local file the HTML points at and writes its bytes into the
//! HTML: `<img src>`, `srcset` (on `<img>` and `<source>`), `href`/`xlink:href` on inline SVG's
//! `<image>`, and CSS `url(...)` in `<style>` and `style=` attributes. `data:`, `http(s):` and
//! other URLs are left as they are. The scan is a small tokenizer, not a full HTML parser: it
//! knows tags, quoted and bare attribute values, comments, and the raw text of `<script>` and
//! `<style>`, which is all an image reference needs.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ot_client::domain::VISUAL_HTML_MAX_BYTES;
use url::Url;

/// HTML with its local images inlined.
#[derive(Debug)]
pub(super) struct Inlined {
    pub(super) html: String,
    /// Distinct files inlined (one file referenced twice counts once).
    pub(super) images: usize,
    /// How many bytes the inlining added to the HTML.
    pub(super) added_bytes: usize,
}

/// Every local image reference that could not be inlined, so the agent can fix them all at once.
#[derive(Debug)]
pub(super) struct Unresolved(Vec<Failure>);

#[derive(Debug)]
struct Failure {
    /// The reference as the HTML wrote it.
    written: String,
    /// Where it resolved to, when it got that far.
    path: Option<PathBuf>,
    reason: String,
}

impl fmt::Display for Unresolved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self.0.len();
        write!(
            f,
            "Could not inline {count} local image{}; fix every path below and call show_visual \
             again:",
            if count == 1 { "" } else { "s" }
        )?;
        for failure in &self.0 {
            write!(f, "\n- {}", failure.written)?;
            if let Some(path) = &failure.path
                && path.as_os_str() != failure.written.as_str()
            {
                write!(f, " ({})", path.display())?;
            }
            write!(f, ": {}", failure.reason)?;
        }
        Ok(())
    }
}

/// `html` with every local image it references rewritten as a `data:` URL. Relative paths resolve
/// against `cwd`. Fails, naming every failing reference, when a file is missing, unreadable or not
/// a PNG, JPEG, GIF, WebP or SVG image (sniffed from its bytes, not its extension).
pub(super) fn inline_local_images(html: &str, cwd: Option<&Path>) -> Result<Inlined, Unresolved> {
    let mut loaded: HashMap<PathBuf, Result<String, String>> = HashMap::new();
    let mut replacements: Vec<(Range<usize>, PathBuf)> = Vec::new();
    let mut failures: Vec<Failure> = Vec::new();
    let mut ranges = references(html);
    ranges.sort_by_key(|range| range.start);
    ranges.dedup();
    for range in ranges {
        let written = &html[range.clone()];
        let path = match target(written, cwd) {
            Target::Skip => continue,
            Target::Fail(reason) => {
                push_failure(&mut failures, written, None, reason);
                continue;
            }
            Target::Local(path) => path,
        };
        let entry = loaded.entry(path.clone()).or_insert_with(|| load(&path));
        match entry {
            Ok(_) => replacements.push((range, path)),
            Err(reason) => push_failure(&mut failures, written, Some(path), reason.clone()),
        }
    }
    if !failures.is_empty() {
        return Err(Unresolved(failures));
    }
    let mut out = String::with_capacity(html.len());
    let mut at = 0;
    let mut used: Vec<&PathBuf> = Vec::new();
    for (range, path) in &replacements {
        let Some(Ok(data_url)) = loaded.get(path) else {
            continue;
        };
        out.push_str(&html[at..range.start]);
        out.push_str(data_url);
        at = range.end;
        if !used.contains(&path) {
            used.push(path);
        }
    }
    out.push_str(&html[at..]);
    let added_bytes = out.len().saturating_sub(html.len());
    Ok(Inlined {
        images: used.len(),
        added_bytes,
        html: out,
    })
}

fn push_failure(failures: &mut Vec<Failure>, written: &str, path: Option<PathBuf>, reason: String) {
    if failures.iter().all(|failure| failure.written != written) {
        failures.push(Failure {
            written: written.to_owned(),
            path,
            reason,
        });
    }
}

enum Target {
    /// Not a local file: a `data:` or remote URL, a fragment, or empty.
    Skip,
    Local(PathBuf),
    Fail(String),
}

/// What a reference, as written in the HTML, points at.
fn target(written: &str, cwd: Option<&Path>) -> Target {
    let value = decode_entities(written.trim());
    if value.is_empty() || value.starts_with('#') || value.starts_with("//") {
        return Target::Skip;
    }
    if value.len() >= 5 && value[..5].eq_ignore_ascii_case("file:") {
        return match Url::parse(&value)
            .ok()
            .and_then(|url| url.to_file_path().ok())
        {
            Some(path) => Target::Local(ot_platform::files::canonicalize(&path).unwrap_or(path)),
            None => Target::Fail("is not a file URL naming a local path".to_owned()),
        };
    }
    if has_scheme(&value) {
        return Target::Skip;
    }
    let as_written = Path::new(&value);
    let raw = if as_written.is_absolute() {
        as_written.to_path_buf()
    } else if let Some(cwd) = cwd {
        cwd.join(as_written)
    } else {
        return Target::Fail(
            "is a relative path, and ot-mcp has no working folder to resolve it against; use an \
             absolute path"
                .to_owned(),
        );
    };
    if raw.exists() {
        return Target::Local(ot_platform::files::canonicalize(&raw).unwrap_or(raw));
    }
    // Read as a relative URL instead: percent-escapes decoded, `?query` and `#fragment` dropped.
    let base = match cwd {
        Some(cwd) => Url::from_directory_path(cwd).ok(),
        None => Url::parse("file:///").ok(),
    };
    let as_url = base
        .and_then(|base| base.join(&value).ok())
        .and_then(|url| url.to_file_path().ok())
        .and_then(|path| ot_platform::files::canonicalize(path).ok());
    Target::Local(as_url.unwrap_or(raw))
}

/// Whether `value` starts with a URL scheme (`https:`, `data:`, `blob:`, …). One letter is a
/// Windows drive, not a scheme.
fn has_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let scheme = &value[..colon];
    scheme.len() >= 2
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The few entities a path in an attribute might carry.
fn decode_entities(value: &str) -> String {
    if !value.contains('&') {
        return value.to_owned();
    }
    value
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// A local file as a `data:` URL, or why it cannot be one.
fn load(path: &Path) -> Result<String, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err("no such file".to_owned());
        }
        Err(err) => return Err(format!("cannot read it: {err}")),
    };
    if !meta.is_file() {
        return Err("is not a file".to_owned());
    }
    if meta.len() > VISUAL_HTML_MAX_BYTES as u64 {
        return Err(format!(
            "is {} bytes, more than a whole visual may be ({} KiB) before it is even encoded; \
             downscale or compress it",
            meta.len(),
            VISUAL_HTML_MAX_BYTES / 1024
        ));
    }
    let bytes = std::fs::read(path).map_err(|err| format!("cannot read it: {err}"))?;
    let mime = sniff(&bytes).ok_or("is not a PNG, JPEG, GIF, WebP or SVG image")?;
    Ok(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
}

/// An image's MIME type from its first bytes.
fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    let text = std::str::from_utf8(bytes).ok()?;
    let text = text.trim_start_matches('\u{feff}').trim_start();
    let head: String = text
        .chars()
        .take(4096)
        .collect::<String>()
        .to_ascii_lowercase();
    (text.starts_with('<') && head.contains("<svg")).then_some("image/svg+xml")
}

/// The byte ranges in `html` of every image reference, trimmed, in no particular order.
fn references(html: &str) -> Vec<Range<usize>> {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(offset) = html[i..].find('<') {
        let start = i + offset;
        if html[start..].starts_with("<!--") {
            i = html[start..]
                .find("-->")
                .map_or(html.len(), |end| start + end + 3);
            continue;
        }
        let name_start = start + 1;
        if !bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic) {
            i = name_start;
            continue;
        }
        let name_len = html[name_start..]
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b':'))
            .count();
        let name = html[name_start..name_start + name_len].to_ascii_lowercase();
        let (attributes, end) = attributes(html, name_start + name_len);
        for (attribute, value) in attributes {
            match (name.as_str(), attribute.as_str()) {
                ("img", "src") | ("image", "href" | "xlink:href") => {
                    out.push(trim(html, value));
                }
                ("img" | "source", "srcset") => srcset_urls(html, value, &mut out),
                (_, "style") => css_urls(html, value, &mut out),
                _ => {}
            }
        }
        i = end;
        match name.as_str() {
            "style" => {
                let close = find_ci(html, end, "</style").unwrap_or(html.len());
                css_urls(html, end..close, &mut out);
                i = close;
            }
            "script" => i = find_ci(html, end, "</script").unwrap_or(html.len()),
            _ => {}
        }
    }
    out.retain(|range| !range.is_empty());
    out
}

/// A tag's attributes from just after its name: each lower-cased name with its value's range, and
/// where the tag ends.
fn attributes(html: &str, mut pos: usize) -> (Vec<(String, Range<usize>)>, usize) {
    let bytes = html.as_bytes();
    let mut out = Vec::new();
    loop {
        while bytes
            .get(pos)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/')
        {
            pos += 1;
        }
        match bytes.get(pos) {
            None => return (out, html.len()),
            Some(b'>') => return (out, pos + 1),
            Some(_) => {}
        }
        let name_start = pos;
        while bytes
            .get(pos)
            .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'=' | b'>' | b'/'))
        {
            pos += 1;
        }
        if pos == name_start {
            pos += 1;
            continue;
        }
        let name = html[name_start..pos].to_ascii_lowercase();
        let mut after = pos;
        while bytes.get(after).is_some_and(u8::is_ascii_whitespace) {
            after += 1;
        }
        if bytes.get(after) != Some(&b'=') {
            continue;
        }
        pos = after + 1;
        while bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos += 1;
        }
        match bytes.get(pos) {
            Some(&quote @ (b'"' | b'\'')) => {
                let start = pos + 1;
                let end = html[start..]
                    .find(char::from(quote))
                    .map_or(html.len(), |end| start + end);
                out.push((name, start..end));
                pos = (end + 1).min(html.len());
            }
            _ => {
                let start = pos;
                while bytes
                    .get(pos)
                    .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
                {
                    pos += 1;
                }
                out.push((name, start..pos));
            }
        }
    }
}

/// The URL of each candidate in a `srcset` value: a URL runs to the next whitespace, and trailing
/// commas end it.
fn srcset_urls(html: &str, range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let bytes = html.as_bytes();
    let mut pos = range.start;
    while pos < range.end {
        while pos < range.end && (bytes[pos].is_ascii_whitespace() || bytes[pos] == b',') {
            pos += 1;
        }
        let start = pos;
        while pos < range.end && !bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let mut end = pos;
        if end > start && bytes[end - 1] == b',' {
            while end > start && bytes[end - 1] == b',' {
                end -= 1;
            }
            out.push(start..end);
            continue;
        }
        out.push(start..end);
        while pos < range.end && bytes[pos] != b',' {
            pos += 1;
        }
    }
}

/// The inside of each CSS `url(...)`, without its quotes.
fn css_urls(html: &str, range: Range<usize>, out: &mut Vec<Range<usize>>) {
    let css = html[range.clone()].to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut from = 0;
    while let Some(found) = css[from..].find("url(") {
        let at = from + found;
        from = at + 4;
        if css[..at]
            .bytes()
            .next_back()
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            continue;
        }
        let mut pos = range.start + at + 4;
        while pos < range.end && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let rest = &html[pos..range.end];
        let (start, end) =
            if let Some(quote) = rest.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let start = pos + 1;
                let end = html[start..range.end]
                    .find(quote)
                    .map_or(range.end, |end| start + end);
                (start, end)
            } else if rest.starts_with("&quot;") || rest.starts_with("&#39;") {
                let entity = if rest.starts_with("&quot;") {
                    "&quot;"
                } else {
                    "&#39;"
                };
                let start = pos + entity.len();
                let end = html[start..range.end]
                    .find(entity)
                    .map_or(range.end, |end| start + end);
                (start, end)
            } else {
                let end = html[pos..range.end]
                    .find(')')
                    .map_or(range.end, |end| pos + end);
                (pos, end)
            };
        out.push(trim(html, start..end));
        from = end.saturating_sub(range.start).max(from);
    }
}

fn trim(html: &str, range: Range<usize>) -> Range<usize> {
    let text = &html[range.clone()];
    let start = range.start + (text.len() - text.trim_start().len());
    let end = range.end - (text.len() - text.trim_end().len());
    start..end.max(start)
}

/// The first case-insensitive `needle` (ASCII) in `html` at or after `from`.
fn find_ci(html: &str, from: usize, needle: &str) -> Option<usize> {
    let hay = &html.as_bytes()[from..];
    hay.windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
        .map(|at| from + at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest-of-png";
    const GIF: &[u8] = b"GIF89a....";
    const SVG: &[u8] = b"<?xml version=\"1.0\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    fn data_url(mime: &str, bytes: &[u8]) -> String {
        format!("data:{mime};base64,{}", STANDARD.encode(bytes))
    }

    fn folder() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("img")).expect("img dir");
        std::fs::write(dir.path().join("img/a.png"), PNG).expect("png");
        std::fs::write(dir.path().join("b.gif"), GIF).expect("gif");
        // The extension lies: the bytes decide the type.
        std::fs::write(dir.path().join("logo.png"), SVG).expect("svg");
        std::fs::write(dir.path().join("notes.png"), b"just text").expect("text");
        dir
    }

    #[test]
    fn relative_absolute_and_file_url_paths_are_inlined() {
        let dir = folder();
        let absolute = dir.path().join("b.gif");
        let file_url = Url::from_file_path(dir.path().join("logo.png")).expect("file url");
        let html = format!(
            "<p>x</p><img alt=a src=\"img/a.png\"><IMG SRC='{}'><img src={file_url}>\
             <img src=\"./img/a.png\">",
            absolute.display()
        );
        let inlined = inline_local_images(&html, Some(dir.path())).expect("inlined");
        let png = data_url("image/png", PNG);
        let gif = data_url("image/gif", GIF);
        let svg = data_url("image/svg+xml", SVG);
        assert_eq!(
            inlined.html,
            format!(
                "<p>x</p><img alt=a src=\"{png}\"><IMG SRC='{gif}'><img src={svg}>\
                 <img src=\"{png}\">"
            )
        );
        assert_eq!(inlined.images, 3, "./img/a.png and img/a.png are one file");
        assert_eq!(inlined.added_bytes, inlined.html.len() - html.len());
    }

    #[test]
    fn srcset_svg_image_and_css_urls_are_inlined() {
        let dir = folder();
        let html = "<style>.a { background: url(img/a.png) } .b{background:URL( 'b.gif' )}</style>\
             <picture><source srcset=\"b.gif 1x,img/a.png 2x\"></picture>\
             <img srcset=\"img/a.png, b.gif 2x\">\
             <svg><image href=\"b.gif\"/><image xlink:href='img/a.png'/></svg>\
             <div style=\"background-image: url(&quot;b.gif&quot;)\"></div>\
             <script>const s = '<img src=\"missing.png\">';</script>\
             <!-- <img src=\"missing.png\"> -->";
        let inlined = inline_local_images(html, Some(dir.path())).expect("inlined");
        let png = data_url("image/png", PNG);
        let gif = data_url("image/gif", GIF);
        assert_eq!(
            inlined.html,
            format!(
                "<style>.a {{ background: url({png}) }} .b{{background:URL( '{gif}' )}}</style>\
                 <picture><source srcset=\"{gif} 1x,{png} 2x\"></picture>\
                 <img srcset=\"{png}, {gif} 2x\">\
                 <svg><image href=\"{gif}\"/><image xlink:href='{png}'/></svg>\
                 <div style=\"background-image: url(&quot;{gif}&quot;)\"></div>\
                 <script>const s = '<img src=\"missing.png\">';</script>\
                 <!-- <img src=\"missing.png\"> -->"
            )
        );
        assert_eq!(inlined.images, 2);
    }

    #[test]
    fn remote_and_data_urls_are_left_alone() {
        let dir = folder();
        let html = "<img src=\"https://example.com/a.png\"><img src=\"//cdn.example.com/b.png\">\
             <img src=\"data:image/png;base64,AAAA\"><img srcset=\"data:image/png;base64,A,B 1x\">\
             <svg><image href=\"#sprite\"/></svg><style>a{background:url(http://x/y.png)}</style>\
             <a href=\"img/a.png\">not an image</a>";
        let inlined = inline_local_images(html, Some(dir.path())).expect("inlined");
        assert_eq!(inlined.html, html);
        assert_eq!(inlined.images, 0);
        assert_eq!(inlined.added_bytes, 0);
    }

    #[test]
    fn every_failing_path_is_named() {
        let dir = folder();
        let html = "<img src=\"missing.png\"><img src=\"notes.png\"><img src=\"img/a.png\">\
             <img src=\"missing.png\"><img src=\"img\">";
        let err = inline_local_images(html, Some(dir.path())).expect_err("refused");
        let message = err.to_string();
        assert!(
            message.starts_with("Could not inline 3 local images"),
            "{message}"
        );
        assert!(message.contains("- missing.png ("), "{message}");
        assert!(message.contains(": no such file"), "{message}");
        assert!(
            message.contains("notes.png): is not a PNG, JPEG, GIF, WebP or SVG image"),
            "{message}"
        );
        assert!(message.contains("img): is not a file"), "{message}");
        assert!(!message.contains("a.png"), "{message}");
    }

    #[test]
    fn a_relative_path_needs_a_working_folder() {
        let err = inline_local_images("<img src=\"a.png\">", None).expect_err("refused");
        assert!(err.to_string().contains("no working folder"), "{err}");
    }

    #[test]
    fn types_are_sniffed_from_bytes() {
        assert_eq!(sniff(PNG), Some("image/png"));
        assert_eq!(sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("image/jpeg"));
        assert_eq!(sniff(GIF), Some("image/gif"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff(SVG), Some("image/svg+xml"));
        assert_eq!(sniff(b"\xef\xbb\xbf  <svg/>"), Some("image/svg+xml"));
        assert_eq!(sniff(b"<html><body/></html>"), None);
        assert_eq!(sniff(b"%PDF-1.7"), None);
    }
}
