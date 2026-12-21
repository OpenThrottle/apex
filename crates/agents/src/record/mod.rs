//! Recording a real agent CLI into `fixtures/replays/` (the format is in that folder's README).
//!
//! Dev tooling, driven by `cargo run -p ot-agents --example record_agent`. It lives in this crate
//! because it needs the drivers: `ot` may depend only on `ot-client` (`cargo xtask
//! check-boundaries`), so a subcommand there could not build a `CommandSpec`.
//!
//! [`record_scenario`] runs each turn in its own fresh temp directory with the real CLI, keeps
//! stdout line by line, sanitizes everything ([`sanitize`]) and refuses to write a recording that
//! still leaks a path, an email or a token. Nothing is written unless every turn passes.

pub mod profile;
pub mod sanitize;
pub mod scenario;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::time::Instant;
use uuid::Uuid;

use self::profile::{Profile, profile};
use self::sanitize::{Sanitizer, find_leaks, host_paths, host_paths_with};
pub use self::scenario::{
    Answer, ArgSwap, STEER_MESSAGE, STEER_PROMPT, STRIPES_PNG, Scenario, Steering, Turn, scenarios,
};
use crate::claude::ClaudeDriver;
use crate::{
    AgentDriver, AgentEvent, CommandSpec, PermissionDecision, PermissionMode, RunRequest, Session,
    SessionIds, Steer,
};
use ot_api::domain::{ChatAccess, QUESTION_TOOL};

/// How long after the streaming marker an interrupt scenario sends SIGTERM, unless the CLI's
/// profile says otherwise.
pub const INTERRUPT_AFTER: Duration = Duration::from_secs(2);
/// How long a CLI gets to end after SIGTERM, or to run at all (unless its profile says longer),
/// before it is killed.
const GRACE: Duration = Duration::from_secs(15);
pub(crate) const RUN_LIMIT: Duration = Duration::from_secs(300);

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}: {1}")]
    Scenario(String, String),
    #[error("no recording profile for driver {0:?}")]
    UnknownDriver(String),
}

/// What one run of the CLI produced, raw.
#[derive(Debug)]
struct Capture {
    argv: Vec<String>,
    stdout: Vec<String>,
    /// Each line written to the CLI's stdin, with the number of stdout lines read before it.
    stdin: Vec<(usize, String)>,
    /// The permission requests answered.
    answered: usize,
    stderr: String,
    code: Option<i32>,
    signal: Option<&'static str>,
}

/// The CLI's version, as `<program> --version` prints it.
pub async fn cli_version(program: &std::ffi::OsStr) -> Result<String, RecordError> {
    let out = Command::new(program).arg("--version").output().await?;
    let text = String::from_utf8_lossy(&out.stdout);
    // Hermes says more on the lines after it.
    Ok(text.lines().next().unwrap_or_default().trim().to_owned())
}

/// Record every turn of `scenario` with the real CLI behind `driver`, writing one
/// `<stem>.ndjson` per turn into `out_dir`. Returns the files written.
pub async fn record_scenario(
    driver: &dyn AgentDriver,
    scenario: &Scenario,
    out_dir: &Path,
) -> Result<Vec<PathBuf>, RecordError> {
    let fail = |msg: String| RecordError::Scenario(scenario.slug.to_owned(), msg);
    if !scenario.is_for(driver.id()) {
        return Err(fail(format!(
            "not a scenario of the {} driver",
            driver.id()
        )));
    }
    let profile =
        profile(driver.id()).ok_or_else(|| RecordError::UnknownDriver(driver.id().to_owned()))?;
    let cwd = tempfile::Builder::new()
        .prefix("ot-record-cwd-")
        .tempdir()?;
    for (name, content) in scenario.seed {
        let path = cwd.path().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, content)?;
    }
    if scenario.git {
        git_init(cwd.path()).await?;
    }
    let mut extras = Vec::new();
    if scenario.extra_dirs.len() > scenario::MAX_EXTRA_DIRS {
        return Err(fail("too many extra directories".to_owned()));
    }
    for files in scenario.extra_dirs {
        let dir = tempfile::Builder::new()
            .prefix("ot-record-extra-")
            .tempdir()?;
        for (name, content) in *files {
            std::fs::write(dir.path().join(name), content)?;
        }
        extras.push(dir);
    }
    let extra_paths: Vec<PathBuf> = extras.iter().map(|d| d.path().to_path_buf()).collect();
    (profile.setup)(cwd.path())?;
    // The picture, outside every directory the run is given.
    let pictures = tempfile::Builder::new()
        .prefix("ot-record-extra-")
        .tempdir()?;
    let picture = pictures.path().join("picture.png");
    std::fs::write(&picture, scenario::STRIPES_PNG)?;
    let mut redacted = extra_paths.clone();
    if scenario.turns.iter().any(|turn| turn.image) {
        redacted.push(pictures.path().to_path_buf());
    }
    let mut paths = host_paths_with(cwd.path(), &redacted);
    paths.extend((profile.config_home)());
    let mut sanitizer = Sanitizer::new(paths).with_redact_keys(profile.redact_keys);
    let model = scenario.model.or(profile.default_model);
    let session = Uuid::now_v7();
    let mut pending: Vec<(PathBuf, String)> = Vec::new();
    // A CLI that assigns its own conversation id (Codex, agy) is resumed by the one it reported.
    let mut assigned: Option<String> = None;
    let capabilities = driver.capabilities();
    let efforts = capabilities.efforts;
    let supervised = capabilities.access_modes.contains(&ChatAccess::Supervised);

    for (index, turn) in scenario.turns.iter().enumerate() {
        let mut request = RunRequest {
            images: turn.image.then(|| picture.clone()).into_iter().collect(),
            model: model.map(str::to_owned),
            // A driver with no supervised mode (Goose) records the neutral turns with full access.
            permission: if turn.permission == PermissionMode::Default && !supervised {
                PermissionMode::Bypass
            } else {
                turn.permission
            },
            // The scenarios' `max` is each CLI's top effort. A CLI with no effort setting (Cursor:
            // the model id names it) records the turn at its default.
            effort: turn
                .effort
                .filter(|_| !efforts.is_empty())
                .map(|e| if e == "max" { profile.top_effort } else { e }.to_owned()),
            append_system_prompt: turn.append_system_prompt.map(str::to_owned),
            cwd: Some(cwd.path().to_path_buf()),
            add_dirs: if turn.add_dirs {
                extra_paths.clone()
            } else {
                Vec::new()
            },
            session: {
                let id = assigned.clone().unwrap_or_else(|| session.to_string());
                if index == 0 {
                    Session::New(session)
                } else if turn.fork {
                    Session::Fork {
                        from: id,
                        new: Uuid::now_v7(),
                    }
                } else {
                    Session::Resume(id)
                }
            },
            permission_prompts: turn.prompts.is_some(),
            steerable: turn.steer.is_some(),
            mcp: turn.strict_mcp.then(ot_api::domain::McpResolution::default),
            allowed_commands: turn
                .allowed_commands
                .iter()
                .map(|command| (*command).to_owned())
                .collect(),
            ..RunRequest::new(turn.prompt, session)
        };
        // Kept until the run ends.
        let _staged = driver.stage_images(&mut request).map_err(fail)?;
        let mut spec = driver
            .command(&request)
            .map_err(|e| fail(format!("building the command: {e}")))?;
        swap_args(&mut spec.args, turn.swap_args).map_err(fail)?;
        if let Some(before_run) = turn.before_run {
            before_run(&spec).map_err(|e| fail(format!("before the run: {e}")))?;
        }
        // Hermes is started by the sandbox, which has no version to tell.
        let program = match driver.binary() {
            Some(binary) if spec.program == crate::hermes::guard::SANDBOX_EXEC => binary.program(),
            _ => spec.program.clone(),
        };
        let version = cli_version(&program).await?;
        let stem = scenario.stem(index);
        let recorded_at = rfc3339_millis(std::time::SystemTime::now());
        let capture = match turn.steer {
            Some(steering) => {
                capture_steered(
                    driver,
                    &request,
                    &spec,
                    steering,
                    turn.prompts,
                    profile.run_limit,
                )
                .await?
            }
            None => {
                capture(
                    &spec,
                    turn.interrupt
                        .then_some((profile.streaming_marker, profile.interrupt_after)),
                    turn.prompts.map(|answer| Prompting {
                        first: ClaudeDriver::user_message(turn.prompt),
                        answer,
                    }),
                    profile.run_limit,
                )
                .await?
            }
        };

        if turn.prompts.is_some() && !turn.no_prompt_expected && capture.answered == 0 {
            return Err(fail(format!(
                "{stem}: the CLI sent no permission request to answer"
            )));
        }

        if !scenario.expect_failure && capture.code != Some(0) {
            let tail = capture.stdout.len().saturating_sub(3);
            return Err(fail(format!(
                "{stem}: exited {:?}; stderr: {}; last stdout: {}",
                capture.code,
                capture.stderr.trim(),
                capture.stdout[tail..].join("\n")
            )));
        }
        // Cline says that it was stopped, and exits 0.
        let stopped = turn.interrupt
            && capture
                .stdout
                .iter()
                .any(|line| line.contains(r#""type":"run_aborted""#));
        if scenario.expect_failure && capture.code == Some(0) && !stopped {
            return Err(fail(format!("{stem}: expected a failure but it exited 0")));
        }
        if index == 0 && driver.traits().session_ids == SessionIds::Assigned {
            assigned = reported_session(driver, &capture.stdout);
            if assigned.is_none() && scenario.turns.len() > 1 {
                return Err(fail(format!(
                    "{stem}: the CLI reported no session id to resume"
                )));
            }
        }
        let text = fixture_text(
            &mut sanitizer,
            &profile,
            &Header {
                backend: driver.id(),
                cli_version: &version,
                model,
                recorded_at: &recorded_at,
                scenario: &stem,
            },
            &capture,
        );
        let leaks = leaks_in(&text, &sanitizer);
        if !leaks.is_empty() {
            return Err(fail(format!(
                "{stem}: sanitizer missed: {}",
                leaks.join("; ")
            )));
        }
        pending.push((out_dir.join(format!("{stem}.ndjson")), text));
    }

    let present: Vec<&str> = scenario
        .expect_absent
        .iter()
        .copied()
        .filter(|name| cwd.path().join(name).exists())
        .collect();
    if !present.is_empty() {
        return Err(fail(format!(
            "a denied write happened ({})",
            present.join(", ")
        )));
    }

    std::fs::create_dir_all(out_dir)?;
    for (path, text) in &pending {
        std::fs::write(path, text)?;
    }
    Ok(pending.into_iter().map(|(path, _)| path).collect())
}

/// Replace each `(from, to)` run of arguments in `args` ([`Turn::swap_args`]).
///
/// # Errors
///
/// When `args` has no run equal to a `from`.
pub fn swap_args<T: PartialEq<str> + From<&'static str>>(
    args: &mut Vec<T>,
    swaps: &[ArgSwap],
) -> Result<(), String> {
    for (from, to) in swaps {
        let at = args
            .windows(from.len())
            .position(|window| window.iter().zip(from.iter()).all(|(a, b)| a == *b))
            .ok_or_else(|| format!("the argv has no {from:?} to swap"))?;
        args.splice(at..at + from.len(), to.iter().map(|arg| T::from(arg)));
    }
    Ok(())
}

/// The swaps of the turn recorded as `stem` in `driver`'s scenarios, none if there is no such
/// turn: what a replay test applies to the argv it builds.
#[must_use]
pub fn turn_swaps(driver: &str, stem: &str) -> &'static [ArgSwap] {
    scenarios()
        .into_iter()
        .filter(|scenario| scenario.is_for(driver))
        .find_map(|scenario| {
            (0..scenario.turns.len())
                .find(|&index| scenario.stem(index) == stem)
                .map(|index| scenario.turns[index].swap_args)
        })
        .unwrap_or_default()
}

/// Make `dir` a git repository holding its files in one commit, with a throwaway author.
async fn git_init(dir: &Path) -> Result<(), RecordError> {
    let steps: [&[&str]; 3] = [
        &["init", "-q", "-b", "main"],
        &["add", "-A"],
        &[
            "-c",
            "user.name=probe",
            "-c",
            "user.email=probe@example.invalid",
            "commit",
            "-q",
            "-m",
            "seed",
        ],
    ];
    for step in steps {
        let status = Command::new("git")
            .args(step)
            .current_dir(dir)
            .status()
            .await?;
        if !status.success() {
            return Err(std::io::Error::other(format!("git {} failed", step.join(" "))).into());
        }
    }
    Ok(())
}

/// The session id the CLI reported, as the driver's decoder reads it.
fn reported_session(driver: &dyn AgentDriver, stdout: &[String]) -> Option<String> {
    let mut decoder = driver.decoder();
    stdout
        .iter()
        .flat_map(|line| decoder.decode(line))
        .find_map(|event| match event {
            AgentEvent::SessionStarted { session_id, .. } => Some(session_id),
            _ => None,
        })
}

/// The leak check over the recording text and over each tool input reassembled from its streamed
/// fragments (a leak split across fragments is invisible in the text).
fn leaks_in(text: &str, sanitizer: &Sanitizer) -> Vec<String> {
    let lines: Vec<String> = text
        .lines()
        .filter_map(|f| serde_json::from_str::<Value>(f).ok())
        .filter(|f| f["channel"] == "stdout")
        .filter_map(|f| f["data"].as_str().map(str::to_owned))
        .collect();
    let mut leaks = find_leaks(text, sanitizer.forbidden());
    leaks.extend(find_leaks(
        &sanitize::tool_inputs(&lines).join("\n"),
        sanitizer.forbidden(),
    ));
    leaks
}

/// Re-sanitize every recording in `dir` (the recordings of driver `driver_id`) in place, with no CLI run: for when the sanitizer learns a
/// new rule. Already-clean content comes out unchanged. Returns each file and whether it changed;
/// a file that still leaks afterwards is an error and is not written.
pub fn resanitize_dir(driver_id: &str, dir: &Path) -> Result<Vec<(PathBuf, bool)>, RecordError> {
    let profile =
        profile(driver_id).ok_or_else(|| RecordError::UnknownDriver(driver_id.to_owned()))?;
    let mut paths: Vec<PathBuf> = std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    paths.retain(|p| p.extension().is_some_and(|e| e == "ndjson"));
    paths.sort();
    let mut results = Vec::new();
    for path in paths {
        let name = path.display().to_string();
        let original = std::fs::read_to_string(&path)?;
        // One sanitizer per file: UUIDs already placeholders stay as they are.
        let mut paths = host_paths(Path::new("/"));
        paths.extend((profile.config_home)());
        let mut sanitizer = Sanitizer::new(paths).with_redact_keys(profile.redact_keys);
        let mut frames: Vec<Value> = original
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| {
                serde_json::from_str(l)
                    .map_err(|e| RecordError::Scenario(name.clone(), e.to_string()))
            })
            .collect::<Result<_, _>>()?;
        for frame in &mut frames {
            match (frame["type"].as_str(), frame["channel"].as_str()) {
                (Some("outbound"), Some("stdin")) => {
                    if let Some(t) = frame["data"].as_str() {
                        frame["data"] = Value::String(sanitizer.stdout_line(t));
                    }
                }
                (Some("outbound"), _) => {
                    if let Some(argv) = frame["argv"].as_array_mut() {
                        for a in argv {
                            if let Some(t) = a.as_str() {
                                *a = Value::String(sanitizer.text(t));
                            }
                        }
                    }
                }
                (Some("inbound"), Some("stderr")) => {
                    if let Some(t) = frame["data"].as_str() {
                        frame["data"] = Value::String(sanitizer.text(t));
                    }
                }
                _ => {}
            }
        }
        let stdout_at: Vec<usize> = frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f["type"] == "inbound" && f["channel"] == "stdout")
            .map(|(i, _)| i)
            .collect();
        let lines: Vec<String> = stdout_at
            .iter()
            .map(|&i| frames[i]["data"].as_str().unwrap_or_default().to_owned())
            .collect();
        for (&i, line) in stdout_at.iter().zip(sanitizer.stdout_lines(&lines)) {
            frames[i]["data"] = Value::String(line);
        }
        let text: String = frames.iter().map(|f| format!("{f}\n")).collect();
        let leaks = leaks_in(&text, &sanitizer);
        if !leaks.is_empty() {
            return Err(RecordError::Scenario(
                name,
                format!("still leaks: {}", leaks.join("; ")),
            ));
        }
        let changed = text != original;
        if changed {
            std::fs::write(&path, &text)?;
        }
        results.push((path, changed));
    }
    Ok(results)
}

struct Header<'a> {
    backend: &'a str,
    cli_version: &'a str,
    model: Option<&'a str>,
    recorded_at: &'a str,
    scenario: &'a str,
}

/// The recording: header, argv, one inbound frame per stdout line, stderr, exit. Frame keys come
/// out alphabetical (serde_json's map), as in v1's.
fn fixture_text(
    sanitizer: &mut Sanitizer,
    profile: &Profile,
    header: &Header<'_>,
    capture: &Capture,
) -> String {
    // The argv first, so a caller-chosen session id is the first UUID seen: placeholder `…01`.
    let argv: Vec<String> = capture.argv.iter().map(|a| sanitizer.text(a)).collect();
    let mut frames: Vec<Value> = vec![
        json!({
            "backend": header.backend,
            "cliVersion": sanitizer.text(header.cli_version),
            "model": header.model,
            "recordedAt": header.recorded_at,
            "scenario": header.scenario,
            "schemaVersion": 1,
            "surface": "conversation",
            "type": "header",
        }),
        json!({"argv": argv, "channel": "argv", "type": "outbound"}),
    ];
    let kept: Vec<(usize, &String)> = capture
        .stdout
        .iter()
        .enumerate()
        .filter(|(_, l)| !(profile.host_only)(l))
        .collect();
    let texts: Vec<&String> = kept.iter().map(|(_, l)| *l).collect();
    // Stdin lines go where they were written: after the stdout line that asked for them.
    let mut stdin = capture.stdin.iter().peekable();
    let stdin_frame = |sanitizer: &mut Sanitizer, line: &String| json!({"channel": "stdin", "data": sanitizer.stdout_line(line), "type": "outbound"});
    for ((at, _), line) in kept.iter().zip(sanitizer.stdout_lines(&texts)) {
        while let Some((_, written)) = stdin.next_if(|(after, _)| after <= at) {
            frames.push(stdin_frame(sanitizer, written));
        }
        frames.push(json!({"channel": "stdout", "data": line, "type": "inbound"}));
    }
    for (_, written) in stdin {
        frames.push(stdin_frame(sanitizer, written));
    }
    if !capture.stderr.is_empty() {
        frames.push(json!({
            "channel": "stderr",
            "data": sanitizer.text(&capture.stderr),
            "type": "inbound",
        }));
    }
    frames.push(json!({"code": capture.code, "signal": capture.signal, "type": "exit"}));
    frames.iter().map(|f| format!("{f}\n")).collect()
}

/// A turn run over stdin with permission prompts: what to write first and how to answer.
struct Prompting {
    /// The user-message line.
    first: String,
    answer: Answer,
}

/// Run `spec` and keep its output. With `interrupt_on`, send SIGTERM a profile-chosen time after the
/// first stdout line containing it (the `Duration` given). With `prompting`, stdin is a pipe: the
/// first line is written at once, each `can_use_tool` request is answered as it arrives, and stdin
/// is closed on the `result` line. Dropped, the child is killed.
async fn capture(
    spec: &CommandSpec,
    interrupt_on: Option<(&str, Duration)>,
    prompting: Option<Prompting>,
    run_limit: Duration,
) -> Result<Capture, RecordError> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(if prompting.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    command.envs(spec.env.iter().map(|(key, value)| (key, value)));
    let mut child = command.spawn()?;
    let (Some(stdout), Some(mut stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Err(std::io::Error::other("no stdout or stderr pipe").into());
    };
    let mut stdin = child.stdin.take();
    let mut written: Vec<(usize, String)> = Vec::new();
    let mut answered = 0;
    if let (Some(pipe), Some(prompting)) = (stdin.as_mut(), &prompting) {
        write_line(pipe, &prompting.first).await?;
        written.push((0, prompting.first.clone()));
    }
    let stderr_task = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });

    let started = Instant::now();
    let mut lines = BufReader::new(stdout).lines();
    let mut kept = Vec::new();
    let mut term_at: Option<Instant> = None;
    let mut termed = false;
    loop {
        let deadline = if termed {
            started + run_limit
        } else {
            term_at.unwrap_or(started + run_limit)
        };
        tokio::select! {
            line = lines.next_line() => match line? {
                Some(line) => {
                    if term_at.is_none()
                        && let Some((marker, after)) = interrupt_on
                        && line.contains(marker)
                    {
                        term_at = Some(Instant::now() + after);
                    }
                    kept.push(line);
                    if let (Some(pipe), Some(prompting)) = (stdin.as_mut(), &prompting)
                        && let Some(reply) = prompt_reply(&kept[kept.len() - 1], prompting.answer)
                    {
                        write_line(pipe, &reply).await?;
                        written.push((kept.len(), reply));
                        answered += 1;
                    }
                    // The turn is over: closing stdin lets the CLI exit.
                    if stdin.is_some() && is_result(&kept[kept.len() - 1]) {
                        stdin = None;
                    }
                }
                None => break,
            },
            () = tokio::time::sleep_until(deadline) => {
                match (termed, term_at) {
                    (false, Some(_)) => {
                        send_sigterm(child.id()).await;
                        termed = true;
                        // Whatever the CLI does next, it gets GRACE to finish.
                        term_at = Some(Instant::now() + GRACE);
                    }
                    _ => {
                        child.kill().await?;
                        break;
                    }
                }
            }
        }
    }
    let status = child.wait().await?;
    Ok(Capture {
        argv: spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
        stdout: kept,
        stdin: written,
        answered,
        stderr: stderr_task.await.unwrap_or_default(),
        code: status.code(),
        signal: signal_name(&status),
    })
}

/// The id the steered message of a recording is sent under.
pub const STEER_ID: &str = "0199a3c1-0000-7000-8000-00000000000a";

/// [`capture`] for a turn that is steered: the CLI is read and written through the driver's
/// decoder, as `otd` drives it, since what is written depends on what it has said.
async fn capture_steered(
    driver: &dyn AgentDriver,
    request: &RunRequest,
    spec: &CommandSpec,
    steering: Steering,
    prompts: Option<Answer>,
    run_limit: Duration,
) -> Result<Capture, RecordError> {
    let fail = |what: &str| RecordError::Scenario("steer".to_owned(), what.to_owned());
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    command.envs(spec.env.iter().map(|(key, value)| (key, value)));
    let mut child = command.spawn()?;
    let (Some(stdout), Some(mut stderr), Some(mut pipe)) =
        (child.stdout.take(), child.stderr.take(), child.stdin.take())
    else {
        return Err(fail("no stdin, stdout or stderr pipe"));
    };
    let stderr_task = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    let mut decoder = driver.run_decoder(request, spec);
    let mut written: Vec<(usize, String)> = Vec::new();
    for line in driver.stdin_prelude(request) {
        write_line(&mut pipe, &line).await?;
        written.push((0, line));
    }
    let mut stdin = Some(pipe);
    let message = Steer {
        id: STEER_ID.to_owned(),
        text: steering.message.to_owned(),
    };
    let deadline = Instant::now() + run_limit;
    let mut due: Option<Instant> = None;
    let (mut sent, mut taken, mut answered) = (false, false, 0);
    let mut lines = BufReader::new(stdout).lines();
    let mut kept: Vec<String> = Vec::new();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else { break };
                kept.push(line);
                let events = decoder.decode(&kept[kept.len() - 1]);
                for reply in decoder.replies() {
                    if let Some(pipe) = stdin.as_mut() {
                        write_line(pipe, &reply).await?;
                        written.push((kept.len(), reply));
                    }
                }
                for event in events {
                    match event {
                        AgentEvent::ToolCall { .. } if !sent => {
                            due.get_or_insert(Instant::now() + steering.after);
                        }
                        AgentEvent::PermissionRequested { request_id, input, .. } => {
                            let decision = match prompts {
                                Some(Answer::Deny(message)) => PermissionDecision::Deny {
                                    message: Some(message.to_owned()),
                                },
                                _ => PermissionDecision::Allow { input },
                            };
                            let reply = driver
                                .permission_response(&request_id, &decision)
                                .ok_or_else(|| fail("the driver cannot answer"))?;
                            if let Some(pipe) = stdin.as_mut() {
                                write_line(pipe, &reply).await?;
                                written.push((kept.len(), reply));
                                answered += 1;
                            }
                            if !sent {
                                due = Some(Instant::now() + steering.after);
                            }
                        }
                        AgentEvent::Steered { taken: true, .. } => taken = true,
                        AgentEvent::Finished { .. } => stdin = None,
                        _ => {}
                    }
                }
            }
            () = tokio::time::sleep_until(due.unwrap_or(deadline)), if due.is_some() => {
                due = None;
                if let Some(pipe) = stdin.as_mut()
                    && let Some(line) = decoder.steer(&message)
                {
                    write_line(pipe, &line).await?;
                    written.push((kept.len(), line));
                    sent = true;
                }
            }
            () = tokio::time::sleep_until(deadline) => {
                child.kill().await?;
                break;
            }
        }
    }
    let status = child.wait().await?;
    taken |= decoder
        .at_end()
        .iter()
        .any(|event| matches!(event, AgentEvent::Steered { taken: true, .. }));
    if !sent || !taken {
        return Err(fail(&format!(
            "the message was not taken (sent: {sent}, taken: {taken}); last stdout: {}",
            kept[kept.len().saturating_sub(5)..].join("\n")
        )));
    }
    Ok(Capture {
        argv: spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
        stdout: kept,
        stdin: written,
        answered,
        stderr: stderr_task.await.unwrap_or_default(),
        code: status.code(),
        signal: signal_name(&status),
    })
}

async fn write_line(pipe: &mut tokio::process::ChildStdin, line: &str) -> std::io::Result<()> {
    pipe.write_all(line.as_bytes()).await?;
    pipe.write_all(b"\n").await?;
    pipe.flush().await
}

/// The stdin line that answers `line` when it is a `can_use_tool` control request.
fn prompt_reply(line: &str, answer: Answer) -> Option<String> {
    let frame: Value = serde_json::from_str(line).ok()?;
    if frame["type"] != "control_request" || frame["request"]["subtype"] != "can_use_tool" {
        return None;
    }
    let id = frame["request_id"].as_str()?;
    let input = &frame["request"]["input"];
    Some(match answer {
        Answer::Allow => ClaudeDriver::allow_response(id, input),
        Answer::Deny(message) => ClaudeDriver::deny_response(id, Some(message)),
        Answer::Question(reply) if frame["request"]["tool_name"] == QUESTION_TOOL => {
            let answers = input["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|q| q["question"].as_str())
                .map(|q| (q.to_owned(), reply.to_owned()))
                .collect();
            ClaudeDriver::answer_response(id, input, &answers)
        }
        Answer::Question(_) => ClaudeDriver::allow_response(id, input),
    })
}

fn is_result(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == "result")
}

/// `kill -TERM`, through the system tool: no `unsafe`, no extra crate.
async fn send_sigterm(pid: Option<u32>) {
    if let Some(pid) = pid {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status()
            .await;
    }
}

#[cfg(unix)]
fn signal_name(status: &std::process::ExitStatus) -> Option<&'static str> {
    use std::os::unix::process::ExitStatusExt;
    status.signal().map(|n| match n {
        1 => "SIGHUP",
        2 => "SIGINT",
        6 => "SIGABRT",
        9 => "SIGKILL",
        15 => "SIGTERM",
        _ => "SIGUNKNOWN",
    })
}

#[cfg(not(unix))]
fn signal_name(_: &std::process::ExitStatus) -> Option<&'static str> {
    None
}

/// `2026-11-30T07:42:01.123Z`, from the system clock.
#[must_use]
pub fn rfc3339_millis(at: std::time::SystemTime) -> String {
    let since = at.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let secs = i64::try_from(since.as_secs()).unwrap_or(0);
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil-from-days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        since.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::claude::ClaudeDriver;
    use crate::replay::Recording;

    #[test]
    fn timestamps_are_rfc3339() {
        assert_eq!(rfc3339_millis(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let at = UNIX_EPOCH + Duration::from_millis(1_794_000_123_456);
        assert_eq!(rfc3339_millis(at), "2026-11-06T21:22:03.456Z");
        let leap = SystemTime::UNIX_EPOCH + Duration::from_secs(1_709_164_800);
        assert_eq!(rfc3339_millis(leap), "2024-02-29T00:00:00.000Z");
    }

    #[test]
    fn a_swap_replaces_consecutive_arguments_or_fails() {
        let mut args: Vec<std::ffi::OsString> = ["-p", "--permission-mode", "acceptEdits", "--"]
            .map(Into::into)
            .to_vec();
        let swaps: &[ArgSwap] = &[(
            &["--permission-mode", "acceptEdits"],
            &["--permission-mode", "auto"],
        )];
        assert_eq!(swap_args(&mut args, swaps), Ok(()));
        assert_eq!(args, ["-p", "--permission-mode", "auto", "--"]);
        // Out of order is not a match: the turn fails rather than record the wrong flags.
        let missing: &[ArgSwap] = &[(&["acceptEdits", "--permission-mode"], &[])];
        assert!(swap_args(&mut args, missing).is_err());
    }

    /// The whole path against a stand-in CLI (a shell script), no network: sanitized, replayable,
    /// and the interrupt scenario's SIGTERM lands.
    #[tokio::test]
    async fn a_scripted_cli_is_recorded_and_sanitized() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-claude");
        std::fs::write(
            &script,
            r#"#!/bin/sh
case "$1" in --version) echo "9.9.9 (Claude Code)"; exit 0;; esac
sid="$4"
for a in "$@"; do last="$a"; done
echo "{\"type\":\"system\",\"subtype\":\"hook_started\",\"cwd\":\"$PWD\"}"
echo "{\"type\":\"system\",\"subtype\":\"init\",\"cwd\":\"$PWD\",\"session_id\":\"$(printf '%s' "$@" | grep -o '[0-9a-f]\{8\}-[0-9a-f]\{4\}-[0-9a-f]\{4\}-[0-9a-f]\{4\}-[0-9a-f]\{12\}' | head -1)\",\"tools\":[\"Bash\"],\"email\":\"me@corp.io\"}"
echo "{\"type\":\"result\",\"is_error\":false,\"result\":\"$last\"}"
echo "warn: sk-ant-api03-abcdefghijkl" >&2
"#,
        )?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        }
        let driver = ClaudeDriver {
            program: script.into_os_string(),
        };
        let scenario = scenarios()
            .into_iter()
            .find(|s| s.slug == "simple-turn")
            .ok_or_else(|| anyhow::anyhow!("no scenario"))?;
        let out = dir.path().join("out");
        let files = record_scenario(&driver, &scenario, &out).await?;
        assert_eq!(files.len(), 1);

        let text = std::fs::read_to_string(&files[0])?;
        assert!(!text.contains("hook_started"), "host-only line dropped");
        assert!(!text.contains("me@corp.io") && !text.contains("sk-ant"));
        assert!(
            !text.contains("/private") && !text.contains("ot-record-cwd"),
            "{text}"
        );
        let recording = Recording::load(&files[0])?;
        assert_eq!(recording.header.cli_version, "9.9.9 (Claude Code)");
        assert_eq!(recording.header.scenario, "simple-turn");
        assert_eq!(recording.exit_code, Some(0));
        assert_eq!(recording.stdout.len(), 2);
        assert!(recording.stdout[0].contains("\"cwd\":\"<CWD>\""));
        assert!(recording.stdout[0].contains("\"tools\":\"<REDACTED>\""));
        assert!(recording.stdout[0].contains(sanitize::SESSION_PLACEHOLDER));
        assert!(
            recording
                .argv
                .contains(&sanitize::SESSION_PLACEHOLDER.to_owned())
        );
        assert!(recording.stderr.contains("<REDACTED>"));
        Ok(())
    }

    /// A stand-in `claude` that asks for permission once and ends when stdin closes.
    const FAKE_PROMPTING_CLAUDE: &str = r#"#!/bin/sh
case "$1" in --version) echo "9.9.9 (Claude Code)"; exit 0;; esac
echo "{\"type\":\"system\",\"subtype\":\"init\",\"cwd\":\"$PWD\",\"session_id\":\"s\"}"
read first
echo "{\"type\":\"control_request\",\"request_id\":\"3f2b8a1c-0d4e-4f6a-9b7c-1e2d3c4b5a69\",\"request\":{\"subtype\":\"can_use_tool\",\"tool_name\":\"Bash\",\"input\":{\"command\":\"cd $PWD && echo hello > out.txt\"},\"blocked_path\":\"$PWD/out.txt\"}}"
read reply
echo "{\"type\":\"result\",\"is_error\":false,\"result\":\"DONE\"}"
cat > /dev/null
"#;

    #[tokio::test]
    async fn a_prompting_turn_records_its_stdin_answers_in_order_and_sanitized()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-claude");
        executable(&script, FAKE_PROMPTING_CLAUDE)?;
        let driver = ClaudeDriver {
            program: script.into_os_string(),
        };
        let out = dir.path().join("out");
        let files = record_scenario(&driver, &scenario("permission-prompt-allow")?, &out).await?;
        let text = std::fs::read_to_string(&files[0])?;
        let frames: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?;
        let shape: Vec<String> = frames
            .iter()
            .map(|f| {
                format!(
                    "{}/{}",
                    f["type"].as_str().unwrap_or_default(),
                    f["channel"].as_str().unwrap_or_default()
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                "header/",
                "outbound/argv",
                "outbound/stdin",
                "inbound/stdout",
                "inbound/stdout",
                "outbound/stdin",
                "inbound/stdout",
                "exit/",
            ]
        );
        assert!(
            !text.contains("ot-record-cwd") && !text.contains("/private"),
            "{text}"
        );
        let reply: Value = serde_json::from_str(frames[5]["data"].as_str().unwrap_or_default())?;
        assert_eq!(reply["response"]["response"]["behavior"], "allow");
        assert_eq!(
            reply["response"]["response"]["updatedInput"]["command"],
            "cd <CWD> && echo hello > out.txt"
        );
        let request: Value = serde_json::from_str(frames[4]["data"].as_str().unwrap_or_default())?;
        assert_eq!(request["request_id"], reply["response"]["request_id"]);
        assert_ne!(
            request["request_id"],
            "3f2b8a1c-0d4e-4f6a-9b7c-1e2d3c4b5a69"
        );
        let recording = Recording::load(&files[0])?;
        assert_eq!(recording.stdin.len(), 2);
        assert!(recording.stdin[0].contains("\"type\":\"user\""));
        assert!(!recording.argv.contains(&"--".to_owned()));
        assert_eq!(recording.exit_code, Some(0));
        Ok(())
    }

    #[tokio::test]
    async fn a_denied_prompt_is_answered_with_the_scenarios_message() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-claude");
        executable(&script, FAKE_PROMPTING_CLAUDE)?;
        let driver = ClaudeDriver {
            program: script.into_os_string(),
        };
        let out = dir.path().join("out");
        let files = record_scenario(&driver, &scenario("permission-prompt-deny")?, &out).await?;
        let recording = Recording::load(&files[0])?;
        let reply: Value = serde_json::from_str(&recording.stdin[1])?;
        assert_eq!(reply["response"]["response"]["behavior"], "deny");
        assert!(reply["response"]["response"]["message"].is_string());
        Ok(())
    }

    #[tokio::test]
    async fn a_prompt_scenario_is_refused_for_another_driver_and_when_nothing_asks()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-codex");
        executable(&script, FAKE_CODEX)?;
        let codex = crate::codex::CodexDriver {
            program: script.into_os_string(),
        };
        let out = dir.path().join("out");
        assert!(
            record_scenario(&codex, &scenario("permission-prompt-allow")?, &out)
                .await
                .is_err()
        );
        // A CLI that never asks: nothing to answer, so nothing is written.
        let quiet = dir.path().join("quiet-claude");
        executable(
            &quiet,
            "#!/bin/sh\ncase \"$1\" in --version) echo 1; exit 0;; esac\nread x\necho '{\"type\":\"result\"}'\n",
        )?;
        let driver = ClaudeDriver {
            program: quiet.into_os_string(),
        };
        let error = record_scenario(&driver, &scenario("permission-prompt-allow")?, &out)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(error.contains("no permission request"), "{error}");
        assert!(!out.exists());
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_check_writes_nothing() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-claude");
        std::fs::write(
            &script,
            "#!/bin/sh\ncase \"$1\" in --version) echo 1; exit 0;; esac\nexit 3\n",
        )?;
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
        }
        let driver = ClaudeDriver {
            program: script.into_os_string(),
        };
        let scenario = scenarios()
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no scenario"))?;
        let out = dir.path().join("out");
        assert!(record_scenario(&driver, &scenario, &out).await.is_err());
        assert!(!out.exists());
        Ok(())
    }

    fn executable(path: &Path, text: &str) -> anyhow::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, text)?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    fn scenario(slug: &str) -> anyhow::Result<Scenario> {
        scenarios()
            .into_iter()
            .find(|s| s.slug == slug)
            .ok_or_else(|| anyhow::anyhow!("no scenario {slug}"))
    }

    /// A stand-in `codex`: assigns a thread id, quotes `CODEX_HOME` and an email, and a resume
    /// turn echoes the thread it was given.
    const FAKE_CODEX: &str = r#"#!/bin/sh
case "$1" in --version) echo "codex-cli 9.9.9"; exit 0;; esac
thread=019a5d3c-7e1b-7c4f-9a2d-3b8e6f1a0c55
if [ "$2" = resume ]; then
  for a in "$@"; do case "$a" in 019a*) given="$a";; esac; done
  echo "{\"type\":\"thread.started\",\"thread_id\":\"$given\"}"
else
  echo "{\"type\":\"thread.started\",\"thread_id\":\"$thread\"}"
fi
echo "{\"type\":\"item.completed\",\"item\":{\"type\":\"error\",\"message\":\"Error loading config.toml\"}}"
echo "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"$HOME/.codex $LEAK\"}}"
echo "{\"type\":\"turn.completed\",\"usage\":{},\"account_id\":\"acct_Abcdefghijklmnop12\"}"
"#;

    #[tokio::test]
    async fn a_scripted_codex_is_recorded_resumed_by_its_own_thread_and_sanitized()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-codex");
        executable(&script, FAKE_CODEX)?;
        let driver = crate::codex::CodexDriver {
            program: script.into_os_string(),
        };
        let out = dir.path().join("out");
        let files = record_scenario(&driver, &scenario("resume")?, &out).await?;
        assert_eq!(files.len(), 2);

        let turn1 = Recording::load(&files[0])?;
        let turn2 = Recording::load(&files[1])?;
        assert_eq!(turn1.header.backend, "codex");
        assert_eq!(turn1.header.model, None, "the CLI's own model");
        assert_eq!(turn1.header.cli_version, "codex-cli 9.9.9");
        assert!(!turn1.argv.contains(&"--model".to_owned()));
        assert_eq!(turn1.argv[..2], ["exec", "--json"]);
        assert_eq!(turn2.argv[..2], ["exec", "resume"]);
        assert!(
            turn2
                .argv
                .contains(&sanitize::SESSION_PLACEHOLDER.to_owned())
        );
        assert_eq!(turn1.stdout.len(), 3, "the config.toml warning is dropped");
        assert!(turn1.stdout[0].contains(sanitize::SESSION_PLACEHOLDER));
        assert!(turn2.stdout[0].contains(sanitize::SESSION_PLACEHOLDER));
        let text = std::fs::read_to_string(&files[0])?;
        assert!(
            !text.contains("acct_") && !text.contains("019a5d3c"),
            "{text}"
        );
        assert!(
            text.contains("<CODEX_HOME>") || text.contains("<HOME>"),
            "{text}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_codex_recording_that_leaks_is_refused_and_nothing_is_written() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        // A home the sanitizer was never told about: no rule scrubs it, so the leak check must.
        let script = dir.path().join("leaky-codex");
        executable(&script, &FAKE_CODEX.replace("$LEAK", "/Users/zed/secret"))?;
        let driver = crate::codex::CodexDriver {
            program: script.into_os_string(),
        };
        let out = dir.path().join("out");
        let error = record_scenario(&driver, &scenario("simple-turn")?, &out)
            .await
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(
            error.contains("sanitizer missed") && error.contains("/Users/"),
            "{error}"
        );
        assert!(!out.exists());
        Ok(())
    }

    const FAKE_AGY: &str = r#"#!/bin/sh
case "$1" in --version) echo "1.5.20"; exit 0;; esac
echo "{\"event\":\"init\",\"conversation_id\":\"5b0c1d2e-3f40-4152-8364-758697a8b9c0\",\"init\":{\"cwd\":\"$PWD\",\"home\":\"$HOME/.gemini/antigravity\",\"user\":\"jane.doe@gmail.com\"}}"
echo "{\"event\":\"result\",\"result\":{\"status\":\"DONE\",\"response\":\"pong\"}}"
"#;

    #[tokio::test]
    async fn a_scripted_agy_is_recorded_with_its_gemini_home_and_account_scrubbed()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let script = dir.path().join("fake-agy");
        executable(&script, FAKE_AGY)?;
        let driver = crate::antigravity::AntigravityDriver {
            program: script.into_os_string(),
        };
        let out = dir.path().join("out");
        let files = record_scenario(&driver, &scenario("system-prompt")?, &out).await?;
        let recording = Recording::load(&files[0])?;
        assert_eq!(recording.header.backend, "antigravity");
        assert_eq!(recording.argv[0], "-p");
        assert!(
            recording.argv[1].starts_with("You are terse."),
            "no system-prompt flag: it is a prefix"
        );
        assert!(
            recording.argv.contains(&"<CWD>".to_owned()),
            "{:?}",
            recording.argv
        );
        let text = std::fs::read_to_string(&files[0])?;
        assert!(
            !text.contains("jane.doe") && !text.contains("/.gemini/"),
            "{text}"
        );
        assert!(text.contains("user@example.com") && text.contains("<GEMINI_HOME>/antigravity"));
        assert!(recording.stdout[0].contains(sanitize::SESSION_PLACEHOLDER));
        Ok(())
    }
}
