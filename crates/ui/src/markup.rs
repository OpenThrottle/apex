//! The Mark up dialog (plan 01a29437): app-core keeps the marks and draws them as an SVG the
//! size of the picture (`MarkupView::svg`); this lays it over the picture, reports the pointer,
//! and on Done draws both onto a canvas of the picture's full size.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::{Intent, MarkPointer, MarkTool, MarkupInput, MarkupView};

use crate::attachment::image_url;
use crate::common::{Modal, send};

pub(crate) fn markup(input: MarkupInput) {
    send(Intent::Markup { input });
}

/// Reports the picture's size once it has decoded.
const SIZE: &str = "
    const look = () => document.getElementById('markup-image');
    for (let n = 0; n < 200 && !look(); n++) await new Promise((done) => setTimeout(done, 25));
    const img = look();
    if (img) { await img.decode(); dioxus.send([img.naturalWidth, img.naturalHeight]); }
";

/// Sends `[kind, x, y, width, height]` for a press on the layer over the picture and its drag.
const POINTER: &str = "
    const layer = document.getElementById('markup-layer');
    let down = false;
    let frame = null;
    let moved = null;
    const at = (kind, e) => {
        const box = layer.getBoundingClientRect();
        return [kind, Math.round(e.clientX - box.left), Math.round(e.clientY - box.top),
            Math.round(box.width), Math.round(box.height)];
    };
    const flush = () => { if (moved) dioxus.send(moved); moved = null; frame = null; };
    layer.addEventListener('pointerdown', (e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        down = true;
        try { layer.setPointerCapture(e.pointerId); } catch (_) {}
        dioxus.send(at(0, e));
    });
    layer.addEventListener('pointermove', (e) => {
        if (!down) return;
        moved = at(1, e);
        frame = frame || requestAnimationFrame(flush);
    });
    const up = (e) => {
        if (!down) return;
        down = false;
        flush();
        dioxus.send(at(2, e));
    };
    layer.addEventListener('pointerup', up);
    layer.addEventListener('pointercancel', up);
    await new Promise(() => {});
";

/// Draws the picture and the marks onto a canvas of the picture's size; sends the PNG as base64,
/// or `!` and why not.
const FLATTEN: &str = "
    try {
        const svg = await dioxus.recv();
        const img = document.getElementById('markup-image');
        await img.decode();
        const marks = new Image();
        marks.src = 'data:image/svg+xml;charset=utf-8,' + encodeURIComponent(svg);
        await marks.decode();
        const canvas = document.createElement('canvas');
        canvas.width = img.naturalWidth;
        canvas.height = img.naturalHeight;
        const draw = canvas.getContext('2d');
        draw.drawImage(img, 0, 0, canvas.width, canvas.height);
        draw.drawImage(marks, 0, 0, canvas.width, canvas.height);
        const url = canvas.toDataURL('image/png');
        const comma = url.indexOf(',');
        dioxus.send(comma > 0 && url.length > comma + 1 ? url.slice(comma + 1) : '!the image is too large');
    } catch (err) {
        dioxus.send('!' + err);
    }
";

async fn flatten(svg: String) {
    let mut eval = document::eval(FLATTEN);
    let sent = eval.send(svg).map_err(|err| format!("{err:?}"));
    let answer = match sent {
        Ok(()) => eval
            .recv::<String>()
            .await
            .map_err(|err| format!("{err:?}")),
        Err(err) => Err(err),
    };
    let result = answer.and_then(|data| match data.strip_prefix('!') {
        Some(why) => Err(why.to_owned()),
        None => STANDARD.decode(data).map_err(|err| err.to_string()),
    });
    markup(match result {
        Ok(png) => MarkupInput::Flattened { png },
        Err(message) => MarkupInput::FlattenFailed { message },
    });
}

#[component]
pub fn MarkupDialog(view: MarkupView) -> Element {
    use_drop(move || {
        document::eval("document.getElementById('composer-input')?.focus();");
    });
    let svg = view.svg.clone();
    // Once per Done: the flag stays up until the answer arrives.
    let mut flattening = use_signal(|| false);
    if view.flatten && !*flattening.peek() {
        flattening.set(true);
        spawn(flatten(svg.clone()));
    } else if !view.flatten && *flattening.peek() {
        flattening.set(false);
    }
    rsx! {
        Modal {
            title: "Mark up {view.file_name}",
            wide: true,
            onclose: move |()| markup(MarkupInput::Dismiss),
            footer: rsx! {
                span { class: "spacer" }
                button {
                    class: "btn",
                    "data-slot": "button",
                    "data-markup": "cancel",
                    onclick: move |_| markup(MarkupInput::Cancel),
                    "Cancel"
                }
                button {
                    class: "btn primary",
                    "data-slot": "button",
                    "data-markup": "done",
                    disabled: !view.can_finish,
                    onclick: move |_| markup(MarkupInput::Done),
                    "Done"
                }
            },
            div {
                class: "markup",
                onkeydown: {
                    let typing = view.text.is_some();
                    move |event: KeyboardEvent| {
                        let mods = event.modifiers();
                        let command = mods.meta() || mods.ctrl();
                        let key = event.key().to_string().to_lowercase();
                        if command && !typing && (key == "z" || key == "y") {
                            event.prevent_default();
                            event.stop_propagation();
                            markup(if key == "y" || mods.shift() { MarkupInput::Redo } else { MarkupInput::Undo });
                        }
                    }
                },
                Toolbar { view: view.clone() }
                if let Some(error) = &view.error {
                    p { class: "composer-error", role: "alert", "{error}" }
                }
                if view.loading {
                    span { class: "spinner", "Loading the image…" }
                } else {
                    Canvas { view: view.clone() }
                }
            }
        }
    }
}

#[component]
fn Toolbar(view: MarkupView) -> Element {
    let actual = view.actual_size;
    rsx! {
        div { class: "markup-toolbar", role: "toolbar", aria_label: "Mark up",
            div { class: "segmented", role: "radiogroup", aria_label: "Tool",
                for tool in MarkTool::ALL {
                    button {
                        key: "{tool.label()}",
                        class: if view.tool == tool { "seg selected" } else { "seg" },
                        role: "radio",
                        aria_checked: view.tool == tool,
                        "data-markup": "{tool.label().to_lowercase()}",
                        onclick: move |_| markup(MarkupInput::Tool(tool)),
                        "{tool.label()}"
                    }
                }
            }
            div { class: "markup-colors", role: "radiogroup", aria_label: "Color",
                for choice in view.colors.iter().cloned() {
                    button {
                        key: "{choice.label}",
                        class: "markup-color",
                        role: "radio",
                        aria_checked: choice.selected,
                        aria_label: "{choice.label}",
                        "data-tip": "{choice.label}",
                        "data-markup": "{choice.label.to_lowercase()}",
                        style: "background: {choice.hex}",
                        onclick: move |_| markup(MarkupInput::Color(choice.color)),
                    }
                }
            }
            span { class: "spacer" }
            button {
                class: "btn",
                "data-slot": "button",
                "data-markup": "undo",
                disabled: !view.can_undo,
                onclick: move |_| markup(MarkupInput::Undo),
                "Undo"
            }
            button {
                class: "btn",
                "data-slot": "button",
                "data-markup": "redo",
                disabled: !view.can_redo,
                onclick: move |_| markup(MarkupInput::Redo),
                "Redo"
            }
            button {
                class: "btn",
                "data-slot": "button",
                "data-markup": "clear",
                disabled: !view.can_clear,
                onclick: move |_| markup(MarkupInput::Clear),
                "Clear"
            }
            button {
                class: "btn",
                "data-slot": "button",
                "data-markup": "actual",
                aria_pressed: actual,
                onclick: move |_| markup(MarkupInput::ActualSize(!actual)),
                "Actual size"
            }
        }
    }
}

#[component]
fn Canvas(view: MarkupView) -> Element {
    use_effect(|| {
        spawn(async {
            if let Ok([width, height]) = document::eval(SIZE).recv::<[u32; 2]>().await {
                markup(MarkupInput::ImageSize { width, height });
            }
        });
    });
    let Some(src) = image_url(&view.image_key) else {
        return rsx! { p { class: "caption", "The image is no longer in memory. Close and open it again." } };
    };
    // The stage is exactly the picture as drawn, so the marks and the pointer line up with it.
    let (w, h) = (view.width, view.height);
    let stage = match (view.actual_size, w > 0 && h > 0) {
        (_, false) => String::new(),
        (true, true) => format!("width: {w}px; aspect-ratio: {w} / {h}"),
        (false, true) => {
            format!("width: min(100%, {w}px, calc(60vh * {w} / {h})); aspect-ratio: {w} / {h}")
        }
    };
    rsx! {
        div { class: "markup-scroll",
            div { class: "markup-stage", style: "{stage}",
                img { id: "markup-image", class: "markup-image", src, alt: "{view.file_name}", draggable: false }
                div { class: "markup-marks", dangerous_inner_html: "{view.svg}" }
                div {
                    id: "markup-layer",
                    class: "markup-layer",
                    onmounted: move |_| async move {
                        let mut events = document::eval(POINTER);
                        while let Ok((kind, x, y, view_width, view_height)) =
                            events.recv::<(u8, i32, i32, u32, u32)>().await
                        {
                            let at = MarkPointer { x, y, view_width, view_height };
                            markup(match kind {
                                0 => MarkupInput::Press(at),
                                1 => MarkupInput::Move(at),
                                _ => MarkupInput::Release(at),
                            });
                        }
                    },
                }
                if let Some(text) = &view.text {
                    input {
                        class: "markup-text",
                        style: "left: {text.left / 10}.{text.left % 10}%; top: {text.top / 10}.{text.top % 10}%",
                        aria_label: "Text to write on the image",
                        placeholder: "Type, then press Return",
                        value: "{text.text}",
                        onmounted: move |event| async move {
                            // After the press that opened it has finished.
                            document::eval("await new Promise(requestAnimationFrame);").await.ok();
                            event.set_focus(true).await.ok();
                        },
                        oninput: move |event| markup(MarkupInput::Text(event.value())),
                        onkeydown: move |event| {
                            if event.key() == Key::Enter {
                                event.prevent_default();
                                markup(MarkupInput::CommitText);
                            } else if event.key() == Key::Escape {
                                event.stop_propagation();
                                markup(MarkupInput::DiscardText);
                            }
                        },
                    }
                }
            }
        }
    }
}
