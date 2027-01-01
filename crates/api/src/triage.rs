//! Wire types of `triage.prepare` (plan 01a2c5bb).

use ot_domain::Chat;
use serde::{Deserialize, Serialize};

/// A thread that is ready for the user to describe their problem in and send.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriagePrepared {
    /// The new thread. Nothing has run in it; its draft has the report and the playbook attached.
    pub chat: Chat,
    /// The folder the agent works in, with the report, the playbook and the source.
    pub folder: String,
    /// What the report says about the source.
    pub source: String,
    /// Whether there is any source to read.
    pub has_source: bool,
}
