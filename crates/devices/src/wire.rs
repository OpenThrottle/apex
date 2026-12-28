//! What `otd` and a device's helper say to each other: the simulator helper (`simulator/`) and the
//! server on an Android device (`android/DeviceServer.java`) speak the same.
//!
//! `otd` writes one line for each command, `<number> <command> <arguments>`:
//!
//! | Command | Arguments |
//! | --- | --- |
//! | `show` | The largest width and height of a frame in pixels, and the JPEG quality |
//! | `hide` | |
//! | `touch` | `down`, `move` or `up`, then `x` and `y` |
//! | `scroll` | `x` and `y`, then how far the content moves right and down |
//! | `key` | The platform's key code and its modifier bits; the key is pressed and let go |
//! | `button` | A button's name; simulators only, on Android a button is a `key` |
//! | `turn` | `left` or `right`: a quarter turn of the device |
//! | `text` | UTF-8 in base64 |
//! | `app` | Simulators only: answers the process of the app in front |
//! | `tree` | Simulators only: answers its accessibility tree, as JSON (`controls::ios::Tree`) |
//!
//! Positions and distances are fractions of the picture, whichever way up it is. The helper writes messages: a four-byte
//! big-endian length, then that many bytes, of which the first says what follows ([`Message`]).

use tokio::io::{AsyncRead, AsyncReadExt as _};

/// What a helper says when it is ready. A helper that says another number is from another version.
pub(crate) const VERSION: &str = "1";

pub(crate) const READY: u8 = b'R';
pub(crate) const FRAME: u8 = b'F';
pub(crate) const ANSWER: u8 = b'A';
/// An answer that has something to say.
pub(crate) const DATA: u8 = b'D';
pub(crate) const FATAL: u8 = b'X';

/// Far more than a full-size frame; a longer one means the stream is not ours.
const LONGEST: usize = 64 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Message {
    /// It takes commands now. Holds its [`VERSION`].
    Ready(String),
    Frame {
        width: u32,
        height: u32,
        jpeg: Vec<u8>,
    },
    /// How the command with this number went.
    Answer(u64, Result<(), String>),
    /// The command with this number went well, and this is what it asked for.
    Data(u64, String),
    /// Why it cannot go on. It exits next.
    Fatal(String),
}

/// The next message; none when the helper has closed its end.
pub(crate) async fn read(
    from: &mut (impl AsyncRead + Unpin + ?Sized),
) -> std::io::Result<Option<Message>> {
    let length = match from.read_u32().await {
        Ok(length) => length as usize,
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    };
    if length == 0 || length > LONGEST {
        return Err(strange("a message of an impossible length"));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body).await?;
    parse(&body).map(Some)
}

fn strange(what: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, what.to_owned())
}

fn parse(body: &[u8]) -> std::io::Result<Message> {
    let (kind, rest) = body
        .split_first()
        .ok_or_else(|| strange("an empty message"))?;
    let text = || String::from_utf8_lossy(rest).into_owned();
    match *kind {
        READY => Ok(Message::Ready(text())),
        FATAL => Ok(Message::Fatal(text())),
        FRAME => {
            let (width, rest) = rest
                .split_first_chunk()
                .ok_or_else(|| strange("a frame cut short"))?;
            let (height, jpeg) = rest
                .split_first_chunk()
                .ok_or_else(|| strange("a frame cut short"))?;
            Ok(Message::Frame {
                width: u32::from_be_bytes(*width),
                height: u32::from_be_bytes(*height),
                jpeg: jpeg.to_vec(),
            })
        }
        DATA => {
            let text = text();
            let (number, said) = text
                .split_once(' ')
                .and_then(|(number, said)| Some((number.parse().ok()?, said)))
                .ok_or_else(|| strange("an answer without a number"))?;
            Ok(Message::Data(number, said.to_owned()))
        }
        ANSWER => {
            let text = text();
            let (number, said) = match text.split_once(' ') {
                Some((number, said)) => (number, Err(said.to_owned())),
                None => (text.as_str(), Ok(())),
            };
            let number = number
                .parse()
                .map_err(|_| strange("an answer without a number"))?;
            Ok(Message::Answer(number, said))
        }
        _ => Err(strange("a message of an unknown kind")),
    }
}

/// A message's bytes.
pub(crate) fn message(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let length = 1 + parts.iter().map(|part| part.len()).sum::<usize>();
    let mut bytes = Vec::with_capacity(4 + length);
    bytes.extend_from_slice(&u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes());
    bytes.push(kind);
    for part in parts {
        bytes.extend_from_slice(part);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn messages_read_back() {
        let bytes = [
            message(READY, &[b"1"]),
            message(
                FRAME,
                &[&450_u32.to_be_bytes(), &1000_u32.to_be_bytes(), b"jpeg"],
            ),
            message(ANSWER, &[b"7"]),
            message(ANSWER, &[b"8 it said no"]),
            message(DATA, &[b"9 {\"a\": 1}"]),
            message(FATAL, &[b"gone"]),
        ]
        .concat();
        let mut from = bytes.as_slice();
        let mut all = Vec::new();
        while let Some(message) = read(&mut from).await.expect("reads") {
            all.push(message);
        }
        assert_eq!(
            all,
            [
                Message::Ready("1".to_owned()),
                Message::Frame {
                    width: 450,
                    height: 1000,
                    jpeg: b"jpeg".to_vec()
                },
                Message::Answer(7, Ok(())),
                Message::Answer(8, Err("it said no".to_owned())),
                Message::Data(9, "{\"a\": 1}".to_owned()),
                Message::Fatal("gone".to_owned()),
            ]
        );
    }

    #[tokio::test]
    async fn bytes_that_are_no_message_are_refused() {
        for bytes in [
            &b"\0\0\0\0"[..],
            b"WARNING: linker",
            b"\0\0\0\x02Fx",
            b"\0\0\0\x02?x",
            b"\0\0\0\x02Ax",
        ] {
            assert!(read(&mut &bytes[..]).await.is_err(), "{bytes:?}");
        }
    }
}
