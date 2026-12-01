//! The per-table report: v1 row count, rows imported, rows skipped and why.

use std::collections::BTreeMap;
use std::fmt;

/// One table's outcome. `v1 == imported + merged + skipped` holds for every table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableSummary {
    /// The v1 table (or, for embeddings, the v1 table the vectors come from).
    pub table: &'static str,
    /// Rows v1 holds, soft-deleted ones included.
    pub v1: usize,
    /// Rows written (inserted or updated) in v2.
    pub imported: usize,
    /// Rows folded into another imported row because both are the same thing in v2.
    pub merged: usize,
    /// Rows left out, by reason.
    pub skipped: BTreeMap<String, usize>,
    /// What the v2 side wrote, when it is not one row per imported row.
    pub detail: Option<String>,
    /// Things the importer did that v1 did not have, or could not carry as it was.
    pub warnings: Vec<String>,
}

impl TableSummary {
    #[must_use]
    pub fn new(table: &'static str, v1: usize) -> Self {
        Self {
            table,
            v1,
            ..Self::default()
        }
    }

    pub fn skip(&mut self, reason: impl Into<String>) {
        *self.skipped.entry(reason.into()).or_default() += 1;
    }

    #[must_use]
    pub fn skipped_total(&self) -> usize {
        self.skipped.values().sum()
    }
}

/// The whole import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub tables: Vec<TableSummary>,
}

impl Summary {
    #[must_use]
    pub fn table(&self, name: &str) -> Option<&TableSummary> {
        self.tables.iter().find(|table| table.table == name)
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{:<24} {:>8} {:>9} {:>7} {:>8}",
            "v1 table", "v1 rows", "imported", "merged", "skipped"
        )?;
        for table in &self.tables {
            writeln!(
                f,
                "{:<24} {:>8} {:>9} {:>7} {:>8}",
                table.table,
                table.v1,
                table.imported,
                table.merged,
                table.skipped_total()
            )?;
            if let Some(detail) = &table.detail {
                writeln!(f, "    {detail}")?;
            }
            for (reason, count) in &table.skipped {
                writeln!(f, "    skipped {count:>6}  {reason}")?;
            }
            for warning in &table.warnings {
                writeln!(f, "    warning: {warning}")?;
            }
        }
        Ok(())
    }
}
