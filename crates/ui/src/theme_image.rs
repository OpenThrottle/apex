//! A theme's background image: the editor's Background image section, and handing the image on
//! screen to the page.
//!
//! The page gets it once, as bytes, and keeps it behind an object URL (`blob:`, which the page's
//! policy allows and which only this page can make). Only that short URL is in the root's
//! `--ot-theme-background-image`, so nothing else that changes the appearance touches the image.

use std::sync::{Arc, Mutex, PoisonError};

use dioxus::prelude::*;
use ot_app_core::theme_editor::{ImageRowView, ThemeDraft};
use ot_app_core::{MAX_THEME_IMAGE_BYTES, ThemeImage, Tone};
use ot_file_drop::decode::shrink_backdrop;

use crate::common::Banner;
use crate::file_pick::{FilePick, PickError, PickedFile};
use crate::settings_rows::{PlainRow, SettingsSection};

/// An image is shown at most this many pixels long and wide, and in this many bytes.
const MAX_SIDE: u32 = 2560;
const MAX_BYTES: usize = 6 * 1024 * 1024;
/// How many images stay ready: light's, dark's and the one before an edit.
const KEPT: usize = 3;

/// Puts the image it is sent on the root, unless another one, or none, was asked for since. The old
/// one stays until the new one can be drawn.
const SHOW: &str = r#"
const turn = window.__otThemeImageTurn = (window.__otThemeImageTurn || 0) + 1;
const [mime, data] = await dioxus.recv();
const bytes = Uint8Array.from(atob(data), (char) => char.charCodeAt(0));
const url = URL.createObjectURL(new Blob([bytes], { type: mime }));
const image = new Image();
image.src = url;
const drawn = await image.decode().then(() => true, () => false);
if (turn !== window.__otThemeImageTurn) {
  URL.revokeObjectURL(url);
} else {
  const root = document.documentElement;
  const old = window.__otThemeImage;
  window.__otThemeImage = drawn ? url : null;
  if (drawn) root.style.setProperty('--ot-theme-background-image', `url("${url}")`);
  else root.style.removeProperty('--ot-theme-background-image');
  for (const unused of [old, drawn ? null : url]) if (unused) URL.revokeObjectURL(unused);
}
dioxus.send(drawn);
"#;

const CLEAR: &str = r"
window.__otThemeImageTurn = (window.__otThemeImageTurn || 0) + 1;
document.documentElement.style.removeProperty('--ot-theme-background-image');
if (window.__otThemeImage) URL.revokeObjectURL(window.__otThemeImage);
window.__otThemeImage = null;
";

/// An image as the page takes it.
struct Ready {
    mime: &'static str,
    base64: String,
}

/// The last images made ready, by [`ThemeImage::key`], for every window; the newest last.
static READY: Mutex<Vec<(String, Arc<Ready>)>> = Mutex::new(Vec::new());

/// Reads `image`, scaling a very large one down. It takes a while, so not on the UI thread.
fn prepare(image: &ThemeImage) -> Result<Arc<Ready>, String> {
    use base64::Engine as _;
    let known = |ready: &[(String, Arc<Ready>)]| {
        ready
            .iter()
            .find(|(key, _)| key == image.key())
            .map(|(_, ready)| ready.clone())
    };
    if let Some(ready) = known(&READY.lock().unwrap_or_else(PoisonError::into_inner)) {
        return Ok(ready);
    }
    let bytes = image.bytes()?;
    let encoder = &base64::engine::general_purpose::STANDARD;
    let ready = Arc::new(match shrink_backdrop(&bytes, MAX_SIDE, MAX_BYTES)? {
        Some(smaller) => Ready {
            mime: smaller.mime,
            base64: encoder.encode(&smaller.bytes),
        },
        None => Ready {
            mime: image.mime(),
            base64: encoder.encode(&bytes),
        },
    });
    let mut kept = READY.lock().unwrap_or_else(PoisonError::into_inner);
    if known(&kept).is_none() {
        kept.push((image.key().to_owned(), ready.clone()));
        if kept.len() > KEPT {
            kept.remove(0);
        }
    }
    Ok(ready)
}

async fn show(image: ThemeImage) {
    let name = image.name().to_owned();
    let ready = crate::runtime()
        .spawn_blocking(move || prepare(&image))
        .await
        .unwrap_or_else(|err| Err(err.to_string()));
    match ready {
        Ok(ready) => {
            let mut page = document::eval(SHOW);
            let _ = page.send((ready.mime, &ready.base64));
            if page.recv::<bool>().await.is_ok_and(|drawn| !drawn) {
                eprintln!("ot-app: the theme's image {name} cannot be drawn");
            }
        }
        Err(reason) => {
            document::eval(CLEAR);
            eprintln!("ot-app: the theme's image {name} is not shown: {reason}");
        }
    }
}

/// Keeps the page's `--ot-theme-background-image` at `image`.
pub(crate) fn use_theme_image(image: Memo<Option<ThemeImage>>) {
    let mut showing = use_signal(|| None::<dioxus::core::Task>);
    use_effect(move || {
        let image = image();
        if let Some(earlier) = showing.take() {
            earlier.cancel();
        }
        match image {
            Some(image) => showing.set(Some(spawn(show(image)))),
            None => {
                document::eval(CLEAR);
            }
        }
    });
}

/// The image in the file the user chose, ready to be shown.
async fn choose(file: PickedFile) -> Result<ThemeImage, String> {
    let PickedFile { name, bytes } = file;
    let bytes = bytes.map_err(|err| match err {
        PickError::TooLarge(_) => "A background image can be at most 16 MB.".to_owned(),
        PickError::Unreadable(why) => format!("The file could not be read: {why}"),
    })?;
    crate::runtime()
        .spawn_blocking(move || {
            let image = ThemeImage::chosen(&name, bytes)?;
            prepare(&image)?;
            Ok(image)
        })
        .await
        .map_err(|_| "That image could not be prepared.".to_owned())?
}

/// The theme editor's Background image.
#[component]
pub(crate) fn ImageSection(image: ImageRowView, draft: Signal<Option<ThemeDraft>>) -> Element {
    let mut draft = draft;
    let mut error = use_signal(|| None::<String>);
    let mut change = move |edit: &dyn Fn(&mut ThemeDraft)| {
        if let Some(draft) = draft.write().as_mut() {
            edit(draft);
        }
    };
    rsx! {
        SettingsSection {
            title: "Background image",
            description: "Shown behind the conversation of a thread. It is a file beside the theme\u{2019}s, so exporting the theme leaves it out.".to_owned(),
            PlainRow {
                id: "te-image",
                label: "Image",
                description: image.file.clone().unwrap_or_else(|| "JPEG, PNG or WebP, up to 16 MB.".to_owned()),
                // A form, because the files of an input outside one do not reach the app.
                form { class: "ws-inline", onsubmit: move |event| event.prevent_default(),
                    if image.file.is_some() {
                        button {
                            r#type: "button",
                            class: "btn theme-image-remove",
                            "data-slot": "button",
                            onclick: move |_| {
                                error.set(None);
                                change(&|draft| draft.set_image(None));
                            },
                            "Remove image"
                        }
                    }
                    label { class: "btn file", "data-slot": "button",
                        "Choose image…"
                        FilePick {
                            id: "theme-image-file",
                            name: "image",
                            class: "theme-image-file",
                            accept: ".jpg,.jpeg,.png,.webp",
                            limit: MAX_THEME_IMAGE_BYTES,
                            onpick: move |files: Vec<PickedFile>| {
                                if let Some(file) = files.into_iter().next() {
                                    spawn(async move {
                                        match choose(file).await {
                                            Ok(image) => {
                                                error.set(None);
                                                change(&|draft| draft.set_image(Some(image.clone())));
                                            }
                                            Err(reason) => error.set(Some(reason)),
                                        }
                                    });
                                }
                            },
                        }
                    }
                }
            }
            if let Some(error) = error() {
                div { class: "theme-image-problem", role: "alert",
                    Banner { text: error, tone: Tone::Danger }
                }
            }
            if image.file.is_some() {
                PlainRow {
                    id: "te-overlay",
                    label: "Background color over the image",
                    description: "More makes the image fainter and text easier to read.",
                    reset_label: image.can_reset.then(|| "Reset".to_owned()),
                    onreset: move |()| change(&|draft| draft.set_image_overlay(None)),
                    input {
                        id: "te-overlay-range",
                        r#type: "range",
                        class: "theme-image-overlay",
                        min: "0",
                        max: "100",
                        value: "{image.overlay}",
                        aria_labelledby: "te-overlay-title",
                        aria_describedby: "te-overlay-desc",
                        aria_valuetext: "{image.overlay}%",
                        oninput: move |event| {
                            if let Ok(percent) = event.value().parse::<u8>() {
                                change(&|draft| draft.set_image_overlay(Some(percent)));
                            }
                        },
                    }
                    span { class: "theme-image-percent", aria_hidden: "true", "{image.overlay}%" }
                }
                if let Some(warning) = &image.warning {
                    div { class: "theme-color-warning theme-image-note", role: "status", "{warning}" }
                }
                if let Some(note) = &image.css_note {
                    div { class: "ws-note theme-image-note", "{note}" }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A PNG of one pixel.
    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    #[test]
    fn a_small_image_is_handed_on_as_it_is_and_read_once() {
        use base64::Engine as _;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(PIXEL)
            .expect("base64");
        let image = ThemeImage::chosen("pixel.png", bytes).expect("a PNG");
        let ready = prepare(&image).expect("ready");
        assert_eq!((ready.mime, ready.base64.as_str()), ("image/png", PIXEL));
        assert!(Arc::ptr_eq(&ready, &prepare(&image).expect("again")));
    }

    #[test]
    fn a_broken_image_is_refused() {
        let broken = b"\x89PNG\r\n\x1a\nand then nothing".to_vec();
        let image = ThemeImage::chosen("broken.png", broken).expect("starts as a PNG");
        assert!(prepare(&image).is_err());
    }
}
