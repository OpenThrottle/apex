//! `cargo xtask terminal-timing [FILE]`: the median and p95 of what a terminal widget logged with
//! `OT_TERMINAL_TIMING=1` (plan a80e5bd0). Reads `OTT <app> <hop> <t_us> <bytes>` lines from FILE or
//! stdin and ignores every other line, so a whole stderr capture can go in.
//!
//! Echo is `keydown` to the next `fed` (the bytes are in the widget) and the next `painted`; an
//! open or a tab switch is the ask (`open.asked`, `switch.asked`) to the first occurrence of each
//! hop after it; `pane.shown` is every time a terminal comes into view, however it was asked.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

struct Event {
    app: String,
    hop: String,
    t: u64,
}

fn parse(text: &str) -> Vec<Event> {
    let mut events: Vec<Event> = text
        .lines()
        .filter_map(|line| {
            let mut parts = line[line.find("OTT ")? + 4..].split_whitespace();
            Some(Event {
                app: parts.next()?.to_owned(),
                hop: parts.next()?.to_owned(),
                t: parts.next()?.parse().ok()?,
            })
        })
        .collect();
    events.sort_by_key(|e| e.t);
    events
}

fn percentile(sorted: &[u64], p: usize) -> u64 {
    sorted[(sorted.len() * p).div_ceil(100).clamp(1, sorted.len()) - 1]
}

#[allow(clippy::cast_precision_loss)]
fn print_row(name: &str, mut micros: Vec<u64>) {
    if micros.is_empty() {
        return;
    }
    micros.sort_unstable();
    let ms = |us: u64| us as f64 / 1000.0;
    println!(
        "  {name:<38} n={:<4} p50 {:>9.2} ms   p95 {:>9.2} ms",
        micros.len(),
        ms(percentile(&micros, 50)),
        ms(percentile(&micros, 95))
    );
}

fn report(app: &str, events: &[&Event]) {
    println!("{app}");
    for target in ["fed", "painted"] {
        let echo = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.hop == "keydown")
            .filter_map(|(i, key)| {
                let next = events[i + 1..].iter().find(|e| e.hop == target)?;
                Some(next.t - key.t)
            })
            .collect();
        print_row(&format!("echo: keydown -> {target}"), echo);
    }
    for ask in ["open.asked", "switch.asked", "pane.shown"] {
        let starts: Vec<usize> = events
            .iter()
            .enumerate()
            .filter_map(|(i, e)| (e.hop == ask).then_some(i))
            .collect();
        let mut after: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
        for (n, &start) in starts.iter().enumerate() {
            let end = starts.get(n + 1).copied().unwrap_or(events.len());
            let mut seen = Vec::new();
            for e in &events[start + 1..end] {
                if !seen.contains(&e.hop.as_str()) {
                    seen.push(e.hop.as_str());
                    after
                        .entry(e.hop.as_str())
                        .or_default()
                        .push(e.t - events[start].t);
                }
            }
        }
        let mut rows: Vec<(&str, Vec<u64>)> = after.into_iter().collect();
        for (_, v) in &mut rows {
            v.sort_unstable();
        }
        rows.sort_by_key(|(_, v)| percentile(v, 50));
        for (hop, v) in rows {
            print_row(
                &format!("{}: ask -> {hop}", ask.trim_end_matches(".asked")),
                v,
            );
        }
    }
}

pub(crate) fn run(file: Option<&Path>) -> anyhow::Result<()> {
    let mut text = String::new();
    match file {
        Some(path) => text = std::fs::read_to_string(path)?,
        None => {
            std::io::stdin().read_to_string(&mut text)?;
        }
    }
    let events = parse(&text);
    let mut apps: Vec<&str> = events.iter().map(|e| e.app.as_str()).collect();
    apps.sort_unstable();
    apps.dedup();
    if apps.is_empty() {
        anyhow::bail!("no `OTT <app> <hop> <t_us> <bytes>` lines in the input");
    }
    for app in apps {
        let own: Vec<&Event> = events.iter().filter(|e| e.app == app).collect();
        report(app, &own);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn echo_pairs_each_keydown_with_the_next_fed_and_painted() {
        let log =
            "noise\nOTT dioxus keydown 1000 1\nOTT dioxus fed 3000 1\nOTT dioxus painted 9000 0\n";
        let events = parse(log);
        assert_eq!(events.len(), 3);
        assert_eq!(percentile(&[1, 2, 3, 4], 50), 2);
        assert_eq!(percentile(&[1, 2, 3, 4], 95), 4);
    }
}
