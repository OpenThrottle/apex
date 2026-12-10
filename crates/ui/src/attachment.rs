//! Chat image thumbnails: the composer's chips and a sent turn's images, drawn from app-core's
//! image cache (`Controller::attachment_image`), and reading picked or dropped files into
//! `ImageInput`s.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use dioxus::prelude::*;
use ot_app_core::ImageInput;
use ot_app_core::driver::Controller;

/// How many encoded thumbnails stay in memory: app-core's own cache keeps 64 images.
const URLS_KEPT: usize = 64;

thread_local! {
    /// `data:` URLs already encoded, by image key: an image is encoded once, not on every render.
    static URLS: RefCell<(HashMap<String, String>, VecDeque<String>)> = RefCell::default();
}

/// The `data:` URL of the cached image `key` (a chip's `image_key`, a turn image's `id`), or
/// `None` while it has not arrived.
pub(crate) fn image_url(key: &str) -> Option<String> {
    if let Some(url) = URLS.with(|urls| urls.borrow().0.get(key).cloned()) {
        return Some(url);
    }
    let controller: Controller = try_consume_context()?;
    let image = controller.attachment_image(key)?;
    let url = format!(
        "data:{};base64,{}",
        image.mime,
        STANDARD.encode(&image.bytes)
    );
    URLS.with(|urls| {
        let (map, order) = &mut *urls.borrow_mut();
        if map.insert(key.to_owned(), url.clone()).is_none() {
            order.push_back(key.to_owned());
        }
        while order.len() > URLS_KEPT {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
            }
        }
    });
    Some(url)
}

/// Reads picked or dropped files as images for `Intent::AttachChatImages`; app-core checks
/// their type, size and count. A file that cannot be read is left out.
pub(crate) async fn read_images(files: Vec<dioxus::html::FileData>) -> Vec<ImageInput> {
    let mut images = Vec::with_capacity(files.len());
    for file in files {
        let Ok(bytes) = file.read_bytes().await else {
            continue;
        };
        images.push(ImageInput {
            file_name: file.name(),
            mime: file.content_type().unwrap_or_default(),
            bytes: bytes.to_vec(),
        });
    }
    images
}

/// Decodes the page script's pasted images, `[[name, type, base64], …]`.
pub(crate) fn pasted_images(value: Option<&serde_json::Value>) -> Vec<ImageInput> {
    value
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|image| {
            let field = |n: usize| image.get(n).and_then(serde_json::Value::as_str);
            Some(ImageInput {
                file_name: field(0).unwrap_or_default().to_owned(),
                mime: field(1).unwrap_or_default().to_owned(),
                bytes: STANDARD.decode(field(2)?).ok()?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::pasted_images;

    #[test]
    fn pasted_images_decode_and_skip_bad_entries() {
        let value = serde_json::json!([
            ["", "image/png", "iVBORw=="],
            ["x.gif", "image/gif", "not base64!"],
            "nonsense"
        ]);
        let images = pasted_images(Some(&value));
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].mime, "image/png");
        assert_eq!(images[0].bytes, [0x89, b'P', b'N', b'G']);
        assert!(pasted_images(None).is_empty());
    }
}
