//! `process::run` with an input side: lines reach the child's stdin, and stdin closes once the
//! run's result is decoded. A tiny `sh` script plays the CLI; its decoder is as small.

use std::time::Duration;

use ot_agents::process::{self, Input};
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities, Outcome, RunRequest,
};
use tokio::sync::mpsc;

/// Every stdout line is text, except `result`, which finishes the run.
struct Lines;

impl Decoder for Lines {
    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        if line == "result" {
            return vec![AgentEvent::Finished {
                outcome: Outcome::Success,
                result: None,
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            }];
        }
        vec![AgentEvent::Text(line.to_owned())]
    }
}

struct Sh;

impl AgentDriver for Sh {
    fn id(&self) -> &'static str {
        "sh"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "sh".to_owned(),
            name: "sh".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: false,
            steer: false,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: false,
            images: false,
            native_subagents: false,
        }
    }

    fn command(&self, _request: &RunRequest) -> Result<CommandSpec, String> {
        Err("tests build their own spec".to_owned())
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(Lines)
    }
}

fn sh(script: &str) -> CommandSpec {
    CommandSpec {
        program: ot_platform::shell::sh_here().into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: Vec::new(),
    }
}

fn texts(events: &[AgentEvent]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn lines_reach_the_child_and_stdin_closes_after_the_result() -> anyhow::Result<()> {
    // Reads the initial line, echoes it, waits for an answer, echoes it, reports its result, then
    // reads stdin to its end: it only gets to `closed` when the host closed stdin.
    let script = "read first; echo \"got:$first\"; read answer; echo \"got:$answer\"; \
                  echo result; cat >/dev/null; echo closed";
    let (later_tx, later) = mpsc::unbounded_channel();
    let input = Input {
        initial: vec!["prompt".to_owned()],
        later,
    };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let run = tokio::spawn(async move { process::run(&Sh, sh(script), tx, Some(input)).await });

    let mut events = Vec::new();
    let collect = async {
        while let Some(event) = rx.recv().await {
            // The child only echoes the prompt once it was written: now answer it.
            if matches!(&event, AgentEvent::Text(text) if text == "got:prompt") {
                later_tx.send("answer".to_owned())?;
            }
            events.push(event);
        }
        anyhow::Ok(())
    };
    tokio::time::timeout(Duration::from_secs(20), collect).await??;
    let exit = tokio::time::timeout(Duration::from_secs(20), run).await???;

    assert_eq!(exit.code, Some(0));
    assert_eq!(texts(&events), ["got:prompt", "got:answer", "closed"]);
    let finished = events
        .iter()
        .filter(|e| matches!(e, AgentEvent::Finished { .. }))
        .count();
    assert_eq!(finished, 1, "{events:?}");
    Ok(())
}

#[tokio::test]
async fn a_child_that_exits_early_does_not_fail_the_run() -> anyhow::Result<()> {
    // The child never reads stdin; the host's writes must not panic or hang.
    let (later_tx, later) = mpsc::unbounded_channel();
    let input = Input {
        initial: vec!["x".repeat(1 << 20)],
        later,
    };
    later_tx.send("late".to_owned())?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let exit = tokio::time::timeout(
        Duration::from_secs(20),
        process::run(&Sh, sh("echo bye"), tx, Some(input)),
    )
    .await??;
    assert_eq!(exit.code, Some(0));
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    assert_eq!(texts(&events), ["bye"]);
    // No result line: the process layer supplies the one Finished.
    assert!(matches!(events.last(), Some(AgentEvent::Finished { .. })));
    drop(later_tx);
    Ok(())
}

#[tokio::test]
async fn without_an_input_side_stdin_is_null() -> anyhow::Result<()> {
    // `read` on /dev/null fails at once; on a held-open pipe it would block forever.
    let script = "if read line; then echo data; else echo eof; fi; echo result";
    let (tx, mut rx) = mpsc::unbounded_channel();
    let exit = tokio::time::timeout(
        Duration::from_secs(20),
        process::run(&Sh, sh(script), tx, None),
    )
    .await??;
    assert_eq!(exit.code, Some(0));
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event);
    }
    assert_eq!(texts(&events), ["eof"]);
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_cli_runs_nicer_than_its_runner() -> anyhow::Result<()> {
    // Waits, so the priority is set before it looks. Relative to ours: this may run in a gate.
    let report = "sleep 1; ps -o nice= -p $$; cat /proc/self/oom_score_adj 2>/dev/null || true";
    let numbers = |text: &str| -> Result<Vec<i32>, std::num::ParseIntError> {
        text.lines().map(|line| line.trim().parse()).collect()
    };
    let ours = std::process::Command::new("/bin/sh")
        .args(["-c", report])
        .output()?;
    let ours = numbers(&String::from_utf8(ours.stdout)?)?;
    let dir = tempfile::tempdir()?;
    let spec = ot_agents::CommandSpec {
        program: ot_platform::shell::sh_here().into(),
        args: vec!["-c".into(), format!("{{ {report}; }} > out").into()],
        cwd: Some(dir.path().to_owned()),
        env: Vec::new(),
    };
    let (events, _received) = tokio::sync::mpsc::unbounded_channel();
    ot_agents::process::run(
        &ot_agents::claude::ClaudeDriver::default(),
        spec,
        events,
        None,
    )
    .await?;
    let theirs = numbers(&std::fs::read_to_string(dir.path().join("out"))?)?;
    assert!(!ours.is_empty(), "ps printed no niceness");
    assert_eq!(
        theirs.first(),
        ours.first().map(|n| (n + 5).min(19)).as_ref()
    );
    assert_eq!(theirs.get(1), ours.get(1).map(|&n| n.max(500)).as_ref());
    Ok(())
}
