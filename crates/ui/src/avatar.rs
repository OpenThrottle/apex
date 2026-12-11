//! Preparing a project's avatar: decode what the user picked, scale it so the longest side is at
//! most [`MAX_SIDE`] pixels, and encode it again. The model only checks the result (PNG, JPEG or
//! WebP, at most 512 KB); the pixels are this layer's job. A design's picture in a project's
//! context ([`prepare_design`]) goes the same way, within larger limits.

use std::io::Cursor;

use image::{DynamicImage, ImageEncoder, ImageReader, Limits};

/// The longest side an avatar is sent at.
pub(crate) const MAX_SIDE: u32 = 256;
/// The biggest file read for decoding; a photo straight off a camera fits.
pub(crate) const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
/// The most the daemon accepts.
const MAX_OUTPUT_BYTES: usize = ot_app_core::domain::MAX_AVATAR_BYTES;
const JPEG_QUALITY: u8 = 88;
/// The longest sides a design's picture is tried at: a detailed one shrinks until it fits.
const DESIGN_SIDES: [u32; 4] = [2048, 1448, 1024, 512];

/// A scaled image, ready for `Intent::SetProjectAvatar`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Prepared {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Prepared {
    /// The image as a `data:` URL, to show it before it is saved.
    pub(crate) fn data_url(&self) -> String {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        format!("data:{};base64,{encoded}", self.mime)
    }
}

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

/// Scales `input` to the first of `sides` whose encoding is at most `max_bytes`.
fn prepare_within(input: &[u8], sides: &[u32], max_bytes: usize) -> Result<Prepared, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err("That file is too large to read. Pick a smaller image.".to_owned());
    }
    let unreadable =
        || "That file is not an image this app can read (PNG, JPEG or WebP).".to_owned();
    let mut reader = ImageReader::new(Cursor::new(input))
        .with_guessed_format()
        .map_err(|_| unreadable())?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| unreadable())?;
    sides
        .iter()
        .find_map(|side| encode(&scale(&image, *side), max_bytes))
        .ok_or_else(|| "That image could not be made small enough.".to_owned())
}

/// Fits the image in a square of `side`, keeping its proportions; never enlarges.
fn scale(image: &DynamicImage, side: u32) -> DynamicImage {
    if image.width().max(image.height()) <= side {
        image.clone()
    } else {
        image.resize(side, side, image::imageops::FilterType::Lanczos3)
    }
}

fn png(image: &DynamicImage) -> Option<Vec<u8>> {
    let rgba = image.to_rgba8();
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut out,
        image::codecs::png::CompressionType::Best,
        image::codecs::png::FilterType::Adaptive,
    )
    .write_image(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
        image::ExtendedColorType::Rgba8,
    )
    .ok()?;
    Some(out)
}

fn jpeg(image: &DynamicImage) -> Option<Vec<u8>> {
    let rgb = image.to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            image::ExtendedColorType::Rgb8,
        )
        .ok()?;
    Some(out)
}

/// PNG, or JPEG for an opaque picture when that is smaller; `None` when neither fits the limit.
fn encode(image: &DynamicImage, max_bytes: usize) -> Option<Prepared> {
    let png = png(image).map(|bytes| Prepared {
        mime: "image/png",
        bytes,
    });
    let jpeg = if image.color().has_alpha() {
        None
    } else {
        jpeg(image).map(|bytes| Prepared {
            mime: "image/jpeg",
            bytes,
        })
    };
    [png, jpeg]
        .into_iter()
        .flatten()
        .filter(|p| p.bytes.len() <= max_bytes)
        .min_by_key(|p| p.bytes.len())
}

#[cfg(test)]
mod tests {
    use image::ImageFormat;

    use super::*;

    fn encoded(image: image::RgbaImage) -> Vec<u8> {
        let mut out = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .expect("encode");
        out
    }

    fn noisy(width: u32, height: u32) -> Vec<u8> {
        encoded(image::RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([(x % 251) as u8, (y % 241) as u8, ((x * y) % 239) as u8, 255])
        }))
    }

    fn dimensions(bytes: &[u8]) -> (u32, u32) {
        let image = image::load_from_memory(bytes).expect("decode");
        (image.width(), image.height())
    }

    #[test]
    fn a_big_picture_is_scaled_to_the_longest_side() {
        let prepared = prepare(&noisy(1024, 512)).expect("prepare");
        assert_eq!(dimensions(&prepared.bytes), (256, 128));
        assert!(prepared.bytes.len() <= MAX_OUTPUT_BYTES);
    }

    #[test]
    fn a_picture_shrinks_until_it_fits_the_limit() {
        let input = noisy(400, 200);
        let large = prepare_within(&input, &[256], usize::MAX).expect("prepare");
        let limit = large.bytes.len() - 1;
        let prepared = prepare_within(&input, &[256, 64], limit).expect("prepare");
        assert_eq!(dimensions(&prepared.bytes), (64, 32));
        assert!(prepared.bytes.len() <= limit);
        assert!(prepare_within(&input, &[256], 10).is_err());
    }

    #[test]
    fn a_small_picture_is_not_enlarged() {
        let prepared = prepare(&noisy(64, 48)).expect("prepare");
        assert_eq!(dimensions(&prepared.bytes), (64, 48));
    }

    #[test]
    fn transparency_keeps_png() {
        let prepared = prepare(&encoded(image::RgbaImage::from_pixel(
            32,
            32,
            image::Rgba([10, 20, 30, 100]),
        )))
        .expect("prepare");
        assert_eq!(prepared.mime, "image/png");
    }

    #[test]
    fn something_that_is_not_an_image_is_refused() {
        assert!(prepare(b"not an image at all").is_err());
        assert!(prepare(&[]).is_err());
    }
}
