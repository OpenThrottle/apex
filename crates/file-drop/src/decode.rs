//! Decoding a dropped picture and encoding it again: scaled for a project's avatar or a design,
//! or as a PNG for a chat attachment. Behind the `decode` feature.

use std::io::Cursor;

use image::{DynamicImage, ImageDecoder as _, ImageEncoder, ImageReader, Limits};

use crate::{ImageFormat, sniff};

/// The biggest file read for decoding; a photo straight off a camera fits.
pub const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;
const JPEG_QUALITY: u8 = 88;
const TOO_LARGE: &str = "That file is too large to read. Pick a smaller image.";
const UNREADABLE: &str = "That file is not an image this app can read.";

/// A scaled image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

impl Prepared {
    /// The image as a `data:` URL, to show it before it is saved.
    #[must_use]
    pub fn data_url(&self) -> String {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&self.bytes);
        format!("data:{};base64,{encoded}", self.mime)
    }
}

/// `input` scaled to fit a square of `max_side` in at most `max_bytes`, turned upright as its
/// EXIF says; `None` when it already fits both, and is to be used as it is. An animated GIF or
/// WebP that does not fit gives its first frame.
///
/// # Errors
/// The bytes are not a picture, or it cannot be made small enough.
pub fn shrink_to(
    input: &[u8],
    max_side: u32,
    max_bytes: usize,
) -> Result<Option<Prepared>, String> {
    shrink_with(input, max_side, max_bytes, encode)
}

/// As [`shrink_to`], for a picture to look at behind other things: an opaque one is a JPEG, whose
/// encoding takes a fraction of the time of the best PNG.
///
/// # Errors
/// As [`shrink_to`].
pub fn shrink_backdrop(
    input: &[u8],
    max_side: u32,
    max_bytes: usize,
) -> Result<Option<Prepared>, String> {
    shrink_with(input, max_side, max_bytes, |image, max_bytes| {
        if image.color().has_alpha() {
            return encode(image, max_bytes);
        }
        jpeg(image)
            .filter(|bytes| bytes.len() <= max_bytes)
            .map(|bytes| Prepared {
                mime: "image/jpeg",
                bytes,
            })
    })
}

fn shrink_with(
    input: &[u8],
    max_side: u32,
    max_bytes: usize,
    encode: impl Fn(&DynamicImage, usize) -> Option<Prepared>,
) -> Result<Option<Prepared>, String> {
    let reader = || {
        ImageReader::new(Cursor::new(input))
            .with_guessed_format()
            .map_err(|_| UNREADABLE.to_owned())
    };
    let (width, height) = reader()?
        .into_dimensions()
        .map_err(|_| UNREADABLE.to_owned())?;
    if input.len() <= max_bytes && width.max(height) <= max_side {
        return Ok(None);
    }
    let mut limited = reader()?;
    limited.limits(limits());
    let mut decoder = limited.into_decoder().map_err(|_| UNREADABLE.to_owned())?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| UNREADABLE.to_owned())?;
    image.apply_orientation(orientation);
    [4, 3, 2, 1]
        .iter()
        .find_map(|quarters| encode(&scale(&image, (max_side / 4 * quarters).max(1)), max_bytes))
        .map(Some)
        .ok_or_else(|| "That image could not be made small enough.".to_owned())
}

/// What a decoder may allocate: a photo straight off a camera, not a decompression bomb.
fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    limits
}

/// Decodes any picture [`sniff`] knows. An animated GIF gives its first frame. The error is a
/// sentence for the user.
///
/// # Errors
/// The bytes are too large, not a picture, or a format this platform cannot read.
pub fn decode(input: &[u8]) -> Result<DynamicImage, String> {
    if input.len() > MAX_INPUT_BYTES {
        return Err(TOO_LARGE.to_owned());
    }
    if sniff(input) == Some(ImageFormat::Heic) {
        return decode_heic(input);
    }
    let mut reader = ImageReader::new(Cursor::new(input))
        .with_guessed_format()
        .map_err(|_| UNREADABLE.to_owned())?;
    reader.limits(limits());
    reader.decode().map_err(|_| UNREADABLE.to_owned())
}

/// HEIC through ImageIO, drawn into an RGBA bitmap.
#[cfg(target_vendor = "apple")]
#[allow(unsafe_code)] // ImageIO and CoreGraphics calls, each with its invariant noted.
fn decode_heic(input: &[u8]) -> Result<DynamicImage, String> {
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    };
    use objc2_image_io::CGImageSource;

    const MAX_SIDE: usize = 16_384;
    let unreadable = || UNREADABLE.to_owned();
    let len = isize::try_from(input.len()).map_err(|_| unreadable())?;
    // SAFETY: `input` is valid for `len` bytes; CFDataCreate copies it.
    let data = unsafe { CFData::new(None, input.as_ptr(), len) }.ok_or_else(unreadable)?;
    // SAFETY: no options dictionary is passed.
    let source = unsafe { CGImageSource::with_data(&data, None) }.ok_or_else(unreadable)?;
    // SAFETY: as above; index 0 is the primary image.
    let image = unsafe { source.image_at_index(0, None) }.ok_or_else(unreadable)?;
    let width = CGImage::width(Some(&image));
    let height = CGImage::height(Some(&image));
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(unreadable());
    }
    let space = CGColorSpace::new_device_rgb().ok_or_else(unreadable)?;
    let mut pixels = vec![0_u8; width * height * 4];
    // SAFETY: `pixels` holds `height` rows of `width * 4` bytes and outlives `context`, which is
    // dropped before `pixels` is read.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }
    .ok_or_else(unreadable)?;
    #[allow(clippy::cast_precision_loss)]
    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    );
    CGContext::draw_image(Some(&context), rect, Some(&image));
    drop(context);
    // The bitmap is premultiplied; the `image` crate wants straight alpha.
    for px in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(px[3]);
        if alpha != 0 && alpha != 255 {
            for c in &mut px[..3] {
                *c = u8::try_from((u32::from(*c) * 255 + alpha / 2) / alpha).unwrap_or(255);
            }
        }
    }
    let width = u32::try_from(width).map_err(|_| unreadable())?;
    let height = u32::try_from(height).map_err(|_| unreadable())?;
    image::RgbaImage::from_raw(width, height, pixels)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(unreadable)
}

/// No HEIC decoder off Apple platforms (no libheif, plan 01a27336).
#[cfg(not(target_vendor = "apple"))]
fn decode_heic(_input: &[u8]) -> Result<DynamicImage, String> {
    Err(crate::HEIC_APPLE_ONLY.to_owned())
}

/// Scales `input` to the first of `sides` whose encoding is at most `max_bytes`: PNG, or JPEG for
/// an opaque picture when that is smaller.
///
/// # Errors
/// As [`decode`], or no side gives an encoding small enough.
pub fn prepare_within(input: &[u8], sides: &[u32], max_bytes: usize) -> Result<Prepared, String> {
    let image = decode(input)?;
    sides
        .iter()
        .find_map(|side| encode(&scale(&image, *side), max_bytes))
        .ok_or_else(|| "That image could not be made small enough.".to_owned())
}

/// Re-encodes `input` as a PNG at its own size, for an image the chat API does not take (TIFF,
/// BMP, HEIC).
///
/// # Errors
/// As [`decode`], or the PNG cannot be written.
pub fn convert_to_png(input: &[u8]) -> Result<Vec<u8>, String> {
    png(&decode(input)?).ok_or_else(|| "That image could not be converted.".to_owned())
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
