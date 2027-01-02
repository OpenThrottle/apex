//! Agent usage from the agent CLIs' own local transcripts (plan ed3dae8b).
//!
//! A [`TranscriptReader`] per CLI ([`ClaudeReader`], [`CodexReader`]) turns transcript lines into
//! [`UsageEntry`](ot_store::domain::UsageEntry)s, keeping only usage fields. The [`UsageScanner`]
//! runs them incrementally as the `usage_scan` job, and [`Pricing`] estimates a call's cost at list
//! price where the CLI reports none. Each reader also pulls skill calls and the outcomes skills
//! report out of the same lines (plan 01a25698), as [`SkillEvent`](ot_store::domain::SkillEvent)s
//! holding names only. Sits beside `loop` and `chat`, over `store` and `jobs`, and depends on
//! neither sibling.

mod claude;
mod codex;
mod pricing;
mod reader;
mod scan;
mod skills;
mod window;

pub use claude::{CLAUDE, ClaudeReader};
pub use codex::{CODEX, CodexReader};
pub use pricing::{CallCounts, CallTokens, ModelPrice, Pricing, Rates};
pub use reader::{FileContext, TranscriptReader};
pub use scan::{ScanReport, USAGE_SCAN, UsageError, UsageQueue, UsageScanner, price_at_list};
pub use window::{
    DatedWindow, LocalWindow, dated_window, dated_window_here, last_local_days,
    last_local_days_here, local_days, local_days_here, local_window, local_window_now,
};
