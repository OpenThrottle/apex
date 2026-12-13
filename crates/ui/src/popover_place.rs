//! Keeps an anchored popover on screen. The pure rule is `ot_app_core::popover_placement::
//! place_popover` (the spec); [`PLACE_JS`] mirrors it in the webview, because the measuring
//! (the anchor's rect, the clipping ancestors) can only happen there.
//!
//! A popover opts in with a `data-place` attribute: `anchor` for one drawn at `top`/`bottom` of
//! its positioned parent (its preferred side is the one its CSS opens on), `caret` for the `@`
//! menu, whose composer code anchors it to a text position. The helper sets `data-side` (`top` or
//! `bottom`) and `--popover-max-h` on it; `app.css` keys off both. The bounds are the viewport
//! cut down by every ancestor, from the popover's containing block up, that clips (an
//! `overflow` other than `visible`), so a popover never opens under a route header.

use dioxus::prelude::*;

/// Defines `window.__otPlace(pop, anchor, preferred)` once and the resize hook that re-places
/// every `[data-place="anchor"]` popover. `anchor` is a viewport rect `{x, y, w, h}`; it returns
/// `{side, max}` after setting `data-side` and `--popover-max-h`.
const PLACE_JS: &str = r#"
if (!window.__otPlace) {
  const px = (v) => {
    const t = document.createElement('div');
    t.style.cssText = 'position:absolute;visibility:hidden;width:' + v;
    document.body.appendChild(t);
    const w = t.offsetWidth;
    t.remove();
    return w;
  };
  const bounds = (pop) => {
    let x = 0, y = 0, r = innerWidth, b = innerHeight;
    for (let p = pop.offsetParent; p && p !== document.documentElement; p = p.parentElement) {
      const o = getComputedStyle(p);
      if (/hidden|clip|auto|scroll/.test(o.overflowX + o.overflowY)) {
        const q = p.getBoundingClientRect();
        x = Math.max(x, q.left); y = Math.max(y, q.top);
        r = Math.min(r, q.right); b = Math.min(b, q.bottom);
      }
    }
    return { x, y, r, b };
  };
  window.__otPlace = (pop, a, preferred) => {
    pop.style.removeProperty('--popover-max-h');
    pop.style.translate = '';
    pop.removeAttribute('data-side');
    const gap = px('var(--ot-space-xs)');
    const margin = px('var(--ot-space-md)') + gap;
    const bd = bounds(pop);
    const natural = pop.offsetHeight;
    const above = Math.max(0, a.y - bd.y - margin);
    const below = Math.max(0, bd.b - (a.y + a.h) - margin);
    const top = preferred === 'top';
    const roomPref = top ? above : below, roomOther = top ? below : above;
    const keep = roomPref >= natural || roomPref >= roomOther;
    const side = keep ? preferred : (top ? 'bottom' : 'top');
    const max = Math.min(natural, keep ? roomPref : roomOther);
    pop.setAttribute('data-side', side);
    pop.style.setProperty('--popover-max-h', max + 'px');
    // Horizontally: shift back inside the bounds (a too-wide popover sticks to the left).
    const r = pop.getBoundingClientRect();
    const lo = bd.x + margin, hi = bd.r - margin - r.width;
    const left = hi < lo ? lo : Math.min(Math.max(r.left, lo), hi);
    if (left !== r.left) pop.style.translate = (left - r.left) + 'px 0';
    return { side, max };
  };
  window.__otPlaceAll = () => {
    for (const pop of document.querySelectorAll('[data-place="anchor"]')) {
      const parent = pop.offsetParent;
      if (!parent) continue;
      const q = parent.getBoundingClientRect();
      const cs = getComputedStyle(pop);
      if (!pop.__otPreferred) pop.__otPreferred = cs.top !== 'auto' && cs.bottom === 'auto' ? 'bottom' : 'top';
      window.__otPlace(pop, { x: q.left, y: q.top, w: q.width, h: q.height }, pop.__otPreferred);
    }
  };
  addEventListener('resize', () => window.__otPlaceAll());
}
"#;

/// Places every open `[data-place="anchor"]` popover. Call it when one mounts; a window resize
/// re-places them on its own.
pub(crate) fn place_anchored() {
    document::eval(&format!(
        "{PLACE_JS} requestAnimationFrame(() => window.__otPlaceAll());"
    ));
}

/// The script that defines `window.__otPlace`, for a caller that anchors a popover itself (the
/// `@` menu, anchored at the caret's line).
pub(crate) fn core_js() -> &'static str {
    PLACE_JS
}
