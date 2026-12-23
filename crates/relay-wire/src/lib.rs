//! The wire format between `otd`, a client and `ot-relay`, and the bookkeeping of one relay account
//! (plan 01a2a1cb, R2; it amends ADR-15).
//!
//! The relay is a **blind splice**. `otd` keeps one outbound WebSocket to the account's Durable
//! Object; a client dials the same account; the relay pipes bytes between them. The two run the
//! pinned TLS session *inside* the splice, so what crosses the relay is ciphertext. Nothing here
//! parses, decrypts or even looks at a payload: [`Hub`] counts bytes and frames, nothing else.
//! There is no key in this crate and none in the relay that could read a payload.
//!
//! This crate has no IO and no crypto, so the Worker (WebAssembly), `otd` and the in-process
//! stand-in used by tests all share one implementation of the framing and the caps. Checking a
//! signature is left to the caller (the Worker uses its own Ed25519; tests use `ring`).
//!
//! # Protocol
//!
//! `otd` connects to `/o/<account>`. The relay sends a text message `{"challenge":"<hex>"}`;
//! `otd` answers `{"publicKey":"<hex>","signature":"<hex>"}`, an Ed25519 signature over
//! [`challenge_message`]; the relay checks that [`account_id`] of the key is the path's account
//! (and, after the first time, the key it has kept for the account), then sends `{"ok":true}`.
//! From then on only binary messages travel, each one [`Frame`].
//!
//! A client connects to `/c/<account>`. Its binary messages are the bytes of its TLS session, in
//! order and in any chunking; the relay opens a stream towards `otd` ([`FrameKind::Open`]) and
//! carries them as [`FrameKind::Data`] frames.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The largest payload of one [`Frame`]. A longer run of bytes is split.
pub const MAX_PAYLOAD: usize = 32 * 1024;
/// A frame's header: its kind and its stream.
pub const HEADER_LEN: usize = 5;
/// Streams open at once, per account.
pub const MAX_STREAMS: usize = 16;
/// New streams per minute, per account.
pub const MAX_OPENS_PER_MINUTE: u32 = 60;
/// Bytes either way per day, per account: 2 GiB.
pub const MAX_BYTES_PER_DAY: u64 = 2 * 1024 * 1024 * 1024;
/// An account `otd` has not connected as for this long is dropped.
pub const IDLE_DAYS: u64 = 30;

const MINUTE_MS: u64 = 60 * 1000;
const DAY_MS: u64 = 24 * 60 * MINUTE_MS;

/// The account for a public key: the first 16 bytes of its SHA-256, as 32 lower-case hex digits.
#[must_use]
pub fn account_id(public_key: &[u8]) -> String {
    to_hex(&Sha256::digest(public_key)[..16])
}

/// Whether `text` could be an account id.
#[must_use]
pub fn is_account_id(text: &str) -> bool {
    text.len() == 32 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What `otd` signs to prove it holds the account's key: a label, the account and the relay's
/// nonce, so a signature made for one relay challenge is good for no other thing.
#[must_use]
pub fn challenge_message(account: &str, nonce: &[u8]) -> Vec<u8> {
    let mut message = b"openthrottle-relay-v1\0".to_vec();
    message.extend_from_slice(account.as_bytes());
    message.push(0);
    message.extend_from_slice(nonce);
    message
}

/// The relay's first message to `otd`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Challenge {
    /// Random bytes, hex.
    pub challenge: String,
}

/// `otd`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// The Ed25519 public key, hex.
    pub public_key: String,
    /// The signature over [`challenge_message`], hex.
    pub signature: String,
}

impl Hello {
    /// The public key if it hashes to `account`; the caller then checks the signature.
    #[must_use]
    pub fn key_for(&self, account: &str) -> Option<Vec<u8>> {
        let key = from_hex(&self.public_key)?;
        (account_id(&key) == account).then_some(key)
    }
}

/// The relay's last handshake message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    pub ok: bool,
}

/// Lower-case hex.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The bytes of a hex string, or `None` when it is not one.
#[must_use]
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// What a frame says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// Relay to `otd`: a client connected; a new stream.
    Open = 1,
    /// Either way: bytes of the stream.
    Data = 2,
    /// Either way: the stream is over.
    Close = 3,
}

/// One message on `otd`'s socket: a stream's bytes, opening or end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub stream: u32,
    pub payload: Vec<u8>,
}

/// Why bytes were not a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    Short,
    UnknownKind,
    TooLong,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Short => "a frame shorter than its header",
            Self::UnknownKind => "a frame of an unknown kind",
            Self::TooLong => "a frame longer than the limit",
        })
    }
}

impl std::error::Error for FrameError {}

impl Frame {
    #[must_use]
    pub fn open(stream: u32) -> Self {
        Self {
            kind: FrameKind::Open,
            stream,
            payload: Vec::new(),
        }
    }

    #[must_use]
    pub fn data(stream: u32, payload: Vec<u8>) -> Self {
        Self {
            kind: FrameKind::Data,
            stream,
            payload,
        }
    }

    #[must_use]
    pub fn close(stream: u32) -> Self {
        Self {
            kind: FrameKind::Close,
            stream,
            payload: Vec::new(),
        }
    }

    /// `[kind: u8][stream: u32 big endian][payload]`.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER_LEN + self.payload.len());
        bytes.push(self.kind as u8);
        bytes.extend_from_slice(&self.stream.to_be_bytes());
        bytes.extend_from_slice(&self.payload);
        bytes
    }

    /// Read one frame from a binary message.
    ///
    /// # Errors
    /// A message that is too short, of an unknown kind, or longer than [`MAX_PAYLOAD`].
    pub fn decode(bytes: &[u8]) -> Result<Self, FrameError> {
        let (header, payload) = bytes
            .split_at_checked(HEADER_LEN)
            .ok_or(FrameError::Short)?;
        let kind = match header[0] {
            1 => FrameKind::Open,
            2 => FrameKind::Data,
            3 => FrameKind::Close,
            _ => return Err(FrameError::UnknownKind),
        };
        if payload.len() > MAX_PAYLOAD {
            return Err(FrameError::TooLong);
        }
        Ok(Self {
            kind,
            stream: u32::from_be_bytes([header[1], header[2], header[3], header[4]]),
            payload: payload.to_vec(),
        })
    }
}

/// What the caller of [`Hub`] must now do. The hub does no IO itself.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Send this frame on `otd`'s socket.
    ToOtd(Frame),
    /// Send these bytes to the client of `stream`, as one binary message.
    ToClient { stream: u32, data: Vec<u8> },
    /// Close the client of `stream`.
    CloseClient { stream: u32, reason: &'static str },
}

/// Why a client was not let in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `otd` is not connected.
    Offline,
    /// [`MAX_STREAMS`] clients are connected.
    TooManyStreams,
    /// [`MAX_OPENS_PER_MINUTE`] reached.
    TooFast,
    /// [`MAX_BYTES_PER_DAY`] reached.
    OverBytes,
}

impl Refusal {
    /// A short reason, safe to show.
    #[must_use]
    pub fn reason(self) -> &'static str {
        match self {
            Self::Offline => "this Mac is not connected to the relay",
            Self::TooManyStreams => "too many connections to this Mac through the relay",
            Self::TooFast => "too many new connections through the relay in a minute",
            Self::OverBytes => "this Mac has used its relay allowance for today",
        }
    }
}

/// One relay account: whether `otd` is connected, the open streams and the caps. The Durable
/// Object holds one; so does the test stand-in. Times are milliseconds from any fixed origin.
#[derive(Debug)]
pub struct Hub {
    online: bool,
    streams: HashMap<u32, ()>,
    next: u32,
    opens: u32,
    opens_since: u64,
    bytes: u64,
    bytes_since: u64,
    last_seen: u64,
}

impl Hub {
    #[must_use]
    pub fn new(now: u64) -> Self {
        Self {
            online: false,
            streams: HashMap::new(),
            next: 1,
            opens: 0,
            opens_since: now,
            bytes: 0,
            bytes_since: now,
            last_seen: now,
        }
    }

    /// Whether `otd` is connected.
    #[must_use]
    pub fn online(&self) -> bool {
        self.online
    }

    /// Streams open now.
    #[must_use]
    pub fn open_streams(&self) -> usize {
        self.streams.len()
    }

    /// `otd` finished the handshake. A connection it replaces took its streams with it.
    pub fn otd_connected(&mut self, now: u64) -> Vec<Action> {
        let gone = self.close_all("this Mac reconnected");
        self.online = true;
        self.last_seen = now;
        gone
    }

    /// `otd`'s socket closed: every client goes with it.
    pub fn otd_disconnected(&mut self, now: u64) -> Vec<Action> {
        self.online = false;
        self.last_seen = now;
        self.close_all("this Mac went offline")
    }

    fn close_all(&mut self, reason: &'static str) -> Vec<Action> {
        let mut streams: Vec<u32> = self.streams.drain().map(|(id, ())| id).collect();
        streams.sort_unstable();
        streams
            .into_iter()
            .map(|stream| Action::CloseClient { stream, reason })
            .collect()
    }

    /// A client connected.
    ///
    /// # Errors
    /// Why it is refused, with the caps and `otd` being offline.
    pub fn client_open(&mut self, now: u64) -> Result<(u32, Vec<Action>), Refusal> {
        if !self.online {
            return Err(Refusal::Offline);
        }
        if now.saturating_sub(self.opens_since) >= MINUTE_MS {
            self.opens = 0;
            self.opens_since = now;
        }
        self.roll_bytes(now);
        if self.bytes >= MAX_BYTES_PER_DAY {
            return Err(Refusal::OverBytes);
        }
        if self.streams.len() >= MAX_STREAMS {
            return Err(Refusal::TooManyStreams);
        }
        if self.opens >= MAX_OPENS_PER_MINUTE {
            return Err(Refusal::TooFast);
        }
        self.opens += 1;
        let stream = self.next;
        self.next = self.next.wrapping_add(1).max(1);
        self.streams.insert(stream, ());
        Ok((stream, vec![Action::ToOtd(Frame::open(stream))]))
    }

    /// Bytes from a client's socket, to `otd`, in frames of at most [`MAX_PAYLOAD`].
    pub fn client_data(&mut self, stream: u32, data: &[u8], now: u64) -> Vec<Action> {
        if !self.streams.contains_key(&stream) {
            return Vec::new();
        }
        if !self.count(data.len(), now) {
            return self.end(stream, "this Mac has used its relay allowance for today");
        }
        data.chunks(MAX_PAYLOAD)
            .map(|chunk| Action::ToOtd(Frame::data(stream, chunk.to_vec())))
            .collect()
    }

    /// A client's socket closed.
    pub fn client_closed(&mut self, stream: u32) -> Vec<Action> {
        if self.streams.remove(&stream).is_some() {
            vec![Action::ToOtd(Frame::close(stream))]
        } else {
            Vec::new()
        }
    }

    /// A frame from `otd`. One for a stream that is not open is dropped; `Open` from `otd` is a
    /// protocol error and is dropped too.
    pub fn otd_frame(&mut self, frame: Frame, now: u64) -> Vec<Action> {
        self.last_seen = now;
        match frame.kind {
            FrameKind::Open => Vec::new(),
            FrameKind::Data => {
                if !self.streams.contains_key(&frame.stream) {
                    return Vec::new();
                }
                if !self.count(frame.payload.len(), now) {
                    let stream = frame.stream;
                    let mut actions = self.end(stream, "this Mac has used its relay allowance");
                    actions.push(Action::ToOtd(Frame::close(stream)));
                    return actions;
                }
                vec![Action::ToClient {
                    stream: frame.stream,
                    data: frame.payload,
                }]
            }
            FrameKind::Close => {
                if self.streams.remove(&frame.stream).is_some() {
                    vec![Action::CloseClient {
                        stream: frame.stream,
                        reason: "closed",
                    }]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn end(&mut self, stream: u32, reason: &'static str) -> Vec<Action> {
        self.streams.remove(&stream);
        vec![
            Action::ToOtd(Frame::close(stream)),
            Action::CloseClient { stream, reason },
        ]
    }

    fn roll_bytes(&mut self, now: u64) {
        if now.saturating_sub(self.bytes_since) >= DAY_MS {
            self.bytes = 0;
            self.bytes_since = now;
        }
    }

    /// Count `len` bytes against today's allowance. False when it is spent.
    fn count(&mut self, len: usize, now: u64) -> bool {
        self.roll_bytes(now);
        self.bytes = self.bytes.saturating_add(len as u64);
        self.bytes <= MAX_BYTES_PER_DAY
    }

    /// Whether `otd` has not been here for [`IDLE_DAYS`], and the account should be forgotten.
    #[must_use]
    pub fn expired(&self, now: u64) -> bool {
        !self.online && now.saturating_sub(self.last_seen) >= IDLE_DAYS * DAY_MS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_round_trips_and_a_bad_one_is_refused() {
        let frame = Frame::data(7, vec![1, 2, 3]);
        assert_eq!(Frame::decode(&frame.encode()), Ok(frame));
        assert_eq!(Frame::decode(&[2, 0, 0]), Err(FrameError::Short));
        assert_eq!(
            Frame::decode(&[9, 0, 0, 0, 1]),
            Err(FrameError::UnknownKind)
        );
        let mut long = vec![2, 0, 0, 0, 1];
        long.resize(HEADER_LEN + MAX_PAYLOAD + 1, 0);
        assert_eq!(Frame::decode(&long), Err(FrameError::TooLong));
    }

    #[test]
    fn an_account_is_the_hash_of_its_key_and_a_hello_must_match() {
        let key = [7u8; 32];
        let account = account_id(&key);
        assert!(is_account_id(&account));
        let hello = Hello {
            public_key: to_hex(&key),
            signature: String::new(),
        };
        assert_eq!(hello.key_for(&account), Some(key.to_vec()));
        assert_eq!(hello.key_for(&account_id(&[8u8; 32])), None);
        assert_eq!(from_hex("zz"), None);
    }

    #[test]
    fn the_signed_message_names_the_account_and_the_nonce() {
        let a = challenge_message("aa", b"n1");
        assert_ne!(a, challenge_message("bb", b"n1"));
        assert_ne!(a, challenge_message("aa", b"n2"));
    }

    #[test]
    fn a_client_is_refused_while_otd_is_offline_and_let_in_after() {
        let mut hub = Hub::new(0);
        assert_eq!(hub.client_open(0).unwrap_err(), Refusal::Offline);
        assert!(hub.otd_connected(0).is_empty());
        let (stream, actions) = hub.client_open(1).expect("open");
        assert_eq!(actions, vec![Action::ToOtd(Frame::open(stream))]);
    }

    #[test]
    fn bytes_are_split_into_frames_and_never_looked_at() {
        let mut hub = Hub::new(0);
        hub.otd_connected(0);
        let (stream, _) = hub.client_open(0).expect("open");
        let data = vec![0xAB; MAX_PAYLOAD * 2 + 10];
        let actions = hub.client_data(stream, &data, 0);
        assert_eq!(actions.len(), 3);
        let back = hub.otd_frame(Frame::data(stream, vec![1, 2]), 0);
        assert_eq!(
            back,
            vec![Action::ToClient {
                stream,
                data: vec![1, 2]
            }]
        );
        // A stream that is not open gets nothing.
        assert!(hub.otd_frame(Frame::data(99, vec![1]), 0).is_empty());
        assert!(hub.client_data(99, &[1], 0).is_empty());
    }

    #[test]
    fn concurrent_streams_are_capped() {
        let mut hub = Hub::new(0);
        hub.otd_connected(0);
        for _ in 0..MAX_STREAMS {
            hub.client_open(0).expect("open");
        }
        assert_eq!(hub.client_open(0).unwrap_err(), Refusal::TooManyStreams);
        // A closed stream makes room.
        assert_eq!(hub.client_closed(1), vec![Action::ToOtd(Frame::close(1))]);
        hub.client_open(0).expect("room again");
    }

    #[test]
    fn opens_are_rate_limited_per_minute() {
        let mut hub = Hub::new(0);
        hub.otd_connected(0);
        for _ in 0..MAX_OPENS_PER_MINUTE {
            let (stream, _) = hub.client_open(0).expect("open");
            hub.client_closed(stream);
        }
        assert_eq!(hub.client_open(1).unwrap_err(), Refusal::TooFast);
        hub.client_open(MINUTE_MS).expect("a new minute");
    }

    #[test]
    fn the_daily_byte_cap_ends_the_stream_and_refuses_new_ones() {
        let mut hub = Hub::new(0);
        hub.otd_connected(0);
        let (stream, _) = hub.client_open(0).expect("open");
        hub.bytes = MAX_BYTES_PER_DAY - 1;
        let actions = hub.client_data(stream, &[0; 10], 0);
        assert!(matches!(actions[1], Action::CloseClient { .. }));
        assert_eq!(hub.open_streams(), 0);
        assert_eq!(hub.client_open(0).unwrap_err(), Refusal::OverBytes);
        hub.client_open(DAY_MS).expect("a new day");
    }

    #[test]
    fn going_offline_closes_every_client_and_an_idle_account_expires() {
        let mut hub = Hub::new(0);
        hub.otd_connected(0);
        hub.client_open(0).expect("open");
        hub.client_open(0).expect("open");
        assert_eq!(hub.otd_disconnected(5).len(), 2);
        assert!(!hub.expired(5 + 29 * DAY_MS));
        assert!(hub.expired(5 + 30 * DAY_MS));
        hub.otd_connected(6);
        assert!(!hub.expired(6 + 400 * DAY_MS), "online is never idle");
    }
}
