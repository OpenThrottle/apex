//! The updater's read side (OT plan 01a2a1c2): which release a track offers, and a download of its
//! asset checked against a signed `SHA256SUMS`.
//!
//! * [`Feed`] reads GitHub Releases. Stable is the newest release that is not a prerelease; Nightly
//!   is the newest release of all, prereleases included. It honours `ETag`, and a rate limit or no
//!   network comes back as a [`FeedError`] value.
//! * [`select`] decides what to offer: only a newer version, or an older one only when asked for
//!   ("Switch now", moving from Nightly to Stable).
//! * [`Feed::resolve`] reads `release.json` for a platform's assets and [`Feed::download`] streams
//!   one to a temp file, checking its size, its SHA-256 and the signature on `SHA256SUMS` against the
//!   compiled-in public key. A failed check deletes the file.
//!
//! Nothing here installs anything, and the caller passes the HTTP client.

mod download;
mod feed;
mod manifest;
mod sums;
mod version;

pub use download::DownloadError;
pub use feed::{Feed, FeedError, Fetched, Release, ReleaseAsset, Selection, Track, select};
pub use manifest::{Asset, AssetKind, Platform, Update};
pub use sums::{PUBLIC_KEY, Sums, VerifyError};
pub use version::{Version, VersionError};
