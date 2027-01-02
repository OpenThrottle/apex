//! The processes under one of them (`diagnostics.processes`, OT plan 01a2d21b): each with its
//! program's name, never its arguments or environment, which are not read at all.

use ot_api::domain::UnixMillis;
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};

use crate::{ProcessReading, millis, tree_use};

/// One process as read.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessEntry {
    pub pid: u32,
    pub parent: Option<u32>,
    /// The executable's name.
    pub program: String,
    /// To the second. With the pid it names one process.
    pub started_at: UnixMillis,
    pub memory_bytes: u64,
    /// 100 is one core, since the reading before.
    pub cpu_percent: f32,
}

/// A direct child of the process asked about.
#[derive(Clone, Debug, PartialEq)]
pub struct Child {
    pub entry: ProcessEntry,
    /// The processes under it.
    pub descendants: u32,
    /// Of it and its descendants together.
    pub memory_bytes: u64,
    pub cpu_percent: f32,
}

/// The process table; hold one so that CPU use is measured since the reading before.
#[derive(Default)]
pub struct ProcessTable {
    system: Option<System>,
}

impl std::fmt::Debug for ProcessTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ProcessTable")
    }
}

impl ProcessTable {
    /// Every process running now, without threads and those that have ended. Blocking, and the
    /// first call waits a moment to have something to measure CPU use against.
    pub fn read(&mut self) -> Vec<ProcessEntry> {
        let kind = ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .without_tasks();
        let first = self.system.is_none();
        if first {
            self.system = System::new().ok();
        }
        let Some(system) = self.system.as_mut() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        if first {
            std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
            system.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);
        }
        entries(system)
    }
}

fn entries(system: &System) -> Vec<ProcessEntry> {
    system
        .processes()
        .iter()
        .filter(|(_, process)| {
            process.thread_kind().is_none()
                && !matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                )
        })
        .map(|(pid, process)| ProcessEntry {
            pid: pid.as_u32(),
            parent: process.parent().map(Pid::as_u32),
            program: process.name().to_string_lossy().into_owned(),
            started_at: millis(process.start_time()).unwrap_or(UnixMillis(0)),
            memory_bytes: process.memory(),
            cpu_percent: process.cpu_usage(),
        })
        .collect()
}

/// The direct children of `root`, each measured with what is under it, the largest memory first.
#[must_use]
pub fn children_of(entries: &[ProcessEntry], root: u32) -> Vec<Child> {
    let readings: Vec<ProcessReading> = entries
        .iter()
        .map(|entry| ProcessReading {
            pid: entry.pid,
            parent: entry.parent,
            memory_bytes: entry.memory_bytes,
            cpu_percent: entry.cpu_percent,
        })
        .collect();
    let mut children: Vec<Child> = entries
        .iter()
        .filter(|entry| entry.parent == Some(root) && entry.pid != root)
        .map(|entry| {
            let used = tree_use(&readings, entry.pid);
            Child {
                entry: entry.clone(),
                descendants: used.processes.saturating_sub(1),
                memory_bytes: used.memory_bytes,
                cpu_percent: used.cpu_percent,
            }
        })
        .collect();
    children.sort_by(|a, b| {
        b.memory_bytes
            .cmp(&a.memory_bytes)
            .then(a.entry.pid.cmp(&b.entry.pid))
    });
    children
}

/// Whether `pid` is under `root` (not `root` itself) and is the process that started at
/// `started_at`, not a later one given the same pid.
#[must_use]
pub fn is_descendant(
    entries: &[ProcessEntry],
    root: u32,
    pid: u32,
    started_at: UnixMillis,
) -> bool {
    let find = |pid: u32| entries.iter().find(|entry| entry.pid == pid);
    let Some(entry) = find(pid).filter(|entry| entry.started_at == started_at) else {
        return false;
    };
    let mut parent = entry.parent;
    // Bounded: parents read one by one could name each other after a pid was used again.
    for _ in 0..entries.len() {
        match parent {
            Some(above) if above == root => return pid != root,
            Some(above) => parent = find(above).and_then(|entry| entry.parent),
            None => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pid: u32, parent: u32, memory_bytes: u64) -> ProcessEntry {
        ProcessEntry {
            pid,
            parent: Some(parent),
            program: format!("p{pid}"),
            started_at: UnixMillis(i64::from(pid) * 1000),
            memory_bytes,
            cpu_percent: 1.0,
        }
    }

    fn tree() -> Vec<ProcessEntry> {
        vec![
            entry(10, 1, 1),
            entry(11, 10, 2),
            entry(12, 11, 3),
            entry(13, 10, 10),
            entry(20, 1, 100),
        ]
    }

    #[test]
    fn direct_children_are_measured_with_their_descendants() {
        let children: Vec<(u32, u32, u64)> = children_of(&tree(), 10)
            .into_iter()
            .map(|c| (c.entry.pid, c.descendants, c.memory_bytes))
            .collect();
        assert_eq!(children, [(13, 0, 10), (11, 1, 5)]);
    }

    #[test]
    fn only_a_descendant_with_the_same_start_passes() {
        let tree = tree();
        assert!(is_descendant(&tree, 10, 12, UnixMillis(12_000)));
        assert!(!is_descendant(&tree, 10, 12, UnixMillis(13_000)));
        assert!(!is_descendant(&tree, 10, 20, UnixMillis(20_000)));
        assert!(!is_descendant(&tree, 10, 10, UnixMillis(10_000)));
        assert!(!is_descendant(&tree, 10, 99, UnixMillis(99_000)));
        let cycle = [entry(30, 31, 1), entry(31, 30, 1)];
        assert!(!is_descendant(&cycle, 10, 30, UnixMillis(30_000)));
    }

    #[test]
    fn this_process_reads_its_own_child_by_name_only() {
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("sleep starts");
        let children = children_of(&ProcessTable::default().read(), std::process::id());
        let _ = child.kill();
        let _ = child.wait();
        let found = children
            .iter()
            .find(|c| c.entry.pid == child.id())
            .expect("the child is listed");
        assert_eq!(found.entry.program, "sleep");
    }
}
