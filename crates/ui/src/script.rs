//! Runs an `OT_APP_SCRIPT` ([`ot_app_core::script`]) against the live app, for profiling
//! (`cargo xtask profile-app`, OT plan 01a25c16). app-core decides each step; this sends its
//! intents, does its page steps with a short script in the page, and logs the first view and each
//! finished step to stderr as `ot-app script: <n>/<total> <step> at <ms> ms`. A step that fails ends the app with
//! exit status 3 after logging `ot-app script: FAILED …`, so a capture never runs on a screen the
//! scenario did not reach.
//!
//! With several windows each one's app is ready to run a script: `inwindow:<n>` hands the rest of
//! it to the nth open window (in the order they opened), brings that window to the front and goes
//! on there, with that window's view, intents and page.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use ot_app_core::AppView;
use ot_app_core::driver::Controller;
use ot_app_core::script::{
    AskCheck, Edge, Field, Gesture, Next, PageStep, Script, ThemeImageCheck,
};
use tokio::sync::{Notify, mpsc, oneshot};

use crate::app_windows::AppWindow;
use crate::runtime;

/// Counts the slides of the panels (`panels.rs`): `slides` that ended and, of those, the ones `moved`,
/// drawn at three places or more.
const PANEL_WATCH: &str = r"
if (window.otPanelWatch) Object.assign(window.otPanelWatch, { slides: 0, moved: 0 });
else {
  const seen = window.otPanelWatch = { slides: 0, moved: 0 };
  let places = new Set();
  window.addEventListener('ot-panels-settled', () => {
    seen.slides += 1;
    if (places.size >= 3) seen.moved += 1;
    places = new Set();
  });
  const look = () => {
    for (const el of document.querySelectorAll('[data-panel-state=entering], [data-panel-state=leaving]')) {
      const at = el.getBoundingClientRect();
      if (at.width && document.documentElement.hasAttribute('data-panels-moving')) places.add(at.x + ' ' + at.y);
    }
    requestAnimationFrame(look);
  };
  look();
}
";

/// What the page's policy ([`crate::sandbox::PAGE_POLICY`]) must block, as a theme's CSS or anything
/// else might ask for it, and one image it must not. Nothing answers on that port; the policy speaks
/// before any request is made.
const REMOTE_BLOCKED: &str = r#"
const host = 'http://127.0.0.1:9/';
const blocked = new Set();
const hear = (event) => blocked.add(event.effectiveDirective.replace('-elem', '') + ' ' + event.blockedURI);
document.addEventListener('securitypolicyviolation', hear);
const box = document.documentElement.appendChild(document.createElement('div'));
box.innerHTML = `<style>@font-face { font-family: ot-remote; src: url(${host}font.woff2) }</style>
  <link rel="stylesheet" href="${host}style.css"><img src="${host}image.png">
  <p style="background: url(${host}background.png); font-family: ot-remote">x</p>`;
const own = new Image();
own.src = 'data:image/gif;base64,R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==';
const drawn = await own.decode().then(() => true, () => false);
const wanted = ['img-src image.png', 'img-src background.png', 'style-src style.css', 'font-src font.woff2']
  .map((want) => want.replace(' ', ' ' + host));
const started = performance.now();
while (wanted.some((want) => !blocked.has(want)) && performance.now() - started < 3000) {
  await new Promise((resolve) => setTimeout(resolve, 50));
}
document.removeEventListener('securitypolicyviolation', hear);
box.remove();
const missed = wanted.filter((want) => !blocked.has(want));
if (missed.length || !drawn) {
  dioxus.send(drawn ? 'not blocked: ' + missed.join(', ') + '; heard: ' + [...blocked].join(', ') : 'a data: image was not drawn');
  return;
}
"#;

/// Measures `el`: what sticks out of the window, and each control that is not a 44 px target. A control is
/// hit where a finger would land, so a label or an invisible edge around it counts.
const FITS_TOUCH: &str = r#"
const problems = [];
const name = (n) => (n.getAttribute('aria-label') || n.textContent.trim() || n.id || n.className || n.tagName).slice(0, 40);
for (const n of [document.scrollingElement, el]) {
  if (n.scrollWidth > n.clientWidth + 1) problems.push(`${name(n)} scrolls sideways: ${n.scrollWidth} in ${n.clientWidth}`);
}
const drawn = (n) => n.getClientRects().length > 0 && getComputedStyle(n).visibility !== 'hidden';
const clipped = (n) => {
  for (let p = n.parentElement; p && p !== el; p = p.parentElement) if (getComputedStyle(p).overflowX !== 'visible') return true;
  return false;
};
for (const n of el.querySelectorAll('*')) {
  if (!drawn(n) || clipped(n)) continue;
  const b = n.getBoundingClientRect();
  if (b.left < -1 || b.right > innerWidth + 1) problems.push(`${name(n)} is out of the window: ${Math.round(b.left)} to ${Math.round(b.right)}`);
}
for (const n of el.querySelectorAll('button, input, select, textarea, a[href], label.btn, [role=option]')) {
  if (!drawn(n) || n.disabled) continue;
  n.scrollIntoView({ block: 'center', behavior: 'instant' });
  const b = n.getBoundingClientRect();
  const [x, y] = [b.left + b.width / 2, b.top + b.height / 2];
  for (const [dx, dy] of [[-21, 0], [21, 0], [0, -21], [0, 21]]) {
    const hit = document.elementFromPoint(x + dx, y + dy);
    if (hit && (n.contains(hit) || hit.closest('label')?.contains(n))) continue;
    problems.push(`${name(n)}, ${b.width.toFixed(1)} by ${b.height.toFixed(1)} at ${b.left.toFixed(1)} ${b.top.toFixed(1)}, is a small target: ${dx} ${dy} from its middle is ${hit ? hit.className || hit.tagName : 'nothing'}`);
    break;
  }
}
if (problems.length) { dioxus.send(problems.length + ' problems: ' + problems.slice(0, 25).join('; ')); return; }
"#;

/// `fitstall`'s check: every control in the element takes a press over a height of 44px (less the
/// rounding of its two ends), so no neighbour's area lies over its own.
const FITS_TALL: &str = r#"
const problems = [];
const name = (n) => (n.getAttribute('aria-label') || n.textContent.trim() || n.className || n.tagName).slice(0, 40);
let seen = 0;
for (const n of el.querySelectorAll('button, input')) {
  if (!n.getClientRects().length || getComputedStyle(n).visibility === 'hidden' || n.disabled || n.matches('.wtab-probes *')) continue;
  seen += 1;
  n.scrollIntoView({ block: 'center', inline: 'nearest', behavior: 'instant' });
  const b = n.getBoundingClientRect();
  const [x, y] = [b.left + b.width / 2, b.top + b.height / 2];
  const reach = (step) => {
    let far = 0;
    while (far < 60) {
      const at = y + far + step;
      if (Math.abs(at - y) > 60) break;
      const hit = document.elementFromPoint(x, at);
      if (!hit || !(n.contains(hit) || hit.closest('label')?.contains(n))) break;
      far += step;
    }
    return Math.abs(far);
  };
  const [up, down] = [reach(-0.5), reach(0.5)];
  if (up + down < 43) problems.push(`${name(n)}, drawn ${b.height.toFixed(1)} tall, takes a press ${up} above and ${down} below its middle`);
}
if (!seen) problems.push('no control in it');
if (problems.length) { dioxus.send(problems.length + ' problems: ' + problems.slice(0, 25).join('; ')); return; }
"#;

/// `fitswide`'s check: nothing in the element is past its sides or cut off, but for what scrolls in
/// a box of its own, ends in an ellipsis or is only for a screen reader.
const FITS_WIDE: &str = r#"
const problems = [];
const name = (n) => (n.getAttribute('aria-label') || n.textContent.trim() || n.className || n.tagName).slice(0, 40);
const sides = el.getBoundingClientRect();
if (el.scrollWidth > el.clientWidth + 1) problems.push(`it scrolls sideways: ${el.scrollWidth} in ${el.clientWidth}`);
const look = (n) => {
  for (const child of n.children) {
    const b = child.getBoundingClientRect();
    const style = getComputedStyle(child);
    if (!b.width || !b.height || style.visibility === 'hidden' || child.matches('.visually-hidden')) continue;
    if (b.left < sides.left - 1 || b.right > sides.right + 1) problems.push(`${name(child)} is at ${Math.round(b.left)} to ${Math.round(b.right)}, outside ${Math.round(sides.left)} to ${Math.round(sides.right)}`);
    if (style.overflowX === 'auto' || style.overflowX === 'scroll' || child.matches('input, textarea, select, svg')) continue;
    if (style.overflowX !== 'visible') {
      if (style.textOverflow !== 'ellipsis' && child.scrollWidth > child.clientWidth + 1) problems.push(`${name(child)} is cut off: ${child.scrollWidth} in ${child.clientWidth}`);
      continue;
    }
    look(child);
  }
};
look(el);
if (problems.length) { dioxus.send(problems.length + ' problems: ' + problems.slice(0, 25).join('; ')); return; }
"#;

/// `toolrows`'s check, for `el` the steps of an open activity line.
const TOOL_ROWS: &str = r#"
const problems = [];
const cut = (n) => n && n.scrollWidth > n.clientWidth;
const starts = new Set();
let tools = 0;
for (const row of el.querySelectorAll('.act-row')) {
  const [kind, tool, name, server, target] = ['.act-kind', '.act-tool', '.act-tool-name', '.act-tool-server', '.act-target'].map((s) => row.querySelector(s));
  const told = row.textContent.trim().slice(0, 40);
  if (cut(kind)) problems.push(`${told}: its kind is ${kind.scrollWidth} wide in ${kind.clientWidth}`);
  starts.add(Math.round((tool ?? target).getBoundingClientRect().left));
  const columns = [...row.children].flatMap((n) => n.matches('.act-what') ? [...n.children] : [n]).filter((n) => n.getBoundingClientRect().width > 0);
  for (const [i, n] of columns.entries()) {
    const a = n.getBoundingClientRect();
    for (const other of columns.slice(i + 1)) {
      const b = other.getBoundingClientRect();
      const [wide, tall] = [Math.min(a.right, b.right) - Math.max(a.left, b.left), Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top)];
      if (wide > 0.5 && tall > 1) problems.push(`${told}: ${n.className} and ${other.className} overlap by ${wide.toFixed(1)} x ${tall.toFixed(1)}`);
    }
  }
  if (row.scrollWidth > row.clientWidth) problems.push(`${told}: ${row.scrollWidth} wide in ${row.clientWidth}`);
  if (!tool) continue;
  tools += 1;
  if (getComputedStyle(name).textOverflow !== 'ellipsis') problems.push(`${told}: its name is cut with no ellipsis`);
  const beside = server && server.getBoundingClientRect().top < name.getBoundingClientRect().bottom - 1;
  if (beside && cut(server) && server.clientWidth < 20) problems.push(`${told}: its server is cut to ${server.clientWidth}, with no room for an ellipsis`);
  if (cut(name) && beside) problems.push(`${told}: its name is cut and its server still takes ${server.clientWidth}`);
  if ((cut(name) || cut(server)) && target.clientWidth > 1) problems.push(`${told}: its name or server is cut and its argument still takes ${target.clientWidth}`);
}
if (!tools) problems.push('no tool row in it');
if (starts.size > 1) problems.push(`the second column starts at ${[...starts].join(', ')}`);
if (problems.length) { dioxus.send(problems.length + ' problems: ' + problems.slice(0, 25).join('; ')); return; }
"#;

/// `popoverfits`'s and `modelpanel`'s check, after `want`, `{ side, layout, rows }`.
const FITS_POPOVER: &str = r#"
const problems = [];
const box = el.getBoundingClientRect();
const told = `${el.dataset.side} ${el.dataset.layout ?? ''} ${Math.round(box.width)}x${Math.round(box.height)} at ${Math.round(box.left)},${Math.round(box.top)} in ${innerWidth}x${innerHeight}`;
if (want.side && el.dataset.side !== want.side) problems.push(`it opened ${el.dataset.side}`);
if (want.layout && el.dataset.layout !== want.layout) problems.push(`its layout is ${el.dataset.layout}`);
const floor = window.__otViewport ? window.__otViewport.height : innerHeight;
if (box.left < -1 || box.top < -1 || box.right > innerWidth + 1 || box.bottom > floor + 1) problems.push('it leaves the window');
if (!el.dataset.side || getComputedStyle(el).overflowY === 'visible') problems.push('it does not hold its content');
if (el.scrollWidth > el.clientWidth + 1) problems.push(`it scrolls sideways: ${el.scrollWidth} in ${el.clientWidth}`);
if (want.layout && want.layout !== 'tight' && el.scrollHeight > el.clientHeight + 1) problems.push(`it scrolls: ${el.scrollHeight} in ${el.clientHeight}`);
for (const [x, y] of [[box.left + 12, box.top + 12], [box.right - 12, box.top + 12], [box.left + 12, box.bottom - 12], [box.right - 12, box.bottom - 12]]) {
  if (!el.contains(document.elementFromPoint(x, y))) problems.push(`${Math.round(x)},${Math.round(y)} of it is covered or cut off`);
}
const list = el.querySelector('.model-list')?.getBoundingClientRect();
const rows = list ? [...el.querySelectorAll('.model-list .popover-row')].filter((row) => {
  const r = row.getBoundingClientRect();
  return r.top >= Math.max(list.top, box.top) - 1 && r.bottom <= Math.min(list.bottom, box.bottom) + 1;
}).length : 0;
if (rows < want.rows) problems.push(`${rows} models are in view`);
if (problems.length) { dioxus.send(problems.join('; ') + ': ' + told); return; }
"#;

/// What `askcard`'s checks measure, for `el` the thread: its pending cards, and how much of each is in view.
const ASK_CARDS: &str = r"
const cards = [...el.querySelectorAll('.asks .perm-card')];
const newest = cards[cards.length - 1];
const box = el.getBoundingClientRect();
const inView = (n) => { const b = n.getBoundingClientRect(); return Math.min(b.bottom, box.bottom) - Math.max(b.top, box.top); };
const back = document.querySelector('.status-strip-show');
const offered = !!back && back.getClientRects().length > 0;
const told = () => `${cards.map((n) => Math.round(inView(n)) + ' of ' + n.offsetHeight).join(', ')} px in view, the thread at ${Math.round(el.scrollTop)} of ${el.scrollHeight - el.clientHeight}, Show request ${offered ? '' : 'not '}displayed`;
const fail = (why) => dioxus.send(why + ': ' + told());
";

/// The script of one `askcard` step (see [`AskCheck`]).
fn ask_step(check: AskCheck) -> String {
    let act = match check {
        AskCheck::Scroll { up } => {
            return format!(
                "el.scrollTop = -{up};
                 const line = el.getBoundingClientRect().top + 60;
                 const read = [...el.querySelectorAll('.turn p, .turn li, .asks .choice-row, .asks .perm-title')].find((n) => n.getBoundingClientRect().top >= line);
                 window.otRead = read && {{ el: read, top: read.getBoundingClientRect().top }};"
            );
        }
        AskCheck::Key(key) => {
            return format!(
                "document.activeElement.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: '{key}', code: '{key}' }}));"
            );
        }
        AskCheck::Still => {
            "const now = window.otRead?.el.getBoundingClientRect().top;
             if (!cards.length || !(Math.abs(now - window.otRead.top) <= 1)) { fail(`it moved from ${window.otRead?.top} to ${now}`); return; }"
        }
        AskCheck::Shown => {
            "const end = newest?.getBoundingClientRect().bottom;
             if (!newest || inView(newest) < Math.min(newest.offsetHeight, box.height / 2) || end > box.bottom + 1 || offered !== cards.some((n) => inView(n) < 24)) { fail('the newest card is not shown'); return; }"
        }
        AskCheck::Away => {
            "if (!newest || cards.some((n) => inView(n) >= 24) || !offered) { fail('a card is in view or nothing leads back'); return; }"
        }
        AskCheck::Whole => {
            "const scrolls = [...el.querySelectorAll('.asks, .asks *')].filter((n) => n.scrollHeight > n.clientHeight + 1 && /auto|scroll|hidden/.test(getComputedStyle(n).overflowY) && !n.matches('input, svg, .visually-hidden'));
             if (!newest || scrolls.length) { fail('scrolls by itself: ' + scrolls.map((n) => n.className).join(', ')); return; }"
        }
        AskCheck::Focused => {
            "if (!newest || document.activeElement !== newest || inView(newest) < 24 || newest.querySelector('.choice-row.off, .secret-decline:disabled')) { fail('the newest card has not the keyboard in view or takes no answer, ' + document.activeElement?.className + ' has it'); return; }"
        }
    };
    format!("{ASK_CARDS}{act}")
}

/// The exit status of a failed script.
const FAILED: i32 = 3;

/// What resizes the window for a `window:<w>x<h>` step, in points: the launcher's.
static WINDOW_SIZER: std::sync::OnceLock<fn(f64, f64)> = std::sync::OnceLock::new();

/// Register how the launcher resizes its window, for the script's `window` step; the first call
/// wins.
pub fn set_window_sizer(resize: fn(f64, f64)) {
    let _ = WINDOW_SIZER.set(resize);
}

/// What opens another window for a `newwindow` step: the launcher's New Window.
static WINDOW_OPENER: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Register how the launcher opens another window, for the script's `newwindow` step; the first
/// call wins.
pub fn set_window_opener(open: fn()) {
    let _ = WINDOW_OPENER.set(open);
}

/// What brings a window to the front for an `inwindow` step, by its key: the launcher's.
static WINDOW_FOCUSER: OnceLock<fn(u64)> = OnceLock::new();

/// Register how the launcher brings a window (by its [`AppWindow`] key) to the front, for the
/// script's `inwindow` step; the first call wins.
pub fn set_window_focuser(focus: fn(u64)) {
    let _ = WINDOW_FOCUSER.set(focus);
}

/// A script runs in this app: every window's app, the ones opened later too, is ready to take it.
static SCRIPTED: AtomicBool = AtomicBool::new(false);

/// When the script started, for its log's times in every window.
static STARTED: OnceLock<Instant> = OnceLock::new();

thread_local! {
    /// Each window's app that can take the script, by its window's key. A closed window's
    /// receiver is gone, so its sender reads as closed. Every window runs on the UI thread.
    static TAKERS: RefCell<Vec<(u64, mpsc::UnboundedSender<Script>)>> =
        const { RefCell::new(Vec::new()) };
}

/// Whether a script runs in this app, so a window opened during it is ready to take it over.
pub(crate) fn scripted() -> bool {
    SCRIPTED.load(Ordering::Relaxed)
}

/// Make `window`'s app ready to run the script, and run `first` now when it has one: the window
/// the launch's `OT_APP_SCRIPT` starts in. `changed` is notified each time `view` changes.
pub(crate) fn start(
    first: Option<Script>,
    view: Signal<Option<AppView>>,
    controller: Controller,
    changed: Arc<Notify>,
    window: AppWindow,
) {
    if first.is_some() {
        SCRIPTED.store(true, Ordering::Relaxed);
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    TAKERS.with(|takers| {
        let mut takers = takers.borrow_mut();
        takers.retain(|(key, sender)| *key != window.0 && !sender.is_closed());
        takers.push((window.0, tx));
    });
    spawn(async move {
        let mut next = first.map(|script| (script, true));
        loop {
            let (script, first) = match next.take() {
                Some(next) => next,
                None => match rx.recv().await {
                    Some(script) => (script, false),
                    None => return,
                },
            };
            run(script, first, view, &controller, &changed).await;
        }
    });
}

/// The `n`th (1-based) open window that can take the script, in the order they opened: its key
/// and where to send the script.
fn taker(n: usize) -> Option<(u64, mpsc::UnboundedSender<Script>)> {
    TAKERS.with(|takers| {
        let mut open: Vec<_> = takers
            .borrow()
            .iter()
            .filter(|(_, sender)| !sender.is_closed())
            .cloned()
            .collect();
        // The launcher numbers its windows in the order they open.
        open.sort_by_key(|(key, _)| *key);
        open.into_iter().nth(n.checked_sub(1)?)
    })
}

/// Run `script` in this window until it is done, fails or moves to another window. `first`: the
/// run that starts the script, which logs the first view.
async fn run(
    mut script: Script,
    first: bool,
    view: Signal<Option<AppView>>,
    controller: &Controller,
    changed: &Arc<Notify>,
) {
    let started = *STARTED.get_or_init(Instant::now);
    // The deadline a timer is already set for.
    let mut armed = None;
    let mut seen = !first;
    loop {
        if !seen && view.peek().is_some() {
            // `cargo xtask profile-app` starts its capture here, past the launch.
            seen = true;
            eprintln!(
                "ot-app script: first view at {} ms",
                started.elapsed().as_millis()
            );
        }
        let next = script.next(view.peek().as_ref(), Instant::now());
        for note in script.take_notes() {
            eprintln!("ot-app script: {note}");
        }
        let log = |steps: Vec<String>| {
            for step in steps {
                eprintln!(
                    "ot-app script: {step} at {} ms",
                    started.elapsed().as_millis()
                );
            }
        };
        // A sleep is logged once it is over; every other step as it finishes.
        let mut finished = script.take_finished();
        if let Next::Sleep(pause) = next {
            let sleep = finished.pop();
            log(finished);
            pause_for(pause).await;
            log(sleep.into_iter().collect());
            continue;
        }
        log(finished);
        match next {
            Next::Send(intents) => {
                for intent in intents {
                    controller.intent(intent);
                }
            }
            Next::Page(PageStep::Upload(path)) => {
                script.page_done(upload_design(&path, controller));
            }
            Next::Page(PageStep::InWindow(n)) => match taker(n) {
                Some((key, to)) => {
                    script.page_done(Ok(()));
                    if let Some(focus) = WINDOW_FOCUSER.get() {
                        focus(key);
                    }
                    // That window logs this step as finished and goes on from the next.
                    if to.send(script).is_err() {
                        eprintln!("ot-app script: FAILED window {n} closed as it took over");
                        std::process::exit(FAILED);
                    }
                    return;
                }
                None => script.page_done(Err(format!("window {n} is not open"))),
            },
            Next::Page(PageStep::NewWindow) => {
                script.page_done(match WINDOW_OPENER.get() {
                    Some(open) => {
                        open();
                        Ok(())
                    }
                    None => Err("this launcher cannot open another window".to_owned()),
                });
            }
            Next::Page(PageStep::WindowSize { width, height }) => {
                script.page_done(match WINDOW_SIZER.get() {
                    Some(resize) => {
                        resize(f64::from(width), f64::from(height));
                        Ok(())
                    }
                    None => Err("this launcher cannot resize its window".to_owned()),
                });
            }
            Next::Page(step) => script.page_done(run_page(&step).await),
            Next::Sleep(_) => {}
            Next::Wait { until } => {
                let now = Instant::now();
                if let Some(stall) = script.take_stall(now) {
                    eprintln!(
                        "ot-app script: {stall} (at {} ms)",
                        started.elapsed().as_millis()
                    );
                }
                // The next view, or the deadline: a timer that notifies once it passes.
                if armed != Some(until) {
                    armed = Some(until);
                    let deadline = Arc::clone(changed);
                    let pause = until.saturating_duration_since(Instant::now());
                    runtime().spawn(async move {
                        tokio::time::sleep(pause).await;
                        deadline.notify_one();
                    });
                }
                changed.notified().await;
            }
            Next::Failed(why) => {
                eprintln!("ot-app script: FAILED {why}");
                std::process::exit(FAILED);
            }
            Next::Done => {
                eprintln!(
                    "ot-app script: done at {} ms",
                    started.elapsed().as_millis()
                );
                return;
            }
        }
    }
}

/// Sleep on the app's runtime, whatever executor awaits it.
async fn pause_for(pause: Duration) {
    let (tx, rx) = oneshot::channel();
    runtime().spawn(async move {
        tokio::time::sleep(pause).await;
        let _ = tx.send(());
    });
    let _ = rx.await;
}

/// `ctxupload`: what the design sheet's file input does once the browser has handed over the file
/// (`avatar::pick`): read it, scale it with `prepare_design`, send `ContextInput::SetImage`. It
/// does not go through the input element or the native file picker.
fn upload_design(path: &std::path::Path, controller: &Controller) -> Result<(), String> {
    let bytes =
        std::fs::read(path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let picture = crate::avatar::prepare_design(&bytes)?;
    controller.intent(ot_app_core::Intent::ProjectContext {
        input: ot_app_core::ContextInput::SetImage {
            bytes: picture.bytes,
        },
    });
    Ok(())
}

/// Do one page step; `Err` says what the page lacked.
async fn run_page(step: &PageStep) -> Result<(), String> {
    let code = page_code(step);
    let mut eval = document::eval(&code);
    match eval.recv::<String>().await {
        Ok(missing) if missing.is_empty() => Ok(()),
        Ok(missing) => Err(missing),
        Err(err) => Err(format!("the page script failed: {err:?}")),
    }
}

/// The page's script for a step: it sends `""` when done, else what it did not find.
fn page_code(step: &PageStep) -> String {
    let quote = |text: &str| serde_json::Value::from(text).to_string();
    match step {
        // As a keystroke would: the field takes focus, its value and caret change, and an input
        // event goes to the page's handlers (Dioxus's own and the composer's caret listener).
        PageStep::Type { field, text } => format!(
            "const el = {find};
             if (!el) dioxus.send('no ' + {selector} + ' on the page');
             else if (el.disabled) dioxus.send({selector} + ' is disabled');
             else {{
               const text = {text};
               if (document.activeElement !== el) el.focus();
               el.value = text;
               if (el.setSelectionRange) el.setSelectionRange(text.length, text.length);
               el.dispatchEvent(new InputEvent('input', {{ bubbles: true, inputType: 'insertText', data: text.slice(-1) }}));
               dioxus.send('');
             }}",
            selector = quote(field.selector()),
            text = quote(text),
            // The comment field that has the keyboard, so typing shows Cite moved it there.
            // Not `:focus`, which nothing matches in a window that is not the front one.
            find = if *field == Field::QuoteComment {
                format!(
                    "[document.activeElement].find((el) => el?.matches({}))",
                    quote(field.selector())
                )
            } else {
                format!("document.querySelector({})", quote(field.selector()))
            },
        ),
        // The transcript's first or last child into view: the same jump whatever the column's
        // direction.
        PageStep::Scroll(edge) => {
            let (child, block) = match edge {
                Edge::Top => ("firstElementChild", "start"),
                Edge::Bottom => ("lastElementChild", "end"),
            };
            format!(
                "const inner = document.querySelector('.thread .thread-inner');
                 const target = inner && inner.{child};
                 if (!target) dioxus.send('no transcript on the page');
                 else {{ target.scrollIntoView({{ block: '{block}' }}); dioxus.send(''); }}"
            )
        }
        // A turn with a size, inside the transcript's visible box. It looks again for a while: the
        // view that brought the turn may not have reached the page yet, and the next view (when
        // the step would be tried again) can be much later than the turn.
        PageStep::PlanContextEnd => "const rows = document.querySelectorAll('.plan-ctx-row');
               const last = rows[rows.length - 1];
               if (!last) dioxus.send('no context item on the page');
               else { last.scrollIntoView({ block: 'end' }); dioxus.send(''); }"
            .to_owned(),
        PageStep::SelectPage => "const area = document.querySelector('.thread-inner')
                   || document.querySelector('.detail-main') || document.querySelector('.main');
               if (!area) dioxus.send('nothing to select on the page');
               else { getSelection().selectAllChildren(area);
                      dioxus.send(getSelection().isCollapsed ? 'nothing was selected' : ''); }"
            .to_owned(),
        PageStep::TranscriptShown => "const look = () => {
               const thread = document.querySelector('.thread');
               const inner = thread && thread.querySelector('.thread-inner');
               if (!inner) return 'no transcript on the page';
               const box = thread.getBoundingClientRect();
               const shown = Array.from(inner.querySelectorAll(':scope > .turn')).some((turn) => {
                 const r = turn.getBoundingClientRect();
                 return r.height > 0 && r.bottom > box.top && r.top < box.bottom;
               });
               return shown ? '' : 'no turn of the transcript is drawn in view';
             };
             const started = performance.now();
             let missing = look();
             while (missing && performance.now() - started < 1000) {
               await new Promise((resolve) => setTimeout(resolve, 2));
               missing = look();
             }
             dioxus.send(missing);"
        .to_owned(),
        PageStep::Click(selector) => {
            let selector = selector.replace('\\', "\\\\").replace('\'', "\\'");
            format!(
                "const el = document.querySelector('{selector}');
                 if (!el) dioxus.send('nothing on the page matches {selector}');
                 else {{ el.click(); dioxus.send(''); }}"
            )
        }
        PageStep::Gesture {
            selector,
            nth,
            gesture,
        } => {
            let act = match gesture {
                Gesture::Click => "el.click();",
                Gesture::Toggle => "setTimeout(() => el.click());",
                Gesture::NewTabClick => {
                    "el.dispatchEvent(new MouseEvent('click', { ...at, button: 0, metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::ShiftClick => {
                    "el.dispatchEvent(new MouseEvent('click', { ...at, button: 0, shiftKey: true }));"
                }
                Gesture::CloseKey => {
                    "document.body.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'w', code: 'KeyW', metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::PinKey => {
                    "if (el !== document.body) el.focus();
                     el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'P', code: 'KeyP', shiftKey: true, metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::MaximizeKey => {
                    "document.body.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'e', code: 'KeyE', altKey: true, metaKey: mac, ctrlKey: !mac }));"
                }
                // The character Option makes of A, as macOS sends it.
                Gesture::ThemeKey { appearance } => &format!(
                    "if (el !== document.body) el.focus();
                     el.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: {appearance} ? 'Å' : 'å', code: 'KeyA', altKey: true, shiftKey: {appearance}, metaKey: mac, ctrlKey: !mac }}));"
                ),
                Gesture::Chord { text } => &format!(
                    "const held = {}.split('+');
                     const key = held.pop();
                     el.focus();
                     el.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true,
                       key: key === 'escape' ? 'Escape' : key,
                       code: key.length === 1 ? 'Key' + key.toUpperCase() : key[0].toUpperCase() + key.slice(1),
                       metaKey: held.includes('cmd'), ctrlKey: held.includes('ctrl'),
                       altKey: held.includes('alt'), shiftKey: held.includes('shift') }}));",
                    quote(text)
                ),
                Gesture::Write { text } => &format!(
                    "el.focus(); el.value = {}; el.dispatchEvent(new Event('input', {{ bubbles: true }}));",
                    quote(text)
                ),
                Gesture::Change { value } => &format!(
                    "el.value = {}; el.dispatchEvent(new Event('change', {{ bubbles: true }}));",
                    quote(value)
                ),
                // An empty file named by its path is what the native dialog leaves in the input.
                Gesture::PickFiles { paths } => &format!(
                    "const data = new DataTransfer(); \
                     for (const path of {}) data.items.add(new File([], path)); \
                     el.files = data.files; el.dispatchEvent(new Event('change', {{ bubbles: true }}));",
                    serde_json::to_string(paths).unwrap_or_default()
                ),
                Gesture::ActionKey { letter } => &format!(
                    "document.body.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: '{letter}', code: 'Key{}', altKey: true, metaKey: mac, ctrlKey: !mac }}));",
                    letter.to_ascii_uppercase()
                ),
                Gesture::RemoteBlocked => REMOTE_BLOCKED,
                Gesture::FitsTouch => FITS_TOUCH,
                Gesture::Ask(check) => &ask_step(*check),
                Gesture::FitsTall => FITS_TALL,
                Gesture::FitsWide => FITS_WIDE,
                Gesture::ToolRows => TOOL_ROWS,
                Gesture::FitsPopover { side, layout, rows } => &format!(
                    "const want = {};\n{FITS_POPOVER}",
                    serde_json::json!({ "side": side, "layout": layout, "rows": rows })
                ),
                Gesture::PopoverScreen { touch, keyboard } => &format!(
                    "window.__otTouch = {touch}; \
                     window.__otViewport = {keyboard} ? {{ offsetLeft: 0, offsetTop: 0, width: innerWidth, height: innerHeight - {keyboard} }} : undefined; \
                     window.__otPlaceAll?.();"
                ),
                Gesture::InsertText { text } => &format!(
                    "el.focus(); el.select(); document.execCommand('insertText', false, {});",
                    serde_json::to_string(text).unwrap_or_else(|_| "''".to_owned())
                ),
                Gesture::Holds { text } => &format!(
                    "if (el.value !== {}) {{ dioxus.send('the field holds ' + el.value); return; }}",
                    serde_json::to_string(text).unwrap_or_else(|_| "''".to_owned())
                ),
                Gesture::Broadcasting { on } => &format!(
                    "const bars = CSS.highlights.get('broadcast')?.size ?? 0;
                     const whole = document.querySelectorAll('[data-broadcast-mask]').length;
                     const root = document.documentElement.hasAttribute('data-broadcast');
                     if (root !== {on} || (bars + whole > 0) !== {on}) {{
                       dioxus.send(`broadcast mode {on} wanted; the page has it ${{root}}, ${{bars}} bars, ${{whole}} hidden whole`);
                       return;
                     }}"
                ),
                Gesture::PanelWatch => PANEL_WATCH,
                Gesture::PanelSlid { slides } => &format!(
                    "const seen = window.otPanelWatch;
                     const still = document.documentElement.hasAttribute('data-panels-moving');
                     if (still || !seen || seen.slides !== {slides} || seen.moved !== {slides}) {{
                       dioxus.send('{slides} slides wanted, seen ' + JSON.stringify(seen) + (still ? ', one still moving' : ''));
                       return;
                     }}"
                ),
                Gesture::ThemeImage { check } => &{
                    // A new image has a new address.
                    let fails = match check {
                        ThemeImageCheck::Shown => {
                            "!(window.otScriptImage = shown).startsWith('url(\"blob:')"
                        }
                        ThemeImageCheck::Same => "!shown || shown !== window.otScriptImage",
                        ThemeImageCheck::None => "shown",
                    };
                    format!(
                        "const shown = document.documentElement.style.getPropertyValue('--ot-theme-background-image'); \
                         if ({fails}) {{ dioxus.send('the theme image is `' + shown + '`, before it was `' + window.otScriptImage + '`'); return; }}"
                    )
                },
                Gesture::NewWindowClick => {
                    "el.dispatchEvent(new MouseEvent('click', { ...at, button: 0, shiftKey: true, metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::MiddleClick => {
                    "el.dispatchEvent(new MouseEvent('mousedown', { ...at, button: 1, buttons: 4 }));
                     el.dispatchEvent(new PointerEvent('auxclick', { ...at, button: 1 }));"
                }
                Gesture::RightClick => {
                    "el.dispatchEvent(new MouseEvent('contextmenu', { ...at, button: 2 }));"
                }
                Gesture::MenuKey => {
                    "const focusable = el.matches('button, [tabindex]') ? el : el.querySelector('button, [tabindex]');
                     (focusable || el).focus();
                     document.activeElement.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'F10', code: 'F10', shiftKey: true }));"
                }
                Gesture::Escape => {
                    "(document.activeElement || el).dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Escape', code: 'Escape' }));"
                }
                Gesture::NumberKey(key) => &format!(
                    "document.body.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: '{key}', code: 'Digit{key}' }}));"
                ),
                Gesture::QueueKey { edit } => &format!(
                    "const code = {edit} ? 'KeyE' : 'KeyS'; \
                     el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: code.slice(3), code, shiftKey: true, metaKey: mac, ctrlKey: !mac }}));"
                ),
                Gesture::Undo => "el.focus(); document.execCommand('undo');",
                Gesture::Save => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 's', code: 'KeyS', metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::Tab => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Tab', code: 'Tab' }));"
                }
                Gesture::TextLarger => {
                    "el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: '+', code: 'Equal', shiftKey: true, metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::Arrow { up: true } => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'ArrowUp', code: 'ArrowUp' }));"
                }
                Gesture::Arrow { up: false } => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'ArrowDown', code: 'ArrowDown' }));"
                }
                Gesture::Select { across } => &format!(
                    "const point = (root) => {{ \
                       const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT); \
                       const nodes = []; while (walk.nextNode()) nodes.push(walk.currentNode); \
                       let left = nodes.reduce((sum, n) => sum + n.length, 0) / 2 | 0; \
                       for (const n of nodes) {{ if (left <= n.length) return [n, left]; left -= n.length; }} \
                       return [root, 0]; }}; \
                     const range = document.createRange(); \
                     if ({across}) {{ \
                       const next = [...document.querySelectorAll(el.matches('[data-reply]') ? '.thread [data-reply]' : '*')]; \
                       const other = next[next.indexOf(el) + 1]; \
                       if (!other) {{ dioxus.send('no reply after that one'); return; }} \
                       range.setStart(...point(el)); range.setEnd(...point(other)); \
                     }} else {{ range.setStart(el, 0); range.setEnd(...point(el)); }} \
                     el.scrollIntoView({{ block: 'nearest' }}); \
                     getSelection().removeAllRanges(); getSelection().addRange(range);"
                ),
                Gesture::Paste { lines } => &format!(
                    "el.focus(); const data = new DataTransfer(); \
                     data.setData('text/plain', Array.from({{ length: {lines} }}, (_, n) => 'log line ' + (n + 1)).join('\\n')); \
                     el.dispatchEvent(new ClipboardEvent('paste', {{ bubbles: true, cancelable: true, clipboardData: data }}));"
                ),
                Gesture::PasteText { text, plain } => &format!(
                    "el.focus(); const data = new DataTransfer(); data.setData('text/plain', {text}); \
                     if ({plain}) el.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: 'v', code: 'KeyV', shiftKey: true, metaKey: true }})); \
                     const event = new ClipboardEvent('paste', {{ bubbles: true, cancelable: true, clipboardData: data }}); \
                     /* A made event pastes nothing by itself. */ \
                     if (el.dispatchEvent(event)) document.execCommand('insertText', false, {text});",
                    text = serde_json::to_string(text).unwrap_or_else(|_| "''".to_owned())
                ),
                Gesture::PastePull { number } => &format!(
                    "el.focus(); const data = new DataTransfer(); \
                     data.setData('text/plain', 'https://github.com/acme/fixture/pull/{number}'); \
                     el.dispatchEvent(new ClipboardEvent('paste', {{ bubbles: true, cancelable: true, clipboardData: data }}));"
                ),
                Gesture::Drag { from, to } => &format!(
                    "const box = el.getBoundingClientRect(); \
                     const send = (type, x, y) => el.dispatchEvent(new PointerEvent(type, {{ bubbles: true, cancelable: true, pointerId: 1, button: 0, clientX: box.left + box.width * x / 100, clientY: box.top + box.height * y / 100 }})); \
                     send('pointerdown', {}, {}); \
                     for (let n = 1; n <= 12; n++) send('pointermove', {} + ({} - {}) * n / 12, {} + ({} - {}) * n / 12 + (n % 12 ? 2 : 0)); \
                     send('pointerup', {}, {});",
                    from.0, from.1, from.0, to.0, from.0, from.1, to.1, from.1, to.0, to.1
                ),
                Gesture::MouseDrag { from, to } => &format!(
                    "const box = el.getBoundingClientRect(); \
                     const send = (on, type, x, y) => on.dispatchEvent(new MouseEvent(type, {{ bubbles: true, cancelable: true, button: 0, buttons: type === 'mouseup' ? 0 : 1, detail: 1, clientX: box.left + box.width * x / 100, clientY: box.top + box.height * y / 100 }})); \
                     send(el, 'mousedown', {}, {}); \
                     send(document, 'mousemove', {}, {}); \
                     send(document, 'mouseup', {}, {});",
                    from.0, from.1, to.0, to.1, to.0, to.1
                ),
                Gesture::TerminalType { text } => &format!(
                    "el.focus(); \
                     for (const ch of {}) {{ \
                       if (ch === '\\n') {{ el.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: 'Enter', code: 'Enter', keyCode: 13 }})); el.dispatchEvent(new KeyboardEvent('keyup', {{ bubbles: true, key: 'Enter', code: 'Enter', keyCode: 13 }})); }} \
                       else el.dispatchEvent(new InputEvent('input', {{ bubbles: true, cancelable: true, data: ch, inputType: 'insertText' }})); \
                     }}",
                    quote(text)
                ),
                Gesture::Fill { chars } => &format!(
                    "el.focus(); el.value = 'word '.repeat({chars}).slice(0, {chars}); \
                     el.dispatchEvent(new Event('input', {{ bubbles: true }}));"
                ),
                Gesture::Enter { new_tab: false } => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter' }));"
                }
                Gesture::NewWindowEnter => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter', shiftKey: true, metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::FindKey => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'f', code: 'KeyF', metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::TerminalSelectAll => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: mac ? 'a' : 'A', code: 'KeyA', keyCode: 65, metaKey: mac, ctrlKey: !mac, shiftKey: !mac }));"
                }
                Gesture::TerminalScrollTop => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'ArrowUp', code: 'ArrowUp', keyCode: 38, metaKey: true }));"
                }
                Gesture::TerminalTouch => {
                    "window.otTerminalTouch = true; window.otTerminalLayout();"
                }
                // A Mac has no `TouchEvent` to make: an event with the fields the terminal reads.
                Gesture::TouchHold => {
                    "const touch = (type, touches) => el.dispatchEvent(Object.assign(new Event(type, { bubbles: true, cancelable: true }), { touches })); \
                     touch('touchstart', [{ clientX: at.clientX, clientY: at.clientY }]); \
                     await new Promise((resolve) => setTimeout(resolve, 700)); \
                     touch('touchend', []);"
                }
                Gesture::TouchSwipe { pixels } => &format!(
                    "const touch = (type, touches) => el.dispatchEvent(Object.assign(new Event(type, {{ bubbles: true, cancelable: true }}), {{ touches }})); \
                     touch('touchstart', [{{ clientX: at.clientX, clientY: at.clientY }}]); \
                     for (let n = 1; n <= 10; n++) {{ \
                       await new Promise((resolve) => setTimeout(resolve, 80)); \
                       touch('touchmove', [{{ clientX: at.clientX, clientY: at.clientY + {pixels} * n / 10 }}]); \
                     }} \
                     await new Promise((resolve) => setTimeout(resolve, 100)); \
                     touch('touchend', []);"
                ),
                Gesture::PressFindKey => {
                    "document.activeElement?.blur(); el.dispatchEvent(new PointerEvent('pointerdown', { ...at, pointerId: 1, button: 0 })); document.body.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'f', code: 'KeyF', metaKey: mac, ctrlKey: !mac }));"
                }
                Gesture::CommitKey { next } => &format!(
                    "document.activeElement?.blur(); document.body.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: '{key}', code: '{code}' }}));",
                    key = if *next { "]" } else { "[" },
                    code = if *next { "BracketRight" } else { "BracketLeft" }
                ),
                Gesture::ShiftEnter => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter', shiftKey: true }));"
                }
                Gesture::Reveal => "el.scrollIntoView({ block: 'start' });",
                Gesture::Hover => {
                    // `mouseenter` does not bubble: a pointer sends it to each element it
                    // enters, the tooltip's wrapper around the element too.
                    "el.dispatchEvent(new MouseEvent('mouseover', { ...at }));
                     const entered = [];
                     for (let n = el; n && n.nodeType === 1; n = n.parentElement) entered.unshift(n);
                     for (const n of entered) n.dispatchEvent(new MouseEvent('mouseenter', { ...at, bubbles: false }));"
                }
                Gesture::Sweep { from, to } => &format!(
                    "const move = (x) => el.dispatchEvent(new PointerEvent('pointermove', {{ ...at, pointerId: 1, pointerType: 'mouse', clientX: r.left + r.width * x / 100 }})); \
                     for (let n = 0; n <= 40; n++) {{ \
                       move({from} + ({to} - {from}) * n / 40); \
                       await new Promise((resolve) => setTimeout(resolve, 60)); \
                     }}"
                ),
                Gesture::Leave => {
                    "el.dispatchEvent(new PointerEvent('pointerleave', { ...at, bubbles: false, pointerId: 1, pointerType: 'mouse' }));"
                }
                Gesture::Key(key) => &format!(
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', {{ bubbles: true, cancelable: true, key: '{key}', code: '{key}' }}));"
                ),
                Gesture::SelectRightClick => {
                    "window.getSelection().selectAllChildren(el);
                     const line = window.getSelection().getRangeAt(0).getClientRects()[0] || r;
                     el.dispatchEvent(new MouseEvent('contextmenu', { ...at, button: 2, clientX: line.left + line.width / 2, clientY: line.top + line.height / 2 }));"
                }
                Gesture::SelectMenuKey => {
                    "document.activeElement?.blur();
                     window.getSelection().selectAllChildren(el);
                     document.body.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'F10', code: 'F10', shiftKey: true }));"
                }
                Gesture::RangeDrag { to } => &format!(
                    "const rows = [...document.querySelectorAll('.chat-row')];
                     const from = rows.indexOf(el.closest('.chat-row')), to = {to} - 1;
                     if (!rows[to]) {{ dioxus.send('no thread row {to} on the page'); return; }}
                     const held = {{ bubbles: true, cancelable: true, view: window, pointerId: 1, pointerType: 'mouse', isPrimary: true, button: 0, buttons: 1 }};
                     el.dispatchEvent(new PointerEvent('pointerdown', {{ ...held, clientX: at.clientX, clientY: at.clientY }}));
                     for (let i = from; ; i += Math.sign(to - from)) {{
                       const b = rows[i].getBoundingClientRect();
                       window.otHeldAt = {{ clientX: at.clientX, clientY: b.top + b.height / 2 }};
                       document.dispatchEvent(new PointerEvent('pointermove', {{ ...held, ...window.otHeldAt }}));
                       if (i === to) break;
                     }}"
                ),
                Gesture::RangeMove => {
                    "window.otHeldAt = { clientX: at.clientX, clientY: at.clientY };
                     document.dispatchEvent(new PointerEvent('pointermove', { ...at, pointerId: 1, pointerType: 'mouse', buttons: 1 }));"
                }
                Gesture::RangeDrop => {
                    "document.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true, view: window, pointerId: 1, pointerType: 'mouse', button: 0, ...window.otHeldAt }));"
                }
                Gesture::Enter { new_tab: true } => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter', metaKey: mac, ctrlKey: !mac }));"
                }
            };
            // The focused element is asked for by hand: `:focus` matches nothing in a window that is
            // not the front one.
            let (selector, focused) = match selector.strip_suffix(":focus") {
                Some(base) => (quote(base), true),
                None => (quote(selector), false),
            };
            format!(
                "const mac = /Mac|iPhone|iPad/.test(navigator.platform);
                 const el = [...document.querySelectorAll({selector})].filter((el) => !{focused} || el === document.activeElement)[{index}];
                 if (!el) dioxus.send('no element {nth} of ' + {selector} + ' on the page');
                 else {{
                   const r = el.getBoundingClientRect();
                   const at = {{ bubbles: true, cancelable: true, view: window, clientX: r.left + r.width / 2, clientY: r.top + r.height / 2 }};
                   {act}
                   dioxus.send('');
                 }}",
                index = nth.saturating_sub(1),
            )
        }
        // Done in Rust by `upload_design`, never sent to the page.
        PageStep::Upload(_) => "dioxus.send('an upload is not a page step');".to_owned(),
        // Done in Rust by the launcher's sizer, never sent to the page.
        PageStep::WindowSize { .. } | PageStep::NewWindow | PageStep::InWindow(_) => {
            "dioxus.send('a window step is not a page step');".to_owned()
        }
        // What the panel's drag handle sets.
        PageStep::PanelHeight(px) => format!(
            "if (!document.getElementById('term-panel')) dioxus.send('no terminal panel on the page');
             else {{ document.documentElement.style.setProperty('--term-height', '{px}px'); dioxus.send(''); }}"
        ),
    }
}
