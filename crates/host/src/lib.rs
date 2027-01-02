//! Readings of the machine `otd` runs on (OT plan 01a2a1c2): memory and how short of it the
//! system is, CPU, load, free space per disk, and the memory a process tree uses.
//!
//! [`Sampler`] keeps the `sysinfo` state between readings, so CPU use is the change since the
//! last one. The mappings from raw readings to a [`MemoryPressure`] and to the disks that hold
//! a folder are plain functions, tested on fixture readings.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ot_api::domain::UnixMillis;
use ot_api::{HostCpu, HostDisk, HostMemory, HostRun, HostStats, MemoryPressure};
use sysinfo::{Disks, Pid, ProcessRefreshKind, ProcessesToUpdate, System};

mod pressure;

pub use pressure::{pressure_from_available, pressure_from_level, pressure_from_psi};

/// An agent run to measure: the CLI's pid (its process group's leader) and what to call it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunToMeasure {
    pub pid: u32,
    pub program: String,
    pub cwd: Option<PathBuf>,
}

/// When the process `pid` started, to the second; `None` when there is none, or it is not ours to
/// ask about. With the pid it names one process: pids are used again.
#[must_use]
pub fn process_started_at(pid: u32) -> Option<UnixMillis> {
    let pid = Pid::from_u32(pid);
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    millis(system.process(pid)?.start_time())
}

/// When this machine started, to the second.
#[must_use]
pub fn booted_at() -> Option<UnixMillis> {
    millis(System::boot_time().ok()?)
}

/// Unix seconds as `sysinfo` has them, where zero is unknown.
fn millis(secs: u64) -> Option<UnixMillis> {
    i64::try_from(secs)
        .ok()
        .filter(|secs| *secs > 0)
        .map(|secs| UnixMillis(secs * 1000))
}

/// One process, as the tree walk sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProcessReading {
    pub pid: u32,
    pub parent: Option<u32>,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

/// What a process tree uses.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TreeUse {
    pub processes: u32,
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

/// The use of `root` and every descendant of it among `readings`. A root that is gone gives
/// zero processes.
pub fn tree_use(readings: &[ProcessReading], root: u32) -> TreeUse {
    let mut children: HashMap<u32, Vec<&ProcessReading>> = HashMap::new();
    let mut root_reading = None;
    for reading in readings {
        if reading.pid == root {
            root_reading = Some(reading);
        } else if let Some(parent) = reading.parent {
            children.entry(parent).or_default().push(reading);
        }
    }
    let Some(root_reading) = root_reading else {
        return TreeUse::default();
    };
    let mut total = TreeUse::default();
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root_reading];
    while let Some(process) = stack.pop() {
        if !seen.insert(process.pid) {
            continue;
        }
        total.processes += 1;
        total.memory_bytes += process.memory_bytes;
        total.cpu_percent += process.cpu_percent;
        if let Some(kids) = children.get(&process.pid) {
            stack.extend(kids.iter().copied());
        }
    }
    total
}

/// One mounted disk as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiskReading {
    pub mount_point: PathBuf,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// The disks as [`HostDisk`]s, marking the one `data_dir` is on and the one `worktrees_root` is
/// on: the mount with the longest mount point that is a prefix of the path. Mounts with no size
/// (pseudo file systems) are left out unless they hold one of the folders.
pub fn map_disks(
    readings: &[DiskReading],
    data_dir: &Path,
    worktrees_root: &Path,
) -> Vec<HostDisk> {
    let holder = |path: &Path| -> Option<&Path> {
        readings
            .iter()
            .filter(|disk| path.starts_with(&disk.mount_point))
            .max_by_key(|disk| disk.mount_point.as_os_str().len())
            .map(|disk| disk.mount_point.as_path())
    };
    let data = holder(data_dir);
    let worktrees = holder(worktrees_root);
    let mut seen = std::collections::HashSet::new();
    readings
        .iter()
        .filter_map(|disk| {
            let holds_data = data == Some(disk.mount_point.as_path());
            let holds_worktrees = worktrees == Some(disk.mount_point.as_path());
            let keep = disk.total_bytes > 0 || holds_data || holds_worktrees;
            (keep && seen.insert(disk.mount_point.clone())).then(|| HostDisk {
                mount_point: disk.mount_point.display().to_string(),
                total_bytes: disk.total_bytes,
                free_bytes: disk.free_bytes.min(disk.total_bytes),
                holds_data,
                holds_worktrees,
            })
        })
        .collect()
}

fn read_disks() -> Vec<DiskReading> {
    Disks::new_with_refreshed_list()
        .map(|disks| {
            disks
                .iter()
                .map(|disk| DiskReading {
                    mount_point: disk.mount_point().to_path_buf(),
                    total_bytes: disk.total_space(),
                    free_bytes: disk.available_space(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The free bytes of the disk that holds `path`. Blocking.
pub fn free_bytes(path: &Path) -> Option<u64> {
    read_disks()
        .into_iter()
        .filter(|disk| path.starts_with(&disk.mount_point))
        .max_by_key(|disk| disk.mount_point.as_os_str().len())
        .map(|disk| disk.free_bytes)
}

/// Takes readings; hold one and call [`Sampler::sample`] again for CPU use over the interval.
pub struct Sampler {
    /// `None` when `sysinfo` cannot start on this platform: every reading is then empty.
    system: Option<System>,
}

impl std::fmt::Debug for Sampler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sampler")
            .field("available", &self.system.is_some())
            .finish()
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        let mut system = System::new().ok();
        // A first reading is the baseline CPU use is measured against.
        if let Some(system) = system.as_mut() {
            system.refresh_cpu_usage();
        }
        Self { system }
    }

    /// One reading. `runs` are measured by the process tree under each pid. Blocking: it reads
    /// the process table and the mounts, so call it from a blocking task.
    pub fn sample(
        &mut self,
        data_dir: &Path,
        worktrees_root: &Path,
        runs: &[RunToMeasure],
    ) -> HostStats {
        let (total, available, cores, usage_percent) = match self.system.as_mut() {
            Some(system) => {
                system.refresh_memory();
                system.refresh_cpu_usage();
                if !runs.is_empty() {
                    system.refresh_processes(ProcessesToUpdate::All, true);
                }
                let total = system.total_memory();
                (
                    total,
                    system.available_memory().min(total),
                    u32::try_from(system.cpus().len()).unwrap_or(u32::MAX),
                    system.global_cpu_usage(),
                )
            }
            None => (0, 0, 0, 0.0),
        };
        let pressure = system_pressure(available, total);
        let load = System::load_average().ok();
        let (load1, load5, load15) = load.map_or((0.0, 0.0, 0.0), |l| (l.one, l.five, l.fifteen));
        let cpu = HostCpu {
            cores,
            usage_percent,
            load1,
            load5,
            load15,
        };
        let readings = read_disks();
        let mut stats = HostStats {
            sampled_at: UnixMillis(now_ms()),
            memory: HostMemory {
                total_bytes: total,
                used_bytes: total.saturating_sub(available),
                available_bytes: available,
                pressure,
            },
            cpu,
            disks: map_disks(&readings, data_dir, worktrees_root),
            runs: Vec::new(),
            // The daemon fills this in: gates are its loops', not something the OS knows.
            gates: 0,
        };
        if let (false, Some(system)) = (runs.is_empty(), self.system.as_ref()) {
            let processes: Vec<ProcessReading> = system
                .processes()
                .iter()
                .map(|(pid, process)| ProcessReading {
                    pid: pid.as_u32(),
                    parent: process.parent().map(Pid::as_u32),
                    memory_bytes: process.memory(),
                    cpu_percent: process.cpu_usage(),
                })
                .collect();
            stats.runs = rank_runs(&processes, runs);
        }
        stats
    }
}

/// The measured runs, the largest memory first. A run whose process is gone is left out.
pub fn rank_runs(processes: &[ProcessReading], runs: &[RunToMeasure]) -> Vec<HostRun> {
    let mut ranked: Vec<HostRun> = runs
        .iter()
        .filter_map(|run| {
            let used = tree_use(processes, run.pid);
            (used.processes > 0).then(|| HostRun {
                pid: run.pid,
                program: run.program.clone(),
                cwd: run.cwd.as_ref().map(|cwd| cwd.display().to_string()),
                processes: used.processes,
                memory_bytes: used.memory_bytes,
                cpu_percent: used.cpu_percent,
            })
        })
        .collect();
    ranked.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes).then(a.pid.cmp(&b.pid)));
    ranked
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// The system's own word on memory pressure where it has one (macOS's VM pressure level, Linux's
/// PSI), otherwise the share still available.
fn system_pressure(available: u64, total: u64) -> MemoryPressure {
    platform_pressure().unwrap_or_else(|| pressure_from_available(available, total))
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn platform_pressure() -> Option<MemoryPressure> {
    let mut level: libc::c_int = 0;
    let mut size = std::mem::size_of::<libc::c_int>();
    let name = c"kern.memorystatus_vm_pressure_level";
    // SAFETY: `name` is NUL-terminated and `level` and `size` are valid for the sizes given.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::from_mut(&mut level).cast(),
            &raw mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0).then(|| pressure_from_level(level))
}

#[cfg(target_os = "linux")]
fn platform_pressure() -> Option<MemoryPressure> {
    let text = std::fs::read_to_string("/proc/pressure/memory").ok()?;
    pressure_from_psi(&text)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn platform_pressure() -> Option<MemoryPressure> {
    None
}

#[cfg(test)]
mod tests;
