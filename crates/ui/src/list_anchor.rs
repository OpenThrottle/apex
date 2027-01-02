//! Keeps a list where the reader has it while rows are added above what is on screen: a page of
//! files lands by directory, so some of its rows come before the ones in view. The system's web
//! view has no scroll anchoring of its own.

use dioxus::prelude::*;

/// Remembers the first row in view at each scroll, and puts it back where it was before the page
/// is painted again. It ends when the list leaves the page.
const ANCHOR: &str = r"
const list = document.querySelector('[data-pr-review-keys] .review-files-list');
if (!list || list.dataset.anchored) return;
list.dataset.anchored = '';
const scroller = () => {
  for (let el = list; el; el = el.parentElement) {
    if (el.scrollHeight > el.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(el).overflowY)) return el;
  }
  return null;
};
let held = null;
const remember = () => {
  const box = scroller();
  held = null;
  if (!box) return;
  const top = box.getBoundingClientRect().top;
  const rows = list.querySelectorAll('.review-file-row');
  let low = 0, high = rows.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (rows[middle].getBoundingClientRect().bottom > top) high = middle; else low = middle + 1;
  }
  if (rows[low]) held = { row: rows[low], box, from: rows[low].getBoundingClientRect().top - top };
};
let waiting = false;
const soon = () => {
  if (waiting) return;
  waiting = true;
  requestAnimationFrame(() => { waiting = false; if (list.isConnected) remember(); });
};
const scrolled = (event) => { if (event.target.contains && event.target.contains(list)) soon(); };
const watch = new MutationObserver((records) => {
  if (!list.isConnected) {
    watch.disconnect();
    document.removeEventListener('scroll', scrolled, true);
    window.removeEventListener('resize', soon);
    return;
  }
  const rows = records.some((record) => list.contains(record.target));
  if (rows && held && held.row.isConnected) {
    const now = held.row.getBoundingClientRect().top - held.box.getBoundingClientRect().top;
    if (Math.abs(now - held.from) >= 1) held.box.scrollTop += now - held.from;
  }
  soon();
});
watch.observe(document.body, { childList: true, subtree: true });
document.addEventListener('scroll', scrolled, { capture: true, passive: true });
window.addEventListener('resize', soon);
remember();
";

/// Hold the pull request's file list in place for as long as the calling component shows it.
pub(crate) fn use_anchored_files() {
    use_effect(|| {
        document::eval(ANCHOR);
    });
}
