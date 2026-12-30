//! The sandboxed HTML surface (plan 01a2344c): an agent's visual or an MCP App, in a frame inside the
//! transcript. app-core builds the document ([`ot_app_core::sandbox`]); this draws it as the frame's
//! `srcdoc` and relays the frame's messages.
//!
//! Every frame of the app's web view can reach the page's native message handler, which the
//! prelude takes away before the content runs. The page itself refuses frames any navigation
//! ([`PAGE_POLICY`]), so the content cannot leave its document for one without the prelude, and loads
//! no style, image or font from the network itself.

use std::sync::atomic::{AtomicU64, Ordering};

use dioxus::prelude::*;
use ot_app_core::sandbox;

use crate::appearance::{AppearancePrefs, catalogue, drawn_in};
use crate::text_scale::TextScale;

/// The app page's own policy. No frame may load or navigate to anything: a `srcdoc` document is not
/// a load, so the sandboxed frames still render.
///
/// Styles, images, fonts and media come from the page itself, so a theme's CSS reaches no server even
/// if [`ot_app_core::themes::check_css`] let something through (plan 01a2c5ba decision 10). The page
/// has its stylesheets inline or, under `dx serve`, as its own assets (`'self'`, and the scheme by
/// name for a web view that has no origin for it); attachments, avatars, icons and streamed screens
/// are `data:` URLs, and a tracker's pictures are fetched by the app
/// ([`crate::remote_picture::RemotePicture`]). The frames inherit this, so it must allow what theirs
/// does.
pub(crate) const PAGE_POLICY: &str = "frame-src 'none'; child-src 'none'; \
style-src 'self' dioxus: 'unsafe-inline'; img-src 'self' dioxus: data: blob:; \
font-src 'self' dioxus: data:; media-src 'self' dioxus: data: blob:";

static NEXT_FRAME: AtomicU64 = AtomicU64::new(1);

/// Hears what one frame posts to the page and sends it to Rust as JSON text, with whether the page
/// shows dark; posts what Rust sends into the frame. `{id}` is the frame's element id.
const RELAY: &str = r"
const id = '{id}';
const system = window.matchMedia('(prefers-color-scheme: dark)');
// A scheme the user chose in Settings wins over the system's.
const dark = () => {
  const chosen = document.documentElement.dataset.scheme;
  return chosen ? chosen === 'dark' : system.matches;
};
window.addEventListener('message', (event) => {
  const frame = document.getElementById(id);
  if (!frame || event.source !== frame.contentWindow) return;
  try { dioxus.send([JSON.stringify(event.data), dark()]); } catch (_) {}
});
while (true) {
  const json = await dioxus.recv();
  const frame = document.getElementById(id);
  if (frame && frame.contentWindow) frame.contentWindow.postMessage(JSON.parse(json), '*');
}
";

/// What a frame's content posted, as its relay passed it on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameMessage {
    pub(crate) json: String,
    /// The page shows dark now.
    pub(crate) dark: bool,
}

/// A sandboxed frame showing `content`, as tall as the content reports. `label` names it for
/// assistive technology. `on_message` hears everything the content posts (size reports included)
/// but Escape, which `on_escape` hears; `outbox` is what to post to it, oldest first, each once.
#[component]
pub(crate) fn SandboxFrame(
    content: String,
    label: String,
    #[props(default)] outbox: Vec<String>,
    #[props(default)] on_message: Option<EventHandler<FrameMessage>>,
    #[props(default)] on_escape: Option<EventHandler<()>>,
) -> Element {
    let id = use_hook(|| format!("ot-sandbox-{}", NEXT_FRAME.fetch_add(1, Ordering::Relaxed)));
    let scale = try_use_context::<Signal<TextScale>>().map_or(1.0, |scale| scale().factor());
    // The frame's root follows the page's themes, scheme, fonts and accent.
    let appearance = try_use_context::<Signal<AppearancePrefs>>().map_or_else(
        || AppearancePrefs::default().view(&catalogue()),
        |prefs| {
            let (prefs, catalogue) = drawn_in(&prefs.read());
            prefs.view(&catalogue)
        },
    );
    let srcdoc = use_memo(use_reactive!(|(content, scale, appearance)| {
        sandbox::themed_document(&content, scale, &appearance)
    }));
    let mut height = use_signal(|| 0.0_f64);
    let mut relay = use_hook(|| document::eval(&RELAY.replace("{id}", &id)));
    use_future(move || async move {
        while let Ok((json, dark)) = relay.recv::<(String, bool)>().await {
            if let Some(reported) = sandbox::reported_height(&json) {
                height.set(reported);
            }
            if sandbox::pressed_escape(&json) {
                if let Some(handler) = on_escape {
                    handler.call(());
                }
                continue;
            }
            if let Some(handler) = on_message {
                handler.call(FrameMessage { json, dark });
            }
        }
    });
    let mut delivered = use_signal(|| 0_usize);
    use_effect(use_reactive!(|outbox| {
        let sent = *delivered.peek();
        // A shorter outbox is a new conversation with the content: start again.
        let from = if outbox.len() < sent { 0 } else { sent };
        for json in outbox.iter().skip(from) {
            let _ = relay.send(json.clone());
        }
        delivered.set(outbox.len());
    }));
    rsx! {
        iframe {
            id: "{id}",
            class: "sandbox-frame",
            title: "{label}",
            "sandbox": sandbox::SANDBOX_FLAGS,
            "allow": sandbox::PERMISSIONS,
            "referrerpolicy": "no-referrer",
            "srcdoc": "{srcdoc}",
            style: "height: {height}px",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each directive's name and sources.
    fn directives(policy: &str) -> Vec<(&str, Vec<&str>)> {
        policy
            .split(';')
            .filter_map(|directive| {
                let mut words = directive.split_whitespace();
                Some((words.next()?, words.collect()))
            })
            .collect()
    }

    #[test]
    fn the_page_loads_no_style_image_or_font_from_the_network() {
        let page = directives(PAGE_POLICY);
        for name in ["style-src", "img-src", "font-src", "media-src"] {
            let (_, sources) = page
                .iter()
                .find(|(directive, _)| *directive == name)
                .unwrap_or_else(|| panic!("no {name}"));
            for source in sources {
                assert!(
                    ["'self'", "dioxus:", "data:", "blob:", "'unsafe-inline'"].contains(source),
                    "{name} {source}"
                );
            }
        }
        // A frame's document is held to both policies.
        for (name, sources) in directives(sandbox::CSP) {
            let Some((_, allowed)) = page.iter().find(|(directive, _)| *directive == name) else {
                continue;
            };
            for source in sources {
                assert!(allowed.contains(&source), "{name} {source}");
            }
        }
    }
}
