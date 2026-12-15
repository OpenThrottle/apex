//! Runs an `OT_APP_SCRIPT` ([`ot_app_core::script`]) against the live app, for profiling
//! (`cargo xtask profile-app`, OT plan 01a25c16). app-core decides each step; this sends its
//! intents, does its page steps with a short script in the page, and logs the first view and each
//! finished step to stderr as `ot-app script: <n>/<total> <step> at <ms> ms`. A step that fails ends the app with
//! exit status 3 after logging `ot-app script: FAILED …`, so a capture never runs on a screen the
//! scenario did not reach.

use std::sync::Arc;
use std::time::{Duration, Instant};

use dioxus::prelude::*;
use ot_app_core::AppView;
use ot_app_core::driver::Controller;
use ot_app_core::script::{Edge, Gesture, Next, PageStep, Script};
use tokio::sync::{Notify, oneshot};

use crate::runtime;

/// The exit status of a failed script.
const FAILED: i32 = 3;

/// What resizes the window for a `window:<w>x<h>` step, in points: the launcher's.
static WINDOW_SIZER: std::sync::OnceLock<fn(f64, f64)> = std::sync::OnceLock::new();

/// Register how the launcher resizes its window, for the script's `window` step; the first call
/// wins.
pub fn set_window_sizer(resize: fn(f64, f64)) {
    let _ = WINDOW_SIZER.set(resize);
}

/// Start running `script` on the UI's executor. `changed` is notified each time `view` changes.
pub(crate) fn start(
    mut script: Script,
    view: Signal<Option<AppView>>,
    controller: Controller,
    changed: Arc<Notify>,
) {
    spawn(async move {
        let started = Instant::now();
        // The deadline a timer is already set for.
        let mut armed = None;
        let mut seen = false;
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
                    script.page_done(upload_design(&path, &controller));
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
                        let deadline = Arc::clone(&changed);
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
    });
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
            "const el = document.querySelector({selector});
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
                Gesture::NewTabClick => {
                    "el.dispatchEvent(new MouseEvent('click', { ...at, button: 0, metaKey: mac, ctrlKey: !mac }));"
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
                Gesture::Enter { new_tab: false } => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter' }));"
                }
                Gesture::Enter { new_tab: true } => {
                    "el.focus(); el.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, key: 'Enter', code: 'Enter', metaKey: mac, ctrlKey: !mac }));"
                }
            };
            let selector = quote(selector);
            format!(
                "const mac = /Mac|iPhone|iPad/.test(navigator.platform);
                 const el = document.querySelectorAll({selector})[{index}];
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
        PageStep::WindowSize { .. } => "dioxus.send('a window size is not a page step');".to_owned(),
        // What the panel's drag handle sets.
        PageStep::PanelHeight(px) => format!(
            "if (!document.getElementById('term-panel')) dioxus.send('no terminal panel on the page');
             else {{ document.documentElement.style.setProperty('--term-height', '{px}px'); dioxus.send(''); }}"
        ),
    }
}
