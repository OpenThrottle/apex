//! Where the page is scrolled follows the history (plan 01a25804). app-core keeps the offset with
//! each history step and says where the page on show starts (`AppView::page_scroll`): where it was
//! left after `Intent::HistoryBack`, the top after every other navigation. This is the page's half:
//! it reports the offset as scrolling settles (`Intent::SetPageScroll`) and scrolls when asked.
//!
//! "The page" is its main scroll column: the largest element of the content area that scrolls
//! vertically, since each screen brings its own (the plans list, a detail's main column, the
//! content area itself). A chat's thread and a command run's log are left out: each keeps itself at
//! its newest line.

use dioxus::prelude::*;
use ot_app_core::{Intent, PageScrollView};

use crate::common::send;

/// Sends the main column's offset, in whole pixels, when scrolling pauses and before a click or a
/// key press (so the offset is current when one of them navigates). Receives `{offset}` and
/// scrolls there: at once for the top; for anything else as soon as the column is tall enough,
/// trying each frame for two seconds while late content arrives, and settling for as far as it
/// goes. The user scrolling meanwhile ends the attempt.
const SCRIPT: &str = r"
const content = () => document.querySelector('.main > .content');
const scrollerOf = () => {
  const root = content();
  if (!root) return null;
  let best = null;
  let area = 0;
  for (const el of [root, ...root.querySelectorAll('*')]) {
    if (el.scrollHeight <= el.clientHeight + 1) continue;
    const overflow = getComputedStyle(el).overflowY;
    if (overflow !== 'auto' && overflow !== 'scroll' && overflow !== 'overlay') continue;
    if (el.closest('.thread, .crun-log')) continue;
    const size = el.clientWidth * el.clientHeight;
    if (size > area) { best = el; area = size; }
  }
  return best;
};
let timer = 0;
let last = null;
const report = () => {
  timer = 0;
  const el = scrollerOf();
  const top = el ? Math.max(0, Math.round(el.scrollTop)) : 0;
  if (top !== last) { last = top; dioxus.send(top); }
};
const flush = () => { if (timer) { clearTimeout(timer); report(); } };
document.addEventListener('scroll', (event) => {
  const target = event.target;
  if (!(target instanceof Element) || !target.closest('.main > .content')) return;
  if (!timer) timer = setTimeout(report, 150);
}, true);
window.addEventListener('pointerdown', flush, true);
window.addEventListener('keydown', flush, true);
let attempt = 0;
const stop = () => { attempt += 1; };
window.addEventListener('wheel', (event) => {
  if (Math.abs(event.deltaY) > Math.abs(event.deltaX)) stop();
}, { capture: true, passive: true });
window.addEventListener('touchstart', stop, { capture: true, passive: true });
const scrollTo = (offset) => {
  attempt += 1;
  const mine = attempt;
  const deadline = performance.now() + 2000;
  let frames = 0;
  const done = () => { last = null; report(); };
  const step = () => {
    if (mine !== attempt) return;
    frames += 1;
    const el = scrollerOf();
    if (offset <= 0) {
      // The content area outlives the screens in it, so it keeps the last page's offset.
      const root = content();
      if (root) root.scrollTop = 0;
      if (el) el.scrollTop = 0;
      if (frames < 3) requestAnimationFrame(step); else done();
      return;
    }
    const reach = el ? el.scrollHeight - el.clientHeight : 0;
    if (el) el.scrollTop = Math.min(offset, reach);
    if (reach >= offset || performance.now() > deadline) done();
    else requestAnimationFrame(step);
  };
  requestAnimationFrame(step);
};
while (true) {
  const message = await dioxus.recv();
  scrollTo(message.offset);
}
";

/// Keeps the page's scroll and app-core's history in step. Draws nothing.
#[component]
pub(crate) fn PageScroll(request: PageScrollView) -> Element {
    let script = use_hook(|| document::eval(SCRIPT));
    use_future(move || {
        let mut script = script;
        async move {
            while let Ok(offset) = script.recv::<i32>().await {
                send(Intent::SetPageScroll { offset });
            }
        }
    });
    use_effect(use_reactive!(|request| {
        let _ = script.send(serde_json::json!({ "offset": request.offset }));
    }));
    rsx! {}
}

#[cfg(test)]
mod tests {
    use super::SCRIPT;

    #[test]
    fn the_script_reports_settled_scrolling_and_scrolls_when_asked() {
        // Reports are throttled, and flushed before what may navigate.
        assert!(SCRIPT.contains("setTimeout(report, 150)"));
        assert!(SCRIPT.contains("addEventListener('pointerdown', flush, true)"));
        assert!(SCRIPT.contains("addEventListener('keydown', flush, true)"));
        // A chat's thread and a run's log keep their own position.
        assert!(SCRIPT.contains("el.closest('.thread, .crun-log')"));
        // Late content: it keeps trying, and the user's own scrolling wins.
        assert!(SCRIPT.contains("performance.now() > deadline"));
        assert!(SCRIPT.contains("addEventListener('touchstart', stop"));
    }
}
