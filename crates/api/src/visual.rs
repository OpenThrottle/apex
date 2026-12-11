//! Wire types for kept visual HTML (plan 01a2344c).

use serde::{Deserialize, Serialize};

/// What `visual.record` returns: the id the visual's HTML is kept under, for the `show_visual`
/// result to name (`ot-visual:<id>`, see [`ot_domain::visual_record_ref`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedVisual {
    pub id: String,
}
