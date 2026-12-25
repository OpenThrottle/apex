//! Mapping raw memory readings to a [`MemoryPressure`].

use ot_api::MemoryPressure;

/// macOS `kern.memorystatus_vm_pressure_level`: 1 normal, 2 warning, 4 critical. Anything else
/// (a level the kernel adds later) reads as normal.
pub fn pressure_from_level(level: i32) -> MemoryPressure {
    match level {
        2 => MemoryPressure::Warning,
        4 => MemoryPressure::Critical,
        _ => MemoryPressure::Normal,
    }
}

/// Linux `/proc/pressure/memory`: lines such as
/// `some avg10=0.00 avg60=0.00 avg300=0.00 total=0` and `full …`. Tasks fully stalled for over
/// 5% of the last 10 s, or some stalled for over 25%, is critical; some stalled over 10% is a
/// warning. `None` when the text has no `some` line.
pub fn pressure_from_psi(text: &str) -> Option<MemoryPressure> {
    let avg10 = |kind: &str| -> Option<f64> {
        let line = text.lines().find(|line| line.starts_with(kind))?;
        line.split_whitespace()
            .find_map(|part| part.strip_prefix("avg10="))?
            .parse()
            .ok()
    };
    let some = avg10("some")?;
    let full = avg10("full").unwrap_or(0.0);
    Some(if full > 5.0 || some > 25.0 {
        MemoryPressure::Critical
    } else if some > 10.0 {
        MemoryPressure::Warning
    } else {
        MemoryPressure::Normal
    })
}

/// Without a system signal: under 5% of memory available is critical, under 15% a warning.
pub fn pressure_from_available(available: u64, total: u64) -> MemoryPressure {
    if total == 0 {
        return MemoryPressure::Normal;
    }
    // Per mille, so no float.
    let per_mille = u128::from(available) * 1000 / u128::from(total);
    if per_mille < 50 {
        MemoryPressure::Critical
    } else if per_mille < 150 {
        MemoryPressure::Warning
    } else {
        MemoryPressure::Normal
    }
}
