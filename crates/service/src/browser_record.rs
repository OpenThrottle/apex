//! `browser.tabs.recordStart` and `.recordStop` (plan 01a27bad): a recording of a thread's
//! streamed tab, saved under the thread as an animated GIF.
//!
//! **Frames.** A recording reads the tab's screencast frames without joining its viewers
//! ([`ot_browser::tabs::TabSession::frames`]), so it never changes how the page is laid out, and
//! frames come while the tab is streamed to the pane. At each tick of `browser.recordingFrameRate`
//! the latest frame is taken; a page that did not change, under the same overlay, makes one longer
//! GIF frame rather than many. A tick the encoder is still behind on is skipped.
//!
//! **Input.** With `browser.recordingShowInput` on, the user's key presses and mouse presses
//! (`browser.tabs.input` on the tab) are drawn into the frames: a key strip along the bottom and
//! a ripple where the button went down ([`overlay`]).
//!
//! **Encoding.** The `gif` encoder the `image` crate already brings, in pure Rust: no Node, no
//! ffmpeg and nothing of the platform's, so it is the same on every system otd runs on, and a GIF
//! plays everywhere a recording is looked at (browsers, chat, pull requests, Quick Look). Frames
//! are scaled to at most [`MAX_SIDE`] pixels a side and quantized to 256 colours each, which suits
//! pages, and are written as they come, so a recording holds no more than a few frames in memory.
//!
//! **Where.** `<data dir>/chats/<chat id>/recordings/recording-<UTC time>.gif`, written under a
//! `.tmp-` name and renamed into place. A recording stops at Stop, after [`MAX_SECONDS`], or when
//! the tab closes; the file is saved then, and Stop answers it.

mod font;
mod overlay;

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, RgbaImage};
use ot_api::domain::{BrowserTabId, ChatId, SettingKey, recording_frame_rate};
use ot_api::{ApiError, BrowserRecording, BrowserRecordingStarted, RpcResult};
use ot_browser::tabs::{Frame, TabError};
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;

pub(crate) use overlay::Press;
use overlay::Timed;

use crate::Service;
use crate::browser_tabs::tab_error;
use crate::rpc::store_error;

/// The longest a recording runs.
pub(crate) const MAX_SECONDS: u32 = 120;

/// The largest side of a recording's frames, in pixels: a Retina stream's frames are halved.
const MAX_SIDE: u32 = 1_280;

/// How many ticks may wait for the encoder before a tick is skipped.
const QUEUE: usize = 4;

/// The GIF quantizer's speed, 1 (best) to 30 (fastest).
const GIF_SPEED: i32 = 10;

/// How long presses are kept for the overlay: the longest anything of one shows, and more.
const PRESSES_KEPT: Duration = Duration::from_secs(10);

/// The folder under otd's data folder that holds each thread's files.
pub(crate) const CHATS_FOLDER: &str = "chats";

/// The folder in a thread's that holds its recordings. `captures.retentionDays` says how long they
/// are kept ([`crate::retention`]).
pub(crate) const RECORDINGS_FOLDER: &str = "recordings";

/// The tabs being recorded.
#[derive(Debug, Default)]
pub(crate) struct Recordings {
    active: Mutex<HashMap<BrowserTabId, Active>>,
}

#[derive(Debug)]
struct Active {
    started: Instant,
    /// Presses are drawn: `browser.recordingShowInput` was on when it started.
    show_input: bool,
    presses: Arc<Mutex<Vec<Timed>>>,
    stop: oneshot::Sender<()>,
    done: JoinHandle<Result<BrowserRecording, RecordError>>,
}

/// Why a recording could not be saved.
#[derive(Debug)]
enum RecordError {
    /// No frame came: the tab was not on screen.
    NoFrames,
    Failed(String),
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Recordings {
    /// Note a press on tab `id`, when it is being recorded with its input shown.
    pub(crate) fn press(&self, id: BrowserTabId, press: Press) {
        let active = lock(&self.active);
        let Some(recording) = active.get(&id).filter(|active| active.show_input) else {
            return;
        };
        let at = recording.started.elapsed();
        let mut presses = lock(&recording.presses);
        presses.retain(|timed| at.saturating_sub(timed.at) < PRESSES_KEPT);
        presses.push(Timed { at, press });
    }

    /// Whether tab `id` is being recorded.
    pub(crate) fn recording(&self, id: BrowserTabId) -> bool {
        lock(&self.active)
            .get(&id)
            .is_some_and(|active| !active.done.is_finished())
    }
}

/// What a key press shows as in a recording: typed characters as they are, other keys by their
/// name with the modifiers held, and nothing for a modifier on its own. `modifiers` are
/// `Input.dispatch*Event`'s bits.
pub(crate) fn key_press(key: &str, modifiers: u32) -> Option<Press> {
    use ot_api::browser_modifiers::{ALT, CTRL, META, SHIFT};
    if matches!(key, "Shift" | "Meta" | "Control" | "Alt" | "CapsLock" | "") {
        return None;
    }
    let chord = modifiers & (ALT | CTRL | META) != 0;
    let mut chars = key.chars();
    let single = chars.next().filter(|_| chars.next().is_none());
    if let Some(c) = single
        && !chord
    {
        return Some(Press::Text(c.to_string()));
    }
    let name = match key {
        "Escape" => "Esc".to_owned(),
        "ArrowLeft" => "Left".to_owned(),
        "ArrowRight" => "Right".to_owned(),
        "ArrowUp" => "Up".to_owned(),
        "ArrowDown" => "Down".to_owned(),
        " " => "Space".to_owned(),
        _ => match single {
            Some(c) => c.to_uppercase().collect(),
            None => key.to_owned(),
        },
    };
    let mut label = String::new();
    for (bit, held) in [
        (CTRL, "Ctrl+"),
        (ALT, "Opt+"),
        (SHIFT, "Shift+"),
        (META, "Cmd+"),
    ] {
        if modifiers & bit != 0 {
            label.push_str(held);
        }
    }
    label.push_str(&name);
    Some(Press::Key(label))
}

impl Service {
    /// Where thread `chat_id`'s recordings go.
    fn recordings_folder(&self, chat_id: ChatId) -> PathBuf {
        self.db_path
            .with_file_name(CHATS_FOLDER)
            .join(chat_id.to_string())
            .join(RECORDINGS_FOLDER)
    }

    pub(crate) async fn browser_tabs_record_start_now(
        &self,
        id: BrowserTabId,
    ) -> RpcResult<BrowserRecordingStarted> {
        let kept = self.store.browser_tab(id).await.map_err(store_error)?;
        let (session, target) = self
            .open_tab(id)
            .await
            .ok_or_else(|| tab_error(TabError::NoTab(id.to_string())))?;
        let frames = session.frames(&target).map_err(tab_error)?;
        let fps = self
            .store
            .resolve_setting(SettingKey::BrowserRecordingFrameRate, None)
            .await
            .map(|resolved| recording_frame_rate(&resolved.value))
            .unwrap_or(ot_api::domain::DEFAULT_RECORDING_FRAME_RATE);
        let show_input = self
            .store
            .resolve_setting(SettingKey::BrowserRecordingShowInput, None)
            .await
            .map(|resolved| resolved.value.as_bool().unwrap_or(true))
            .unwrap_or(true);
        let folder = self.recordings_folder(kept.chat_id);
        let mut active = lock(&self.recordings.active);
        if active.get(&id).is_some_and(|old| !old.done.is_finished()) {
            return Err(ApiError::Invalid("the tab is already being recorded".to_owned()).into());
        }
        let started = Instant::now();
        let presses = Arc::default();
        let (stop, stopped) = oneshot::channel();
        let done = tokio::spawn(record(
            Recorder {
                frames,
                fps,
                started,
                presses: Arc::clone(&presses),
                folder,
            },
            stopped,
        ));
        active.insert(
            id,
            Active {
                started,
                show_input,
                presses,
                stop,
                done,
            },
        );
        Ok(BrowserRecordingStarted {
            fps,
            show_input,
            max_seconds: MAX_SECONDS,
        })
    }

    pub(crate) async fn browser_tabs_record_stop_now(
        &self,
        id: BrowserTabId,
    ) -> RpcResult<BrowserRecording> {
        let active = lock(&self.recordings.active)
            .remove(&id)
            .ok_or_else(|| ApiError::NotFound("browser tab recording".to_owned()))?;
        let _ = active.stop.send(());
        match active.done.await {
            Ok(Ok(recording)) => Ok(recording),
            Ok(Err(RecordError::NoFrames)) => Err(ApiError::Invalid(
                "nothing was recorded: no frame came while the tab was recorded".to_owned(),
            )
            .into()),
            Ok(Err(RecordError::Failed(why))) => {
                Err(ApiError::Internal(format!("the recording could not be saved: {why}")).into())
            }
            Err(err) => Err(ApiError::Internal(format!("the recording stopped: {err}")).into()),
        }
    }
}

/// What a recording reads and where it goes.
struct Recorder {
    frames: broadcast::Receiver<Frame>,
    fps: u8,
    started: Instant,
    presses: Arc<Mutex<Vec<Timed>>>,
    folder: PathBuf,
}

/// The newest frame, numbered so the encoder decodes each once.
#[derive(Clone)]
struct Latest {
    seq: u64,
    data: Arc<str>,
    page_width: f64,
}

/// One tick for the encoder: the frame then, and the presses that may show over it.
struct Tick {
    at: Duration,
    frame: Latest,
    presses: Vec<Timed>,
}

/// Take frames until `stopped`, the length cap or the tab's end, then save the file.
async fn record(
    mut recorder: Recorder,
    mut stopped: oneshot::Receiver<()>,
) -> Result<BrowserRecording, RecordError> {
    let failed = |err: &dyn std::fmt::Display| RecordError::Failed(err.to_string());
    let folder = recorder.folder.clone();
    tokio::fs::create_dir_all(&folder)
        .await
        .map_err(|err| failed(&err))?;
    let (file, temp) = file_names(&folder);
    let (ticks, queue) = std::sync::mpsc::sync_channel::<Tick>(QUEUE);
    let end = Arc::new(AtomicU64::new(0));
    let encoder = {
        let temp = temp.clone();
        let end = Arc::clone(&end);
        tokio::task::spawn_blocking(move || encode(&queue, &end, &temp))
    };
    let period = Duration::from_secs(1) / u32::from(recorder.fps.max(1));
    let mut ticker = tokio::time::interval(period);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let cap = Duration::from_secs(u64::from(MAX_SECONDS));
    let mut latest: Option<Latest> = None;
    let mut seq = 0;
    loop {
        tokio::select! {
            _ = &mut stopped => break,
            frame = recorder.frames.recv() => match frame {
                Ok(frame) => {
                    seq += 1;
                    latest = Some(Latest {
                        seq,
                        data: frame.data,
                        page_width: frame.page_width,
                    });
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = ticker.tick() => {
                let at = recorder.started.elapsed();
                if at >= cap {
                    break;
                }
                let Some(frame) = latest.clone() else {
                    continue;
                };
                let presses = lock(&recorder.presses).clone();
                match ticks.try_send(Tick { at, frame, presses }) {
                    Ok(()) | Err(std::sync::mpsc::TrySendError::Full(_)) => {}
                    // The encoder failed: it says why below.
                    Err(std::sync::mpsc::TrySendError::Disconnected(_)) => break,
                }
            }
        }
    }
    let length = recorder.started.elapsed().min(cap);
    end.store(
        u64::try_from(length.as_millis()).unwrap_or(u64::MAX),
        Ordering::SeqCst,
    );
    drop(ticks);
    let encoded = encoder.await.map_err(|err| failed(&err))?;
    let encoded = match encoded {
        Ok(encoded) => encoded,
        Err(err) => {
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(err);
        }
    };
    tokio::fs::rename(&temp, &file)
        .await
        .map_err(|err| failed(&err))?;
    let bytes = tokio::fs::metadata(&file)
        .await
        .map(|meta| meta.len())
        .unwrap_or_default();
    Ok(BrowserRecording {
        path: file.to_string_lossy().into_owned(),
        duration_ms: u64::try_from(length.as_millis()).unwrap_or(u64::MAX),
        frames: encoded.frames,
        bytes,
        width: encoded.width,
        height: encoded.height,
    })
}

/// The file a recording made now goes to, one not taken yet, and the name it is written under.
fn file_names(folder: &Path) -> (PathBuf, PathBuf) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let stem = format!("recording-{}", utc_stamp(now));
    let mut file = folder.join(format!("{stem}.gif"));
    let mut n = 2;
    while file.exists() {
        file = folder.join(format!("{stem}-{n}.gif"));
        n += 1;
    }
    let name = file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = folder.join(format!(".tmp-{name}"));
    (file, temp)
}

/// `20261216-103105`: a UTC time to the second, as a file name sorts it.
fn utc_stamp(unix_seconds: u64) -> String {
    let days = i64::try_from(unix_seconds / 86_400).unwrap_or_default();
    let rest = unix_seconds % 86_400;
    // Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}{month:02}{day:02}-{:02}{:02}{:02}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// What the encoder wrote.
struct Encoded {
    frames: u32,
    width: u32,
    height: u32,
}

/// The frame being drawn: its number, its pixels at the recording's size, and its pixels per
/// CSS pixel.
struct Decoded {
    seq: u64,
    image: RgbaImage,
    scale: f64,
}

/// A frame waiting for the next to say how long it shows.
struct Pending {
    image: RgbaImage,
    at: Duration,
    seq: u64,
    scene: overlay::Scene,
}

/// Write the ticks from `queue` to `temp` as a looping GIF, each distinct frame shown until the
/// next, the last until `end` (milliseconds from the start, set before the queue closes).
fn encode(
    queue: &std::sync::mpsc::Receiver<Tick>,
    end: &AtomicU64,
    temp: &Path,
) -> Result<Encoded, RecordError> {
    let failed = |err: &dyn std::fmt::Display| RecordError::Failed(err.to_string());
    let file = File::create(temp).map_err(|err| failed(&err))?;
    let mut encoder = GifEncoder::new_with_speed(BufWriter::new(file), GIF_SPEED);
    encoder
        .set_repeat(Repeat::Infinite)
        .map_err(|err| failed(&err))?;
    let mut size: Option<(u32, u32)> = None;
    let mut decoded: Option<Decoded> = None;
    let mut pending: Option<Pending> = None;
    let mut frames = 0u32;
    let mut write = |pending: Pending, until: Duration| -> Result<(), RecordError> {
        let shown = until
            .saturating_sub(pending.at)
            .max(Duration::from_millis(20));
        let frame =
            image::Frame::from_parts(pending.image, 0, 0, Delay::from_saturating_duration(shown));
        encoder.encode_frame(frame).map_err(|err| failed(&err))?;
        frames += 1;
        Ok(())
    };
    while let Ok(tick) = queue.recv() {
        if decoded.as_ref().is_none_or(|d| d.seq != tick.frame.seq) {
            match decode(&tick.frame, &mut size) {
                Some(frame) => decoded = Some(frame),
                None => continue,
            }
        }
        let Some(base) = &decoded else {
            continue;
        };
        let scene = overlay::scene(&tick.presses, tick.at, base.scale);
        if pending
            .as_ref()
            .is_some_and(|p| p.seq == base.seq && p.scene == scene)
        {
            continue;
        }
        let image = if scene.is_empty() {
            base.image.clone()
        } else {
            overlay::draw(&base.image, &scene)
        };
        let next = Pending {
            image,
            at: tick.at,
            seq: base.seq,
            scene,
        };
        if let Some(before) = pending.replace(next) {
            write(before, tick.at)?;
        }
    }
    let end = Duration::from_millis(end.load(Ordering::SeqCst));
    match pending {
        Some(last) => write(last, end)?,
        None => return Err(RecordError::NoFrames),
    }
    drop(encoder);
    let (width, height) = size.unwrap_or_default();
    Ok(Encoded {
        frames,
        width,
        height,
    })
}

/// A frame's pixels at the recording's size: the first frame's, at most [`MAX_SIDE`] a side,
/// which `size` keeps. `None` for a frame that does not decode.
fn decode(frame: &Latest, size: &mut Option<(u32, u32)>) -> Option<Decoded> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(frame.data.as_bytes())
        .ok()?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).ok()?;
    let (width, height) = *size.get_or_insert_with(|| fit(image.width(), image.height()));
    let image = if image.width() == width && image.height() == height {
        image.into_rgba8()
    } else {
        image.thumbnail_exact(width, height).into_rgba8()
    };
    let scale = if frame.page_width > 0.0 {
        f64::from(width) / frame.page_width
    } else {
        1.0
    };
    Some(Decoded {
        seq: frame.seq,
        image,
        scale,
    })
}

/// `width` × `height` shrunk to at most [`MAX_SIDE`] a side, its shape kept.
fn fit(width: u32, height: u32) -> (u32, u32) {
    let side = width.max(height).max(1);
    if side <= MAX_SIDE {
        return (width.max(1), height.max(1));
    }
    let shrink = |n: u32| {
        u32::try_from(u64::from(n) * u64::from(MAX_SIDE) / u64::from(side))
            .unwrap_or(MAX_SIDE)
            .max(1)
    };
    (shrink(width), shrink(height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ot_api::browser_modifiers::{CTRL, META, SHIFT};

    #[test]
    fn keys_show_as_typed_text_or_by_name() {
        let text = |s: &str| Some(Press::Text(s.to_owned()));
        let key = |s: &str| Some(Press::Key(s.to_owned()));
        assert_eq!(key_press("a", 0), text("a"));
        assert_eq!(key_press("A", SHIFT), text("A"));
        assert_eq!(key_press(" ", 0), text(" "));
        assert_eq!(key_press("k", META), key("Cmd+K"));
        assert_eq!(key_press("Tab", SHIFT), key("Shift+Tab"));
        assert_eq!(key_press("Enter", 0), key("Enter"));
        assert_eq!(key_press("Escape", 0), key("Esc"));
        assert_eq!(key_press("ArrowLeft", CTRL), key("Ctrl+Left"));
        assert_eq!(key_press("Shift", SHIFT), None);
        assert_eq!(key_press("Meta", META), None);
    }

    #[test]
    fn a_big_frame_is_shrunk_to_the_largest_side() {
        assert_eq!(fit(800, 600), (800, 600));
        assert_eq!(fit(2_560, 1_600), (1_280, 800));
        assert_eq!(fit(1_000, 3_000), (426, 1_280));
    }

    #[test]
    fn file_names_carry_the_utc_time() {
        assert_eq!(utc_stamp(0), "19700101-000000");
        // 2026-12-16 10:31:05 UTC.
        assert_eq!(utc_stamp(1_797_417_065), "20261216-103105");
    }

    /// A white `width` × `height` JPEG frame of a page `page_width` CSS pixels wide.
    fn frame(seq: u64, width: u32, height: u32, page_width: f64) -> Latest {
        let image = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([255, 255, 255, 255]),
        ));
        let mut bytes = std::io::Cursor::new(Vec::new());
        let written = image
            .to_rgb8()
            .write_to(&mut bytes, image::ImageFormat::Jpeg);
        assert!(written.is_ok());
        Latest {
            seq,
            data: base64::engine::general_purpose::STANDARD
                .encode(bytes.into_inner())
                .into(),
            page_width,
        }
    }

    #[test]
    fn ticks_are_written_as_a_gif_merging_unchanged_frames()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let temp = dir.path().join("out.gif");
        let (ticks, queue) = std::sync::mpsc::sync_channel(16);
        let tick = |ms: u64, frame: Latest, presses: Vec<Timed>| Tick {
            at: Duration::from_millis(ms),
            frame,
            presses,
        };
        let click = vec![Timed {
            at: Duration::from_millis(300),
            press: Press::Click { x: 20.0, y: 10.0 },
        }];
        // The same page three times, then clicked: two frames.
        ticks.send(tick(0, frame(1, 80, 40, 40.0), Vec::new()))?;
        ticks.send(tick(100, frame(1, 80, 40, 40.0), Vec::new()))?;
        ticks.send(tick(200, frame(1, 80, 40, 40.0), Vec::new()))?;
        ticks.send(tick(300, frame(1, 80, 40, 40.0), click))?;
        drop(ticks);
        let end = AtomicU64::new(400);
        let encoded = encode(&queue, &end, &temp).map_err(|err| format!("{err:?}"))?;
        assert_eq!((encoded.frames, encoded.width, encoded.height), (2, 80, 40));
        let bytes = std::fs::read(&temp)?;
        assert!(bytes.starts_with(b"GIF89a"));
        Ok(())
    }

    #[test]
    fn no_ticks_is_nothing_recorded() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let (ticks, queue) = std::sync::mpsc::sync_channel::<Tick>(1);
        drop(ticks);
        let encoded = encode(&queue, &AtomicU64::new(0), &dir.path().join("x.gif"));
        assert!(matches!(encoded, Err(RecordError::NoFrames)));
        Ok(())
    }
}
