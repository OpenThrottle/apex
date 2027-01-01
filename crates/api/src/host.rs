//! What the daemon's machine is doing (`host.stats`): memory, CPU, load and disks, and the agent
//! runs ranked by the memory their process trees use (OT plan 01a2a1c2).

use serde::{Deserialize, Serialize};

use crate::domain::{AutomationId, ChatId, UnixMillis};

/// How much the machine is short of memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemoryPressure {
    /// Plenty free.
    #[default]
    Normal,
    /// Getting short: the system is compressing or reclaiming.
    Warning,
    /// Short enough that the OS may kill processes.
    Critical,
}

/// Physical memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMemory {
    pub total_bytes: u64,
    pub used_bytes: u64,
    /// What a process could get without the system swapping.
    pub available_bytes: u64,
    pub pressure: MemoryPressure,
}

/// The processor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCpu {
    pub cores: u32,
    /// Busy share of all cores, 0 to 100.
    pub usage_percent: f32,
    /// Run-queue length averaged over 1, 5 and 15 minutes.
    pub load1: f64,
    pub load5: f64,
    pub load15: f64,
}

/// One mounted disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDisk {
    pub mount_point: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// The data folder (`~/.openthrottle/apex`) is on this disk.
    pub holds_data: bool,
    /// The worktree root is on this disk.
    pub holds_worktrees: bool,
}

/// An agent run's process tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRun {
    /// The agent CLI's pid, and the id of its process group.
    pub pid: u32,
    /// The CLI's program name (`claude`, `codex`, …).
    pub program: String,
    /// Where it runs, when known.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Processes in the tree, the CLI included.
    pub processes: u32,
    pub memory_bytes: u64,
    /// Summed CPU use, in percent of one core.
    pub cpu_percent: f32,
}

/// One reading of the machine.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostStats {
    pub sampled_at: UnixMillis,
    pub memory: HostMemory,
    pub cpu: HostCpu,
    pub disks: Vec<HostDisk>,
    /// Active agent runs, the largest memory first.
    #[serde(default)]
    pub runs: Vec<HostRun>,
    /// Loop validation and final gates running now.
    #[serde(default)]
    pub gates: u32,
}

/// What a notice is about, the worst first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum HostNoticeKind {
    /// Memory pressure has stayed critical.
    Memory,
    /// The data folder's or worktree root's disk is nearly full.
    Disk,
    /// The load has stayed far above the core count.
    Load,
    /// An action that runs when a thread settles failed, ran too long or was cut off. Unlike the
    /// others it can hold several times at once, one per failed action.
    SettleScript,
    /// A repository could not be checked for new issues or pull requests for half an hour, so the
    /// automations they start do not run (plan a499dbeb, A14). One per repository and kind.
    AutomationWatch,
}

impl HostNoticeKind {
    /// Whether it is about the machine's health, judged from a reading of it.
    #[must_use]
    pub const fn is_health(self) -> bool {
        matches!(self, Self::Memory | Self::Disk | Self::Load)
    }
}

/// The agent run a memory notice offers to stop: the one using the most memory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostNoticeRun {
    /// What `host.stopRun` takes.
    pub pid: u32,
    /// The thread's or plan's title.
    pub name: String,
    pub memory_bytes: u64,
}

/// One notice that holds now: the machine's health, a failed settle script, or a
/// repository that cannot be checked (`host.subscribeNotices`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostNotice {
    /// The same for as long as this notice holds; a new one each time it is raised.
    pub id: String,
    pub kind: HostNoticeKind,
    pub title: String,
    pub text: String,
    pub raised_at: UnixMillis,
    /// Memory notices only, when a run can be stopped.
    #[serde(default)]
    pub run: Option<HostNoticeRun>,
    /// Settle script notices only: the thread that settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_id: Option<ChatId>,
    /// Failed checks only: an automation that waits for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automation_id: Option<AutomationId>,
}
