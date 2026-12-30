//! The colours other apps' themes are written in: hex in every length, `rgb()`, `hsl()` and
//! `oklch()`, with an alpha that is flattened onto what lies behind.

use crate::Color;

/// A colour with its alpha, each channel 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CssColor {
    rgb: [f64; 3],
    alpha: f64,
}

impl CssColor {
    /// `None` for anything that is not a literal colour in one of the forms above.
    pub(super) fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some(digits) = text.strip_prefix('#') {
            return hex(digits);
        }
        let text = text.to_ascii_lowercase();
        let (function, rest) = text.split_once('(')?;
        let body = rest.strip_suffix(')')?;
        // Both `r, g, b, a` and `r g b / a`.
        let parts: Vec<&str> = body
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|part| !part.is_empty())
            .collect();
        let (channels, alpha) = match parts.as_slice() {
            [a, b, c] => ([*a, *b, *c], 1.0),
            [a, b, c, alpha] => ([*a, *b, *c], number(alpha, 1.0)?),
            _ => return None,
        };
        let [a, b, c] = channels;
        let rgb = match function.trim() {
            "rgb" | "rgba" => {
                let channel = |text| Some(number(text, 255.0)? / 255.0);
                [channel(a)?, channel(b)?, channel(c)?]
            }
            "hsl" | "hsla" => {
                // A bare number is a percentage here too.
                let percent = |text: &str| number(text.trim_end_matches('%'), 1.0);
                hsl(degrees(a)?, percent(b)? / 100.0, percent(c)? / 100.0)
            }
            "oklch" => oklch(number(a, 1.0)?, number(b, 0.4)?, degrees(c)?),
            _ => return None,
        };
        Some(Self {
            rgb: rgb.map(|channel| channel.clamp(0.0, 1.0)),
            alpha: alpha.clamp(0.0, 1.0),
        })
    }

    /// The opaque colour it makes on `back`.
    pub(super) fn over(self, back: Color) -> Color {
        let [red, green, blue] = self.rgb;
        let channel = |front: f64, back: u8| {
            to_byte(front * self.alpha + f64::from(back) / 255.0 * (1.0 - self.alpha))
        };
        Color::new(
            channel(red, back.red),
            channel(green, back.green),
            channel(blue, back.blue),
        )
    }

    /// The colour without its alpha, for a background with nothing behind it.
    pub(super) fn opaque(self) -> Color {
        Self { alpha: 1.0, ..self }.over(Color::BLACK)
    }
}

/// A channel of 0 to 1 as a byte.
fn to_byte(channel: f64) -> u8 {
    let scaled = (channel.clamp(0.0, 1.0) * 255.0).round();
    // The nearest byte: the value is a whole number from 0 to 255 already.
    (0..=u8::MAX)
        .find(|byte| f64::from(*byte) >= scaled)
        .unwrap_or(u8::MAX)
}

/// A finite number, or a percentage of `whole`; `none` is zero.
fn number(text: &str, whole: f64) -> Option<f64> {
    let value = match text.strip_suffix('%') {
        Some(percent) => percent.parse::<f64>().ok()? / 100.0 * whole,
        None if text == "none" => 0.0,
        None => text.parse().ok()?,
    };
    value.is_finite().then_some(value)
}

fn degrees(text: &str) -> Option<f64> {
    number(text.strip_suffix("deg").unwrap_or(text), 360.0)
}

fn hex(digits: &str) -> Option<CssColor> {
    if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let long: String = match digits.len() {
        3 | 4 => digits.chars().flat_map(|digit| [digit, digit]).collect(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    let channel = |at: usize| {
        let byte = u8::from_str_radix(long.get(at..at + 2)?, 16).ok()?;
        Some(f64::from(byte) / 255.0)
    };
    Some(CssColor {
        rgb: [channel(0)?, channel(2)?, channel(4)?],
        alpha: if long.len() == 8 { channel(6)? } else { 1.0 },
    })
}

fn hsl(hue: f64, saturation: f64, lightness: f64) -> [f64; 3] {
    let reach = saturation * lightness.min(1.0 - lightness);
    [0.0, 8.0, 4.0].map(|offset| {
        let k = (offset + hue.rem_euclid(360.0) / 30.0) % 12.0;
        lightness - reach * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    })
}

/// Björn Ottosson's OKLab to linear sRGB, then gamma. A colour outside sRGB is clipped.
fn oklch(lightness: f64, chroma: f64, hue: f64) -> [f64; 3] {
    let (sin, cos) = hue.to_radians().sin_cos();
    let (a, b) = (chroma * cos, chroma * sin);
    let l = (lightness + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3);
    let m = (lightness - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3);
    let s = (lightness - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3);
    [
        4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
        -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
        -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_700_9 * s,
    ]
    .map(|linear| {
        if linear <= 0.003_130_8 {
            linear * 12.92
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on_white(text: &str) -> Option<String> {
        Some(CssColor::parse(text)?.over(Color::WHITE).to_string())
    }

    #[test]
    fn every_form_gives_its_colour() {
        for (text, hex) in [
            ("#1a2B3c", "#1A2B3C"),
            ("#abc", "#AABBCC"),
            ("#00000080", "#7F7F7F"),
            ("#0000", "#FFFFFF"),
            ("rgb(26, 43, 60)", "#1A2B3C"),
            ("rgba(0 0 0 / 50%)", "#808080"),
            ("hsl(210, 100%, 50%)", "#0080FF"),
            ("hsl(0deg 0% 100%)", "#FFFFFF"),
            ("oklch(0.627955 0.257683 29.234)", "#FF0000"),
            ("oklch(1 0 0)", "#FFFFFF"),
            ("oklch(0% 0 none / 1)", "#000000"),
        ] {
            assert_eq!(on_white(text).as_deref(), Some(hex), "{text}");
        }
    }

    #[test]
    fn what_is_no_literal_colour_is_refused() {
        for text in [
            "",
            "#12345",
            "#ggg",
            "red",
            "var(--x)",
            "rgb(1, 2)",
            "rgb(a, b, c)",
            "oklch(NaN 0 0)",
            "rgb(1 2 3",
        ] {
            assert_eq!(CssColor::parse(text), None, "{text}");
        }
    }
}
