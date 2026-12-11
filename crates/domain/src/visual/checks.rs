//! Static checks on a visual's HTML: what the sandbox will block without a word (plan 01a2344c).
//!
//! The sandbox a visual renders in has no network and no file access, refuses frames and forms,
//! and runs inline scripts only, so a remote image, a CDN stylesheet or a `fetch` fails silently.
//! [`Visual::warnings`] finds these in the HTML without a renderer, so ot-mcp can tell the agent
//! before the user sees a broken visual, and any client can run the same checks. A warning never
//! refuses a visual. Like ot-mcp's image inlining, the scan is a small tokenizer (tags, quoted and
//! bare attributes, comments, and the raw text of `<script>` and `<style>`), not a full HTML parser.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::Visual;

/// What kind of thing the sandbox will block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VisualWarningKind {
    /// A remote URL in `src`, `href`, `srcset`, `poster` or CSS `url()`: it will not load.
    RemoteResource,
    /// An external stylesheet: `<link rel="stylesheet">` or CSS `@import`.
    ExternalStylesheet,
    /// A `<script src>`: only inline scripts run.
    ExternalScript,
    /// A `fetch`, `XMLHttpRequest`, `WebSocket` or `EventSource` in a script: no network.
    NetworkRequest,
    /// A `<form>`: the sandbox refuses to submit it.
    Form,
    /// An `<iframe>`, `<frame>`, `<object>` or `<embed>`: the sandbox refuses nested frames.
    Frame,
    /// A local path that was not inlined as a `data:` URL: the sandbox has no file access.
    LocalPath,
}

/// One thing in a visual's HTML that will silently fail in the sandbox.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualWarning {
    pub kind: VisualWarningKind,
    /// What the HTML wrote: the URL or path, the API called, or the tag.
    pub found: String,
}

impl fmt::Display for VisualWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let found = &self.found;
        match self.kind {
            VisualWarningKind::RemoteResource => {
                write!(f, "remote URL {found} will not load (no network)")
            }
            VisualWarningKind::ExternalStylesheet => write!(
                f,
                "external stylesheet {found} will not load; put the CSS in a <style>"
            ),
            VisualWarningKind::ExternalScript => write!(
                f,
                "<script src=\"{found}\"> will not load; put the code in an inline <script>"
            ),
            VisualWarningKind::NetworkRequest => {
                write!(f, "{found} will fail (no network); inline the data")
            }
            VisualWarningKind::Form => write!(f, "<{found}> will not submit (forms are blocked)"),
            VisualWarningKind::Frame => write!(f, "<{found}> will not load (frames are blocked)"),
            VisualWarningKind::LocalPath => write!(
                f,
                "local path {found} will not load (no file access); inline it as a data: URL"
            ),
        }
    }
}

impl Visual {
    /// Everything in the HTML the sandbox will block, in the order it appears, each once.
    #[must_use]
    pub fn warnings(&self) -> Vec<VisualWarning> {
        let mut scan = Scan::default();
        scan.html(&self.html);
        scan.out
    }
}

#[derive(Default)]
struct Scan {
    out: Vec<VisualWarning>,
}

impl Scan {
    fn push(&mut self, kind: VisualWarningKind, found: &str) {
        let found = found.trim();
        if self
            .out
            .iter()
            .all(|warning| warning.kind != kind || warning.found != found)
        {
            self.out.push(VisualWarning {
                kind,
                found: found.to_owned(),
            });
        }
    }

    /// A URL the content loads as a resource: warn when it is remote or a local path.
    fn resource(&mut self, url: &str) {
        match classify(url) {
            Url::Remote => self.push(VisualWarningKind::RemoteResource, url),
            Url::Local => self.push(VisualWarningKind::LocalPath, url),
            Url::Fine => {}
        }
    }

    fn html(&mut self, html: &str) {
        let bytes = html.as_bytes();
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
            self.tag(&name, &attributes);
            i = end;
            match name.as_str() {
                "style" => {
                    let close = find_ci(html, end, "</style").unwrap_or(html.len());
                    self.css(&html[end..close]);
                    i = close;
                }
                "script" => {
                    let close = find_ci(html, end, "</script").unwrap_or(html.len());
                    self.script(&html[end..close]);
                    i = close;
                }
                _ => {}
            }
        }
    }

    fn tag(&mut self, name: &str, attributes: &[(String, &str)]) {
        let get = |wanted: &str| {
            attributes
                .iter()
                .find(|(attribute, _)| attribute == wanted)
                .map(|(_, value)| *value)
        };
        match name {
            "form" => self.push(VisualWarningKind::Form, name),
            "iframe" | "frame" | "object" | "embed" => self.push(VisualWarningKind::Frame, name),
            "script" => {
                if let Some(src) = get("src").filter(|src| classify(src) != Url::Fine) {
                    self.push(VisualWarningKind::ExternalScript, src);
                }
            }
            "link" => {
                let stylesheet = get("rel").is_some_and(|rel| {
                    rel.split_ascii_whitespace()
                        .any(|rel| rel.eq_ignore_ascii_case("stylesheet"))
                });
                if let Some(href) = get("href") {
                    if stylesheet && classify(href) != Url::Fine {
                        self.push(VisualWarningKind::ExternalStylesheet, href);
                    } else {
                        self.resource(href);
                    }
                }
            }
            _ => {}
        }
        // A frame's own source is already one warning; links are routed through the host.
        let loads = !matches!(
            name,
            "a" | "area" | "form" | "iframe" | "frame" | "object" | "embed" | "script" | "link"
        );
        for (attribute, value) in attributes {
            match attribute.as_str() {
                "src" | "href" | "xlink:href" | "poster" | "background" if loads => {
                    self.resource(value);
                }
                "srcset" => {
                    for url in srcset_urls(value) {
                        self.resource(url);
                    }
                }
                "style" => self.css(value),
                _ => {}
            }
        }
    }

    fn css(&mut self, css: &str) {
        let lower = css.to_ascii_lowercase();
        let mut from = 0;
        while let Some(found) = lower[from..].find("@import") {
            let at = from + found + "@import".len();
            from = at;
            let rest = css[at..].trim_start();
            let rest = match rest.get(..4) {
                Some(head) if head.eq_ignore_ascii_case("url(") => &rest[4..],
                _ => rest,
            };
            let url = css_value(rest);
            if !url.is_empty() && classify(url) != Url::Fine {
                self.push(VisualWarningKind::ExternalStylesheet, url);
            }
        }
        let mut from = 0;
        while let Some(found) = lower[from..].find("url(") {
            let at = from + found;
            from = at + 4;
            if lower[..at]
                .bytes()
                .next_back()
                .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
                || lower[..at].trim_end().ends_with("@import")
            {
                continue;
            }
            let url = css_value(&css[at + 4..]);
            self.resource(url);
        }
    }

    fn script(&mut self, script: &str) {
        for (needle, api) in [
            ("fetch(", "fetch()"),
            ("XMLHttpRequest", "XMLHttpRequest"),
            ("WebSocket(", "WebSocket"),
            ("EventSource(", "EventSource"),
            ("sendBeacon(", "navigator.sendBeacon()"),
        ] {
            let found = script.match_indices(needle).any(|(at, _)| {
                !script[..at]
                    .bytes()
                    .next_back()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$'))
            });
            if found {
                self.push(VisualWarningKind::NetworkRequest, api);
            }
        }
    }
}

/// The URL of each candidate in a `srcset` value: a URL runs to the next whitespace (a `data:`
/// URL has commas of its own), trailing commas end it, and its descriptor runs to the next comma.
fn srcset_urls(srcset: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            return out;
        }
        let end = rest
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(rest.len());
        let url = &rest[..end];
        let trimmed = url.trim_end_matches(',');
        out.push(trimmed);
        rest = &rest[end..];
        if trimmed.len() == url.len() {
            rest = rest.find(',').map_or("", |comma| &rest[comma..]);
        }
    }
}

/// A CSS value at the start of `rest`: quoted (`"…"`, `'…'`, or `&quot;…&quot;` inside an
/// attribute) or bare up to `)`, `;` or whitespace.
fn css_value(rest: &str) -> &str {
    let rest = rest.trim_start();
    for quote in ["&quot;", "&#39;", "\"", "'"] {
        if let Some(inner) = rest.strip_prefix(quote) {
            return inner.find(quote).map_or(inner, |end| &inner[..end]).trim();
        }
    }
    let end = rest
        .find(|c: char| c == ')' || c == ';' || c.is_whitespace())
        .unwrap_or(rest.len());
    &rest[..end]
}

#[derive(Debug, PartialEq, Eq)]
enum Url {
    /// Loads in the sandbox, or is not a load at all: `data:`, `blob:`, a fragment, empty.
    Fine,
    /// `http(s):`, `ws(s):` or protocol-relative `//`.
    Remote,
    /// A path or `file:` URL.
    Local,
}

fn classify(url: &str) -> Url {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') {
        return Url::Fine;
    }
    if url.starts_with("//") {
        return Url::Remote;
    }
    let scheme = url
        .find(':')
        .map(|colon| &url[..colon])
        .filter(|scheme| {
            scheme.len() >= 2
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
        .map(str::to_ascii_lowercase);
    match scheme.as_deref() {
        None | Some("file") => Url::Local,
        Some("http" | "https" | "ws" | "wss" | "ftp") => Url::Remote,
        Some(_) => Url::Fine,
    }
}

/// A tag's attributes from just after its name: each lower-cased name with its value, and where
/// the tag ends.
fn attributes(html: &str, mut pos: usize) -> (Vec<(String, &str)>, usize) {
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
            out.push((name, ""));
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
                out.push((name, &html[start..end]));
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
                out.push((name, &html[start..pos]));
            }
        }
    }
}

/// The first case-insensitive `needle` (ASCII) in `html` at or after `from`.
fn find_ci(html: &str, from: usize, needle: &str) -> Option<usize> {
    html.as_bytes()[from..]
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle.as_bytes()))
        .map(|at| from + at)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warnings(html: &str) -> Vec<(VisualWarningKind, String)> {
        Visual {
            html: html.to_owned(),
            title: None,
        }
        .warnings()
        .into_iter()
        .map(|warning| (warning.kind, warning.found))
        .collect()
    }

    fn one(kind: VisualWarningKind, found: &str) -> Vec<(VisualWarningKind, String)> {
        vec![(kind, found.to_owned())]
    }

    #[test]
    fn a_clean_visual_has_no_warnings() {
        let html = r##"<!doctype html><html><head><style>
            body { color: var(--ot-color-text); background: url("data:image/png;base64,AAAA"); }
          </style></head><body>
          <!-- <img src="https://example.com/a.png"> -->
          <a href="https://example.com/docs">docs</a> <a href="#top">top</a>
          <img src="data:image/gif;base64,R0lGOD" alt="x" srcset="data:image/gif;base64,R0 2x">
          <svg><use href="#icon"/></svg>
          <script>const prefetch = 1; myfetch(1); document.body.dataset.ready = "1";</script>
          </body></html>"##;
        assert_eq!(warnings(html), vec![]);
    }

    #[test]
    fn remote_sources_are_reported() {
        assert_eq!(
            warnings("<img src=\"https://example.com/a.png\">"),
            one(
                VisualWarningKind::RemoteResource,
                "https://example.com/a.png"
            )
        );
        assert_eq!(
            warnings("<video poster='//cdn.example.com/p.jpg'></video>"),
            one(VisualWarningKind::RemoteResource, "//cdn.example.com/p.jpg")
        );
        assert_eq!(
            warnings("<img srcset=\"data:image/png;base64,AA 1x, http://x.test/b.png 2x\">"),
            one(VisualWarningKind::RemoteResource, "http://x.test/b.png")
        );
        assert_eq!(
            warnings("<div style=\"background:url(&quot;https://x.test/bg.png&quot;)\"></div>"),
            one(VisualWarningKind::RemoteResource, "https://x.test/bg.png")
        );
        assert_eq!(
            warnings("<link rel=icon href=https://x.test/favicon.ico>"),
            one(
                VisualWarningKind::RemoteResource,
                "https://x.test/favicon.ico"
            )
        );
    }

    #[test]
    fn external_stylesheets_are_reported() {
        assert_eq!(
            warnings("<link rel=\"preload stylesheet\" href=\"https://cdn.test/a.css\">"),
            one(
                VisualWarningKind::ExternalStylesheet,
                "https://cdn.test/a.css"
            )
        );
        assert_eq!(
            warnings("<style>@import url('https://fonts.test/css'); p{}</style>"),
            one(
                VisualWarningKind::ExternalStylesheet,
                "https://fonts.test/css"
            )
        );
        assert_eq!(
            warnings("<style>@import \"theme.css\";</style>"),
            one(VisualWarningKind::ExternalStylesheet, "theme.css")
        );
    }

    #[test]
    fn external_scripts_are_reported() {
        assert_eq!(
            warnings("<script src=\"https://cdn.test/d3.js\"></script>"),
            one(VisualWarningKind::ExternalScript, "https://cdn.test/d3.js")
        );
    }

    #[test]
    fn network_calls_are_reported() {
        assert_eq!(
            warnings("<script>fetch('https://api.test/data').then(r => r.json())</script>"),
            one(VisualWarningKind::NetworkRequest, "fetch()")
        );
        assert_eq!(
            warnings("<script>const x = new XMLHttpRequest();</script>"),
            one(VisualWarningKind::NetworkRequest, "XMLHttpRequest")
        );
        assert_eq!(
            warnings("<script>new WebSocket('wss://live.test')</script>"),
            one(VisualWarningKind::NetworkRequest, "WebSocket")
        );
        // Outside a script it is only text.
        assert_eq!(warnings("<p>fetch(data)</p>"), vec![]);
    }

    #[test]
    fn forms_are_reported() {
        assert_eq!(
            warnings("<form action=\"/save\"><input name=q></form>"),
            one(VisualWarningKind::Form, "form")
        );
    }

    #[test]
    fn frames_are_reported() {
        for tag in ["iframe", "object", "embed"] {
            assert_eq!(
                warnings(&format!(
                    "<{tag} src=\"https://x.test\" data=\"a.pdf\"></{tag}>"
                )),
                one(VisualWarningKind::Frame, tag)
            );
        }
    }

    #[test]
    fn local_paths_are_reported() {
        assert_eq!(
            warnings("<img src=\"assets/chart.png\">"),
            one(VisualWarningKind::LocalPath, "assets/chart.png")
        );
        assert_eq!(
            warnings("<style>.a{background:url(file:///tmp/a.png)}</style>"),
            one(VisualWarningKind::LocalPath, "file:///tmp/a.png")
        );
        assert_eq!(
            warnings("<video src=\"/tmp/clip.mp4\"></video>"),
            one(VisualWarningKind::LocalPath, "/tmp/clip.mp4")
        );
    }

    #[test]
    fn each_warning_is_reported_once_and_reads_as_a_sentence() {
        let visual = Visual {
            html: "<img src=http://a.test/x.png><img src=http://a.test/x.png><form></form>"
                .to_owned(),
            title: None,
        };
        let warnings = visual.warnings();
        assert_eq!(warnings.len(), 2);
        assert_eq!(
            warnings[0].to_string(),
            "remote URL http://a.test/x.png will not load (no network)"
        );
        assert_eq!(
            serde_json::to_value(&warnings[1]).expect("json"),
            serde_json::json!({"kind": "form", "found": "form"})
        );
    }
}
