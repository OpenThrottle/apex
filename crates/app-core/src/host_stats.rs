//! Thread details' **Machine** section (OT plan 01a2a1c2): CPU, memory with its pressure, load
//! and the disks of the machine the thread's daemon runs on, as text both UIs only draw. A thread
//! on a linked machine shows that machine's readings.
//!
//! The app follows `host.subscribe` only while the section is on screen, so the daemon samples at
//! its busy cadence only then.

use ot_client::{HostDisk, HostStats, MemoryPressure};

use crate::automation_worktrees::format_bytes;
use crate::common::Tone;

/// The section's heading.
pub const MACHINE_TITLE: &str = "Machine";

/// One label and value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineStatRowView {
    pub label: String,
    pub value: String,
    pub tone: Tone,
}

/// One disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineStatDiskView {
    pub mount_point: String,
    /// "120.0 GB free of 460.0 GB".
    pub value: String,
    /// "Data folder", "Worktrees" or both; none for any other disk.
    pub holds: Option<String>,
}

/// The section, ready to draw.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MachineStatsView {
    /// "Machine", or "Machine · Studio" for a linked machine.
    pub title: String,
    pub rows: Vec<MachineStatRowView>,
    pub disks: Vec<MachineStatDiskView>,
}

/// The readings the app is following: of the linked machine `environment`, or of its own
/// daemon's machine.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HostWatch {
    pub environment: Option<String>,
    pub stats: Option<HostStats>,
}

fn row(label: &str, value: String, tone: Tone) -> MachineStatRowView {
    MachineStatRowView {
        label: label.to_owned(),
        value,
        tone,
    }
}

fn disk(disk: &HostDisk) -> MachineStatDiskView {
    let holds = match (disk.holds_data, disk.holds_worktrees) {
        (true, true) => Some("Data folder and worktrees"),
        (true, false) => Some("Data folder"),
        (false, true) => Some("Worktrees"),
        (false, false) => None,
    };
    MachineStatDiskView {
        mount_point: disk.mount_point.clone(),
        value: format!(
            "{} free of {}",
            format_bytes(disk.free_bytes),
            format_bytes(disk.total_bytes)
        ),
        holds: holds.map(str::to_owned),
    }
}

/// The section for one reading; `environment` names a linked machine.
#[must_use]
pub fn build(stats: &HostStats, environment: Option<&str>) -> MachineStatsView {
    let (pressure, tone) = match stats.memory.pressure {
        MemoryPressure::Normal => ("Normal", Tone::Neutral),
        MemoryPressure::Warning => ("High", Tone::Warning),
        MemoryPressure::Critical => ("Critical", Tone::Danger),
    };
    let cpu = &stats.cpu;
    let rows = vec![
        row(
            "CPU",
            format!("{:.0}% of {} cores", cpu.usage_percent, cpu.cores),
            Tone::Neutral,
        ),
        row(
            "Memory",
            format!(
                "{} of {}",
                format_bytes(stats.memory.used_bytes),
                format_bytes(stats.memory.total_bytes)
            ),
            Tone::Neutral,
        ),
        row("Memory pressure", pressure.to_owned(), tone),
        row(
            "Load (1, 5, 15 min)",
            format!("{:.1} · {:.1} · {:.1}", cpu.load1, cpu.load5, cpu.load15),
            Tone::Neutral,
        ),
    ];
    MachineStatsView {
        title: environment.map_or_else(
            || MACHINE_TITLE.to_owned(),
            |name| format!("{MACHINE_TITLE} · {name}"),
        ),
        rows,
        disks: stats.disks.iter().map(disk).collect(),
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;
    use ot_client::{HostCpu, HostMemory};

    use super::*;

    #[test]
    fn readings_become_rows_with_the_folders_disks_marked() {
        let gb = 1024 * 1024 * 1024;
        let stats = HostStats {
            sampled_at: UnixMillis(0),
            memory: HostMemory {
                total_bytes: 32 * gb,
                used_bytes: 20 * gb,
                available_bytes: 12 * gb,
                pressure: MemoryPressure::Warning,
            },
            cpu: HostCpu {
                cores: 10,
                usage_percent: 23.4,
                load1: 3.21,
                load5: 2.8,
                load15: 2.5,
            },
            disks: vec![
                HostDisk {
                    mount_point: "/".to_owned(),
                    total_bytes: 460 * gb,
                    free_bytes: 120 * gb,
                    holds_data: true,
                    holds_worktrees: true,
                },
                HostDisk {
                    mount_point: "/Volumes/Spare".to_owned(),
                    total_bytes: 100 * gb,
                    free_bytes: 90 * gb,
                    holds_data: false,
                    holds_worktrees: false,
                },
            ],
            runs: Vec::new(),
            gates: 0,
        };
        let view = build(&stats, Some("Studio"));
        assert_eq!(view.title, "Machine · Studio");
        let values: Vec<&str> = view.rows.iter().map(|r| r.value.as_str()).collect();
        assert_eq!(
            values,
            [
                "23% of 10 cores",
                "20.0 GB of 32.0 GB",
                "High",
                "3.2 · 2.8 · 2.5"
            ]
        );
        assert_eq!(view.rows[2].tone, Tone::Warning);
        assert_eq!(view.disks[0].value, "120.0 GB free of 460.0 GB");
        assert_eq!(
            view.disks[0].holds.as_deref(),
            Some("Data folder and worktrees")
        );
        assert_eq!(view.disks[1].holds, None);
        assert_eq!(build(&stats, None).title, "Machine");
    }
}
