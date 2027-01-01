use std::path::{Path, PathBuf};

use ot_api::MemoryPressure;

use super::*;

#[test]
fn macos_levels_map_to_pressure() {
    assert_eq!(pressure_from_level(1), MemoryPressure::Normal);
    assert_eq!(pressure_from_level(2), MemoryPressure::Warning);
    assert_eq!(pressure_from_level(4), MemoryPressure::Critical);
    assert_eq!(pressure_from_level(99), MemoryPressure::Normal);
}

#[test]
fn psi_maps_to_pressure() {
    let calm = "some avg10=0.50 avg60=0.10 avg300=0.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    assert_eq!(pressure_from_psi(calm), Some(MemoryPressure::Normal));
    let some = "some avg10=12.00 avg60=3.00 avg300=1.00 total=1\nfull avg10=0.10 avg60=0 avg300=0 total=0\n";
    assert_eq!(pressure_from_psi(some), Some(MemoryPressure::Warning));
    let full = "some avg10=12.00 avg60=3.00 avg300=1.00 total=1\nfull avg10=6.00 avg60=0 avg300=0 total=0\n";
    assert_eq!(pressure_from_psi(full), Some(MemoryPressure::Critical));
    assert_eq!(pressure_from_psi("nonsense"), None);
}

#[test]
fn available_share_maps_to_pressure() {
    assert_eq!(pressure_from_available(8, 16), MemoryPressure::Normal);
    assert_eq!(pressure_from_available(2, 16), MemoryPressure::Warning);
    assert_eq!(pressure_from_available(1, 100), MemoryPressure::Critical);
    assert_eq!(pressure_from_available(0, 0), MemoryPressure::Normal);
}

fn disk(mount: &str, total: u64, free: u64) -> DiskReading {
    DiskReading {
        mount_point: PathBuf::from(mount),
        total_bytes: total,
        free_bytes: free,
    }
}

#[test]
fn disks_mark_the_longest_mount_holding_each_folder() {
    let readings = [
        disk("/", 100, 10),
        disk("/System/Volumes/Data", 500, 200),
        disk("/Volumes/Work", 1000, 900),
        disk("/dev", 0, 0),
    ];
    let disks = map_disks(
        &readings,
        Path::new("/System/Volumes/Data/Users/me/.openthrottle/apex"),
        Path::new("/Volumes/Work/worktrees"),
    );
    assert_eq!(disks.len(), 3, "the empty pseudo mount is left out");
    let find = |mount: &str| disks.iter().find(|d| d.mount_point == mount).unwrap();
    assert!(find("/System/Volumes/Data").holds_data);
    assert!(!find("/").holds_data);
    assert!(find("/Volumes/Work").holds_worktrees);
    assert!(!find("/Volumes/Work").holds_data);
    assert_eq!(find("/System/Volumes/Data").free_bytes, 200);
}

#[test]
fn free_never_exceeds_total() {
    let disks = map_disks(&[disk("/", 10, 50)], Path::new("/x"), Path::new("/y"));
    assert_eq!(disks[0].free_bytes, 10);
    assert!(disks[0].holds_data && disks[0].holds_worktrees);
}

fn process(pid: u32, parent: Option<u32>, memory_bytes: u64) -> ProcessReading {
    ProcessReading {
        pid,
        parent,
        memory_bytes,
        cpu_percent: 1.0,
    }
}

#[test]
fn a_tree_sums_the_root_and_its_descendants() {
    let processes = [
        process(1, None, 5),
        process(10, Some(1), 100),
        process(11, Some(10), 50),
        process(12, Some(11), 25),
        process(20, Some(1), 400),
    ];
    let used = tree_use(&processes, 10);
    assert_eq!((used.processes, used.memory_bytes), (3, 175));
    assert_eq!(tree_use(&processes, 99), TreeUse::default());
}

#[test]
fn runs_rank_by_memory_and_skip_gone_ones() {
    let processes = [
        process(10, Some(1), 100),
        process(11, Some(10), 50),
        process(20, Some(1), 400),
    ];
    let run = |pid, program: &str| RunToMeasure {
        pid,
        program: program.to_owned(),
        cwd: None,
    };
    let ranked = rank_runs(
        &processes,
        &[run(10, "claude"), run(20, "codex"), run(30, "gone")],
    );
    let order: Vec<_> = ranked
        .iter()
        .map(|r| (r.program.as_str(), r.memory_bytes))
        .collect();
    assert_eq!(order, [("codex", 400), ("claude", 150)]);
}

#[test]
fn a_live_sample_reads_this_machine() {
    let mut sampler = Sampler::new();
    let here = std::env::temp_dir();
    let stats = sampler.sample(&here, &here, &[]);
    assert!(stats.memory.total_bytes > 0);
    assert!(stats.cpu.cores > 0);
    assert!(stats.disks.iter().any(|d| d.holds_data));
}
