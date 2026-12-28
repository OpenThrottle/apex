use std::time::Duration;

use super::*;
use crate::fake::{SCREEN, SCREEN_SIZE};
use crate::wire::message;

/// A stream as Simlock sends it: H.264 in the High profile, 120 × 260, six pictures of ffmpeg's `testsrc2`.
const VIDEO: &[u8] = include_bytes!("../../fixtures/simlock_h264.bin");

fn show(width: u32, height: u32) -> Show {
    Show {
        width,
        height,
        quality: 80,
    }
}

fn start(show: Show) -> (mpsc::Sender<Result<Vec<u8>, String>>, Pictures) {
    let (send, incoming) = mpsc::channel(64);
    (send, Pictures::start(incoming, show))
}

async fn next(pictures: &mut Pictures) -> Result<Jpeg, String> {
    let changed = tokio::time::timeout(Duration::from_secs(20), pictures.newest.changed());
    changed.await.expect("in time").expect("drawn");
    let newest = pictures.newest.borrow_and_update().clone();
    newest.expect("a frame")
}

#[tokio::test]
async fn video_becomes_frames_of_the_size_that_is_wanted() {
    let (send, mut pictures) = start(show(1000, 130));
    // However it is cut up on its way.
    for piece in VIDEO.chunks(700) {
        send.send(Ok(piece.to_vec())).await.expect("is taken");
    }
    let frame = next(&mut pictures).await.expect("a frame");
    assert_eq!((frame.width, frame.height), (60, 130));
    let picture = image::load_from_memory(&frame.data).expect("a JPEG");
    assert_eq!((picture.width(), picture.height()), (60, 130));
    // The test picture has bars of every colour.
    let pixels = picture.into_rgb8();
    let has = |wanted: fn(&image::Rgb<u8>) -> bool| pixels.pixels().any(wanted);
    assert!(has(|p| p[0] > 180 && p[1] < 90 && p[2] < 90), "red");
    assert!(has(|p| p[2] > 180 && p[0] < 90 && p[1] < 90), "blue");

    // The screen stands still, and a viewer wants it larger, but never larger than it is.
    pictures.show(show(4000, 4000)).await;
    loop {
        let frame = next(&mut pictures).await.expect("a frame");
        if (frame.width, frame.height) == (120, 260) {
            break;
        }
    }
}

#[tokio::test]
async fn jpeg_pictures_are_passed_on_and_made_smaller_when_asked() {
    let meta = message(
        META,
        &[br#"{"codec":"mjpeg","width":390,"height":844,"fps":60}"#],
    );
    let (send, mut pictures) = start(show(4000, 4000));
    let both = [meta, message(DELTA, &[SCREEN])].concat();
    send.send(Ok(both)).await.expect("is taken");
    let frame = next(&mut pictures).await.expect("a frame");
    assert_eq!((frame.width, frame.height), SCREEN_SIZE);
    assert_eq!(frame.data, SCREEN);
    pictures.show(show(195, 4000)).await;
    let frame = next(&mut pictures).await.expect("a frame");
    assert_eq!((frame.width, frame.height), (195, 422));
}

#[tokio::test]
async fn the_end_of_a_stream_says_why() {
    let end = |reason: &str| message(ENDED, &[format!("{{\"reason\":\"{reason}\"}}").as_bytes()]);
    for (bytes, why) in [
        (end("expired"), "its lease ran out"),
        (end("explicit"), "it was returned to the pool"),
        (end("moved"), "the pool ended its stream"),
        (b"HTTP/1.1 200 OK".to_vec(), "its stream could not be read"),
        (Vec::new(), "the connection to the pool ended"),
    ] {
        let (send, mut pictures) = start(show(100, 100));
        send.send(Ok(bytes)).await.expect("is taken");
        drop(send);
        assert_eq!(next(&mut pictures).await, Err(why.to_owned()));
    }
}

#[test]
fn a_record_that_is_no_h264_is_refused() {
    for record in [
        &b""[..],
        b"\x01\x64\x00\x1e\xff\xe1\x00\x09\x67",
        b"\x01\x64\x00\x1e\xfc\xe0\x00",
    ] {
        assert_eq!(parameters(record), None, "{record:?}");
    }
    assert_eq!(units(&[0, 0, 0, 9, 1], &mut Vec::new()), None);
}
