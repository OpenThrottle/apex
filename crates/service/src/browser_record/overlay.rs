//! What a recording draws over a frame (plan 01a27bad): a ripple where the user pressed a mouse
//! button, and a strip of the keys they pressed along the bottom.
//!
//! Both are pure: [`scene`] says what shows at a moment of the recording, from the presses so far,
//! and [`draw`] puts a scene over a frame. Two moments with the same scene over the same page make
//! the same image, which is how the encoder merges them into one longer frame.

use std::time::Duration;

use image::{Rgba, RgbaImage};

use super::font;

/// How long a click's ripple grows and fades.
const RIPPLE: Duration = Duration::from_millis(600);
/// How long the key strip stays after the last key, the end of it fading.
const KEYS_SHOWN: Duration = Duration::from_millis(1_500);
const KEYS_FADE: Duration = Duration::from_millis(300);
/// The most characters the key strip holds: older ones scroll off its start.
const MAX_LABEL: usize = 32;
/// A ripple's radius as it starts and as it ends, in CSS pixels.
const RIPPLE_FROM: f64 = 8.0;
const RIPPLE_TO: f64 = 30.0;
/// The ripple's colour, a system blue, and the key strip's.
const RIPPLE_RGB: [u8; 3] = [10, 132, 255];
const STRIP_RGB: [u8; 3] = [24, 24, 27];
const TEXT_RGB: [u8; 3] = [255, 255, 255];

/// Something the user pressed while recording.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Press {
    /// A mouse button went down at (`x`, `y`), in the page's CSS pixels.
    Click { x: f64, y: f64 },
    /// A key shown by its name, modifiers first: "Enter", "Cmd+K".
    Key(String),
    /// Typed characters, shown as they are.
    Text(String),
}

/// A press, at its time from the start of the recording.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Timed {
    pub at: Duration,
    pub press: Press,
}

/// A click's ripple, in the frame's pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ripple {
    pub x: i64,
    pub y: i64,
    pub radius: u32,
    pub alpha: u8,
}

/// The key strip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct KeyStrip {
    pub text: String,
    pub alpha: u8,
}

/// What shows over a frame at one moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Scene {
    pub ripples: Vec<Ripple>,
    pub keys: Option<KeyStrip>,
}

impl Scene {
    pub(crate) fn is_empty(&self) -> bool {
        self.ripples.is_empty() && self.keys.is_none()
    }
}

/// `alpha` × `fraction`, in steps of 16 so a fade is a few distinct frames, not one per tick.
fn faded(alpha: f64, fraction: f64) -> u8 {
    let value = (alpha * fraction.clamp(0.0, 1.0) / 16.0).round() * 16.0;
    // Clamped to a byte first.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let value = value.clamp(0.0, 255.0) as u8;
    value
}

/// What shows at `at` from `presses` (in the order they came), on a frame of `scale` pixels per
/// CSS pixel.
pub(crate) fn scene(presses: &[Timed], at: Duration, scale: f64) -> Scene {
    let mut ripples = Vec::new();
    let mut label = String::new();
    let mut last_key: Option<Duration> = None;
    for timed in presses.iter().filter(|timed| timed.at <= at) {
        match &timed.press {
            Press::Click { x, y } => {
                let age = at - timed.at;
                if age >= RIPPLE {
                    continue;
                }
                let progress = age.as_secs_f64() / RIPPLE.as_secs_f64();
                let radius = (RIPPLE_FROM + (RIPPLE_TO - RIPPLE_FROM) * progress) * scale;
                let alpha = faded(230.0, 1.0 - progress);
                if alpha == 0 {
                    continue;
                }
                // Rounded, and a frame is far smaller than an i64 or u32.
                #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                ripples.push(Ripple {
                    x: (x * scale).round() as i64,
                    y: (y * scale).round() as i64,
                    radius: radius.round().max(1.0) as u32,
                    alpha,
                });
            }
            Press::Key(name) => {
                start_burst(&mut label, last_key, timed.at);
                if !label.is_empty() && !label.ends_with(' ') {
                    label.push(' ');
                }
                label.push_str(name);
                label.push(' ');
                last_key = Some(timed.at);
            }
            Press::Text(text) => {
                start_burst(&mut label, last_key, timed.at);
                label.push_str(text);
                last_key = Some(timed.at);
            }
        }
    }
    let keys = last_key.and_then(|last| {
        let left = KEYS_SHOWN.checked_sub(at - last)?;
        let text = label.trim();
        if left.is_zero() || text.is_empty() {
            return None;
        }
        let fraction = left.as_secs_f64() / KEYS_FADE.as_secs_f64();
        Some(KeyStrip {
            text: tail(text),
            alpha: faded(255.0, fraction),
        })
    });
    Scene {
        ripples,
        keys: keys.filter(|keys| keys.alpha > 0),
    }
}

/// A key after the strip went starts it again.
fn start_burst(label: &mut String, last: Option<Duration>, at: Duration) {
    if last.is_some_and(|last| at - last > KEYS_SHOWN) {
        label.clear();
    }
}

/// The end of `text`, at most [`MAX_LABEL`] characters, marked when cut.
fn tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= MAX_LABEL {
        return text.to_owned();
    }
    let kept: String = text.chars().skip(count - (MAX_LABEL - 3)).collect();
    format!("...{kept}")
}

/// `pixel` with `rgb` over it at `alpha`.
fn blend(pixel: &mut Rgba<u8>, rgb: [u8; 3], alpha: u8) {
    let a = u16::from(alpha);
    for (channel, over) in pixel.0.iter_mut().zip(rgb) {
        let mixed = (u16::from(over) * a + u16::from(*channel) * (255 - a) + 127) / 255;
        *channel = u8::try_from(mixed).unwrap_or(u8::MAX);
    }
}

/// `frame` with `scene` drawn over it.
pub(crate) fn draw(frame: &RgbaImage, scene: &Scene) -> RgbaImage {
    let mut out = frame.clone();
    for ripple in &scene.ripples {
        draw_ripple(&mut out, ripple);
    }
    if let Some(keys) = &scene.keys {
        draw_keys(&mut out, keys);
    }
    out
}

fn draw_ripple(out: &mut RgbaImage, ripple: &Ripple) {
    let (width, height) = (i64::from(out.width()), i64::from(out.height()));
    let radius = i64::from(ripple.radius);
    let ring = (radius / 8).max(2);
    let fill = faded(f64::from(ripple.alpha), 0.3);
    let reach = radius + ring;
    for y in (ripple.y - reach).max(0)..(ripple.y + reach + 1).min(height) {
        for x in (ripple.x - reach).max(0)..(ripple.x + reach + 1).min(width) {
            let (dx, dy) = (x - ripple.x, y - ripple.y);
            let distance = dx * dx + dy * dy;
            let alpha = if distance <= (radius - ring).max(0).pow(2) {
                fill
            } else if distance <= reach * reach {
                ripple.alpha
            } else {
                continue;
            };
            // Inside the frame, so both fit a u32.
            let (Ok(px), Ok(py)) = (u32::try_from(x), u32::try_from(y)) else {
                continue;
            };
            blend(out.get_pixel_mut(px, py), RIPPLE_RGB, alpha);
        }
    }
}

fn draw_keys(out: &mut RgbaImage, keys: &KeyStrip) {
    let (width, height) = out.dimensions();
    // About 2 pixels a glyph pixel on a 800-pixel frame, more on a bigger one.
    let size = (width / 400).clamp(2, 6);
    let pad = size * 3;
    let fits = (width.saturating_sub(4 * pad) / (font::ADVANCE * size)).max(1);
    let chars: Vec<char> = keys.text.chars().collect();
    let shown = &chars[chars.len().saturating_sub(fits as usize)..];
    let count = u32::try_from(shown.len()).unwrap_or(fits);
    let text_width = (count * font::ADVANCE).saturating_sub(1) * size;
    let box_width = text_width + 2 * pad;
    let box_height = font::HEIGHT * size + 2 * pad;
    let margin = size * 6;
    if box_height + margin > height || box_width > width {
        return;
    }
    let left = (width - box_width) / 2;
    let top = height - margin - box_height;
    let strip = faded(f64::from(keys.alpha), 0.8);
    for y in top..top + box_height {
        for x in left..left + box_width {
            // The corners cut, for a rounded look.
            let corner =
                (x == left || x + 1 == left + box_width) && (y == top || y + 1 == top + box_height);
            if !corner {
                blend(out.get_pixel_mut(x, y), STRIP_RGB, strip);
            }
        }
    }
    for (index, c) in (0u32..).zip(shown) {
        let origin_x = left + pad + index * font::ADVANCE * size;
        let origin_y = top + pad;
        for gy in 0..font::HEIGHT {
            for gx in 0..font::WIDTH {
                if !font::lit(*c, gx, gy) {
                    continue;
                }
                for y in 0..size {
                    for x in 0..size {
                        let pixel =
                            out.get_pixel_mut(origin_x + gx * size + x, origin_y + gy * size + y);
                        blend(pixel, TEXT_RGB, keys.alpha);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(millis: u64, press: Press) -> Timed {
        Timed {
            at: Duration::from_millis(millis),
            press,
        }
    }

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    fn key(name: &str) -> Press {
        Press::Key(name.to_owned())
    }

    fn text(typed: &str) -> Press {
        Press::Text(typed.to_owned())
    }

    #[test]
    fn a_click_ripples_out_and_fades() {
        let presses = [at(1_000, Press::Click { x: 50.0, y: 20.0 })];
        assert!(scene(&presses, ms(999), 2.0).is_empty(), "not before it");
        let start = scene(&presses, ms(1_000), 2.0);
        assert_eq!(
            start.ripples,
            vec![Ripple {
                x: 100,
                y: 40,
                radius: 16,
                alpha: 224,
            }]
        );
        let later = scene(&presses, ms(1_300), 2.0);
        assert!(later.ripples[0].radius > 16 && later.ripples[0].alpha < 224);
        assert!(
            scene(&presses, ms(1_600), 2.0).is_empty(),
            "gone once grown"
        );
    }

    #[test]
    fn keys_run_together_into_one_strip_until_it_fades() {
        let presses = [
            at(0, text("Hi")),
            at(200, key("Enter")),
            at(400, key("Cmd+K")),
            at(500, text("x")),
        ];
        let shown = scene(&presses, ms(600), 1.0);
        assert_eq!(
            shown.keys,
            Some(KeyStrip {
                text: "Hi Enter Cmd+K x".to_owned(),
                alpha: 255,
            })
        );
        let fading = scene(&presses, ms(500 + 1_350), 1.0).keys;
        assert!(fading.is_some_and(|keys| keys.alpha < 255 && keys.alpha > 0));
        assert_eq!(scene(&presses, ms(500 + 1_500), 1.0).keys, None);
    }

    #[test]
    fn a_key_after_the_strip_went_starts_a_new_one() {
        let presses = [at(0, text("old")), at(3_000, text("new"))];
        let keys = scene(&presses, ms(3_100), 1.0).keys;
        assert_eq!(keys.map(|keys| keys.text), Some("new".to_owned()));
    }

    #[test]
    fn a_long_strip_keeps_its_end() {
        let typed = "abcdefghijklmnopqrstuvwxyz0123456789";
        let keys = scene(&[at(0, text(typed))], ms(10), 1.0).keys;
        let keys = keys.map(|keys| keys.text).unwrap_or_default();
        assert_eq!(keys.chars().count(), MAX_LABEL);
        assert!(keys.starts_with("...") && keys.ends_with("789"));
    }

    fn blank(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_pixel(width, height, Rgba([255, 255, 255, 255]))
    }

    #[test]
    fn an_empty_scene_leaves_the_frame_as_it_was() {
        let frame = blank(64, 48);
        assert_eq!(draw(&frame, &Scene::default()), frame);
    }

    #[test]
    fn a_ripple_tints_around_the_click_and_nowhere_else() {
        let frame = blank(200, 100);
        let ripple = Ripple {
            x: 100,
            y: 50,
            radius: 20,
            alpha: 224,
        };
        let drawn = draw(
            &frame,
            &Scene {
                ripples: vec![ripple],
                keys: None,
            },
        );
        let centre = drawn.get_pixel(100, 50);
        let ring = drawn.get_pixel(120, 50);
        let outside = drawn.get_pixel(10, 10);
        // Blue over white: the centre lightly, the ring strongly.
        assert!(centre[2] == 255 && centre[0] < 255 && centre[0] > ring[0]);
        assert!(ring[0] < 80, "{ring:?}");
        assert_eq!(*outside, Rgba([255, 255, 255, 255]));
        assert_eq!(drawn.dimensions(), frame.dimensions());
    }

    #[test]
    fn the_key_strip_is_drawn_dark_with_light_text_along_the_bottom() {
        let frame = blank(400, 200);
        let drawn = draw(
            &frame,
            &Scene {
                ripples: Vec::new(),
                keys: Some(KeyStrip {
                    text: "T".to_owned(),
                    alpha: 255,
                }),
            },
        );
        // Glyph pixels of 2, a padding of 6: a 10 × 14 glyph in a 22 × 26 box, 12 pixels over
        // the bottom.
        let (left, top) = ((400 - 22) / 2, 200 - 12 - 26);
        let background = drawn.get_pixel(left + 2, top + 2);
        assert!(background[0] < 80, "{background:?}");
        // The T's bar, its top-left glyph pixel.
        assert_eq!(
            *drawn.get_pixel(left + 6, top + 6),
            Rgba([255, 255, 255, 255])
        );
        // Above the strip, the frame as it was.
        assert_eq!(*drawn.get_pixel(200, 20), Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn a_strip_too_big_for_the_frame_is_left_out() {
        let frame = blank(20, 10);
        let scene = Scene {
            ripples: Vec::new(),
            keys: Some(KeyStrip {
                text: "Enter".to_owned(),
                alpha: 255,
            }),
        };
        assert_eq!(draw(&frame, &scene), frame);
    }
}
