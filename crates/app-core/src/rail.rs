//! The rail: a left-hand list of rows under optional group headers, with the current row
//! highlighted. It is generic on purpose: the plan's task rail (`plan_rail.rs`) feeds it tasks
//! grouped by wave, and the Issues UI can feed it issues grouped by status. A screen maps its own
//! data into a [`RailView`]; the UI component draws it and calls back with a row's id.

use crate::common::Tone;
use crate::issues::IssueStateIcon;

/// A rail, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RailView {
    pub groups: Vec<RailGroupView>,
}

impl RailView {
    /// The number of rows in every group.
    #[must_use]
    pub fn row_count(&self) -> usize {
        self.groups.iter().map(|g| g.rows.len()).sum()
    }

    /// Whether there is nothing to show.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.row_count() == 0
    }
}

/// A run of rows. With no `header` the rows are ungrouped.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RailGroupView {
    /// "Wave 2", "In progress".
    pub header: Option<String>,
    /// A one-line note beside the header: "Done", "2 of 5 done", "Waits on wave 3".
    pub note: Option<String>,
    pub rows: Vec<RailRowView>,
}

/// One row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RailRowView {
    /// What the host screen gets back when the row is clicked.
    pub id: String,
    /// The colour of the status dot.
    pub tone: Tone,
    /// A state icon drawn in place of the status dot, in `tone`; `None` draws the dot.
    pub icon: Option<IssueStateIcon>,
    /// A key or position: "4", "#128".
    pub key: String,
    pub title: String,
    /// "Done", "Stalled"; `None` for a row with nothing to say.
    pub status: Option<String>,
    /// The current row.
    pub selected: bool,
}
