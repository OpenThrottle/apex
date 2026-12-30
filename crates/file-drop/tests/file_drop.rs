use std::io::Cursor;

use image::{DynamicImage, ImageFormat as Codec};
use ot_file_drop::decode::{convert_to_png, decode, prepare_within};
use ot_file_drop::{
    ImageFormat, Kind, NOT_TEXT, NOTHING_USABLE, Pick, TEXT_TOO_LONG, classify, pick, skipped_note,
    sniff,
};

fn encoded(codec: Codec, width: u32, height: u32) -> Vec<u8> {
    let image = DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([(x % 251) as u8, (y % 241) as u8, ((x * y) % 239) as u8, 255])
    }));
    let image = if codec == Codec::Jpeg || codec == Codec::Bmp {
        DynamicImage::ImageRgb8(image.to_rgb8())
    } else {
        image
    };
    let mut out = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut out), codec)
        .expect("encode");
    out
}

fn dimensions(bytes: &[u8]) -> (u32, u32) {
    let image = image::load_from_memory(bytes).expect("decode");
    (image.width(), image.height())
}

#[test]
fn sniff_names_every_format_from_its_bytes() {
    let cases = [
        (Codec::Png, ImageFormat::Png),
        (Codec::Jpeg, ImageFormat::Jpeg),
        (Codec::Gif, ImageFormat::Gif),
        (Codec::Tiff, ImageFormat::Tiff),
        (Codec::Bmp, ImageFormat::Bmp),
    ];
    for (codec, format) in cases {
        assert_eq!(sniff(&encoded(codec, 8, 8)), Some(format), "{codec:?}");
    }
    assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(ImageFormat::Webp));
    assert_eq!(
        sniff(b"\0\0\0\x18ftypheic\0\0\0\0"),
        Some(ImageFormat::Heic)
    );
    assert_eq!(
        sniff(b"\0\0\0\x18ftypmif1\0\0\0\0"),
        Some(ImageFormat::Heic)
    );
    assert_eq!(sniff(b"\0\0\0\x18ftypmp42\0\0\0\0"), None);
    assert_eq!(sniff(b"%PDF-1.7"), None);
    assert_eq!(sniff(b"BM"), None);
    assert_eq!(sniff(&[]), None);
}

#[test]
fn the_api_takes_four_formats_as_they_are() {
    use ot_domain::AttachmentMime;
    assert_eq!(
        ImageFormat::Png.attachment_mime(),
        Some(AttachmentMime::Png)
    );
    assert_eq!(
        ImageFormat::Gif.attachment_mime(),
        Some(AttachmentMime::Gif)
    );
    assert_eq!(
        ImageFormat::Webp.attachment_mime(),
        Some(AttachmentMime::Webp)
    );
    assert_eq!(
        ImageFormat::Jpeg.attachment_mime(),
        Some(AttachmentMime::Jpeg)
    );
    for format in [ImageFormat::Tiff, ImageFormat::Bmp, ImageFormat::Heic] {
        assert_eq!(format.attachment_mime(), None);
    }
}

#[test]
fn a_picture_is_an_image_whatever_its_name_says() {
    assert_eq!(
        classify("shot.txt", &encoded(Codec::Png, 4, 4)),
        Kind::Image(ImageFormat::Png)
    );
    assert_eq!(
        classify("", &encoded(Codec::Tiff, 4, 4)),
        Kind::Image(ImageFormat::Tiff)
    );
}

#[test]
fn heic_is_read_on_apple_platforms_only() {
    let kind = classify("a.heic", b"\0\0\0\x18ftypheic\0\0\0\0");
    if cfg!(any(target_os = "macos", target_os = "ios")) {
        assert_eq!(kind, Kind::Image(ImageFormat::Heic));
    } else {
        assert_eq!(
            kind,
            Kind::Refused("HEIC pictures can only be read on macOS and iOS.")
        );
    }
}

#[test]
fn a_text_file_becomes_a_spec_titled_from_its_name() {
    let kind = classify("/tmp/notes/My Spec.MD", b"# Hello\n");
    assert_eq!(
        kind,
        Kind::Text {
            title: "My Spec".to_owned(),
            body: "# Hello\n".to_owned()
        }
    );
    for name in ["a.markdown", "a.txt", "C:\\x\\a.TXT"] {
        assert!(matches!(classify(name, b"x"), Kind::Text { .. }), "{name}");
    }
    assert!(matches!(
        classify(".md", b"x"),
        Kind::Text { title, .. } if title == "Untitled"
    ));
}

#[test]
fn a_text_file_is_never_cut_short() {
    let limit = ot_domain::CONTEXT_TEXT_MAX_BYTES;
    assert!(matches!(
        classify("a.md", "a".repeat(limit).as_bytes()),
        Kind::Text { .. }
    ));
    assert_eq!(
        classify("a.md", "a".repeat(limit + 1).as_bytes()),
        Kind::Refused(TEXT_TOO_LONG)
    );
}

#[test]
fn text_that_is_not_utf8_is_refused() {
    assert_eq!(
        classify("a.txt", &[0xff, 0xfe, 0x00]),
        Kind::Refused(NOT_TEXT)
    );
}

#[test]
fn a_byte_order_mark_is_dropped_from_the_body() {
    assert!(matches!(
        classify("a.md", b"\xef\xbb\xbfhi"),
        Kind::Text { body, .. } if body == "hi"
    ));
}

#[test]
fn anything_else_is_refused() {
    assert_eq!(
        classify("a.pdf", b"%PDF-1.7"),
        Kind::Refused(NOTHING_USABLE)
    );
    assert_eq!(classify("a", b"plain"), Kind::Refused(NOTHING_USABLE));
    assert_eq!(classify("a.md.exe", b"x"), Kind::Refused(NOTHING_USABLE));
}

#[test]
fn the_refusal_wording_is_fixed() {
    assert_eq!(
        NOTHING_USABLE,
        "That file can't be added here. Drop an image (PNG, JPEG, WebP, GIF, TIFF, BMP or HEIC) or a Markdown or text file."
    );
    assert_eq!(TEXT_TOO_LONG, "That file is too long for a spec.");
    assert_eq!(NOT_TEXT, "That file isn't text.");
}

#[test]
fn no_files_do_nothing() {
    assert_eq!(pick(&[]), Pick::Nothing);
}

#[test]
fn the_first_usable_file_wins_and_the_rest_are_counted() {
    let png = Kind::Image(ImageFormat::Png);
    let text = Kind::Text {
        title: "a".to_owned(),
        body: String::new(),
    };
    let no = Kind::Refused(NOTHING_USABLE);
    assert_eq!(
        pick(&[no.clone(), text.clone(), png.clone()]),
        Pick::Use {
            index: 1,
            skipped: 2
        }
    );
    assert_eq!(
        pick(&[png, text]),
        Pick::Use {
            index: 0,
            skipped: 1
        }
    );
}

#[test]
fn one_refused_file_says_why_and_several_say_the_general_thing() {
    assert_eq!(
        pick(&[Kind::Refused(TEXT_TOO_LONG)]),
        Pick::Refuse(TEXT_TOO_LONG)
    );
    assert_eq!(
        pick(&[Kind::Refused(TEXT_TOO_LONG), Kind::Refused(NOT_TEXT)]),
        Pick::Refuse(NOTHING_USABLE)
    );
}

#[test]
fn the_skipped_note_names_the_files_left_out() {
    let image = Kind::Image(ImageFormat::Png);
    let text = Kind::Text {
        title: "notes".to_owned(),
        body: "x".to_owned(),
    };
    let pdf = Kind::Refused(NOTHING_USABLE);
    assert_eq!(skipped_note(&[]), None);
    assert_eq!(
        skipped_note(&[("shot.png", &image)]).as_deref(),
        Some("Not added: shot.png. Drop one file at a time to add each.")
    );
    assert_eq!(
        skipped_note(&[("shot.png", &image), ("notes.md", &text)]).as_deref(),
        Some("Not added: shot.png and notes.md. Drop one file at a time to add each.")
    );
    assert_eq!(
        skipped_note(&[("a.png", &image), ("notes.pdf", &pdf)]).as_deref(),
        Some(
            "Not added: a.png and notes.pdf (can't be used here). Drop one file at a time to add each."
        )
    );
    // Nothing left out could have been added: no hint.
    assert_eq!(
        skipped_note(&[("notes.pdf", &pdf)]).as_deref(),
        Some("Not added: notes.pdf (can't be used here).")
    );
    // Past three names, the rest are counted.
    let five = [
        ("a.png", &image),
        ("b.png", &image),
        ("c.png", &image),
        ("d.png", &image),
        ("e.png", &image),
    ];
    assert_eq!(
        skipped_note(&five).as_deref(),
        Some("Not added: a.png, b.png, c.png and 2 more. Drop one file at a time to add each.")
    );
}

#[test]
fn a_big_picture_is_scaled_to_the_longest_side() {
    let prepared =
        prepare_within(&encoded(Codec::Png, 1024, 512), &[256], usize::MAX).expect("prepare");
    assert_eq!(dimensions(&prepared.bytes), (256, 128));
}

#[test]
fn a_picture_shrinks_until_it_fits_the_limit() {
    let input = encoded(Codec::Png, 400, 200);
    let large = prepare_within(&input, &[256], usize::MAX).expect("prepare");
    let limit = large.bytes.len() - 1;
    let prepared = prepare_within(&input, &[256, 64], limit).expect("prepare");
    assert_eq!(dimensions(&prepared.bytes), (64, 32));
    assert!(prepared.bytes.len() <= limit);
    assert!(prepare_within(&input, &[256], 10).is_err());
}

#[test]
fn a_small_picture_is_not_enlarged() {
    let prepared =
        prepare_within(&encoded(Codec::Png, 64, 48), &[256], usize::MAX).expect("prepare");
    assert_eq!(dimensions(&prepared.bytes), (64, 48));
}

#[test]
fn transparency_keeps_png() {
    let mut input = Vec::new();
    DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        32,
        32,
        image::Rgba([10, 20, 30, 100]),
    ))
    .write_to(&mut Cursor::new(&mut input), Codec::Png)
    .expect("encode");
    let prepared = prepare_within(&input, &[256], usize::MAX).expect("prepare");
    assert_eq!(prepared.mime, "image/png");
}

#[test]
fn something_that_is_not_an_image_is_refused() {
    assert!(prepare_within(b"not an image at all", &[256], usize::MAX).is_err());
    assert!(prepare_within(&[], &[256], usize::MAX).is_err());
}

#[test]
fn every_format_decodes() {
    for codec in [Codec::Png, Codec::Jpeg, Codec::Gif, Codec::Tiff, Codec::Bmp] {
        let image = decode(&encoded(codec, 16, 8)).unwrap_or_else(|e| panic!("{codec:?}: {e}"));
        assert_eq!((image.width(), image.height()), (16, 8), "{codec:?}");
    }
}

#[test]
fn an_animated_gif_gives_its_first_frame() {
    use image::codecs::gif::GifEncoder;
    let mut out = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut out);
        for shade in [10u8, 200] {
            let frame = image::Frame::new(image::RgbaImage::from_pixel(
                6,
                4,
                image::Rgba([shade, shade, shade, 255]),
            ));
            encoder.encode_frame(frame).expect("frame");
        }
    }
    let first = decode(&out).expect("decode").to_rgba8();
    assert_eq!(first.get_pixel(0, 0).0[0], 10);
}

/// A 64 × 64 picture, red left half and blue right half, written by `sips`.
#[cfg(target_vendor = "apple")]
const HEIC: &[u8] = include_bytes!("fixtures/two-halves.heic");

#[cfg(target_vendor = "apple")]
#[test]
fn heic_decodes_through_imageio() {
    assert_eq!(sniff(HEIC), Some(ImageFormat::Heic));
    let image = decode(HEIC).expect("decode").to_rgba8();
    assert_eq!((image.width(), image.height()), (64, 64));
    let left = image.get_pixel(8, 32).0;
    let right = image.get_pixel(56, 32).0;
    assert!(left[0] > 180 && left[2] < 90, "left {left:?}");
    assert!(right[2] > 180 && right[0] < 90, "right {right:?}");
    let png = convert_to_png(HEIC).expect("convert");
    assert_eq!(sniff(&png), Some(ImageFormat::Png));
}

#[cfg(target_vendor = "apple")]
#[test]
fn a_broken_heic_is_an_error_not_a_panic() {
    assert!(decode(b"\0\0\0\x18ftypheic\0\0\0\0").is_err());
}

#[cfg(not(target_vendor = "apple"))]
#[test]
fn heic_is_refused_off_apple_platforms() {
    assert_eq!(
        decode(b"\0\0\0\x18ftypheic\0\0\0\0"),
        Err("HEIC pictures can only be read on macOS and iOS.".to_owned())
    );
}

/// The refusal wording for a platform with no decoder, checked on every platform.
#[test]
fn the_heic_refusal_names_macos_and_ios() {
    assert_eq!(
        ot_file_drop::HEIC_APPLE_ONLY,
        "HEIC pictures can only be read on macOS and iOS."
    );
}

#[test]
fn an_image_the_api_cannot_take_converts_to_png() {
    for codec in [Codec::Tiff, Codec::Bmp] {
        let png = convert_to_png(&encoded(codec, 10, 6)).expect("convert");
        assert_eq!(sniff(&png), Some(ImageFormat::Png));
        assert_eq!(dimensions(&png), (10, 6));
    }
    assert!(convert_to_png(b"nope").is_err());
}

#[test]
fn a_chat_takes_any_utf8_file_the_context_tab_refuses() {
    for name in ["main.rs", "data.json", "Makefile"] {
        let body = b"\xEF\xBB\xBFfn main() {}\n";
        assert_eq!(
            ot_file_drop::classify_for_chat(name, body),
            Kind::Text {
                title: name.to_owned(),
                body: "fn main() {}\n".to_owned()
            }
        );
        assert!(!ot_file_drop::classify(name, body).usable());
    }
}

#[test]
fn a_chat_takes_any_file() {
    use ot_file_drop::classify_for_chat;
    for other in [b"ab\0c".as_slice(), &[0xff, 0xfe, 0x41], b"%PDF-1.7"] {
        assert_eq!(classify_for_chat("a", other), Kind::File);
    }
    let long = vec![b'a'; 256 * 1024 + 1];
    assert!(matches!(classify_for_chat("a", &long), Kind::Text { .. }));
    assert_eq!(
        classify_for_chat("a.png", &encoded(Codec::Png, 2, 2)),
        classify("a.png", &encoded(Codec::Png, 2, 2))
    );
}

#[test]
fn only_an_oversized_picture_is_scaled_down() {
    use ot_file_drop::decode::shrink_to;
    let small = encoded(Codec::Png, 40, 20);
    assert_eq!(shrink_to(&small, 100, 1 << 20), Ok(None));
    let wide = encoded(Codec::Png, 400, 200);
    let scaled = shrink_to(&wide, 100, 1 << 20)
        .expect("decodes")
        .expect("was too wide");
    let image = ot_file_drop::decode::decode(&scaled.bytes).expect("decodes");
    assert_eq!((image.width(), image.height()), (100, 50));
    assert!(shrink_to(b"not a picture", 100, 1).is_err());
}

#[test]
fn an_oversized_backdrop_is_a_jpeg_unless_it_is_see_through() {
    use ot_file_drop::decode::{decode, shrink_backdrop};
    let small = encoded(Codec::Png, 40, 20);
    assert_eq!(shrink_backdrop(&small, 100, 1 << 20), Ok(None));
    let shrunk = |input: &[u8]| {
        shrink_backdrop(input, 100, 1 << 20)
            .expect("decodes")
            .expect("was too wide")
    };
    let scaled = shrunk(&encoded(Codec::Jpeg, 400, 200));
    let image = decode(&scaled.bytes).expect("decodes");
    assert_eq!((image.width(), image.height()), (100, 50));
    assert_eq!(scaled.mime, "image/jpeg");
    let mut clear = std::io::Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(400, 200, image::Rgba([200, 30, 30, 90]))
        .write_to(&mut clear, Codec::Png)
        .expect("encodes");
    assert_eq!(shrunk(clear.get_ref()).mime, "image/png");
    assert!(shrink_backdrop(b"not a picture", 100, 1).is_err());
}
