//! `ot doctor`: what to ask a user to run first (ADR-21).

use std::path::Path;

use clap::Parser;
use ot_client::DaemonInfo;
use serde_json::json;

use crate::daemon::{Where, probe};

#[derive(Debug, Parser)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// Machine-readable output: one JSON object with `ok`, `problems`, `warnings`, `socket` and
    /// `daemon` (the daemon's `system.info`, or null).
    #[arg(long)]
    json: bool,
}

/// What is wrong, split by whether it fails the check.
#[derive(Debug, Default)]
struct Findings {
    problems: Vec<String>,
    warnings: Vec<String>,
}

fn findings(info: Option<&DaemonInfo>, socket: &Path) -> Findings {
    let mut found = Findings::default();
    let Some(info) = info else {
        found
            .problems
            .push("the daemon is not reachable; start it with `ot daemon start`".to_owned());
        return found;
    };
    if info.schema_version.is_none() {
        found
            .problems
            .push("no database migration is applied".to_owned());
    }
    match &info.log_dir {
        None => found
            .problems
            .push("the daemon is not writing log files".to_owned()),
        Some(dir) if !Path::new(dir).is_dir() => found
            .problems
            .push(format!("the log folder {dir} does not exist")),
        Some(_) => {}
    }
    // The socket's file permissions are the only authentication local clients have.
    if let Some(mode) = socket_mode(socket).filter(|mode| mode & 0o077 != 0) {
        found.problems.push(format!(
            "the socket {} is accessible to other users (mode {mode:o}); it should be 600",
            socket.display()
        ));
    }
    if info.phone_access.enabled && !info.paired_devices.supported {
        found.problems.push(format!(
            "phone access is on but the daemon is not listening: {}",
            info.phone_access
                .error
                .as_deref()
                .unwrap_or("the listener did not start")
        ));
    }
    if !info.model.present {
        found.warnings.push(format!(
            "the embedding model is not in {}; search is full-text only",
            info.model.dir
        ));
    }
    found
}

/// The permission bits of the socket file, if it can be read.
fn socket_mode(socket: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(socket)
        .ok()
        .map(|meta| meta.permissions().mode() & 0o777)
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let info = runtime.block_on(probe(&socket));
    let found = findings(info.as_ref(), &socket);
    let ok = found.problems.is_empty();

    if args.json {
        let report = json!({
            "ok": ok,
            "problems": found.problems,
            "warnings": found.warnings,
            "socket": socket.display().to_string(),
            "daemon": info,
        });
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print_report(&socket, info.as_ref(), &found);
    }
    if ok {
        Ok(())
    } else {
        std::process::exit(1);
    }
}

fn print_report(socket: &Path, info: Option<&DaemonInfo>, found: &Findings) {
    println!("ot doctor");
    match info {
        Some(info) => {
            println!(
                "  daemon:         running, otd {} pid={} up {}",
                info.version,
                info.pid,
                duration(info.uptime_ms)
            );
            println!("  socket:         {}", socket.display());
            println!("  data folder:    {}", info.data_dir);
            match info.schema_version {
                Some(version) => println!("  schema:         migration {version}"),
                None => println!("  schema:         no migration applied"),
            }
            let model = &info.model;
            println!(
                "  model cache:    {} ({})",
                model.dir,
                if model.present {
                    format!("present, {}", bytes(model.size_bytes))
                } else {
                    "missing".to_owned()
                }
            );
            println!(
                "  embedder:       {}; dropped after {} idle",
                if model.loaded {
                    "loaded in memory"
                } else {
                    "not loaded"
                },
                duration(model.idle_drop_ms)
            );
            // Phone pairing (ADR-10, ADR-15): `system.info` reports `pairedDevices` and
            // `phoneAccess`.
            let phones = &info.paired_devices;
            let access = &info.phone_access;
            println!(
                "  phone access:   {}",
                match (&phones.listen, access.enabled, &access.fixed_by) {
                    (Some(listen), _, Some(by)) =>
                        format!("on, listening on {listen} (set by {by})"),
                    (Some(listen), _, None) => format!("on, listening on {listen}"),
                    (None, true, _) => format!(
                        "on but not listening: {}",
                        access
                            .error
                            .as_deref()
                            .unwrap_or("the listener did not start")
                    ),
                    (None, false, _) => "off (turn on with `ot phone-access on`)".to_owned(),
                }
            );
            println!(
                "  paired devices: {}",
                match &phones.listen {
                    Some(listen) if phones.supported => {
                        format!("{} (phones connect to {listen} over TLS)", phones.count)
                    }
                    _ => format!(
                        "{} (phones cannot connect while phone access is off)",
                        phones.count
                    ),
                }
            );
            if let Some(fingerprint) = &phones.fingerprint {
                println!("  tls pin:        sha256:{fingerprint}");
            }
            println!(
                "  logs:           {}",
                info.log_dir.as_deref().unwrap_or("none (stderr only)")
            );
        }
        None => {
            println!("  daemon:         not reachable at {}", socket.display());
            if let Some(dir) = socket.parent() {
                println!(
                    "  logs:           {} (if it ever ran here)",
                    dir.join("logs").display()
                );
            }
        }
    }
    for warning in &found.warnings {
        println!("warning: {warning}");
    }
    for problem in &found.problems {
        println!("problem: {problem}");
    }
    println!(
        "{}",
        if found.problems.is_empty() {
            "healthy"
        } else {
            "UNHEALTHY"
        }
    );
}

/// `1h 02m`, `3m 04s`, `12s`, or `250ms`.
pub(crate) fn duration(ms: u64) -> String {
    let secs = ms / 1_000;
    match secs {
        0 => format!("{ms}ms"),
        1..=59 => format!("{secs}s"),
        60..=3_599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3_600, secs % 3_600 / 60),
    }
}

/// `357.0 MB`, binary-free: decimal megabytes, which is what Finder shows.
fn bytes(n: u64) -> String {
    #[allow(clippy::cast_precision_loss)]
    let n = n as f64;
    if n >= 1e9 {
        format!("{:.1} GB", n / 1e9)
    } else {
        format!("{:.1} MB", n / 1e6)
    }
}
