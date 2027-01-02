//! Keeps an anchored popover on screen. The pure rules are `ot_app_core::popover_placement`'s
//! `place_popover`, `place_panel` and `sheet_max_height` (the spec, with the tests); the script here
//! mirrors them in the webview, because the measuring can only happen there, and takes their numbers
//! from the same constants. Change both together.
//!
//! A popover opts in with a `data-place` attribute:
//!
//! - `anchor`: it opens from its own button, which is the `aria-expanded="true"` sibling before it
//!   (its parent's box without one). It is moved to the page's top layer, so no ancestor clips it, and
//!   stays inside the visible pane: the split pane or page the button is in, under its title bar and
//!   above an on-screen keyboard. `data-prefer="bottom"` opens it below when both sides have room
//!   (above without it), and `data-align="end"` lines up the right edges.
//! - `anchor` with `data-panel`: the model selector, whose size and layout follow the room
//!   (`place_panel`). The script sets `data-layout` to `full`, `tight` or `sheet`, `data-touch` for a
//!   touch screen's larger rows and `data-keyboard` while an on-screen keyboard is up.
//! - `anchor` with `data-sheet`: the folder picker, a popover that is the selector's bottom sheet on a
//!   phone, with the same attributes. `data-touch` is set on any touch screen.
//! - `caret`: the `@` menu, whose composer code anchors it to a text position.
//!
//! The script sets `data-side` and `--popover-max-h`; `app.css` keys off both, and hides an `anchor`
//! popover until it has a side. A part with `data-fade` gets `data-cut` while it has more below.

use std::sync::LazyLock;

use dioxus::prelude::*;
use ot_app_core::popover_placement::{
    KEYBOARD_MIN, PanelSizes, SHEET_MAX_WINDOW, SHEET_SHARE, TOUCH_MAX_WINDOW,
};

/// Defines `window.__otPlace(pop, anchor, preferred)`, for a popover that is placed by its caller, and
/// `window.__otPlaceAll()`, which places every `[data-place="anchor"]` popover, once, with what places
/// them again: the window and the visible viewport changing, and the page scrolling under them.
/// `SIZES` is [`sizes`].
///
/// Two values stand in for what a Mac cannot be: `window.__otViewport` for `visualViewport`, and
/// `window.__otTouch` for a touch screen.
const PLACE_JS: &str = r#"
if (!window.__otPlace) {
  const SIZES = __SIZES__;
  const px = (v) => {
    const t = document.createElement('div');
    t.style.cssText = 'position:absolute;visibility:hidden;width:' + v;
    document.body.appendChild(t);
    const w = t.getBoundingClientRect().width;
    t.remove();
    return w;
  };
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(v, hi));
  // place_popover.
  const choose = (a, bd, natural, preferred, margin) => {
    const above = Math.max(0, a.y - bd.y - margin);
    const below = Math.max(0, bd.b - (a.y + a.h) - margin);
    const top = preferred === 'top';
    const roomPref = top ? above : below, roomOther = top ? below : above;
    const keep = roomPref >= natural || roomPref >= roomOther;
    return {
      side: keep ? preferred : (top ? 'bottom' : 'top'),
      max: Math.min(natural, keep ? roomPref : roomOther),
    };
  };
  // place_panel.
  const placePanel = (a, pane, s) => {
    const x = pane.x + s.edge, y = pane.y + s.edge;
    const w = Math.max(0, pane.r - pane.x - 2 * s.edge), h = Math.max(0, pane.b - pane.y - 2 * s.edge);
    const r = x + w, b = y + h, ar = a.x + a.w, ab = a.y + a.h;
    const below = clamp(b - ab - s.gap, 0, h), above = clamp(a.y - y - s.gap, 0, h);
    const width = Math.min(s.width, w);
    let side, height;
    if (below >= s.height) [side, height] = ['below', s.height];
    else if (above >= s.height) [side, height] = ['above', s.height];
    else if (Math.max(below, above) >= s.min) [side, height] = below >= above ? ['below', below] : ['above', above];
    else {
      side = r - ar - s.gap >= s.width ? 'right' : a.x - x - s.gap >= s.width ? 'left' : 'over';
      height = Math.min(s.height, h);
    }
    const left = side === 'right' ? ar + s.gap : side === 'left' ? a.x - s.gap - width : a.x;
    const top = side === 'below' ? ab + s.gap : side === 'above' ? a.y - s.gap - height : a.y + (a.h - height) / 2;
    return {
      side, width, height, tight: h < s.min,
      x: Math.max(Math.min(left, r - width), x), y: Math.max(Math.min(top, b - height), y),
    };
  };
  // What an on-screen keyboard leaves of the window.
  const visible = () => {
    const v = window.__otViewport || window.visualViewport;
    if (!v || !v.height) return { x: 0, y: 0, r: innerWidth, b: innerHeight };
    return { x: v.offsetLeft, y: v.offsetTop, r: v.offsetLeft + v.width, b: v.offsetTop + v.height };
  };
  const cut = (a, b) => ({ x: Math.max(a.x, b.x), y: Math.max(a.y, b.y), r: Math.min(a.r, b.r), b: Math.min(a.b, b.b) });
  // The visible pane an element is in: its page under the title bar, or the whole pane for what the
  // title bar holds.
  const paneOf = (el) => {
    const host = el.closest('.pane') || el.closest('.main');
    if (!host) return visible();
    const q = host.getBoundingClientRect();
    const header = host.querySelector(':scope > .header');
    let part = el;
    while (part.parentElement && part.parentElement !== host) part = part.parentElement;
    const own = !header || part === header || part === host;
    return cut(visible(), {
      x: q.left, r: q.right,
      y: own ? q.top : header.getBoundingClientRect().bottom,
      b: own ? q.bottom : Math.min(q.bottom, part.getBoundingClientRect().bottom),
    });
  };
  const anchorOf = (pop) => {
    const parent = pop.parentElement;
    const button = parent.querySelector(':scope > [aria-expanded="true"]');
    return button && button.getClientRects().length ? button : parent;
  };
  const coarse = () => window.__otTouch ?? matchMedia('(pointer: coarse)').matches;
  window.__otCoarse = coarse;
  const lift = (pop) => {
    if (!pop.showPopover) return;
    if (!pop.hasAttribute('popover')) pop.setAttribute('popover', 'manual');
    if (!pop.matches(':popover-open')) pop.showPopover();
  };
  const fade = (pop) => {
    for (const el of pop.querySelectorAll('[data-fade]')) {
      el.toggleAttribute('data-cut', el.scrollTop + el.clientHeight < el.scrollHeight - 1);
    }
  };
  // Writes only what changes: the panel is observed for its content.
  const put = (pop, side, style) => {
    for (const [name, value] of Object.entries(style)) {
      if (pop.style.getPropertyValue(name) !== value) pop.style.setProperty(name, value);
    }
    if (pop.getAttribute('data-side') !== side) pop.setAttribute('data-side', side);
  };
  // On a phone: a sheet at the bottom. Says whether it is one.
  const putSheet = (pop, scale) => {
    const phone = innerWidth <= SIZES.sheetWindow;
    const seen = visible();
    const keyboard = innerHeight - seen.b > SIZES.keyboard;
    pop.toggleAttribute('data-keyboard', keyboard);
    if (phone) {
      // sheet_max_height.
      const tall = seen.b - seen.y;
      const max = keyboard ? Math.max(0, tall - SIZES.pointer.edge * scale) : tall * SIZES.sheetShare;
      pop.setAttribute('data-layout', 'sheet');
      put(pop, 'sheet', {
        left: '0px', right: '0px', top: 'auto', bottom: innerHeight - seen.b + 'px',
        width: 'auto', height: keyboard ? max + 'px' : 'auto', '--popover-max-h': max + 'px',
      });
    }
    return phone;
  };
  const putPanel = (pop, a, pane, scale) => {
    pop.toggleAttribute('data-touch', coarse() && innerWidth <= SIZES.touchWindow);
    if (!putSheet(pop, scale)) {
      const own = pop.hasAttribute('data-touch') ? SIZES.touch : SIZES.pointer;
      const sizes = Object.fromEntries(Object.entries(own).map(([k, v]) => [k, v * scale]));
      const at = placePanel(a, pane, sizes);
      pop.setAttribute('data-layout', at.tight ? 'tight' : 'full');
      put(pop, at.side, {
        left: at.x + 'px', right: 'auto', top: at.y + 'px', bottom: 'auto',
        width: at.width + 'px', height: at.height + 'px', '--popover-max-h': at.height + 'px',
      });
    }
  };
  const putPopover = (pop, a, pane, scale, stay) => {
    if (pop.hasAttribute('data-sheet')) {
      pop.toggleAttribute('data-touch', coarse());
      if (putSheet(pop, scale)) return;
      // It was one, in a narrower window.
      if (pop.getAttribute('data-layout') === 'sheet') stay = false;
      pop.removeAttribute('data-layout');
      pop.style.removeProperty('height');
    }
    const edge = SIZES.pointer.edge * scale, gap = SIZES.pointer.gap * scale;
    // Measuring it at its natural height scrolls its lists back to their top.
    const scrolled = [pop, ...pop.querySelectorAll('*')].filter((el) => el.scrollTop > 0).map((el) => [el, el.scrollTop]);
    // A list that got shorter or longer stays on its side while that has room.
    const now = stay && pop.getAttribute('data-side');
    pop.removeAttribute('data-side');
    for (const name of ['--popover-max-h', 'width']) pop.style.removeProperty(name);
    for (const [name, value] of [['left', '0px'], ['top', '0px'], ['right', 'auto'], ['bottom', 'auto'], ['max-height', 'none']]) pop.style.setProperty(name, value);
    const natural = pop.getBoundingClientRect();
    pop.style.removeProperty('max-height');
    const room = Math.max(0, pane.r - pane.x - 2 * edge);
    const width = Math.min(natural.width, room);
    if (width < natural.width) pop.style.setProperty('width', width + 'px');
    const tall = width < natural.width ? pop.scrollHeight + pop.offsetHeight - pop.clientHeight : natural.height;
    const { side, max } = choose(a, pane, tall, now || (pop.dataset.prefer === 'bottom' ? 'bottom' : 'top'), edge + gap);
    const left = pop.dataset.align === 'end' ? a.x + a.w - width : a.x;
    put(pop, side, {
      left: Math.max(Math.min(left, pane.r - edge - width), pane.x + edge) + 'px',
      top: side === 'bottom' ? Math.max(a.y + a.h + gap, pane.y + edge) + 'px' : 'auto',
      // Held by its foot above its button, so a list that gets shorter stays at it.
      bottom: side === 'top' ? innerHeight - Math.min(a.y - gap, pane.b - edge) + 'px' : 'auto',
      '--popover-max-h': max + 'px',
    });
    for (const [el, top] of scrolled) el.scrollTop = top;
  };
  const place = (pop, stay) => {
    const anchor = anchorOf(pop);
    const q = anchor.getBoundingClientRect();
    const a = { x: q.left, y: q.top, w: q.width, h: q.height };
    pop.__otAt = q.left + ' ' + q.top;
    lift(pop);
    (pop.hasAttribute('data-panel') ? putPanel : putPopover)(pop, a, paneOf(anchor), px('calc(1000px * var(--ot-text-scale))') / 1000, stay);
    fade(pop);
    if (pop.__otWatched) return;
    pop.__otWatched = true;
    new MutationObserver(() => {
      if (!pop.isConnected) return;
      if (pop.hasAttribute('data-panel')) fade(pop); else place(pop, true);
    }).observe(pop, { childList: true, subtree: true });
  };
  const all = () => document.querySelectorAll('[data-place="anchor"]');
  window.__otPlaceAll = () => all().forEach((pop) => place(pop));

  // The `@` menu, at the caret: kept in the boxes that clip it.
  const bounds = (pop) => {
    let { x, y, r, b } = visible();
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
    const margin = px('var(--ot-space-md)') + px('var(--ot-space-xs)');
    const bd = bounds(pop);
    const { side, max } = choose(a, bd, pop.offsetHeight, preferred, margin);
    pop.setAttribute('data-side', side);
    pop.style.setProperty('--popover-max-h', max + 'px');
    // Horizontally: shift back inside the bounds (a too-wide popover sticks to the left).
    const r = pop.getBoundingClientRect();
    const lo = bd.x + margin, hi = bd.r - margin - r.width;
    const left = hi < lo ? lo : Math.min(Math.max(r.left, lo), hi);
    if (left !== r.left) pop.style.translate = (left - r.left) + 'px 0';
    return { side, max };
  };

  let asked = 0;
  const again = () => {
    if (!asked) asked = requestAnimationFrame(() => { asked = 0; window.__otPlaceAll(); });
  };
  addEventListener('resize', again);
  window.visualViewport?.addEventListener('resize', again);
  window.visualViewport?.addEventListener('scroll', again);
  addEventListener('scroll', (event) => {
    for (const pop of all()) {
      if (pop.contains(event.target)) { fade(pop); continue; }
      const q = anchorOf(pop).getBoundingClientRect();
      if (pop.__otAt !== q.left + ' ' + q.top) again();
    }
  }, true);
}
"#;

/// The numbers of the spec, for the script.
fn sizes() -> serde_json::Value {
    let panel = |s: PanelSizes| {
        serde_json::json!({
            "width": s.width, "height": s.height, "min": s.min_height, "edge": s.edge, "gap": s.gap,
        })
    };
    serde_json::json!({
        "pointer": panel(PanelSizes::POINTER),
        "touch": panel(PanelSizes::TOUCH),
        "sheetWindow": SHEET_MAX_WINDOW,
        "touchWindow": TOUCH_MAX_WINDOW,
        "sheetShare": SHEET_SHARE,
        "keyboard": KEYBOARD_MIN,
    })
}

static SCRIPT: LazyLock<String> =
    LazyLock::new(|| PLACE_JS.replace("__SIZES__", &sizes().to_string()));

/// Places every open `[data-place="anchor"]` popover. Call it when one mounts or its content
/// changes; the window, the visible viewport and a scrolled page place them again on their own.
pub(crate) fn place_anchored() {
    document::eval(&format!("{} window.__otPlaceAll();", core_js()));
}

/// Places the model selector or the folder picker, which just opened, and gives its search the keyboard. Not on a touch
/// screen, where that would raise the on-screen keyboard over the list: the panel itself has the focus.
pub(crate) fn open_panel(selector: &str) {
    document::eval(&format!(
        "{} window.__otPlaceAll();
         const panel = document.querySelector('{selector}');
         if (panel) (window.__otCoarse() ? panel : panel.querySelector('input[type=search]') || panel).focus({{ preventScroll: true }});
         for (const el of panel?.querySelectorAll('[aria-pressed=true], [aria-selected=true]') ?? []) el.scrollIntoView({{ block: 'nearest', inline: 'nearest' }});
         if (panel?.dataset.layout === 'sheet') {{ {} }}",
        core_js(),
        crate::list_toolbar::sheet_keys(selector, Some(".menu-backdrop")),
    ));
}

/// The script that defines `window.__otPlace`, for a caller that anchors a popover itself (the
/// `@` menu, anchored at the caret's line).
pub(crate) fn core_js() -> &'static str {
    &SCRIPT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_script_gets_the_numbers_of_the_rule() {
        assert!(!core_js().contains("__SIZES__"));
        let sizes = sizes();
        assert_eq!(sizes["pointer"]["min"], 325.0);
        assert_eq!(sizes["touch"]["height"], 460.0);
        // Every number the script reads is there.
        for name in ["sheetWindow", "touchWindow", "sheetShare", "keyboard"] {
            assert!(core_js().contains(&format!("SIZES.{name}")), "{name}");
            assert!(sizes[name].is_number(), "{name}");
        }
    }
}
