//! Preparing a project's avatar: decode what the user picked, scale it so the longest side is at
//! most [`MAX_SIDE`] pixels, and encode it again. The model only checks the result (PNG, JPEG or
//! WebP, at most 512 KB); the pixels are `ot-file-drop`'s job. A design's picture in a project's
//! context ([`prepare_design`]) goes the same way, within larger limits.

pub(crate) use ot_file_drop::decode::Prepared;
use ot_file_drop::decode::{MAX_INPUT_BYTES, prepare_within};

/// The longest side an avatar is sent at.
pub(crate) const MAX_SIDE: u32 = 256;
/// The most the daemon accepts.
const MAX_OUTPUT_BYTES: usize = ot_app_core::domain::MAX_AVATAR_BYTES;
/// The longest sides a design's picture is tried at: a detailed one shrinks until it fits.
const DESIGN_SIDES: [u32; 4] = [2048, 1448, 1024, 512];

/// Reads the picked file and prepares it with `prepare`, off the UI thread.
pub(crate) async fn pick(
    file: dioxus::html::FileData,
    prepare: fn(&[u8]) -> Result<Prepared, String>,
) -> Result<Prepared, String> {
    if file.size() > MAX_INPUT_BYTES as u64 {
        return Err("That file is too large to read. Pick a smaller image.".to_owned());
    }
    let bytes = file
        .read_bytes()
        .await
        .map_err(|_| "That file could not be read.".to_owned())?;
    crate::runtime()
        .spawn_blocking(move || prepare(&bytes))
        .await
        .map_err(|_| "That image could not be prepared.".to_owned())?
}

/// Scales and re-encodes `input`; the error is a sentence for the user.
pub(crate) fn prepare(input: &[u8]) -> Result<Prepared, String> {
    prepare_within(input, &[MAX_SIDE], MAX_OUTPUT_BYTES)
}

/// As [`prepare`], for a design's picture.
pub(crate) fn prepare_design(input: &[u8]) -> Result<Prepared, String> {
    prepare_within(
        input,
        &DESIGN_SIDES,
        ot_app_core::domain::CONTEXT_IMAGE_MAX_BYTES,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn something_that_is_not_an_image_is_refused() {
        assert!(prepare(b"not an image at all").is_err());
        assert!(prepare_design(&[]).is_err());
    }
}
