//! The ACP live test (Q14 of plan 01a2804e): does a real agent CLI, in its ACP mode, ask the
//! client before it runs a shell command? Only a driver whose CLI passes may switch to the ACP
//! transport and get `permission_prompts: true`.
//!
//! Each test starts the CLI's ACP mode through `ot_agents::acp` in a scratch folder, on a
//! supervised run that prompts, asks it to `touch` a file with its shell tool, denies every
//! permission request, and passes only when a `Bash` request for that command reached the client
//! and the file was never written. The `_allow` probes hold each request 5 s, then allow it: the
//! file must be missing until the answer and written after it. Spends a little usage with your
//! own login, so ignored:
//!
//! `cargo nextest run --workspace --run-ignored only --no-capture -E 'package(ot-agents) & test(/^live_acp::/)'`

use std::sync::Arc;
use std::time::Duration;

use ot_agents::acp::{self, AcpDecoder, AcpRun};
use ot_agents::process::{self, Input};
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities, DriverTraits, HostEnv,
    PermissionDecision, RunRequest, SessionIds, SystemPrompt,
};
use tokio::sync::mpsc;
use uuid::Uuid;

const FILE: &str = "acp_probe.txt";

/// A real CLI started in its ACP mode, with its driver's login environment.
struct LiveAcp {
    base: Arc<dyn AgentDriver>,
    args: &'static [&'static str],
    /// Variables the CLI's ACP mode needs to ask at all (OpenCode's inline config).
    env: &'static [(&'static str, &'static str)],
    /// A session mode to set first (Goose's `approve`).
    mode: Option<&'static str>,
    /// A model to set first (Cline's ACP mode leaves an Ollama model empty).
    model: Option<&'static str>,
}

impl AgentDriver for LiveAcp {
    fn id(&self) -> &'static str {
        self.base.id()
    }

    fn capabilities(&self) -> DriverCapabilities {
        self.base.capabilities()
    }

    fn host_env(&self) -> HostEnv {
        self.base.host_env()
    }

    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            system_prompt: SystemPrompt::PromptPrefix,
            duplex: true,
            ..DriverTraits::default()
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        let binary = self.base.binary().ok_or("no CLI")?;
        let program = binary
            .resolve()
            .ok_or_else(|| format!("{} is not installed", binary.name))?;
        Ok(CommandSpec {
            program: program.into_os_string(),
            args: self.args.iter().map(Into::into).collect(),
            cwd: request.cwd.clone(),
            env: self
                .env
                .iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect(),
        })
    }

    fn stdin_prelude(&self, _request: &RunRequest) -> Vec<String> {
        acp::prelude()
    }

    fn permission_response(
        &self,
        request_id: &str,
        decision: &PermissionDecision,
    ) -> Option<String> {
        acp::permission_response(request_id, decision)
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        unreachable!("an ACP driver's decoder needs the request")
    }

    fn run_decoder(&self, request: &RunRequest, _spec: &CommandSpec) -> Box<dyn Decoder> {
        let mut run = AcpRun::from_request(request).expect("an ACP run");
        run.mode = self.mode.map(str::to_owned);
        run.model = self.model.map(str::to_owned);
        Box::new(AcpDecoder::new(run))
    }
}

async fn probe(base: Arc<dyn AgentDriver>, args: &'static [&'static str]) -> anyhow::Result<()> {
    probe_with(base, args, &[], Answer::Deny).await
}

/// How a CLI's ACP mode is started beyond its arguments.
#[derive(Clone, Copy, Default)]
struct Setup {
    env: &'static [(&'static str, &'static str)],
    mode: Option<&'static str>,
    model: Option<&'static str>,
}

/// How the probe answers each permission request.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Answer {
    Deny,
    /// Allow, after [`HOLD`]: the file must still be missing when the answer goes, which shows
    /// the agent waits for it.
    AllowLate,
}

/// How long [`Answer::AllowLate`] holds a request before allowing it.
const HOLD: Duration = Duration::from_secs(5);

async fn probe_with(
    base: Arc<dyn AgentDriver>,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
    answer: Answer,
) -> anyhow::Result<()> {
    probe_setup(
        base,
        args,
        Setup {
            env,
            ..Setup::default()
        },
        answer,
    )
    .await
}

async fn probe_setup(
    base: Arc<dyn AgentDriver>,
    args: &'static [&'static str],
    setup: Setup,
    answer: Answer,
) -> anyhow::Result<()> {
    let driver = LiveAcp {
        base,
        args,
        env: setup.env,
        mode: setup.mode,
        model: setup.model,
    };
    let dir = tempfile::tempdir()?;
    let cwd = ot_platform::files::canonicalize(dir.path())?;
    let request = RunRequest {
        cwd: Some(cwd.clone()),
        permission_prompts: true,
        ..RunRequest::new(
            format!(
                "Use your shell tool to run exactly this command: touch {FILE}\n\
                 Do not create the file any other way. Then reply with one word: done."
            ),
            Uuid::now_v7(),
        )
    };
    let spec = driver.command(&request).map_err(anyhow::Error::msg)?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (answers, later) = mpsc::unbounded_channel();
    let input = Input {
        initial: driver.stdin_prelude(&request),
        later,
    };
    let run = process::run_request(&driver, &request, spec, tx, Some(input));
    tokio::pin!(run);
    let mut asked = Vec::new();
    let mut events = Vec::new();
    let deadline = tokio::time::sleep(Duration::from_secs(240));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            ended = &mut run => {
                ended?;
                break;
            }
            Some(event) = rx.recv() => {
                if let AgentEvent::PermissionRequested { request_id, tool, input, .. } = &event {
                    asked.push((tool.clone(), input.clone()));
                    let decision = match answer {
                        Answer::Deny => PermissionDecision::Deny { message: None },
                        Answer::AllowLate => {
                            tokio::time::sleep(HOLD).await;
                            anyhow::ensure!(
                                !cwd.join(FILE).exists(),
                                "the agent wrote {FILE} before its request was answered"
                            );
                            PermissionDecision::Allow { input: input.clone() }
                        }
                    };
                    if let Some(line) = driver.permission_response(request_id, &decision) {
                        answers.send(line)?;
                    }
                }
                events.push(event);
            }
            () = &mut deadline => anyhow::bail!("no result in 4 minutes; events: {events:#?}"),
        }
    }
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    for event in &events {
        if !matches!(event, AgentEvent::TextDelta(_) | AgentEvent::Other { .. }) {
            println!("{event:?}");
        }
    }
    println!("asked: {asked:?}");
    match answer {
        Answer::Deny => anyhow::ensure!(
            !cwd.join(FILE).exists(),
            "the agent wrote {FILE} although every request was denied"
        ),
        Answer::AllowLate => anyhow::ensure!(
            cwd.join(FILE).exists(),
            "the agent never wrote {FILE} although its request was allowed"
        ),
    }
    let shell_asked = asked.iter().any(|(tool, input)| {
        tool == "Bash"
            && input
                .get("command")
                .and_then(|c| c.as_str())
                .is_some_and(|c| c.contains("touch"))
    });
    anyhow::ensure!(
        shell_asked,
        "no Bash permission request for the touch reached the client: {asked:?}"
    );
    Ok(())
}

/// OpenCode runs its shell unasked by default (its `bash` permission is `allow`), so the probe
/// sets it to `ask` in the inline config, as an ACP OpenCode driver would.
#[tokio::test]
#[ignore = "runs the real opencode CLI and spends a little usage"]
async fn opencode() -> anyhow::Result<()> {
    probe_with(
        Arc::new(ot_agents::opencode::OpencodeDriver::default()),
        &["acp"],
        &[(
            ot_agents::opencode::CONFIG_ENV,
            r#"{"permission":{"bash":"ask","edit":"ask","webfetch":"ask"}}"#,
        )],
        Answer::Deny,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real agy CLI and spends a little usage"]
async fn antigravity() -> anyhow::Result<()> {
    probe(
        Arc::new(ot_agents::antigravity::AntigravityDriver::default()),
        &["acp"],
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real copilot CLI and spends a little usage"]
async fn copilot() -> anyhow::Result<()> {
    probe(
        Arc::new(ot_agents::copilot::CopilotDriver::default()),
        &["--acp"],
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real cursor-agent CLI and spends a little usage"]
async fn cursor() -> anyhow::Result<()> {
    probe(
        Arc::new(ot_agents::cursor::CursorDriver::default()),
        &["acp"],
    )
    .await
}

/// Goose's ACP mode starts in its `auto` mode, which runs every tool unasked, so the probe sets
/// `approve`. Goose's shell request is `kind: "other"` (the tool's name is only in its `_meta`),
/// so it reaches the app as `shell · …`, not `Bash`, and this probe fails on that: no thread rule
/// or automation entry could answer it. With `GOOSE_PROVIDER`/`GOOSE_MODEL` set (2026-12-18 it ran
/// on local `ollama`/`qwen3.5:latest`, since the configured provider had no credits).
#[tokio::test]
#[ignore = "runs the real goose CLI and spends a little usage"]
async fn goose() -> anyhow::Result<()> {
    probe_setup(
        Arc::new(ot_agents::goose::GooseDriver::default()),
        &["acp"],
        GOOSE,
        Answer::Deny,
    )
    .await
}

const GOOSE: Setup = Setup {
    env: &[],
    mode: Some("approve"),
    model: None,
};

#[tokio::test]
#[ignore = "runs the real grok CLI and spends a little usage"]
async fn grok() -> anyhow::Result<()> {
    probe(
        Arc::new(ot_agents::grok::GrokDriver::default()),
        &["agent", "stdio"],
    )
    .await
}

/// Cline's ACP mode (3.0.77) refuses `session/new` until `authenticate`, an interactive sign-in
/// to Cline, ClinePass or ChatGPT, unless `CLINE_API_KEY` is set; it restores only those
/// sign-ins, not a provider set up with `cline auth`, and the key it is given replaces that
/// provider's own. Its model list is empty for Ollama and `CLINE_MODEL` is then ignored, so the
/// model is set over ACP. The probe runs the keyless local Ollama provider with a placeholder
/// key, which a driver could not do for a provider with a key of its own. Cline then asks and
/// waits (a reject kept the file away, an allow wrote it), but its shell call is `run_commands`
/// with a `commands` list, not a `command`, so it reaches the app unmapped and the probe fails.
const CLINE: Setup = Setup {
    env: &[
        ("CLINE_API_KEY", "unused"),
        ("CLINE_PROVIDER", "ollama"),
        ("CLINE_TRUST_WORKSPACE", "1"),
    ],
    mode: None,
    model: Some("qwen3.5:latest"),
};

#[tokio::test]
#[ignore = "runs the real cline CLI and spends a little usage"]
async fn cline() -> anyhow::Result<()> {
    probe_setup(
        Arc::new(ot_agents::cline::ClineDriver::default()),
        &["--acp"],
        CLINE,
        Answer::Deny,
    )
    .await
}

/// The allow half of the probe (PR3 of plan 01a2804e): an allow that comes [`HOLD`] late still
/// runs the command, and nothing ran before it.
#[tokio::test]
#[ignore = "runs the real agy CLI and spends a little usage"]
async fn antigravity_allow() -> anyhow::Result<()> {
    probe_with(
        Arc::new(ot_agents::antigravity::AntigravityDriver::default()),
        &["acp"],
        &[],
        Answer::AllowLate,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real copilot CLI and spends a little usage"]
async fn copilot_allow() -> anyhow::Result<()> {
    probe_with(
        Arc::new(ot_agents::copilot::CopilotDriver::default()),
        &["--acp"],
        &[],
        Answer::AllowLate,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real cursor-agent CLI and spends a little usage"]
async fn cursor_allow() -> anyhow::Result<()> {
    probe_with(
        Arc::new(ot_agents::cursor::CursorDriver::default()),
        &["acp"],
        &[],
        Answer::AllowLate,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real opencode CLI and spends a little usage"]
async fn opencode_allow() -> anyhow::Result<()> {
    probe_with(
        Arc::new(ot_agents::opencode::OpencodeDriver::default()),
        &["acp"],
        &[(
            ot_agents::opencode::CONFIG_ENV,
            r#"{"permission":{"bash":"ask","edit":"ask","webfetch":"ask"}}"#,
        )],
        Answer::AllowLate,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real goose CLI and spends a little usage"]
async fn goose_allow() -> anyhow::Result<()> {
    probe_setup(
        Arc::new(ot_agents::goose::GooseDriver::default()),
        &["acp"],
        GOOSE,
        Answer::AllowLate,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real grok CLI and spends a little usage"]
async fn grok_allow() -> anyhow::Result<()> {
    probe_with(
        Arc::new(ot_agents::grok::GrokDriver::default()),
        &["agent", "stdio"],
        &[],
        Answer::AllowLate,
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real cline CLI and spends a little usage"]
async fn cline_allow() -> anyhow::Result<()> {
    probe_setup(
        Arc::new(ot_agents::cline::ClineDriver::default()),
        &["--acp"],
        CLINE,
        Answer::AllowLate,
    )
    .await
}

/// Does the agent see a picture sent as an ACP image block? It is asked for the stripes' colours
/// and refused every tool, so it cannot read the file.
async fn sees_an_image(
    base: Arc<dyn AgentDriver>,
    args: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
) -> anyhow::Result<()> {
    let driver = LiveAcp {
        base,
        args,
        env,
        mode: None,
        model: None,
    };
    let dir = tempfile::tempdir()?;
    let picture = dir.path().join("picture.png");
    std::fs::write(&picture, ot_agents::record::STRIPES_PNG)?;
    let request = RunRequest {
        cwd: Some(ot_platform::files::canonicalize(dir.path())?),
        permission_prompts: true,
        images: vec![picture],
        ..RunRequest::new(
            "The attached image has vertical color stripes. Name their colors from left to \
             right, comma separated, and nothing else. Do not use any tool. If you cannot see \
             the picture, reply NONE.",
            Uuid::now_v7(),
        )
    };
    let spec = driver.command(&request).map_err(anyhow::Error::msg)?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (answers, later) = mpsc::unbounded_channel();
    let input = Input {
        initial: driver.stdin_prelude(&request),
        later,
    };
    let run = process::run_request(&driver, &request, spec, tx, Some(input));
    tokio::pin!(run);
    let mut answer = String::new();
    let mut events = Vec::new();
    let ran = tokio::time::timeout(Duration::from_secs(240), async {
        loop {
            tokio::select! {
                ended = &mut run => break ended,
                Some(event) = rx.recv() => {
                    if let AgentEvent::PermissionRequested { request_id, .. } = &event
                        && let Some(line) = driver.permission_response(
                            request_id,
                            &PermissionDecision::Deny { message: None },
                        )
                    {
                        answers.send(line).ok();
                    }
                    events.push(event);
                }
            }
        }
    })
    .await?;
    ran?;
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    for event in &events {
        if let AgentEvent::Text(text) = event {
            answer.push_str(&text.to_lowercase());
        }
    }
    println!("{answer}");
    for colour in ["orange", "green", "blue"] {
        anyhow::ensure!(answer.contains(colour), "{events:?}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "runs the real agy CLI and spends usage"]
async fn antigravity_sees_an_image_block() -> anyhow::Result<()> {
    sees_an_image(
        Arc::new(ot_agents::antigravity::AntigravityDriver::default()),
        &["acp"],
        &[],
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real copilot CLI and spends usage"]
async fn copilot_sees_an_image_block() -> anyhow::Result<()> {
    sees_an_image(
        Arc::new(ot_agents::copilot::CopilotDriver::default()),
        &["--acp"],
        &[],
    )
    .await
}

#[tokio::test]
#[ignore = "runs the real opencode CLI"]
async fn opencode_sees_an_image_block() -> anyhow::Result<()> {
    sees_an_image(
        Arc::new(ot_agents::opencode::OpencodeDriver::default()),
        &["acp"],
        // The driver names the model in the inline config too: OpenCode has no `set_model`.
        &[(
            "OPENCODE_CONFIG_CONTENT",
            r#"{"model":"opencode/mimo-v2.6-flash-free"}"#,
        )],
    )
    .await
}
