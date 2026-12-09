//! The scripts the tools run inside a page, and what they hand back.

use serde::Deserialize;
use serde_json::Value;

/// One document's visible text, run in an isolated world of its frame. Every frame is read on its
/// own like this, because a sandboxed frame (a design canvas's `srcdoc` artboards) shares its
/// parent's process, so has no DevTools session of its own, and hides `contentDocument` from it.
pub(super) const TEXT: &str = r"(() => {
  let text = '';
  try { text = (document.body ? document.body.innerText : (document.documentElement ? document.documentElement.textContent : '')) || ''; } catch (e) {}
  return { url: location.href, title: document.title || '', text };
})()";

/// The page's address and title.
pub(super) const INFO: &str = "({ url: location.href, title: document.title })";

/// One document's text, as [`TEXT`] returns it.
#[derive(Debug, Deserialize)]
pub(super) struct Doc {
    pub(super) url: String,
    pub(super) title: String,
    pub(super) text: String,
}

/// An element's box in the top viewport's CSS pixels, found in the document or a same-origin child
/// frame, plus the document's scroll offset.
#[derive(Clone, Copy, Debug, Deserialize)]
pub(super) struct Found {
    pub(super) x: f64,
    pub(super) y: f64,
    pub(super) w: f64,
    pub(super) h: f64,
    #[serde(rename = "scrollX")]
    pub(super) scroll_x: f64,
    #[serde(rename = "scrollY")]
    pub(super) scroll_y: f64,
}

/// What a script that looks for an element answers.
pub(super) enum Lookup {
    Missing,
    BadSelector(String),
    Found(Found),
}

/// How a lookup treats the element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    /// Only measure it.
    Measure,
    /// Scroll it into the middle of the view, then measure it.
    Center,
    /// Scroll it into view and give it focus.
    Focus,
}

/// A script that finds `selector` and answers `{ found, ... }` or `{ error }`.
pub(super) fn find_script(selector: &str, mode: Mode) -> String {
    let selector = serde_json::to_string(selector).unwrap_or_else(|_| "\"\"".to_owned());
    let mode = match mode {
        Mode::Measure => "measure",
        Mode::Center => "center",
        Mode::Focus => "focus",
    };
    format!(
        r"((sel, mode) => {{
  const find = (doc, ox, oy, sx, sy) => {{
    let el = null;
    try {{ el = doc.querySelector(sel); }} catch (e) {{ return {{ error: 'invalid selector: ' + e.message }}; }}
    if (el) {{
      if (mode !== 'measure') {{ el.scrollIntoView({{ block: 'center', inline: 'center' }}); }}
      if (mode === 'focus' && typeof el.focus === 'function') {{ el.focus(); }}
      const r = el.getBoundingClientRect();
      return {{ found: true, x: ox + r.left * sx, y: oy + r.top * sy, w: r.width * sx, h: r.height * sy }};
    }}
    for (const frame of doc.querySelectorAll('iframe,frame')) {{
      let child = null;
      try {{ child = frame.contentDocument; }} catch (e) {{}}
      if (!child) continue;
      const r = frame.getBoundingClientRect();
      const fx = frame.offsetWidth ? r.width / frame.offsetWidth : 1;
      const fy = frame.offsetHeight ? r.height / frame.offsetHeight : 1;
      const hit = find(child, ox + r.left * sx, oy + r.top * sy, sx * fx, sy * fy);
      if (hit.found || hit.error) return hit;
    }}
    return {{ found: false }};
  }};
  const hit = find(document, 0, 0, 1, 1);
  if (hit.found) {{ hit.scrollX = window.scrollX; hit.scrollY = window.scrollY; }}
  return hit;
}})({selector}, '{mode}')"
    )
}

/// Read a [`find_script`] answer.
pub(super) fn lookup(value: &Value) -> Lookup {
    if let Some(error) = value.get("error").and_then(Value::as_str) {
        return Lookup::BadSelector(error.to_owned());
    }
    if value.get("found").and_then(Value::as_bool) == Some(true)
        && let Ok(found) = serde_json::from_value::<Found>(value.clone())
    {
        return Lookup::Found(found);
    }
    Lookup::Missing
}

/// The page's address, and whether it is hidden (a tab behind another in its window, or an
/// occluded window): such a page is not drawn, so a capture of it can show a stale frame.
pub(super) const SHOWN: &str = "({ url: location.href, title: document.title, hidden: document.visibilityState === 'hidden' })";
