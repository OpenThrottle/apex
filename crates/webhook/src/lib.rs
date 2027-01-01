//! Webhook intake as pure functions (plan 01a2a1b8, W8): no IO, no clock, no randomness. The caller
//! passes the time and the nonce, so every rule unit-tests without a daemon.
//!
//! - [`verify`]: the HMAC-SHA256 check for the `generic` and `github` presets, compared in constant
//!   time, with the timestamp window.
//! - [`render`]: a template's `{{payload.*}}` and `{{headers.*}}` become values that are stringified,
//!   redacted, truncated, defanged and wrapped in a per-delivery nonce tag, behind a fixed preamble.
//! - [`item`]: the same for the issue or pull request that started a run (plan a499dbeb).
//!
//! The access cap lives with the other unattended-run rules in `ot-automation`
//! (`effective_access`), where the store's fire applies it.

pub mod intake;
pub mod item;
pub mod render;
pub mod verify;

pub use intake::{
    DEDUPE_MEMORY_MILLIS, Facts, HOUR_MILLIS, MINUTE_MILLIS, RELAY_HOLD_MILLIS, Refusal, Screened,
    admit, condition_holds, effective_dedupe_key, relay_refusal, screen,
};
pub use item::{ItemData, PullRequestData, render_item_prompt};
pub use render::{
    MAX_TOTAL_CHARS, MAX_VALUE_CHARS, RenderInput, defang, event_headers, header_value,
    nonce_from_bytes, payload_value, preamble, redact_headers, redact_tokens, render_prompt,
    truncate,
};
pub use verify::{
    GENERIC_SIGNATURE_HEADER, GENERIC_TIMESTAMP_HEADER, GITHUB_SIGNATURE_HEADER, VerifyError,
    hmac_sha256, sign_generic, verify,
};
