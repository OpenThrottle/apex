//! Keeping what the model does not know.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A value of a known shape `T`, or the raw JSON of one this model does not know yet.
///
/// Every tagged enum in the stream model is wrapped in this, so a CLI release that adds an event,
/// a content block or a delta parses fine and keeps its data; tests then report the unknowns
/// instead of a parse failure at runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Open<T> {
    Known(T),
    Unknown(Value),
}

impl<T> Open<T> {
    /// The known value, if it is one.
    pub const fn known(&self) -> Option<&T> {
        match self {
            Self::Known(value) => Some(value),
            Self::Unknown(_) => None,
        }
    }
}
