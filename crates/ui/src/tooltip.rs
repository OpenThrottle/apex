//! The shared tooltip: wrap a trigger in [`Tooltip`] and one app-level layer ([`TipLayer`], drawn
//! once by the shell) shows its [`Tip`]. It replaces the webview's native `title` tooltips, which
//! wait about a second and take plain text only.
//!
//! app-core owns the content, the timing (`TipClock`) and the placement arithmetic; this wires
//! pointer, focus and the page to them. The layer is `position: fixed` at the top of the page, so
//! no `overflow: hidden` ancestor clips it. The trigger's rect is measured when the tip shows, and
//! the tip's own size when it first renders (hidden), so it flips and shifts at the window edges
//! without CSS anchor positioning.
//!
//! An element with `data-tip-unless="<selector>"` shows its tip only while the part matching it is
//! not drawn, so a tip never just repeats a visible label.
//!
//! Escape, pointer down and scroll anywhere hide the tip (one capture listener on the window, sent
//! only while a tip is up). The wrapper takes the pointer and focus events, so a disabled button
//! inside it (which a webview gives no pointer events) still shows its reason.

use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use ot_app_core::tooltip::{Cue, EDGE_PX, GAP_PX, Placement, Rect, Side, Tip, TipClock, place};

/// The DOM id of the one tip, the target of every trigger's `aria-describedby`.
const TIP_ID: &str = "ot-tip";

/// Sent by the page's capture listener while a tip is up.
const PAGE_SCRIPT: &str = r#"
(() => {
  if (window.otTipListening) return;
  window.otTipListening = true;
  const TIPPED = '[data-tip]:not([data-tip=""])';
  let current = null;
  const hide = () => { if (current || document.getElementById('ot-tip')) dioxus.send(['hide']); };
  // The tipped element under the pointer. A disabled control takes no pointer events in a webview,
  // so its enabled parent is the target: find it by its box.
  const find = (t, x, y) => {
    const el = t.closest && t.closest(TIPPED);
    if (el || x === null) return el;
    for (const c of document.querySelectorAll(TIPPED + ':disabled')) {
      if (!c.parentElement || !c.parentElement.contains(t)) continue;
      const r = c.getBoundingClientRect();
      if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) return c;
    }
    return null;
  };
  // `data-tip-unless="<selector>"`: the tip only says what that part of the element would, so it
  // shows only while that part is not drawn (an icon tab whose label a narrow column hides).
  const redundant = (el) => {
    const unless = el && el.getAttribute('data-tip-unless');
    const part = unless && el.querySelector(unless);
    return !!part && part.getClientRects().length > 0;
  };
  const enter = (el, keyboard) => {
    if (redundant(el)) el = null;
    if (el === current) return;
    if (current) dioxus.send(['hide']);
    current = el;
    if (!el) return;
    const r = el.getBoundingClientRect();
    dioxus.send([keyboard ? 'focus' : 'hover', el.getAttribute('data-tip') || '',
      el.getAttribute('data-tip-detail') || '', String(r.left), String(r.top), String(r.width), String(r.height)]);
  };
  document.addEventListener('mouseover', (e) => enter(find(e.target, e.clientX, e.clientY), false), true);
  document.addEventListener('mouseout', (e) => { if (!e.relatedTarget) enter(null, false); }, true);
  document.addEventListener('focusin', (e) => {
    const el = find(e.target, null, null);
    if (el && el.matches(':focus-visible')) enter(el, true);
  }, true);
  document.addEventListener('focusout', () => enter(null, false), true);
  window.addEventListener('scroll', hide, true);
  window.addEventListener('pointerdown', hide, true);
  window.addEventListener('keydown', (e) => { if (e.key === 'Escape') hide(); }, true);
  // A native title named an icon-only control; keep that name for assistive technology.
  const name = (el) => {
    if (!el.hasAttribute('aria-label') && !el.textContent.trim() && el.getAttribute('data-tip')) {
      el.setAttribute('aria-label', el.getAttribute('data-tip'));
    }
  };
  const scan = (root) => {
    if (root.nodeType !== 1) return;
    if (root.matches(TIPPED)) name(root);
    root.querySelectorAll(TIPPED).forEach(name);
  };
  new MutationObserver((records) => {
    for (const m of records) {
      if (m.type === 'attributes') scan(m.target);
      else m.addedNodes.forEach(scan);
    }
  }).observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ['data-tip'] });
  scan(document.body);
})();
"#;

/// An open popover is in the page's top layer (`popover_place.rs`), over every `z-index`: a tip joins
/// it there.
const OVER_POPOVERS: &str = r"
const tip = document.getElementById('ot-tip');
if (tip && tip.showPopover && document.querySelector(':popover-open')) {
  tip.setAttribute('popover', 'manual');
  tip.showPopover();
}
";

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    u64::try_from(START.get_or_init(Instant::now).elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// The tip on show: whose it is, what it says, where the trigger is and where the tip goes once
/// measured.
#[derive(Clone, PartialEq)]
struct Active {
    id: u64,
    tip: Tip,
    trigger: Rect,
    placement: Option<Placement>,
}

/// The shared state, provided once by [`use_tip_host`].
#[derive(Clone, Copy)]
pub(crate) struct TipHost {
    active: Signal<Option<Active>>,
    clock: Signal<TipClock>,
    /// Bumped by every enter and hide, so a delayed show that was overtaken does nothing.
    pending: Signal<u64>,
    next_id: Signal<u64>,
}

impl TipHost {
    /// A message from the page script: `hide`, or a `hover`/`focus` on an element carrying
    /// `data-tip` (and optionally `data-tip-detail`), with its box.
    fn on_page_message(mut self, message: &[String]) {
        match message {
            [kind] if kind == "hide" => self.hide(),
            [kind, title, detail, x, y, w, h] if kind == "hover" || kind == "focus" => {
                let num = |s: &String| s.parse::<f64>().unwrap_or(0.0);
                let trigger = Rect {
                    x: num(x),
                    y: num(y),
                    w: num(w),
                    h: num(h),
                };
                let mut tip = Tip::new(title.clone());
                if !detail.is_empty() {
                    tip = tip.detail(detail.clone());
                }
                let id = *self.next_id.peek();
                self.next_id.set(id + 1);
                let now = now_ms();
                let cue = if kind == "focus" {
                    self.clock.write().focus(now)
                } else {
                    self.clock.write().pointer_enter(now)
                };
                self.request(id, tip, trigger, cue);
            }
            _ => {}
        }
    }

    fn hide(mut self) {
        self.pending += 1;
        let now = now_ms();
        self.clock.write().hide(now);
        if self.active.peek().is_some() {
            self.active.set(None);
        }
    }

    fn request(mut self, id: u64, tip: Tip, trigger: Rect, cue: Cue) {
        let Cue::ShowAfter(ms) = cue else { return };
        self.pending += 1;
        let token = *self.pending.peek();
        let show = move || {
            let mut host = self;
            host.clock.write().shown();
            host.active.set(Some(Active {
                id,
                tip,
                trigger,
                placement: None,
            }));
        };
        if ms == 0 {
            show();
        } else {
            spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                if *self.pending.peek() == token {
                    show();
                }
            });
        }
    }
}

/// Provides the tooltip state to the whole app. Call once, in the shell, next to [`TipLayer`].
pub(crate) fn use_tip_host() -> TipHost {
    let host = use_context_provider(|| TipHost {
        active: Signal::new(None),
        clock: Signal::new(TipClock::new()),
        pending: Signal::new(0),
        next_id: Signal::new(0),
    });
    use_hook(|| {
        spawn(async move {
            let mut listener = document::eval(PAGE_SCRIPT);
            while let Ok(message) = listener.recv::<Vec<String>>().await {
                host.on_page_message(&message);
            }
        });
    });
    host
}

/// Wraps a trigger so hovering or focusing it shows `tip`. The wrapper is an inline flex box that
/// takes the events, so a disabled child still shows its reason.
#[component]
pub fn Tooltip(tip: Tip, children: Element) -> Element {
    let Some(mut host) = try_consume_context::<TipHost>() else {
        return rsx! { {children} };
    };
    let id = use_hook(|| {
        let id = *host.next_id.peek();
        host.next_id.set(id + 1);
        id
    });
    let mut mounted = use_signal(|| None::<Rc<MountedData>>);
    let mut pressed = use_signal(|| false);
    let dom_id = format!("ot-tip-trigger-{id}");
    use_drop(move || {
        if host.active.peek().as_ref().is_some_and(|a| a.id == id) {
            host.hide();
        }
    });
    let show = {
        let tip = tip.clone();
        move |keyboard: bool| {
            let tip = tip.clone();
            let Some(element) = mounted.peek().clone() else {
                return;
            };
            spawn(async move {
                let Ok(rect) = element.get_client_rect().await else {
                    return;
                };
                let trigger = Rect {
                    x: rect.origin.x,
                    y: rect.origin.y,
                    w: rect.size.width,
                    h: rect.size.height,
                };
                let now = now_ms();
                let cue = if keyboard {
                    host.clock.write().focus(now)
                } else {
                    host.clock.write().pointer_enter(now)
                };
                host.request(id, tip, trigger, cue);
            });
        }
    };
    let show_on_hover = show.clone();
    rsx! {
        span {
            id: "{dom_id}",
            class: "tip-trigger",
            onmounted: move |event| mounted.set(Some(event.data())),
            onmouseenter: move |_| show_on_hover(false),
            onmouseleave: move |_| host.hide(),
            onmousedown: move |_| {
                pressed.set(true);
                host.hide();
            },
            onmouseup: move |_| pressed.set(false),
            // A click focuses the button after the press, which is no keyboard focus: skip it.
            onfocusin: move |_| {
                if !*pressed.peek() {
                    show(true);
                }
            },
            onfocusout: move |_| host.hide(),
            {children}
        }
    }
}

/// The one tooltip layer. Draw it once, last in the shell.
#[component]
pub fn TipLayer() -> Element {
    let Some(host) = try_consume_context::<TipHost>() else {
        return rsx! {};
    };
    let Some(active) = host.active.read().clone() else {
        return rsx! {};
    };
    rsx! { TipView { key: "{active.id}", active } }
}

/// The tip on show. Mounted per tip, so its hooks run once per show and its drop unlinks the
/// trigger.
#[component]
fn TipView(active: Active) -> Element {
    let mut host: TipHost = consume_context();
    let Active {
        id,
        tip,
        trigger,
        placement,
    } = active;
    let (style, side) = match placement {
        // Every declaration in both: a change of `style` updates the ones it names and keeps the
        // rest, so the measuring pass's `visibility: hidden` stayed and no tip was ever seen.
        Some(p) => (
            format!("left: {}px; top: {}px; visibility: visible;", p.x, p.y),
            if p.side == Side::Below {
                "below"
            } else {
                "above"
            },
        ),
        // Rendered unseen first, to measure its size.
        None => ("left: 0; top: 0; visibility: hidden;".to_owned(), "above"),
    };
    // Link the trigger's focusable child (or the wrapper, for a disabled one) to the tip.
    use_hook(|| {
        document::eval(&format!(
            "(() => {{ const w = document.getElementById('ot-tip-trigger-{id}'); if (!w) return; \
             const t = w.querySelector('button:not(:disabled), a[href], input:not(:disabled), [tabindex]') || w; \
             t.setAttribute('aria-describedby', '{TIP_ID}'); window.otTipLinked = t; }})();"
        ));
    });
    use_drop(|| {
        document::eval(
            "if (window.otTipLinked) { window.otTipLinked.removeAttribute('aria-describedby'); window.otTipLinked = null; }",
        );
    });
    rsx! {
        div {
            id: TIP_ID,
            class: "tip {side}",
            role: "tooltip",
            style,
            onmounted: move |event| async move {
                document::eval(OVER_POPOVERS);
                let Ok(rect) = event.data().get_client_rect().await else { return };
                let mut size = document::eval("dioxus.send([window.innerWidth, window.innerHeight]);");
                let Ok(window) = size.recv::<Vec<f64>>().await else { return };
                let [w, h] = window[..] else { return };
                let placed = place(
                    trigger,
                    Rect { x: 0.0, y: 0.0, w: rect.size.width, h: rect.size.height },
                    Rect { x: 0.0, y: 0.0, w, h },
                    GAP_PX,
                    EDGE_PX,
                );
                if let Some(a) = host.active.write().as_mut()
                    && a.id == id
                {
                    a.placement = Some(placed);
                }
            },
            div { class: "tip-main",
                div { class: "tip-title", "{tip.title}" }
                if let Some(detail) = tip.detail.as_ref() {
                    div { class: "tip-detail", "{detail}" }
                }
            }
            if !tip.shortcut.is_empty() {
                span { class: "tip-keys", aria_hidden: "true",
                    for (index, key) in tip.shortcut.iter().enumerate() {
                        kbd { key: "{index}", class: "keycap", "{key}" }
                    }
                }
            }
        }
    }
}
