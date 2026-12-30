//! The sandboxed HTML surface (plan 01a2344c): what an agent's visual reply and an MCP App render
//! in, inside the chat transcript of both apps.
//!
//! Untrusted HTML never renders as itself. [`document`] wraps it in a document that:
//!
//! - **reaches no network**: its Content-Security-Policy ([`CSP`]) is `default-src 'none'`, with
//!   only inline scripts and styles and `data:`/`blob:` images, fonts and media allowed;
//! - **reaches nothing of the app**: it renders in a frame sandboxed with only
//!   [`SANDBOX_FLAGS`] (`allow-scripts`, so an opaque origin, no forms, popups, top navigation or
//!   downloads), the host refuses the frame any navigation (`frame-src 'none'` on the host page),
//!   and the prelude takes the web view's native message handlers away before the content runs
//!   and keeps nested frames (which would bring them back) out;
//! - **follows the app's theme**: the design tokens are injected as `--ot-*` CSS variables, dark
//!   under `prefers-color-scheme`, sized by the user's text scale;
//! - **sizes itself**: it reports its height as an MCP Apps `ui/notifications/size-changed`
//!   notification, and the host sizes the frame to it.
//!
//! The Dioxus app renders the document as a frame's `srcdoc`; the SwiftUI app loads
//! [`host_page`] into its own `WKWebView`, which holds the same frame and relays its messages.

pub mod bridge;

use std::sync::OnceLock;

use serde_json::Value;

use crate::appearance::{AppearancePrefs, AppearanceScheme, AppearanceView};
use crate::theme_catalogue::ThemeCatalogue;

/// The content's policy: nothing over the network, inline script and style only, and no frames,
/// forms or base URL. The host page uses the same policy, because a `srcdoc` frame inherits its
/// parent's policy as well as having its own.
pub const CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; \
connect-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; object-src 'none'; \
manifest-src 'none'; form-action 'none'; base-uri 'none'";

/// The frame's `sandbox` attribute. Scripts run, in an opaque origin; everything else stays off.
pub const SANDBOX_FLAGS: &str = "allow-scripts";

/// The frame's `allow` attribute: no powerful feature, whatever the content asks for.
pub const PERMISSIONS: &str = "camera 'none'; microphone 'none'; geolocation 'none'; \
display-capture 'none'; clipboard-read 'none'; clipboard-write 'none'; usb 'none'; \
serial 'none'; hid 'none'; bluetooth 'none'; payment 'none'";

/// The tallest a frame grows, in CSS pixels, however tall its content says it is.
pub const MAX_HEIGHT: f64 = 4000.0;

const PRELUDE: &str = include_str!("sandbox/prelude.js");
const HOST_RELAY: &str = include_str!("sandbox/host.js");

/// Elements that would open a nested frame or rewrite the document's policy, navigation or base.
/// [`neuter`] renames them out of existence before the markup is parsed.
const NEUTERED: [&str; 10] = [
    "iframe",
    "frame",
    "frameset",
    "object",
    "embed",
    "portal",
    "fencedframe",
    "meta",
    "base",
    // A `preconnect` or `dns-prefetch` link reaches the network whatever the policy says.
    "link",
];

/// The design tokens as CSS, generated once.
fn tokens_css() -> &'static str {
    static CSS: OnceLock<String> = OnceLock::new();
    CSS.get_or_init(|| {
        ot_design_tokens::Tokens::load()
            .map(|tokens| tokens.to_css())
            .unwrap_or_else(|err| {
                tracing::warn!(%err, "design tokens did not load; the sandbox has no theme");
                String::new()
            })
    })
}

/// The base style under the content's own: the app's type and colours, a transparent page.
const BASE_CSS: &str = "html,body{margin:0;padding:0;background:transparent}\
body{color:var(--ot-color-text);font-family:var(--ot-font-ui);font-size:var(--ot-font-size-body);line-height:var(--ot-line-height-body);\
overflow:hidden;overflow-wrap:anywhere}\
a{color:var(--ot-color-tone-active)}\
pre,code{font-family:var(--ot-font-mono);font-size:var(--ot-font-size-mono)}";

/// `content` (an HTML fragment or a whole document) wrapped as a sandboxed document: the policy,
/// the theme at `text_scale` (1.0 is the default size) and the prelude come first, so they apply
/// before anything of the content's own. The theme is the default appearance; see
/// [`themed_document`].
#[must_use]
pub fn document(content: &str, text_scale: f32) -> String {
    themed_document(
        content,
        text_scale,
        &AppearancePrefs::default().view(ThemeCatalogue::built_in()),
    )
}

/// [`document`] in the user's appearance: the root carries the same `data-theme-light`,
/// `data-theme-dark` and `data-scheme`, and the font and accent variables, as the app's own root, so
/// the content follows the themes, scheme, fonts and accent the user chose.
#[must_use]
pub fn themed_document(content: &str, text_scale: f32, appearance: &AppearanceView) -> String {
    let scale = if text_scale.is_finite() && text_scale > 0.0 {
        text_scale
    } else {
        1.0
    };
    let content = neuter(strip_doctype(content));
    let mut root = format!(
        " data-theme-light=\"{}\" data-theme-dark=\"{}\"",
        escape_attribute(&appearance.light_theme),
        escape_attribute(&appearance.dark_theme)
    );
    if let Some(scheme) = &appearance.scheme_attribute {
        root.push_str(&format!(" data-scheme=\"{}\"", escape_attribute(scheme)));
    }
    root.push_str(&format!(
        " style=\"{}\"",
        escape_attribute(&appearance.css_variables)
    ));
    format!(
        "<!DOCTYPE html><html{root}><head><meta charset=\"utf-8\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\
<meta name=\"referrer\" content=\"no-referrer\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<style>{tokens}{theme_css}:root{{--ot-text-scale:{scale}}}{BASE_CSS}</style>\
<script>{PRELUDE}</script></head><body>{content}</body></html>",
        tokens = tokens_css(),
        // Token names, hex colours and slugs only, so nothing in it can end the style element.
        theme_css = appearance.theme_css,
    )
}

/// A whole page holding `document` (from [`document`]) in a sandboxed frame, for a native web view
/// of its own (the SwiftUI app's). The page relays the frame's messages to the web view's `ot`
/// message handler as JSON text, sizes the frame to the height the frame reports, and defines
/// `otDeliver(json)` to post a message into the frame.
#[must_use]
pub fn host_page(document: &str) -> String {
    format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\">\
<meta http-equiv=\"Content-Security-Policy\" content=\"{CSP}\">\
<style>html,body{{margin:0;padding:0;background:transparent;overflow:hidden}}\
iframe{{display:block;border:0;width:100%;height:0}}</style></head><body>\
<iframe id=\"ot-frame\" sandbox=\"{SANDBOX_FLAGS}\" allow=\"{PERMISSIONS}\" \
referrerpolicy=\"no-referrer\" srcdoc=\"{srcdoc}\"></iframe>\
<script>{HOST_RELAY}</script></body></html>",
        srcdoc = escape_attribute(document),
    )
}

/// The width a visual gets in a reply, in CSS pixels, when the tokens do not load: the reading
/// column less its padding.
const REPLY_WIDTH_FALLBACK: u32 = 780;

/// A visual as a reply in the chat shows it, for a renderer outside the apps (ot-mcp's render
/// check): [`host_page`] holding the visual in the default appearance forced light or dark, over
/// the chat's own background, and the width the reply gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    /// The whole page, for a web view of its own.
    pub page: String,
    /// The reply's width: the reading column less its padding, in CSS pixels.
    pub width: u32,
}

/// `content` as [`Preview`] shows it, light or `dark`, at the default text size.
#[must_use]
pub fn preview(content: &str, dark: bool) -> Preview {
    let scheme = if dark {
        AppearanceScheme::Dark
    } else {
        AppearanceScheme::Light
    };
    let appearance = AppearancePrefs::default()
        .with_scheme(scheme)
        .view(ThemeCatalogue::built_in());
    let tokens = ot_design_tokens::Tokens::load().ok();
    let width = tokens
        .as_ref()
        .and_then(|tokens| {
            let reading = tokens.layout.get("reading")?;
            let padding = tokens.space.get("lg")?;
            reading.checked_sub(2 * padding)
        })
        .unwrap_or(REPLY_WIDTH_FALLBACK);
    let background = tokens
        .as_ref()
        .and_then(|tokens| {
            let surface = tokens
                .default_palette()
                .colors
                .get("surface")
                .or_else(|| tokens.color.get("surface"))?;
            Some(if dark { &surface.dark } else { &surface.light }.clone())
        })
        .unwrap_or_else(|| if dark { "#000000" } else { "#FFFFFF" }.to_owned());
    // The host page is transparent, as the transcript under a frame is not: give it the chat's
    // background so the render reads as the reply does.
    let page = host_page(&themed_document(content, 1.0, &appearance)).replacen(
        "</head>",
        &format!("<style>html{{background:{background}}}</style></head>"),
        1,
    );
    Preview { page, width }
}

/// The height a frame reported in `message` (a `ui/notifications/size-changed` notification, as
/// JSON text), clamped to `0..=`[`MAX_HEIGHT`]. `None` for any other message.
#[must_use]
pub fn reported_height(message: &str) -> Option<f64> {
    let message: Value = serde_json::from_str(message).ok()?;
    if message.get("method")?.as_str()? != "ui/notifications/size-changed" {
        return None;
    }
    let height = message.get("params")?.get("height")?.as_f64()?;
    height.is_finite().then(|| height.clamp(0.0, MAX_HEIGHT))
}

/// The notification the prelude posts when Escape is pressed in the frame and the content left it
/// alone: the host closes full screen on it. Not an MCP Apps method; the bridge ignores it.
pub const ESCAPE_METHOD: &str = "openthrottle/escape";

/// Whether `message` (JSON text a frame posted) is the prelude's Escape ([`ESCAPE_METHOD`]).
#[must_use]
pub fn pressed_escape(message: &str) -> bool {
    serde_json::from_str::<Value>(message)
        .ok()
        .and_then(|message| message.get("method")?.as_str().map(|m| m == ESCAPE_METHOD))
        .unwrap_or(false)
}

/// `content` without a leading `<!DOCTYPE ...>`: the wrapper has its own.
fn strip_doctype(content: &str) -> &str {
    let trimmed = content.trim_start();
    let is_doctype = trimmed
        .get(..9)
        .is_some_and(|head| head.eq_ignore_ascii_case("<!doctype"));
    if !is_doctype {
        return content;
    }
    trimmed.find('>').map_or("", |end| &trimmed[end + 1..])
}

/// `markup` with every [`NEUTERED`] element renamed to `ot-blocked-<name>`, an unknown element
/// that does nothing. Applied to the text, not a parse, so it also catches the names inside
/// scripts' string literals; the prelude guards what scripts build at run time.
fn neuter(markup: &str) -> String {
    let bytes = markup.as_bytes();
    let mut out = String::with_capacity(markup.len());
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let name_at = if bytes.get(i + 1) == Some(&b'/') {
                i + 2
            } else {
                i + 1
            };
            let hit = NEUTERED.iter().find(|name| {
                let end = name_at + name.len();
                markup
                    .get(name_at..end)
                    .is_some_and(|found| found.eq_ignore_ascii_case(name))
                    && bytes
                        .get(end)
                        .is_none_or(|next| !next.is_ascii_alphanumeric() && *next != b'-')
            });
            if hit.is_some() {
                out.push_str(&markup[copied..name_at]);
                out.push_str("ot-blocked-");
                copied = name_at;
                i = name_at;
                continue;
            }
        }
        i += 1;
    }
    out.push_str(&markup[copied..]);
    out
}

/// `text` safe inside a double-quoted HTML attribute.
fn escape_attribute(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The directives a policy sets, by name.
    fn directives(policy: &str) -> Vec<(String, Vec<String>)> {
        policy
            .split(';')
            .filter_map(|d| {
                let mut words = d.split_whitespace().map(str::to_owned);
                Some((words.next()?, words.collect()))
            })
            .collect()
    }

    fn sources<'a>(policy: &'a [(String, Vec<String>)], name: &str) -> Option<&'a [String]> {
        policy
            .iter()
            .find(|(directive, _)| directive == name)
            .map(|(_, sources)| sources.as_slice())
    }

    #[test]
    fn the_policy_reaches_no_network() {
        let policy = directives(CSP);
        assert_eq!(
            sources(&policy, "default-src"),
            Some(&["'none'".to_owned()][..])
        );
        for (directive, allowed) in &policy {
            for source in allowed {
                // No scheme or host that goes over the network, no `self`, no wildcard.
                assert!(
                    matches!(
                        source.as_str(),
                        "'none'" | "'unsafe-inline'" | "data:" | "blob:"
                    ),
                    "{directive} allows {source}"
                );
            }
        }
        for fetching in [
            "connect-src",
            "frame-src",
            "child-src",
            "worker-src",
            "object-src",
        ] {
            assert_eq!(
                sources(&policy, fetching),
                Some(&["'none'".to_owned()][..]),
                "{fetching}"
            );
        }
        assert_eq!(
            sources(&policy, "form-action"),
            Some(&["'none'".to_owned()][..])
        );
        assert_eq!(
            sources(&policy, "base-uri"),
            Some(&["'none'".to_owned()][..])
        );
    }

    #[test]
    fn the_frame_gets_scripts_and_nothing_else() {
        assert_eq!(
            SANDBOX_FLAGS.split_whitespace().collect::<Vec<_>>(),
            ["allow-scripts"]
        );
        let page = host_page(&document("<p>hi</p>", 1.0));
        assert!(page.contains("sandbox=\"allow-scripts\""));
        assert!(!page.contains("allow-same-origin"));
        assert!(!page.contains("allow-top-navigation"));
        assert!(!page.contains("allow-popups"));
    }

    #[test]
    fn the_policy_and_prelude_come_before_the_content() {
        let doc = document("<script>fetch('https://example.com')</script>", 1.0);
        let policy = doc.find("Content-Security-Policy").unwrap_or(usize::MAX);
        let prelude = doc.find("'use strict'").unwrap_or(usize::MAX);
        let content = doc.find("fetch(").unwrap_or(usize::MAX);
        assert!(policy < prelude && prelude < content, "{doc}");
        // The prelude silences the native bridges before the content can reach them.
        assert!(doc.contains("messageHandlers"));
        assert!(doc.contains("'webkit', 'chrome', 'ipc'"));
    }

    #[test]
    fn nested_frames_and_policy_rewrites_are_renamed_away() {
        let doc = document(
            "<IFRAME src=x></iframe><Object data=y></object><embed/><meta http-equiv=refresh \
             content=0;url=https://e.com><base href=https://e.com/><frameset></frameset>\
             <iframes-are-fine><p>meta</p>",
            1.0,
        );
        let body = &doc[doc.find("<body>").unwrap_or(0)..];
        assert!(
            body.contains("<ot-blocked-IFRAME src=x></ot-blocked-iframe>"),
            "{body}"
        );
        assert!(body.contains("<ot-blocked-Object data=y></ot-blocked-object>"));
        assert!(body.contains("<ot-blocked-embed/>"));
        assert!(body.contains("<ot-blocked-meta http-equiv=refresh"));
        assert!(body.contains("<ot-blocked-base href"));
        assert!(body.contains("<ot-blocked-frameset></ot-blocked-frameset>"));
        // A longer name that only starts like one, and the word in text, are left alone.
        assert!(body.contains("<iframes-are-fine><p>meta</p>"));
        let lower = body.to_ascii_lowercase().replace("<iframes-are-fine>", "");
        for name in ["<iframe", "<object", "<embed", "<meta", "<base", "<frame"] {
            assert!(!lower.contains(name), "{name} survived in {body}");
        }
    }

    #[test]
    fn a_whole_document_is_wrapped_without_its_doctype() {
        let doc = document(
            "  <!doctype html>\n<html><head><title>t</title></head><body>x</body></html>",
            1.0,
        );
        assert_eq!(doc.matches("<!DOCTYPE").count(), 1);
        assert!(!doc.to_ascii_lowercase().contains("<!doctype html>\n"));
        assert!(doc.starts_with("<!DOCTYPE html><html"));
        assert!(doc.contains("<head><meta charset"));
    }

    #[test]
    fn the_theme_is_the_design_tokens_at_the_text_scale() {
        let doc = document("", 1.5);
        assert!(doc.contains("--ot-color-text: #0A0A0A"), "light colours");
        assert!(doc.contains("prefers-color-scheme: dark"), "dark colours");
        // The frame follows the root's theme and scheme attributes like the app's own views.
        assert!(doc.contains(":root[data-theme-light=\"nord\"]"), "palettes");
        assert!(doc.contains("[data-scheme=\"dark\"]"), "forced dark");
        assert!(doc.contains(":root{--ot-text-scale:1.5}"));
        assert!(document("", f32::NAN).contains(":root{--ot-text-scale:1}"));
        assert!(document("", -2.0).contains(":root{--ot-text-scale:1}"));
    }

    #[test]
    fn the_root_carries_the_users_appearance() {
        let catalogue = crate::theme_catalogue::tests::with_dusk();
        let prefs = AppearancePrefs::default()
            .with_theme(&catalogue, "nord")
            .with_theme(&catalogue, "dusk")
            .with_scheme(crate::appearance::AppearanceScheme::Dark)
            .with_accent(Some("#FF8800".to_owned()))
            .with_ui_font(crate::appearance::FontChoice::custom("Evil\" onload=\"x"));
        let doc = themed_document("", 1.0, &prefs.view(&catalogue));
        assert!(doc.starts_with(
            "<!DOCTYPE html><html data-theme-light=\"nord\" data-theme-dark=\"dusk\" data-scheme=\"dark\""
        ));
        // A theme the tokens CSS does not have brings its rules along.
        assert!(doc.contains(":root[data-theme-dark=\"dusk\"][data-scheme=\"dark\"] {"));
        assert!(doc.contains("--ot-color-tone-active: #FF8800"));
        // A font name cannot break out of the style attribute.
        let root = &doc[..doc.find("<head>").unwrap_or(0)];
        assert!(!root.contains("onload=\"x"), "{root}");
        // Following the system sets no scheme; the default document names the default palette.
        let plain = document("", 1.0);
        assert!(plain.contains(
            "<html data-theme-light=\"openthrottle\" data-theme-dark=\"openthrottle\" style=\""
        ));
        assert!(
            !plain
                .split("<head>")
                .next()
                .unwrap_or("")
                .contains("data-scheme")
        );
        // The frame's own type follows the variables, not a fixed stack.
        assert!(plain.contains("font-family:var(--ot-font-ui)"));
        assert!(plain.contains("font-family:var(--ot-font-mono)"));
    }

    #[test]
    fn the_host_page_escapes_the_document_into_its_frame() {
        let page = host_page(&document("<p class=\"a\">&amp; \"quoted\"</p>", 1.0));
        let srcdoc_at = page.find("srcdoc=\"").unwrap_or(0) + 8;
        let srcdoc_end = srcdoc_at + page[srcdoc_at..].find('"').unwrap_or(0);
        let srcdoc = &page[srcdoc_at..srcdoc_end];
        assert!(srcdoc.contains("&lt;p class=&quot;a&quot;&gt;&amp;amp; &quot;quoted&quot;"));
        assert!(!srcdoc.contains('<'));
        // The relay and the host's own policy are outside the frame.
        assert!(page.contains("otDeliver"));
        assert!(page[..srcdoc_at].contains("Content-Security-Policy"));
    }

    #[test]
    fn a_preview_is_the_host_page_at_the_reply_width_over_the_chat_background() {
        let light = preview("<p>hi</p>", false);
        let dark = preview("<p>hi</p>", true);
        assert_eq!(light.width, 780);
        assert_eq!(dark.width, 780);
        assert!(light.page.contains("id=\"ot-frame\""));
        assert!(light.page.contains("html{background:#FFFFFF}"));
        assert!(dark.page.contains("html{background:#0B0D0F}"));
        // The scheme is forced on the frame's root, whatever the system shows.
        assert!(light.page.contains("data-scheme=&quot;light&quot;"));
        assert!(dark.page.contains("data-scheme=&quot;dark&quot;"));
    }

    #[test]
    fn heights_are_read_from_size_notifications_only() {
        let size = |h: &str| {
            format!(
                "{{\"jsonrpc\":\"2.0\",\"method\":\"ui/notifications/size-changed\",\"params\":{{\"height\":{h}}}}}"
            )
        };
        assert_eq!(reported_height(&size("120.5")), Some(120.5));
        assert_eq!(reported_height(&size("-3")), Some(0.0));
        assert_eq!(reported_height(&size("99999")), Some(MAX_HEIGHT));
        assert_eq!(reported_height(&size("\"tall\"")), None);
        assert_eq!(
            reported_height("{\"method\":\"ui/open-link\",\"params\":{\"height\":3}}"),
            None
        );
        assert_eq!(reported_height("not json"), None);
    }

    #[test]
    fn the_prelude_passes_on_escape_and_the_host_recognises_it() {
        assert!(PRELUDE.contains(ESCAPE_METHOD));
        assert!(pressed_escape(
            "{\"jsonrpc\":\"2.0\",\"method\":\"openthrottle/escape\"}"
        ));
        assert!(!pressed_escape("{\"method\":\"ui/open-link\"}"));
        assert!(!pressed_escape("not json"));
    }
}
