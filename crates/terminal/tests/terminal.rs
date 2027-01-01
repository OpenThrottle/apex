//! Spawns real `/bin/sh` terminals, on Windows with Git's `sh`.

use std::collections::BTreeMap;
use std::time::Duration;

use ot_terminal::{
    ExitStatus, Limits, RegistryConfig, TerminalRegistry, TerminalSpec, TerminalState,
};
use tokio::sync::broadcast::error::RecvError;

/// As little as a shell needs: a program on Windows does not start without the system's folder, and
/// Git's tools are where this process finds them.
fn env() -> BTreeMap<String, String> {
    if !cfg!(windows) {
        return BTreeMap::from([("PATH".to_owned(), "/usr/bin:/bin".to_owned())]);
    }
    ["PATH", "SystemRoot", "TEMP"]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), std::env::var(name).ok()?)))
        .collect()
}

fn spec(command: &str) -> TerminalSpec {
    let mut spec = TerminalSpec::new(command, std::env::temp_dir());
    spec.shell = Some(ot_platform::shell::sh_here());
    spec.env = env();
    spec.stop_grace = Duration::from_millis(500);
    spec
}

/// An interactive `/bin/sh` whose home is the temp folder, so the user's profile is not read.
fn shell() -> TerminalSpec {
    let mut spec = TerminalSpec::interactive(std::env::temp_dir());
    spec.shell = Some(ot_platform::shell::sh_here());
    spec.shell_args = vec!["-l".to_owned(), "-i".to_owned()];
    spec.env = env();
    let home = std::env::temp_dir().to_string_lossy().into_owned();
    spec.env.insert("HOME".to_owned(), home);
    spec.env.insert("ENV".to_owned(), String::new());
    spec.stop_grace = Duration::from_millis(500);
    spec
}

/// Reads the live stream into `seen` until it contains `needle`.
async fn read_until(attach: &mut ot_terminal::Attach, seen: &mut String, needle: &str) {
    let wait = async {
        while !seen.contains(needle) {
            match attach.live.recv().await {
                Ok(chunk) => seen.push_str(&String::from_utf8_lossy(&chunk)),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => break,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("never saw {needle:?} in {seen:?}"));
}

/// Asks with `ask` (a line for the shell) until the live stream contains `needle`, or panics with
/// everything seen after `within`. For an answer that can come back stale, such as `stty size` just
/// after a resize, and for output a lagging reader can miss.
async fn ask_until(
    t: &ot_terminal::Terminal,
    attach: &mut ot_terminal::Attach,
    seen: &mut String,
    ask: &[u8],
    needle: &str,
    within: Duration,
) {
    let asking = async {
        while !seen.contains(needle) {
            t.write(ask.to_vec()).await.expect("write");
            let answer = read_until(attach, seen, needle);
            let _ = tokio::time::timeout(Duration::from_secs(1), answer).await;
        }
    };
    if tokio::time::timeout(within, asking).await.is_err() {
        panic!("never saw {needle:?} within {within:?}: {seen:?}");
    }
}

/// A registry that, when dropped, signals every terminal still running in it. A test that panics
/// with a shell open would otherwise hang until nextest kills it: the runtime's drop waits for the
/// terminal's blocking reader and waiter, and those end only when the process does.
struct Registry(TerminalRegistry);

impl std::ops::Deref for Registry {
    type Target = TerminalRegistry;

    fn deref(&self) -> &TerminalRegistry {
        &self.0
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        for info in self.0.list() {
            if let Some(t) = self.0.get(&info.id) {
                t.request_stop();
            }
        }
    }
}

fn registry() -> Registry {
    Registry(TerminalRegistry::new(RegistryConfig::default()))
}

/// `bytes` with escape sequences (CSI, OSC and two-byte ones) removed: what a snapshot says as text.
fn text(bytes: &[u8]) -> String {
    let s = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\x1b' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
            Some(']') => {
                while let Some(c) = chars.next() {
                    if c == '\x07' || (c == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn numbers(bytes: &[u8]) -> Vec<u32> {
    text(bytes)
        .lines()
        .filter_map(|l| l.trim().parse().ok())
        .collect()
}

#[tokio::test]
async fn exit_code_is_reported() {
    let reg = registry();
    let t = reg.start("k", spec("echo hi; exit 7")).expect("start");
    assert_eq!(t.wait_exit().await, ExitStatus::Code(7));
    assert_eq!(t.state(), TerminalState::Exited(ExitStatus::Code(7)));
    let attach = t.attach();
    assert!(String::from_utf8_lossy(&attach.snapshot).contains("hi"));
}

#[tokio::test]
async fn only_the_given_environment_is_passed() {
    let reg = registry();
    let mut s = spec("echo \"[$FOO][$HOME]\"");
    s.env.insert("FOO".into(), "bar".into());
    let t = reg.start("k", s).expect("start");
    t.wait_exit().await;
    let out = String::from_utf8_lossy(&t.attach().snapshot).to_string();
    assert!(out.contains("[bar]["), "{out}");
}

#[tokio::test]
async fn replay_then_live_has_no_gap_or_duplicate() {
    let reg = registry();
    let t = reg
        .start(
            "k",
            spec("i=1; while [ $i -le 200 ]; do echo $i; i=$((i+1)); sleep 0.005; done"),
        )
        .expect("start");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut attach = t.attach();
    let mut all = attach.snapshot.clone();
    assert!(!all.is_empty(), "attached mid-run");
    loop {
        match attach.live.recv().await {
            Ok(chunk) => all.extend_from_slice(&chunk),
            Err(RecvError::Closed) => break,
            Err(RecvError::Lagged(n)) => panic!("lagged by {n}"),
        }
    }
    t.wait_exit().await;
    assert_eq!(numbers(&all), (1..=200).collect::<Vec<_>>());
}

#[tokio::test]
async fn a_late_attach_gets_history_only() {
    let reg = registry();
    let t = reg.start("k", spec("echo one; echo two")).expect("start");
    t.wait_exit().await;
    let attach = t.attach();
    let text = String::from_utf8_lossy(&attach.snapshot).to_string();
    assert!(text.contains("one") && text.contains("two"), "{text}");
}

#[tokio::test]
async fn scrollback_is_bounded_by_lines() {
    let reg = registry();
    let mut s = spec("i=1; while [ $i -le 100 ]; do echo $i; i=$((i+1)); done");
    s.limits = Limits {
        max_lines: 10,
        max_bytes: 1 << 20,
    };
    s.size = Some((5, 20));
    let t = reg.start("k", s).expect("start");
    t.wait_exit().await;
    // Ten lines of history above a five-row screen whose last row is the empty one after "100".
    let nums = numbers(&t.attach().snapshot);
    assert_eq!(nums, (87..=100).collect::<Vec<_>>());
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "a Windows console prints its own redrawing of the output, not the bytes"
)]
async fn the_snapshot_follows_the_screen_not_the_output() {
    let reg = registry();
    // Thousands of redraws of one line: the snapshot holds the line once.
    let mut s = spec("i=1; while [ $i -le 2000 ]; do printf '\\rcounting %d' $i; i=$((i+1)); done");
    s.size = Some((5, 40));
    let t = reg.start("k", s).expect("start");
    t.wait_exit().await;
    let attach = t.attach();
    assert!(attach.end > 20_000, "printed {} bytes", attach.end);
    assert!(attach.snapshot.len() < 100, "{:?}", text(&attach.snapshot));
    assert!(text(&attach.snapshot).contains("counting 2000"));
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "a Windows console prints its own redrawing of the output, not the bytes"
)]
async fn a_reader_that_fell_a_little_behind_gets_the_raw_bytes_it_missed() {
    let reg = registry();
    let t = reg.start("k", spec("echo one; echo two")).expect("start");
    t.wait_exit().await;
    let all = t.attach();
    assert_eq!(all.start, None, "no offset: the rendered screen");
    // A reader that holds all but the last line gets that line as printed.
    let rest = t.attach_from(Some(all.end - 5));
    assert_eq!(
        (rest.start, rest.end, rest.snapshot.as_slice()),
        (Some(all.end - 5), all.end, &b"two\r\n"[..])
    );
    // One that claims more than was printed gets the screen.
    assert_eq!(t.attach_from(Some(all.end + 1)).start, None);
}

#[tokio::test]
async fn a_reader_too_far_behind_gets_the_screen() {
    let reg = registry();
    let mut s = spec("i=1; while [ $i -le 200 ]; do echo $i; i=$((i+1)); done");
    s.limits = Limits {
        max_lines: 10_000,
        max_bytes: 100,
    };
    let t = reg.start("k", s).expect("start");
    t.wait_exit().await;
    let attach = t.attach_from(Some(0));
    assert_eq!(attach.start, None, "the front was dropped");
    assert!(text(&attach.snapshot).contains("\n1\r"));
}

#[tokio::test]
async fn input_and_resize_reach_the_process() {
    let reg = registry();
    let t = reg
        .start("k", spec("read x; echo got:$x; stty size"))
        .expect("start");
    // No race with `stty size`: the resize is done before the input that lets the shell reach it.
    t.resize(30, 100).expect("resize");
    t.write(b"hello\n".to_vec()).await.expect("write");
    assert_eq!(t.wait_exit().await, ExitStatus::Code(0));
    let out = String::from_utf8_lossy(&t.attach().snapshot).to_string();
    assert!(out.contains("got:hello"), "{out}");
    assert!(out.contains("30 100"), "{out}");
    assert!(t.write(b"x".to_vec()).await.is_err());
}

#[tokio::test]
async fn stop_terminates_the_process_group() {
    let reg = registry();
    let t = reg.start("k", spec("sleep 100")).expect("start");
    assert!(t.is_running());
    let status = t.stop().await;
    assert!(matches!(status, ExitStatus::Signal(_)), "{status:?}");
    assert!(!t.is_running());
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "Windows has no SIGTERM: a stop ends the program at once"
)]
async fn stop_escalates_to_sigkill_after_the_grace() {
    let reg = registry();
    let t = reg
        .start(
            "k",
            spec("trap '' TERM; echo ready; while :; do sleep 1; done"),
        )
        .expect("start");
    let mut attach = t.attach();
    // Wait for the trap to be installed.
    while !String::from_utf8_lossy(&attach.snapshot).contains("ready") {
        if let Ok(chunk) = attach.live.recv().await {
            attach.snapshot.extend_from_slice(&chunk);
        }
    }
    let started = std::time::Instant::now();
    let status = t.stop().await;
    assert!(matches!(status, ExitStatus::Signal(_)), "{status:?}");
    assert!(started.elapsed() >= Duration::from_millis(400));
}

#[tokio::test]
async fn find_running_and_replace() {
    let reg = registry();
    let first = reg.start("a:1", spec("sleep 100")).expect("start");
    assert_eq!(
        reg.find_running("a:1").map(|t| t.id().clone()),
        Some(first.id().clone())
    );
    assert!(reg.find_running("other").is_none());
    assert!(
        reg.start("a:1", spec("true")).is_err(),
        "running key refuses a second"
    );

    first.stop().await;
    assert!(reg.find_running("a:1").is_none());
    assert_eq!(reg.list().len(), 1, "the finished one is kept");

    let second = reg.start("a:1", spec("true")).expect("replace");
    assert_ne!(second.id(), first.id());
    let list = reg.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].id, *second.id());
    assert!(reg.get(first.id()).is_none());
}

#[tokio::test]
async fn dismiss_forgets_a_running_terminal_at_once_and_stops_it_in_the_background() {
    let reg = registry();
    let t = reg.start("k", spec("sleep 100")).expect("start");
    reg.dismiss(t.id()).expect("dismiss");
    assert!(reg.list().is_empty());
    assert!(reg.dismiss(t.id()).is_err());
    let status = t.wait_exit().await;
    assert!(matches!(status, ExitStatus::Signal(_)), "{status:?}");
}

#[tokio::test]
#[cfg_attr(
    windows,
    ignore = "Windows has no SIGTERM: a stop ends the program at once"
)]
async fn request_stop_returns_before_a_trapped_term_ends_and_kills_after_the_grace() {
    let reg = registry();
    // A grace long enough that "returned at once" can have a bound a loaded machine still meets.
    let mut s = spec("trap '' TERM; echo ready; while :; do sleep 1; done");
    s.stop_grace = Duration::from_secs(2);
    let t = reg.start("k", s).expect("start");
    let mut attach = t.attach();
    while !String::from_utf8_lossy(&attach.snapshot).contains("ready") {
        if let Ok(chunk) = attach.live.recv().await {
            attach.snapshot.extend_from_slice(&chunk);
        }
    }
    let started = std::time::Instant::now();
    t.request_stop();
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert!(t.is_running(), "SIGTERM is trapped");
    let status = t.wait_exit().await;
    assert!(matches!(status, ExitStatus::Signal(_)), "{status:?}");
    assert!(started.elapsed() >= Duration::from_millis(1_900));
}

#[tokio::test]
async fn stop_all_stops_every_running_terminal_and_keeps_them_listed() {
    let reg = registry();
    let command = reg.start("a", spec("sleep 100")).expect("start");
    let interactive = reg.start("b", shell()).expect("start");
    let done = reg.start("c", spec("true")).expect("start");
    done.wait_exit().await;

    reg.stop_all().await;
    assert!(!command.is_running());
    assert!(!interactive.is_running());
    assert_eq!(reg.list().len(), 3);
}

#[tokio::test]
async fn at_most_twenty_finished_are_kept_oldest_first() {
    let reg = registry();
    let mut ids = Vec::new();
    for i in 0..25 {
        let t = reg.start(&format!("k{i}"), spec("true")).expect("start");
        t.wait_exit().await;
        ids.push(t.id().clone());
    }
    let list = reg.list();
    assert_eq!(list.len(), 20);
    let kept: Vec<_> = list.iter().map(|i| i.id.clone()).collect();
    assert_eq!(kept, ids[5..].to_vec());
}

#[tokio::test]
async fn running_terminals_do_not_count_toward_the_finished_cap() {
    let reg = Registry(TerminalRegistry::new(RegistryConfig { max_finished: 1 }));
    let running = reg.start("run", spec("sleep 100")).expect("start");
    for i in 0..3 {
        let t = reg.start(&format!("k{i}"), spec("true")).expect("start");
        t.wait_exit().await;
    }
    let list = reg.list();
    assert_eq!(list.len(), 2);
    assert!(list.iter().any(|i| i.id == *running.id()));
    reg.dismiss(running.id()).expect("dismiss");
}

#[tokio::test]
async fn an_interactive_shell_echoes_input_resizes_and_exits_cleanly() {
    let reg = registry();
    let t = reg.start("shell:1", shell()).expect("start");
    assert!(t.is_interactive());
    assert_eq!(t.command(), ot_platform::shell::sh_here().to_string_lossy());
    assert!(reg.list()[0].interactive);
    let mut attach = t.attach();
    let mut seen = String::from_utf8_lossy(&attach.snapshot).into_owned();

    // The arithmetic is expanded by the shell, so the echo of the typed line cannot match.
    t.write(b"echo typed-$((40+2))\n".to_vec())
        .await
        .expect("write");
    read_until(&mut attach, &mut seen, "typed-42").await;

    t.resize(33, 101).expect("resize");
    // Under a loaded machine `stty size` has been seen to print the old 24 80; ask again rather
    // than fail on that first answer.
    ask_until(
        &t,
        &mut attach,
        &mut seen,
        b"stty size\n",
        "33 101",
        Duration::from_secs(10),
    )
    .await;

    t.write(b"exit\n".to_vec()).await.expect("write");
    assert_eq!(t.wait_exit().await, ExitStatus::Code(0));
}

#[tokio::test]
async fn an_interactive_shell_exits_with_its_status() {
    let reg = registry();
    let t = reg.start("shell:1", shell()).expect("start");
    t.write(b"exit 3\n".to_vec()).await.expect("write");
    assert_eq!(t.wait_exit().await, ExitStatus::Code(3));
}

#[tokio::test]
async fn stop_ends_an_interactive_shell() {
    let reg = registry();
    let t = reg.start("shell:1", shell()).expect("start");
    let mut attach = t.attach();
    let mut seen = String::from_utf8_lossy(&attach.snapshot).into_owned();
    t.write(b"echo up-$((1+1))\n".to_vec())
        .await
        .expect("write");
    read_until(&mut attach, &mut seen, "up-2").await;
    // An interactive shell ignores SIGTERM; it is hung up instead. The bound only catches a stop
    // that never ends; how fast it ends depends on the machine's load.
    let started = std::time::Instant::now();
    let status = t.stop().await;
    assert!(matches!(status, ExitStatus::Signal(_)), "{status:?}");
    assert!(!t.is_running());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn a_command_spec_is_not_interactive() {
    assert_eq!(
        TerminalSpec::new("ls", "/").launch,
        ot_terminal::Launch::Command("ls".to_string())
    );
    assert_eq!(
        TerminalSpec::interactive("/").launch,
        ot_terminal::Launch::Shell
    );
}

/// Polls `is_busy` until it is `want`, or panics after `within`.
async fn busy_becomes(t: &ot_terminal::Terminal, want: bool, within: Duration) {
    let wait = async {
        while t.is_busy() != want {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(within, wait)
        .await
        .unwrap_or_else(|_| panic!("is_busy never became {want}"));
}

#[tokio::test]
async fn a_shell_is_busy_only_while_a_foreground_job_runs() {
    let reg = registry();
    let t = reg.start("shell:1", shell()).expect("start");
    let mut attach = t.attach();
    let mut seen = String::from_utf8_lossy(&attach.snapshot).into_owned();

    // Idle at the prompt: the shell itself holds the PTY.
    t.write(b"echo ready-$((1+1))\n".to_vec())
        .await
        .expect("write");
    read_until(&mut attach, &mut seen, "ready-2").await;
    busy_becomes(&t, false, Duration::from_secs(5)).await;

    t.write(b"sleep 2\n".to_vec()).await.expect("write");
    busy_becomes(&t, true, Duration::from_secs(5)).await;
    // The job ends and the shell takes the PTY back.
    busy_becomes(&t, false, Duration::from_secs(5)).await;

    t.stop().await;
    assert!(!t.is_busy(), "an exited terminal is not busy");
}

#[tokio::test]
async fn a_command_terminal_is_busy_while_it_runs() {
    let reg = registry();
    let t = reg.start("k", spec("sleep 1")).expect("start");
    assert!(t.is_busy());
    t.wait_exit().await;
    assert!(!t.is_busy());
}

#[tokio::test]
async fn a_shell_reports_its_title_and_foreground_program() {
    let reg = registry();
    let t = reg.start("shell:1", shell()).expect("start");
    assert_eq!(t.title(), None);
    assert_eq!(
        t.foreground_program(),
        None,
        "the idle shell is not a program"
    );

    t.write(b"printf '\\033]0;hello\\007'; sleep 3\n".to_vec())
        .await
        .expect("write");
    let wait = async {
        // Between the shell's fork and the job's exec the job still carries the shell's name.
        while t.title().as_deref() != Some("hello")
            || t.foreground_program().as_deref() != Some("sleep")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .expect("the title and the program show");
    assert_eq!(t.foreground_program().as_deref(), Some("sleep"));

    busy_becomes(&t, false, Duration::from_secs(5)).await;
    assert_eq!(t.foreground_program(), None);
    t.stop().await;
}
