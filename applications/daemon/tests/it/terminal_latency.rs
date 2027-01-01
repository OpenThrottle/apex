//! Where the time goes when a terminal opens and when a keystroke echoes (plan a80e5bd0). Ignored
//! by default: a measurement, not a check. Run it, in release for honest numbers, with
//! `cargo nextest run -p otd --release --run-ignored only --no-capture -E 'test(/^terminal_latency::/)'`.
//!
//! It starts an isolated `otd` (its own data folder and socket, in a temp dir) with the daemon's
//! `ot_timing` debug events on, runs the real app-core driver against it with a sink that does what
//! a widget does (reads `Controller::terminal_bytes` on every render and on every
//! `terminal_bytes_ready`), and reads the hops from both
//! sides: its own subscriber for the driver's and the daemon's log file for `otd`'s, all stamped
//! with the wall clock in microseconds. Phases: `terminals.open` cold (first in a new `otd`) and
//! warm, a keystroke typed into `cat` one at a time, a tab switch that replays a full buffer, and
//! the user's login shell alone (`zsh -l -i -c exit` under a PTY).
//!
//! Knobs (environment): `OT_TERM_BENCH_HOME=real` starts the shells with your real `HOME` (so your
//! rc files run; the default is an empty folder), `OT_TERM_BENCH_CHARS` (echo samples, 200),
//! `OT_TERM_BENCH_OPENS` (warm opens per daemon, 4), `OT_TERM_BENCH_DAEMONS` (cold opens, 3),
//! `OT_TERM_BENCH_QUIET_MS` (how long a silent shell counts as at its prompt, 600; use 3000 with your
//! own rc files), `OTD_TEST_STDERR_NULL=1` (keep the daemon's debug log off this output).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::common::{Daemon, Timing};
use ot_app_core::driver::{self, Controller, Options, Source, ViewSink};
use ot_app_core::{AppView, Intent};
use tracing::field::{Field, Visit};
use tracing_subscriber::Layer as _;
use tracing_subscriber::layer::SubscriberExt as _;
use tracing_subscriber::util::SubscriberInitExt as _;

/// How long the output must be silent for a shell to count as at its prompt (a slow rc file needs
/// longer: `OT_TERM_BENCH_QUIET_MS`).
fn quiet() -> Duration {
    Duration::from_millis(knob("OT_TERM_BENCH_QUIET_MS", 600) as u64)
}

// ----- the hops -----

#[derive(Clone, Debug)]
struct Mark {
    hop: String,
    /// Microseconds since the Unix epoch.
    t: u64,
    bytes: u64,
}

static MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_micros()).unwrap_or(0))
}

fn mark(hop: &str, bytes: u64) {
    mark_at(hop, now(), bytes);
}

fn mark_at(hop: &str, t: u64, bytes: u64) {
    if let Ok(mut marks) = MARKS.lock() {
        marks.push(Mark {
            hop: hop.to_owned(),
            t,
            bytes,
        });
    }
}

/// Records every `ot_timing` event of this process.
struct Capture;

#[derive(Default)]
struct Fields {
    hop: String,
    bytes: u64,
}

impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "hop" {
            value.clone_into(&mut self.hop);
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "bytes" {
            self.bytes = value;
        }
    }

    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        mark(&fields.hop, fields.bytes);
    }
}

/// `otd`'s marks: the `ot_timing` lines of its log files.
fn daemon_marks(logs: &Path) -> Vec<Mark> {
    let mut marks = Vec::new();
    let Ok(dir) = std::fs::read_dir(logs) else {
        return marks;
    };
    for entry in dir.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in text.lines().filter(|l| l.contains("ot_timing")) {
            let Some(t) = line.split_whitespace().next().and_then(rfc3339_micros) else {
                continue;
            };
            let Some(hop) = quoted(line, "hop=") else {
                continue;
            };
            let bytes = line
                .split("bytes=")
                .nth(1)
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            marks.push(Mark { hop, t, bytes });
        }
    }
    marks
}

fn quoted(line: &str, key: &str) -> Option<String> {
    let rest = line.split(key).nth(1)?.strip_prefix('"')?;
    Some(rest.split('"').next()?.to_owned())
}

/// `2026-12-05T10:11:12.123456Z` as microseconds since the epoch.
fn rfc3339_micros(stamp: &str) -> Option<u64> {
    let (date, time) = stamp.trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let (clock, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut c = clock.split(':').map(|n| n.parse::<i64>().ok());
    let (h, min, s) = (c.next()??, c.next()??, c.next()??);
    // Days since 1970-01-01 (Howard Hinnant's civil-from-days, inverted).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let micros: i64 = format!("{frac:0<6}")[..6].parse().ok()?;
    u64::try_from(((days * 24 + h) * 60 + min) * 60 * 1_000_000 + s * 1_000_000 + micros).ok()
}

// ----- the widget -----

/// A sink that draws like a widget: on each render and each `terminal_bytes_ready` it reads the
/// focused terminal's new bytes.
#[derive(Default)]
struct Widget {
    controller: OnceLock<Controller>,
    state: Mutex<Draw>,
    /// How many times it has fed bytes, and when it last did.
    fed: AtomicU64,
    last_fed: AtomicU64,
}

#[derive(Default)]
struct Draw {
    can_new: bool,
    focused: Option<String>,
    drawn: (u64, u64),
}

impl Widget {
    fn can_new(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.can_new)
    }

    fn focused(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.focused.clone())
    }
}

impl Widget {
    /// What a mounted widget does for its terminal: pull the bytes after its cursor and draw them.
    /// A render and a ready notification both come here, through the one `(epoch, end)` cursor.
    fn pull(&self, id: &str) {
        let Some(controller) = self.controller.get() else {
            return;
        };
        let Ok(mut draw) = self.state.lock() else {
            return;
        };
        if draw.focused.as_deref() != Some(id) {
            return;
        }
        let (epoch, from) = draw.drawn;
        let Some(read) = controller.terminal_bytes(id, epoch, from) else {
            return;
        };
        if read.bytes.is_empty() {
            draw.drawn = (read.epoch, read.end);
            return;
        }
        draw.drawn = (read.epoch, read.end);
        // Every feed is `widget.fed`; one that started the widget over is `widget.fed.reset` as
        // well, so the open and switch tables (whose first draw is a reset) find it either way.
        let bytes = read.bytes.len() as u64;
        if read.reset {
            mark("widget.fed.reset", bytes);
        }
        mark("widget.fed", bytes);
        self.last_fed.store(now(), Ordering::SeqCst);
        self.fed.fetch_add(1, Ordering::SeqCst);
    }
}

impl ViewSink for Widget {
    fn render(&self, view: AppView) {
        let panel = &view.terminal_panel;
        let focused = panel.terminal.as_ref().map(|t| t.terminal_id.clone());
        {
            let Ok(mut draw) = self.state.lock() else {
                return;
            };
            draw.can_new = panel.can_new_terminal;
            if draw.focused != focused {
                // A tab switch mounts a fresh widget, which draws from the start.
                draw.drawn = (0, 0);
                draw.focused.clone_from(&focused);
            }
        }
        if let Some(id) = focused {
            self.pull(&id);
        }
    }

    /// The fast path: the driver says the buffer grew, with no view rendered.
    fn terminal_bytes_ready(&self, terminal_id: &str) {
        mark("widget.ready", 0);
        self.pull(terminal_id);
    }
}

async fn until(what: &str, mut ready: impl FnMut() -> bool) -> anyhow::Result<()> {
    let started = std::time::Instant::now();
    while !ready() {
        anyhow::ensure!(
            started.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_micros(500)).await;
    }
    Ok(())
}

impl Widget {
    /// Waits until nothing was fed for [`quiet`].
    async fn settle(&self) -> anyhow::Result<()> {
        until("the output to go quiet", || {
            let last = self.last_fed.load(Ordering::SeqCst);
            last != 0 && now().saturating_sub(last) > quiet().as_micros() as u64
        })
        .await
    }
}

// ----- the numbers -----

fn pct(sorted: &[u64], p: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    sorted[((sorted.len() * p).div_ceil(100)).clamp(1, sorted.len()) - 1]
}

fn ms(us: u64) -> String {
    format!("{:>8.2}", us as f64 / 1000.0)
}

/// Per sample, the first mark of each hop in `hops` at or after the previous one (in order); the
/// table prints each hop's time since the sample's start and since the hop before it.
fn chain_table(title: &str, samples: &[(u64, Vec<Mark>)], hops: &[&str], off_path: &[&str]) {
    println!("\n{title}  (n = {}; ms: p50 / p95)", samples.len());
    println!(
        "  {:<30} {:>9} {:>9}   {:>9} {:>9}",
        "hop", "since0 50", "95", "step 50", "95"
    );
    let mut cumulative: HashMap<&str, Vec<u64>> = HashMap::new();
    let mut steps: HashMap<&str, Vec<u64>> = HashMap::new();
    for (t0, marks) in samples {
        let mut prev = *t0;
        for hop in hops {
            let Some(found) = marks.iter().find(|m| m.hop == *hop && m.t >= prev) else {
                continue;
            };
            cumulative.entry(hop).or_default().push(found.t - t0);
            steps.entry(hop).or_default().push(found.t - prev);
            prev = found.t;
        }
        for hop in off_path {
            if let Some(found) = marks.iter().find(|m| m.hop == *hop && m.t >= *t0) {
                cumulative.entry(hop).or_default().push(found.t - t0);
            }
        }
    }
    for hop in hops.iter().chain(off_path) {
        let mut c = cumulative.get(hop).cloned().unwrap_or_default();
        c.sort_unstable();
        let mut s = steps.get(hop).cloned().unwrap_or_default();
        s.sort_unstable();
        let step = if s.is_empty() {
            format!("{:>9} {:>9}", "-", "-")
        } else {
            format!("{:>9} {:>9}", ms(pct(&s, 50)), ms(pct(&s, 95)))
        };
        println!(
            "  {hop:<30} {:>9} {:>9}   {step}   (n={})",
            ms(pct(&c, 50)),
            ms(pct(&c, 95)),
            c.len()
        );
    }
}

/// The marks of `all` in `[from, to)`, sorted.
fn window(all: &[Mark], from: u64, to: u64) -> Vec<Mark> {
    let mut out: Vec<Mark> = all
        .iter()
        .filter(|m| m.t >= from && m.t < to)
        .cloned()
        .collect();
    out.sort_by_key(|m| m.t);
    out
}

// ----- the run -----

struct Rig {
    _otd: Daemon,
    controller: Controller,
    widget: Arc<Widget>,
    logs: PathBuf,
    _dir: tempfile::TempDir,
    _home: Option<tempfile::TempDir>,
}

fn real_home() -> bool {
    std::env::var("OT_TERM_BENCH_HOME").is_ok_and(|v| v == "real")
}

fn knob(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

async fn rig() -> anyhow::Result<Rig> {
    let dir = tempfile::tempdir()?;
    let (home_dir, home): (Option<tempfile::TempDir>, PathBuf) = if real_home() {
        (None, PathBuf::from(std::env::var(ot_platform::HOME_VAR)?))
    } else {
        let empty = tempfile::tempdir()?;
        let path = empty.path().to_path_buf();
        (Some(empty), path)
    };
    let filter = Path::new("warn,ot_timing=debug");
    let otd = Daemon::start_with_env(
        dir.path(),
        Timing {
            lease_ms: 30_000,
            stub_step_ms: 1_000,
        },
        &[],
        &[
            (ot_platform::HOME_VAR, home.as_path()),
            ("RUST_LOG", filter),
        ],
    )
    .await?;
    let widget = Arc::new(Widget::default());
    let sink: Arc<dyn ViewSink> = widget.clone();
    let controller = driver::spawn(
        Source::Daemon {
            socket: otd.socket.clone(),
        },
        Options::default(),
        sink,
    );
    let _ = widget.controller.set(controller.clone());
    let w = widget.clone();
    until("the app to connect", move || w.can_new()).await?;
    Ok(Rig {
        _otd: otd,
        controller,
        widget,
        logs: dir.path().join("logs"),
        _dir: dir,
        _home: home_dir,
    })
}

impl Rig {
    /// Sends `intent` and returns the time it was sent.
    fn send(&self, intent: Intent) -> u64 {
        let t = now();
        mark_at("intent.sent", t, 0);
        self.controller.intent(intent);
        t
    }

    /// Opens a shell and waits for its prompt (the output goes quiet). Returns when it was asked.
    async fn open(&self) -> anyhow::Result<u64> {
        let before = self.widget.fed.load(Ordering::SeqCst);
        self.widget.last_fed.store(0, Ordering::SeqCst);
        let t0 = self.send(Intent::NewTerminal);
        let w = self.widget.clone();
        until("the first output", move || {
            w.fed.load(Ordering::SeqCst) > before
        })
        .await?;
        self.widget.settle().await?;
        Ok(t0)
    }

    fn all_marks(&self) -> Vec<Mark> {
        let mut all = MARKS.lock().map(|m| m.clone()).unwrap_or_default();
        all.extend(daemon_marks(&self.logs));
        all
    }
}

const OPEN_HOPS: &[&str] = &[
    "intent.sent",
    "effect.open.sent",
    "rpc.open.received",
    "rpc.open.settings_read",
    "pty.spawned",
    "rpc.open.spawned",
    "effect.open.answered",
    "driver.opened.taken",
    "effect.output.subscribe",
    "rpc.output.attached",
    "rpc.output.snapshot_sent",
    "effect.output.subscribed",
    "pty.read",
    "rpc.output.broadcast_recv",
    "rpc.output.sent",
    "client.output.decoded",
    "effect.output.item",
    "driver.output.taken",
    "driver.output.applied",
    "driver.ready",
    "widget.ready",
    "ui.bytes_read",
    "widget.fed",
];

/// Off the open's path: the view the output's arrival renders, a frame later (the first, a snapshot,
/// is the one that draws the bytes when no ready notification does).
const OPEN_OFF_PATH: &[&str] = &["driver.view_start", "driver.view_built"];

const ECHO_HOPS: &[&str] = &[
    "intent.sent",
    "driver.input.taken",
    "driver.input.applied",
    "effect.input.sent",
    "rpc.input.received",
    "pty.write_start",
    "pty.read",
    "rpc.output.broadcast_recv",
    "rpc.output.sent",
    "client.output.decoded",
    "effect.output.item",
    "driver.output.taken",
    "driver.output.applied",
    "driver.ready",
    "widget.ready",
    "ui.bytes_read",
    "widget.fed",
];

/// Off the echo path: the daemon's answer to the input, and the view render a keystroke's echo no
/// longer causes (a count below the sample count says how often one still happens).
const ECHO_OFF_PATH: &[&str] = &[
    "pty.written",
    "effect.input.answered",
    "driver.view_start",
    "driver.rendered",
];

/// In the order they happen: the focus renders a view, the fresh widget draws the newest lines the
/// client kept, and the snapshot arrives after (and, lining up, draws nothing more).
const SWITCH_HOPS: &[&str] = &[
    "intent.sent",
    "driver.view_start",
    "driver.view_built",
    "ui.bytes_read",
    "widget.fed",
    "effect.output.subscribe",
    "rpc.output.attached",
    "rpc.output.snapshot_sent",
    "client.output.decoded",
    "effect.output.item",
    "driver.output.applied",
];

/// What one open looked like: the three numbers a user cares about, from the marks of its window.
struct OpenRow {
    ask_to_spawn: u64,
    shell_to_first_byte: u64,
    first_byte_to_fed: u64,
    ask_to_first_fed: u64,
    ask_to_ready: u64,
}

fn open_row(marks: &[Mark], t0: u64) -> Option<OpenRow> {
    let first = |hop: &str, from: u64| marks.iter().find(|m| m.hop == hop && m.t >= from);
    let received = first("rpc.open.received", t0)?.t;
    let spawned = first("pty.spawned", received)?.t;
    let byte = first("pty.read", spawned)?.t;
    let fed = marks
        .iter()
        .find(|m| m.hop == "widget.fed" && m.t >= byte)?
        .t;
    // The prompt is the last byte before a quiet of `quiet()`.
    let mut ready = byte;
    for m in marks.iter().filter(|m| m.hop == "pty.read" && m.t >= byte) {
        if m.t - ready > quiet().as_micros() as u64 {
            break;
        }
        ready = m.t;
    }
    Some(OpenRow {
        ask_to_spawn: spawned - t0,
        shell_to_first_byte: byte - spawned,
        first_byte_to_fed: fed - byte,
        ask_to_first_fed: fed - t0,
        ask_to_ready: ready - t0,
    })
}

fn print_open_rows(title: &str, rows: &[OpenRow]) {
    println!("\n{title}  (n = {}; ms: p50 / p95)", rows.len());
    let column = |name: &str, get: fn(&OpenRow) -> u64| {
        let mut v: Vec<u64> = rows.iter().map(get).collect();
        v.sort_unstable();
        println!("  {name:<58} {:>9} {:>9}", ms(pct(&v, 50)), ms(pct(&v, 95)));
    };
    column("ours: open asked -> shell process spawned", |r| {
        r.ask_to_spawn
    });
    column(
        "the shell: spawned -> its first byte (rc files here)",
        |r| r.shell_to_first_byte,
    );
    column("ours: first byte -> fed to the widget", |r| {
        r.first_byte_to_fed
    });
    column("open asked -> first bytes fed", |r| r.ask_to_first_fed);
    column("open asked -> prompt ready (last byte before quiet)", |r| {
        r.ask_to_ready
    });
}

/// `script -q /dev/null <argv>` with an open stdin (a PTY, as a terminal gives), time to exit.
fn pty_run(argv: &[&str], home: &Path) -> Option<u64> {
    use std::process::{Command, Stdio};
    let start = std::time::Instant::now();
    let mut child = Command::new("script")
        .args(["-q", "/dev/null"])
        .args(argv)
        .env(ot_platform::HOME_VAR, home)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take();
    child.wait().ok()?;
    drop(stdin);
    u64::try_from(start.elapsed().as_micros()).ok()
}

fn login_shell_alone(home: &Path) {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_owned());
    let run = |argv: &[&str]| -> Vec<u64> {
        let mut v: Vec<u64> = (0..8).filter_map(|_| pty_run(argv, home)).collect();
        v.sort_unstable();
        v
    };
    let floor = run(&["/usr/bin/true"]);
    let shell_runs = run(&[shell.as_str(), "-l", "-i", "-c", "exit"]);
    println!(
        "\nthe login shell alone: `{shell} -l -i -c exit` under a PTY (n = 8; ms: p50 / p95 / min)"
    );
    println!(
        "  `script` + true (the harness's own floor)          {:>9} {:>9} {:>9}",
        ms(pct(&floor, 50)),
        ms(pct(&floor, 95)),
        ms(floor.first().copied().unwrap_or(0))
    );
    println!(
        "  shell, HOME={:<40} {:>9} {:>9} {:>9}",
        home.display()
            .to_string()
            .chars()
            .take(38)
            .collect::<String>(),
        ms(pct(&shell_runs, 50)),
        ms(pct(&shell_runs, 95)),
        ms(shell_runs.first().copied().unwrap_or(0))
    );
}

fn type_bytes(rig: &Rig, id: &str, data: &[u8]) -> u64 {
    rig.send(Intent::TerminalInput {
        terminal_id: id.to_owned(),
        data: data.to_vec(),
    })
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, not a check"]
async fn terminal_latency() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(
            Capture.with_filter(
                tracing_subscriber::filter::Targets::new()
                    .with_target("ot_timing", tracing::Level::DEBUG),
            ),
        )
        .init();
    let (daemons, opens, chars) = (
        knob("OT_TERM_BENCH_DAEMONS", 3),
        knob("OT_TERM_BENCH_OPENS", 4),
        knob("OT_TERM_BENCH_CHARS", 200),
    );
    println!(
        "\nterminal latency: {daemons} fresh otd, {opens} warm opens each, {chars} echoed characters, shell HOME = {}",
        if real_home() {
            "the real one"
        } else {
            "an empty folder"
        }
    );

    let (mut cold, mut warm) = (Vec::new(), Vec::new());
    let (mut cold_rows, mut warm_rows) = (Vec::new(), Vec::new());
    for round in 0..daemons {
        let rig = rig().await?;
        let last = round + 1 == daemons;
        let mut asked = Vec::new();
        for n in 0..=opens {
            let t0 = rig.open().await?;
            asked.push(t0);
            // One shell at a time, so a window holds one open.
            if let Some(id) = rig.widget.focused() {
                rig.controller
                    .intent(Intent::DismissTerminal { terminal_id: id });
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let _ = n;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let all = rig.all_marks();
        for (n, t0) in asked.iter().enumerate() {
            let end = asked.get(n + 1).copied().unwrap_or(u64::MAX);
            let marks = window(&all, *t0, end);
            let target = if n == 0 {
                (&mut cold, &mut cold_rows)
            } else {
                (&mut warm, &mut warm_rows)
            };
            if let Some(row) = open_row(&marks, *t0) {
                target.1.push(row);
            }
            target.0.push((*t0, marks));
        }
        if !last {
            continue;
        }

        // ----- the echo, in this daemon -----
        let t0 = rig.open().await?;
        let id = rig
            .widget
            .focused()
            .ok_or_else(|| anyhow::anyhow!("no focused terminal"))?;
        let _ = t0;
        let before = rig.widget.fed.load(Ordering::SeqCst);
        type_bytes(&rig, &id, b"cat\r");
        let w = rig.widget.clone();
        until("cat's echo", move || w.fed.load(Ordering::SeqCst) > before).await?;
        rig.widget.settle().await?;
        let mut starts = Vec::new();
        for n in 0..chars {
            let before = rig.widget.fed.load(Ordering::SeqCst);
            let byte = b'a' + u8::try_from(n % 26)?;
            starts.push(type_bytes(&rig, &id, &[byte]));
            let w = rig.widget.clone();
            until("an echo", move || w.fed.load(Ordering::SeqCst) > before).await?;
            // Let the frame's tail finish, so the next sample starts clean.
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let all = rig.all_marks();
        let echo: Vec<(u64, Vec<Mark>)> = starts
            .iter()
            .enumerate()
            .map(|(n, t0)| {
                let end = starts.get(n + 1).copied().unwrap_or(u64::MAX);
                (*t0, window(&all, *t0, end))
            })
            .collect();
        chain_table(
            "keystroke echo (typed into cat, one character at a time)",
            &echo,
            ECHO_HOPS,
            ECHO_OFF_PATH,
        );
        let mut totals: Vec<u64> = echo
            .iter()
            .filter_map(|(t0, marks)| {
                marks
                    .iter()
                    .find(|m| m.hop == "widget.fed")
                    .map(|m| m.t - t0)
            })
            .collect();
        totals.sort_unstable();
        println!(
            "\n  echo, intent -> fed to the widget: p50 {} ms  p95 {} ms  max {} ms (n={})",
            ms(pct(&totals, 50)).trim(),
            ms(pct(&totals, 95)).trim(),
            ms(totals.last().copied().unwrap_or(0)).trim(),
            totals.len()
        );

        // ----- a tab switch that replays a full buffer -----
        for (label, line) in [
            (
                "5,000 lines of 100 columns (a full scrollback by lines)",
                "yes 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789 | head -n 5000\r",
            ),
            (
                "8 MiB (the byte cap: 6,000 lines of 1,500 columns)",
                "yes $(printf 'x%.0s' {1..1500}) | head -n 6000\r",
            ),
        ] {
            // `cat` is still running in the first tab: leave it, and use two fresh shells.
            let mut ids = Vec::new();
            for _ in 0..2 {
                rig.open().await?;
                let id = rig
                    .widget
                    .focused()
                    .ok_or_else(|| anyhow::anyhow!("no focused terminal"))?;
                let before = rig.widget.fed.load(Ordering::SeqCst);
                type_bytes(&rig, &id, line.as_bytes());
                let w = rig.widget.clone();
                until("the fill", move || w.fed.load(Ordering::SeqCst) > before).await?;
                rig.widget.settle().await?;
                ids.push(id);
            }
            let mut starts = Vec::new();
            for n in 0..6 {
                let target = ids[n % 2].clone();
                rig.widget.last_fed.store(0, Ordering::SeqCst);
                let before = rig.widget.fed.load(Ordering::SeqCst);
                starts.push(rig.send(Intent::FocusTerminal {
                    terminal_id: target,
                }));
                let w = rig.widget.clone();
                until("the switch", move || w.fed.load(Ordering::SeqCst) > before).await?;
                rig.widget.settle().await?;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            let all = rig.all_marks();
            let switches: Vec<(u64, Vec<Mark>)> = starts
                .iter()
                .enumerate()
                .map(|(n, t0)| {
                    let end = starts.get(n + 1).copied().unwrap_or(u64::MAX);
                    (*t0, window(&all, *t0, end))
                })
                .collect();
            chain_table(
                &format!("tab switch replaying {label}"),
                &switches,
                SWITCH_HOPS,
                &[],
            );
            let draws = |last: bool| -> Vec<u64> {
                switches
                    .iter()
                    .filter_map(|(_, m)| {
                        let mut fed = m.iter().filter(|m| m.hop == "widget.fed");
                        if last { fed.next_back() } else { fed.next() }.map(|m| m.bytes)
                    })
                    .collect()
            };
            let at = |last: bool| -> Vec<u64> {
                let mut v: Vec<u64> = switches
                    .iter()
                    .filter_map(|(t0, m)| {
                        let mut fed = m.iter().filter(|m| m.hop == "widget.fed");
                        if last { fed.next_back() } else { fed.next() }.map(|m| m.t - t0)
                    })
                    .collect();
                v.sort_unstable();
                v
            };
            let (first, last) = (at(false), at(true));
            println!(
                "  first draw (the newest lines of the bytes the client kept): p50 {} p95 {} ms; last draw (the same one when the snapshot adds nothing): p50 {} p95 {} ms",
                ms(pct(&first, 50)).trim(),
                ms(pct(&first, 95)).trim(),
                ms(pct(&last, 50)).trim(),
                ms(pct(&last, 95)).trim()
            );
            println!(
                "  bytes drawn: first draw {:?}, last draw {:?}; widget resets per switch {:?}",
                draws(false),
                draws(true),
                switches
                    .iter()
                    .map(|(_, m)| m.iter().filter(|m| m.hop == "widget.fed.reset").count())
                    .collect::<Vec<_>>()
            );
        }
    }

    print_open_rows(
        "terminals.open, cold (the first in a fresh otd + app)",
        &cold_rows,
    );
    print_open_rows(
        "terminals.open, warm (later opens in the same otd + app)",
        &warm_rows,
    );
    chain_table(
        "open, cold: every hop, first occurrence",
        &cold,
        OPEN_HOPS,
        OPEN_OFF_PATH,
    );
    chain_table(
        "open, warm: every hop, first occurrence",
        &warm,
        OPEN_HOPS,
        OPEN_OFF_PATH,
    );

    let home = if real_home() {
        PathBuf::from(std::env::var(ot_platform::HOME_VAR)?)
    } else {
        tempfile::tempdir()?.keep()
    };
    login_shell_alone(&home);
    Ok(())
}
