//! The ACP client transport (`ot_agents::acp`) through the real process path, against a stub ACP
//! agent: a `sh` script that answers the client's requests in order with canned lines, asks
//! permission for one shell command, and writes every line it was sent to `received`, as a
//! recorder would. The test then checks both sides: the events the app sees, and the lines the
//! agent got, the permission answer among them.

use std::path::Path;
use std::time::Duration;

use ot_agents::acp::{self, AcpDecoder, AcpRun};
use ot_agents::process::{self, Input};
use ot_agents::{
    AgentDriver, AgentEvent, CommandSpec, Decoder, DriverCapabilities, DriverTraits, Outcome,
    PermissionDecision, PermissionMode, RunRequest, SessionIds, SystemPrompt,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use uuid::Uuid;

/// The stub agent. `$1` is what it does once its result is out: `cat` waits for stdin to close,
/// `sleep` ignores it, as an agent that lingers would.
const STUB: &str = r#"
got() { IFS= read -r line; printf '%s\n' "$line" >> received; }
got
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
got
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"stub-1"}}'
got
echo 'not json'
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"stub-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Checking the log."}}}}'
echo '{"jsonrpc":"2.0","id":"fs-1","method":"fs/read_text_file","params":{"sessionId":"stub-1","path":"/etc/hosts"}}'
got
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"stub-1","update":{"sessionUpdate":"tool_call","toolCallId":"call-1","title":"git log -3","kind":"execute","status":"pending","rawInput":{"command":"git log -3"}}}}'
echo '{"jsonrpc":"2.0","id":"perm-1","method":"session/request_permission","params":{"sessionId":"stub-1","toolCall":{"toolCallId":"call-1"},"options":[{"optionId":"allow-always","name":"Always allow","kind":"allow_always"},{"optionId":"allow-once","name":"Allow","kind":"allow_once"},{"optionId":"reject-once","name":"Reject","kind":"reject_once"}]}}'
got
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"stub-1","update":{"sessionUpdate":"tool_call_update","toolCallId":"call-1","status":"completed","content":[{"type":"content","content":{"type":"text","text":"abc123 first"}}]}}}'
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"stub-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"One commit."}}}}'
echo '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
if [ "$1" = sleep ]; then sleep 60; else cat >/dev/null; echo closed >> received; fi
"#;

/// A driver that opts into the ACP transport and runs [`STUB`].
struct StubAcp {
    then: &'static str,
}

impl AgentDriver for StubAcp {
    fn id(&self) -> &'static str {
        "stub-acp"
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: "stub-acp".to_owned(),
            name: "Stub ACP".to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            access_modes: Vec::new(),
            max_targets: 1,
            target_required: false,
            fork: false,
            permission_prompts: true,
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

    fn traits(&self) -> DriverTraits {
        DriverTraits {
            session_ids: SessionIds::Assigned,
            system_prompt: SystemPrompt::PromptPrefix,
            duplex: true,
            ..DriverTraits::default()
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        Ok(CommandSpec {
            program: ot_platform::shell::sh_here().into(),
            args: vec!["-c".into(), STUB.into(), "stub".into(), self.then.into()],
            cwd: request.cwd.clone(),
            env: Vec::new(),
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
        let run = AcpRun::from_request(request).expect("an ACP run");
        Box::new(AcpDecoder::new(run))
    }
}

fn request(cwd: &Path, prompts: bool) -> RunRequest {
    RunRequest {
        cwd: Some(cwd.to_path_buf()),
        permission_prompts: prompts,
        ..RunRequest::new("How many commits?", Uuid::nil())
    }
}

/// The lines the stub was sent, parsed (and `closed` as a string).
fn received(dir: &Path) -> anyhow::Result<Vec<Value>> {
    Ok(std::fs::read_to_string(dir.join("received"))?
        .lines()
        .map(|line| serde_json::from_str(line).unwrap_or_else(|_| json!(line)))
        .collect())
}

/// Run `driver` on `request`, answering each permission request with `answer` when there is an
/// input side; every event.
async fn drive(
    driver: &StubAcp,
    request: &RunRequest,
    answer: Option<PermissionDecision>,
) -> anyhow::Result<Vec<AgentEvent>> {
    let spec = driver.command(request).map_err(anyhow::Error::msg)?;
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (answers, later) = mpsc::unbounded_channel();
    let input = answer.is_some().then(|| Input {
        initial: driver.stdin_prelude(request),
        later,
    });
    let run = process::run_request(driver, request, spec, tx, input);
    tokio::pin!(run);
    let mut events = Vec::new();
    loop {
        tokio::select! {
            exit = &mut run => {
                exit?;
                break;
            }
            Some(event) = rx.recv() => {
                if let (AgentEvent::PermissionRequested { request_id, .. }, Some(answer)) =
                    (&event, &answer)
                    && let Some(line) = driver.permission_response(request_id, answer)
                {
                    answers.send(line)?;
                }
                events.push(event);
            }
        }
    }
    while let Ok(event) = rx.try_recv() {
        events.push(event);
    }
    Ok(events)
}

#[tokio::test]
async fn a_prompting_run_asks_the_app_and_its_answer_reaches_the_agent() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let cwd = ot_platform::files::canonicalize(dir.path())?;
    let driver = StubAcp { then: "cat" };
    let request = request(&cwd, true);
    let allow = PermissionDecision::Allow { input: json!({}) };
    let events = tokio::time::timeout(
        Duration::from_secs(20),
        drive(&driver, &request, Some(allow)),
    )
    .await??;

    let started = events.iter().find_map(|e| match e {
        AgentEvent::SessionStarted { session_id, .. } => Some(session_id.as_str()),
        _ => None,
    });
    assert_eq!(started, Some("stub-1"));
    let asked: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::PermissionRequested {
                tool,
                input,
                tool_use_id,
                blocked_path,
                ..
            } => Some((tool.as_str(), input, tool_use_id.as_deref(), blocked_path)),
            _ => None,
        })
        .collect();
    assert_eq!(
        asked,
        [(
            "Bash",
            &json!({"command": "git log -3"}),
            Some("call-1"),
            &None
        )],
        "the request the app already handles for Claude"
    );
    assert!(events.contains(&AgentEvent::ToolResult {
        id: "call-1".to_owned(),
        output: "abc123 first".to_owned(),
        is_error: false,
    }));
    let finished = events.iter().find_map(|e| match e {
        AgentEvent::Finished {
            outcome, result, ..
        } => Some((outcome, result.as_deref())),
        _ => None,
    });
    assert_eq!(finished, Some((&Outcome::Success, Some("One commit."))));
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e, AgentEvent::Finished { .. }))
            .count(),
        1
    );

    let got = received(dir.path())?;
    let [init, new, prompt, refused, answer, closed] = got.as_slice() else {
        anyhow::bail!("the stub got {got:?}");
    };
    assert_eq!(init["method"], "initialize");
    assert_eq!(new["method"], "session/new");
    assert_eq!(new["params"]["cwd"], json!(cwd.display().to_string()));
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(prompt["params"]["sessionId"], "stub-1");
    assert_eq!(prompt["params"]["prompt"][0]["text"], "How many commits?");
    assert_eq!(refused["id"], "fs-1");
    assert_eq!(refused["error"]["code"], -32601);
    assert_eq!(
        answer,
        &json!({"jsonrpc":"2.0","id":"perm-1","result":{"outcome":{"outcome":"selected","optionId":"allow-once"}}}),
        "the app's allow is the agent's allow-once, never allow-always"
    );
    assert_eq!(closed, "closed", "stdin closed once the result was out");
    Ok(())
}

#[tokio::test]
async fn a_deny_from_the_app_is_the_agents_reject_option() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = StubAcp { then: "cat" };
    let request = request(dir.path(), true);
    let deny = PermissionDecision::Deny {
        message: Some("not today".to_owned()),
    };
    tokio::time::timeout(
        Duration::from_secs(20),
        drive(&driver, &request, Some(deny)),
    )
    .await??;
    let got = received(dir.path())?;
    assert_eq!(got[4]["result"]["outcome"]["optionId"], "reject-once");
    Ok(())
}

#[tokio::test]
async fn a_run_that_cannot_prompt_rejects_by_itself_without_an_input_side() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = StubAcp { then: "cat" };
    let request = request(dir.path(), false);
    let events =
        tokio::time::timeout(Duration::from_secs(20), drive(&driver, &request, None)).await??;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionRequested { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { tool, .. } if tool == "Bash"))
    );
    let got = received(dir.path())?;
    assert_eq!(got[0]["method"], "initialize", "the prelude was written");
    assert_eq!(got[4]["result"]["outcome"]["optionId"], "reject-once");
    Ok(())
}

#[tokio::test]
async fn full_access_allows_by_itself() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = StubAcp { then: "cat" };
    let request = RunRequest {
        permission: PermissionMode::Bypass,
        ..request(dir.path(), true)
    };
    let events =
        tokio::time::timeout(Duration::from_secs(20), drive(&driver, &request, None)).await??;
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionRequested { .. }))
    );
    let got = received(dir.path())?;
    assert_eq!(got[4]["result"]["outcome"]["optionId"], "allow-once");
    Ok(())
}

#[tokio::test]
async fn an_agent_that_lingers_after_its_result_is_stopped() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = StubAcp { then: "sleep" };
    let request = request(dir.path(), false);
    let started = std::time::Instant::now();
    let events = tokio::time::timeout(
        process::STOP_GRACE + Duration::from_secs(10),
        drive(&driver, &request, None),
    )
    .await??;
    assert!(started.elapsed() < Duration::from_secs(30));
    assert!(events.iter().any(|e| matches!(
        e,
        AgentEvent::Finished {
            outcome: Outcome::Success,
            ..
        }
    )));
    Ok(())
}
