//! Simlock's screen stream as JPEG frames. The stream is H.264, or JPEG pictures from some devices, in
//! messages of a four-byte big-endian length, a tag and what the tag says. otd's clients take JPEG only
//! (docs/devices.md), so the video is decoded here, on a thread of its own.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use image::{ImageReader, RgbImage};
use openh264::decoder::Decoder;
use openh264::formats::YUVSource as _;
use serde::Deserialize;
use tokio::sync::{mpsc, watch};

use super::gateway::Incoming;

const DESCRIPTION: u8 = 0x01;
const KEYFRAME: u8 = 0x02;
const DELTA: u8 = 0x03;
const SEED: u8 = 0x04;
const META: u8 = 0x05;
const ENDED: u8 = 0x07;
/// The longest message Simlock sends.
const LONGEST: usize = 8 * 1024 * 1024;
/// Before each unit of H.264 in a plain stream of it.
const START: [u8; 4] = [0, 0, 0, 1];
/// How many pictures wait to be decoded. The gateway drops some for a reader that falls behind.
const BACKLOG: usize = 32;
/// Pictures in a row that could not be read, before the stream is given up.
const MOST_BROKEN: u32 = 90;

/// What the viewers want: the largest width and height of a frame, and its JPEG quality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Show {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) quality: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Jpeg {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) data: Vec<u8>,
}

/// What came out of the stream last: the newest frame, or why there are no more.
pub(super) type Newest = Option<Result<Jpeg, String>>;

/// The frames of one stream, while it is held.
pub(super) struct Pictures {
    pieces: mpsc::Sender<Piece>,
    pub(super) newest: watch::Receiver<Newest>,
    reading: tokio::task::AbortHandle,
}

impl Drop for Pictures {
    fn drop(&mut self) {
        self.reading.abort();
    }
}

enum Piece {
    Show(Show),
    /// The pictures that follow are JPEG, not H.264.
    Format {
        jpeg: bool,
    },
    Description(Vec<u8>),
    Picture {
        key: bool,
        data: Vec<u8>,
    },
    /// A JPEG to show until the first picture.
    Seed(Vec<u8>),
}

impl Pictures {
    pub(super) fn start(incoming: Incoming, show: Show) -> Self {
        let (pieces, waiting) = mpsc::channel(BACKLOG);
        let (frames, newest) = watch::channel(None);
        let to = pieces.clone();
        let reading = tokio::spawn({
            let frames = frames.clone();
            async move {
                let why = read(incoming, &to).await;
                frames.send_replace(Some(Err(why)));
            }
        });
        tokio::task::spawn_blocking(move || draw(show, waiting, &frames));
        Self {
            pieces,
            newest,
            reading: reading.abort_handle(),
        }
    }

    /// Frames of another size from now on, the newest one too.
    pub(super) async fn show(&self, show: Show) {
        let _ = self.pieces.send(Piece::Show(show)).await;
    }
}

/// Take the stream apart until it ends, and say why it did.
async fn read(mut incoming: Incoming, to: &mpsc::Sender<Piece>) -> String {
    let mut buffer = Vec::new();
    while let Some(chunk) = incoming.recv().await {
        match chunk {
            Ok(chunk) => buffer.extend_from_slice(&chunk),
            Err(why) => return why,
        }
        let mut taken = 0;
        while let Some((length, rest)) = buffer[taken..].split_first_chunk::<4>() {
            let length = u32::from_be_bytes(*length) as usize;
            if length == 0 || length > LONGEST {
                return "its stream could not be read".to_owned();
            }
            let Some(message) = rest.get(..length) else {
                break;
            };
            taken += 4 + length;
            let piece = match (message[0], &message[1..]) {
                (DESCRIPTION, data) => Piece::Description(data.to_vec()),
                (tag @ (KEYFRAME | DELTA), data) => Piece::Picture {
                    key: tag == KEYFRAME,
                    data: data.to_vec(),
                },
                (SEED, data) => Piece::Seed(data.to_vec()),
                (META, data) => {
                    #[derive(Deserialize)]
                    struct Meta {
                        codec: String,
                    }
                    let Ok(meta) = serde_json::from_slice::<Meta>(data) else {
                        return "its stream could not be read".to_owned();
                    };
                    Piece::Format {
                        jpeg: meta.codec.contains("jpeg"),
                    }
                }
                (ENDED, data) => return ended(data),
                // Nothing new, or something a later Simlock says.
                _ => continue,
            };
            if to.send(piece).await.is_err() {
                return "its pictures could not be drawn".to_owned();
            }
        }
        buffer.drain(..taken);
    }
    "the connection to the pool ended".to_owned()
}

/// Why Simlock says the stream is over.
fn ended(data: &[u8]) -> String {
    #[derive(Deserialize)]
    struct Ended {
        reason: String,
    }
    let reason = serde_json::from_slice::<Ended>(data).map(|ended| ended.reason);
    match reason.as_deref() {
        Ok("explicit") => "it was returned to the pool",
        Ok("killed") => "the pool's owner took it back",
        Ok("expired") => "its lease ran out",
        Ok("idle") => "the pool took it back, as nobody used it",
        Ok("device-lost") => "the pool lost the device",
        _ => "the pool ended its stream",
    }
    .to_owned()
}

/// The picture that was drawn last, to be drawn again in another size.
enum Last {
    Pixels(RgbImage),
    Jpeg(Vec<u8>),
}

/// Turn pieces into frames until nobody holds the [`Pictures`].
fn draw(mut show: Show, mut pieces: mpsc::Receiver<Piece>, frames: &watch::Sender<Newest>) {
    let mut decoder: Option<Decoder> = None;
    let (mut jpeg, mut description) = (false, Vec::new());
    let mut last: Option<Last> = None;
    let mut broken = 0;
    while let Some(piece) = pieces.blocking_recv() {
        // One that waits is newer, and drawing takes longer than decoding.
        let newest = pieces.is_empty();
        let drawn = match piece {
            Piece::Show(wanted) => {
                show = wanted;
                Ok(true)
            }
            Piece::Format { jpeg: is } => {
                jpeg = is;
                continue;
            }
            Piece::Description(data) => {
                match parameters(&data) {
                    Some(sets) => description = sets,
                    None => frames.send_modify(|newest| {
                        *newest = Some(Err("its video could not be read".to_owned()));
                    }),
                }
                // The size may have changed with it.
                decoder = None;
                continue;
            }
            Piece::Seed(data) => {
                last = Some(Last::Jpeg(data));
                Ok(true)
            }
            Piece::Picture { data, .. } if jpeg => {
                last = Some(Last::Jpeg(data));
                Ok(true)
            }
            Piece::Picture { key, data } => {
                let decoded = decode(&mut decoder, key.then_some(&*description), &data, newest);
                decoded.map(|pixels| {
                    let any = pixels.is_some();
                    last = pixels.map(Last::Pixels).or(last.take());
                    any
                })
            }
        };
        let frame = match drawn {
            Ok(false) => continue,
            Ok(true) if !newest => continue,
            Ok(true) => last.as_ref().map(|last| encode(last, show)),
            Err(why) => Some(Err(why)),
        };
        match frame {
            Some(Ok(frame)) => {
                broken = 0;
                frames.send_replace(Some(Ok(frame)));
            }
            Some(Err(why)) => {
                broken += 1;
                if broken >= MOST_BROKEN {
                    let why = format!("its pictures could not be read: {why}");
                    frames.send_replace(Some(Err(why)));
                    return;
                }
            }
            None => {}
        }
    }
}

/// One picture of the video. `sets` comes with a key frame, which decoding can start from; what follows a
/// picture that was not read is left out until the next one.
fn decode(
    decoder: &mut Option<Decoder>,
    sets: Option<&[u8]>,
    data: &[u8],
    wanted: bool,
) -> Result<Option<RgbImage>, String> {
    let mut stream = sets.map(<[u8]>::to_vec).unwrap_or_default();
    units(data, &mut stream).ok_or("a picture cut short")?;
    if decoder.is_none() && sets.is_some() {
        *decoder = Some(Decoder::new().map_err(|err| err.to_string())?);
    }
    let Some(working) = decoder else {
        return Ok(None);
    };
    match working.decode(&stream) {
        Ok(Some(picture)) if wanted => {
            let (width, height) = picture.dimensions();
            let mut pixels = vec![0; width * height * 3];
            picture.write_rgb8(&mut pixels);
            let size = u32::try_from(width).ok().zip(u32::try_from(height).ok());
            Ok(size.and_then(|(width, height)| RgbImage::from_raw(width, height, pixels)))
        }
        Ok(_) => Ok(None),
        Err(err) => {
            *decoder = None;
            Err(err.to_string())
        }
    }
}

/// The parameter sets of an `avcC` record, as a plain stream of H.264. Simlock's pictures have lengths of
/// four bytes, which the record must agree with.
fn parameters(record: &[u8]) -> Option<Vec<u8>> {
    let (head, mut rest) = record.split_first_chunk::<5>()?;
    if head[0] != 1 || head[4] & 3 != 3 {
        return None;
    }
    let mut out = Vec::new();
    // The sequence sets, whose number has five bits, then the picture sets.
    for mask in [0x1F, 0xFF] {
        let (count, sets) = rest.split_first()?;
        rest = sets;
        for _ in 0..count & mask {
            let (length, set) = rest.split_first_chunk::<2>()?;
            let length = usize::from(u16::from_be_bytes(*length));
            out.extend_from_slice(&START);
            out.extend_from_slice(set.get(..length)?);
            rest = &set[length..];
        }
    }
    Some(out)
}

/// Units with their lengths before them, as a plain stream of H.264.
fn units(mut data: &[u8], out: &mut Vec<u8>) -> Option<()> {
    while !data.is_empty() {
        let (length, rest) = data.split_first_chunk::<4>()?;
        let length = u32::from_be_bytes(*length) as usize;
        out.extend_from_slice(&START);
        out.extend_from_slice(rest.get(..length)?);
        data = &rest[length..];
    }
    Some(())
}

/// The size a picture is shown in: its own shape, within `show`, never larger than it is.
fn fitted((width, height): (u32, u32), show: Show) -> (u32, u32) {
    let scale = (f64::from(show.width) / f64::from(width))
        .min(f64::from(show.height) / f64::from(height))
        .min(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let scaled = |side: u32| ((f64::from(side) * scale).round() as u32).max(1);
    (scaled(width), scaled(height))
}

fn encode(last: &Last, show: Show) -> Result<Jpeg, String> {
    let text = |err: &dyn std::fmt::Display| err.to_string();
    let decoded;
    let pixels = match last {
        Last::Pixels(pixels) => pixels,
        Last::Jpeg(data) => {
            let reader = || ImageReader::with_format(Cursor::new(data), image::ImageFormat::Jpeg);
            let size = reader().into_dimensions().map_err(|err| text(&err))?;
            if fitted(size, show) == size {
                let (width, height) = size;
                let data = data.clone();
                return Ok(Jpeg {
                    width,
                    height,
                    data,
                });
            }
            decoded = reader().decode().map_err(|err| text(&err))?.into_rgb8();
            &decoded
        }
    };
    let (width, height) = fitted(pixels.dimensions(), show);
    let smaller;
    let pixels = if (width, height) == pixels.dimensions() {
        pixels
    } else {
        smaller = image::imageops::thumbnail(pixels, width, height);
        &smaller
    };
    let mut data = Vec::new();
    let encoder = JpegEncoder::new_with_quality(&mut data, show.quality);
    let encoded = pixels.write_with_encoder(encoder);
    encoded.map_err(|err| text(&err))?;
    Ok(Jpeg {
        width,
        height,
        data,
    })
}

#[cfg(test)]
mod tests;
