//! get_machine_load (OT plan 01a2a1c2): how busy the daemon's machine is, so an agent can hold
//! back a heavy build. A tool rather than a prompt line, so every MCP-capable driver has it.

use std::path::Path;
use std::sync::Arc;

use ot_client::{HostDisk, HostStats, MemoryPressure, OtApiClient};
use rmcp::schemars::{self, JsonSchema};
use serde::Deserialize;
use serde_json::json;

use crate::state::Shared;
use crate::support::{Outcome, ToolDef, ToolResult, tool};

const GIB: u64 = 1024 * 1024 * 1024;

pub(crate) fn tools() -> Vec<ToolDef> {
    vec![tool::<NoArgs, _, _>(
        "get_machine_load",
        "How busy this machine is: memory pressure, load relative to its cores, free disk on the \
         worktree's disk, and how many agent runs and build gates are active, with one line of \
         guidance. Call it before starting a heavy build or test run (a full workspace build, the \
         whole test suite, a release build) and follow the guidance. No arguments.",
        get_machine_load,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct NoArgs {}

async fn get_machine_load(shared: Arc<Shared>, _args: NoArgs) -> ToolResult {
    let stats = shared.client().await?.host_stats().await?;
    Ok(report(&stats, shared.cwd()))
}

/// How hard to hold back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Light,
    Busy,
    Heavy,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Busy => "busy",
            Self::Heavy => "heavy",
        }
    }

    fn guidance(self) -> &'static str {
        match self {
            Self::Light => "light: a build or test run is fine",
            Self::Busy => {
                "busy: run one build or test at a time, and narrow it to what you changed"
            }
            Self::Heavy => "heavy: avoid starting parallel builds",
        }
    }
}

/// The worst of what memory, load, disk and the running gates each call for. A reading that is
/// missing (no cores, no disk) is not judged.
fn level(
    pressure: MemoryPressure,
    load_per_core: Option<f64>,
    free: Option<u64>,
    gates: u32,
) -> Level {
    let load = load_per_core.unwrap_or(0.0);
    let free = free.unwrap_or(u64::MAX);
    if pressure == MemoryPressure::Critical || load >= 1.0 || free < 10 * GIB {
        Level::Heavy
    } else if pressure == MemoryPressure::Warning || load >= 0.7 || gates > 0 || free < 25 * GIB {
        Level::Busy
    } else {
        Level::Light
    }
}

/// The disk the agent works on: the one `cwd` is under, else the daemon's worktree disk.
fn worktree_disk<'a>(disks: &'a [HostDisk], cwd: Option<&Path>) -> Option<&'a HostDisk> {
    cwd.and_then(|cwd| {
        disks
            .iter()
            .filter(|disk| cwd.starts_with(&disk.mount_point))
            .max_by_key(|disk| disk.mount_point.len())
    })
    .or_else(|| disks.iter().find(|disk| disk.holds_worktrees))
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / GIB as f64)
}

fn report(stats: &HostStats, cwd: Option<&Path>) -> Outcome {
    let cores = stats.cpu.cores;
    let per_core = (cores > 0).then(|| stats.cpu.load1 / f64::from(cores));
    let disk = worktree_disk(&stats.disks, cwd);
    let runs = stats.runs.len();
    let level = level(
        stats.memory.pressure,
        per_core,
        disk.map(|disk| disk.free_bytes),
        stats.gates,
    );
    let pressure = match stats.memory.pressure {
        MemoryPressure::Normal => "normal",
        MemoryPressure::Warning => "warning",
        MemoryPressure::Critical => "critical",
    };
    let load = per_core.map_or_else(
        || format!("{:.1}", stats.cpu.load1),
        |per_core| {
            format!(
                "{:.1} over the last minute on {cores} cores ({per_core:.2} per core)",
                stats.cpu.load1
            )
        },
    );
    let free = disk.map_or_else(
        || "unknown".to_owned(),
        |disk| {
            format!(
                "{} of {} on {}",
                gib(disk.free_bytes),
                gib(disk.total_bytes),
                disk.mount_point
            )
        },
    );
    let text = format!(
        "{guidance}\nMemory pressure: {pressure} ({available} available of {total})\nLoad: \
         {load}\nFree disk (worktree): {free}\nActive agent runs: {runs}\nBuild gates running: \
         {gates}",
        guidance = level.guidance(),
        available = gib(stats.memory.available_bytes),
        total = gib(stats.memory.total_bytes),
        gates = stats.gates,
    );
    Outcome::new(
        text,
        json!({
            "level": level.name(),
            "guidance": level.guidance(),
            "memoryPressure": pressure,
            "memoryAvailableBytes": stats.memory.available_bytes,
            "memoryTotalBytes": stats.memory.total_bytes,
            "load1": stats.cpu.load1,
            "cores": cores,
            "loadPerCore": per_core,
            "diskFreeBytes": disk.map(|disk| disk.free_bytes),
            "diskTotalBytes": disk.map(|disk| disk.total_bytes),
            "diskMountPoint": disk.map(|disk| disk.mount_point.as_str()),
            "activeAgentRuns": runs,
            "activeGates": stats.gates,
        }),
    )
}

#[cfg(test)]
mod tests {
    use ot_client::domain::UnixMillis;
    use ot_client::{HostCpu, HostMemory};

    use super::*;

    fn disk(mount: &str, free: u64, worktrees: bool) -> HostDisk {
        HostDisk {
            mount_point: mount.to_owned(),
            total_bytes: 500 * GIB,
            free_bytes: free,
            holds_data: false,
            holds_worktrees: worktrees,
        }
    }

    fn stats(pressure: MemoryPressure, load1: f64, gates: u32) -> HostStats {
        HostStats {
            sampled_at: UnixMillis(0),
            memory: HostMemory {
                total_bytes: 32 * GIB,
                used_bytes: 20 * GIB,
                available_bytes: 12 * GIB,
                pressure,
            },
            cpu: HostCpu {
                cores: 10,
                usage_percent: 50.0,
                load1,
                load5: load1,
                load15: load1,
            },
            disks: vec![
                disk(ot_platform::abs!("/"), 200 * GIB, false),
                disk(ot_platform::abs!("/work"), 100 * GIB, true),
            ],
            runs: Vec::new(),
            gates,
        }
    }

    #[test]
    fn the_report_has_every_reading_and_the_guidance_first() {
        let out = report(&stats(MemoryPressure::Normal, 2.0, 0), None);
        assert!(
            out.text.starts_with("light: a build or test run is fine\n"),
            "{}",
            out.text
        );
        assert!(
            out.text
                .contains("Memory pressure: normal (12.0 GiB available of 32.0 GiB)")
        );
        assert!(out.text.contains("(0.20 per core)"));
        assert!(out.text.contains(&format!(
            "Free disk (worktree): 100.0 GiB of 500.0 GiB on {}",
            ot_platform::abs!("/work")
        )));
        assert_eq!(out.data["level"], "light");
        assert_eq!(out.data["activeAgentRuns"], 0);
        assert_eq!(out.data["activeGates"], 0);
    }

    #[test]
    fn guidance_follows_the_worst_reading() {
        use MemoryPressure::{Critical, Normal, Warning};
        let free = Some(100 * GIB);
        assert_eq!(level(Normal, Some(0.2), free, 0), Level::Light);
        assert_eq!(level(Warning, Some(0.2), free, 0), Level::Busy);
        assert_eq!(level(Normal, Some(0.8), free, 0), Level::Busy);
        assert_eq!(level(Normal, Some(0.2), free, 1), Level::Busy);
        assert_eq!(level(Critical, Some(0.2), free, 0), Level::Heavy);
        assert_eq!(level(Normal, Some(1.2), free, 0), Level::Heavy);
        assert_eq!(level(Normal, None, Some(GIB), 0), Level::Heavy);
        assert_eq!(level(Normal, None, None, 0), Level::Light);
    }

    #[test]
    fn the_disk_is_the_one_the_agent_works_on() {
        let disks = stats(MemoryPressure::Normal, 0.0, 0).disks;
        let at = |cwd| worktree_disk(&disks, cwd).map(|disk| disk.mount_point.clone());
        assert_eq!(
            at(Some(Path::new(ot_platform::abs!("/home/me")))),
            Some(ot_platform::abs!("/").to_owned())
        );
        assert_eq!(
            at(Some(Path::new(ot_platform::abs!("/work/tree")))),
            Some(ot_platform::abs!("/work").to_owned())
        );
        assert_eq!(at(None), Some(ot_platform::abs!("/work").to_owned()));
    }
}
