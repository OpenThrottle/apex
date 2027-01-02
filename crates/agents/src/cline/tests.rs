use super::*;
use crate::testing::{assert_context_overflow, assert_not_context_overflow, assert_usage_limited};

fn request() -> RunRequest {
    RunRequest {
        permission: PermissionMode::Bypass,
        ..RunRequest::new("fix the tests", Uuid::nil())
    }
}

/// A driver whose folders are in `dir`.
fn driver(dir: &Path) -> ClineDriver {
    ClineDriver {
        program: "cline".into(),
        root: Some(dir.join("threads")),
        providers: Some(dir.join("providers.json")),
    }
}

fn env(spec: &CommandSpec, name: &str) -> Option<PathBuf> {
    spec.env
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into())
}

fn args(request: &RunRequest) -> Vec<String> {
    ClineDriver::args(request, None)
}

#[test]
fn less_than_full_access_is_refused() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    for permission in [PermissionMode::Default, PermissionMode::AcceptEdits] {
        let request = RunRequest {
            permission,
            ..request()
        };
        assert!(
            driver(dir.path())
                .command(&request)
                .is_err_and(|why| why.contains("full access"))
        );
    }
    assert!(!dir.path().join("threads").exists());
    Ok(())
}

#[test]
fn every_run_trusts_its_folder() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let id = Uuid::from_u128(7);
    for session in [Session::New(id), Session::Resume(id.to_string())] {
        for mcp in [None, Some(McpResolution::default())] {
            let request = RunRequest {
                session: session.clone(),
                mcp,
                ..request()
            };
            let spec = driver(dir.path())
                .command(&request)
                .map_err(anyhow::Error::msg)?;
            assert_eq!(env(&spec, TRUST_ENV), Some("1".into()));
        }
    }
    Ok(())
}

#[test]
fn a_model_names_its_provider_first() {
    let with = |model: &str| {
        args(&RunRequest {
            model: Some(model.to_owned()),
            ..request()
        })
    };
    let end = ["--", "fix the tests"];
    assert_eq!(
        with("cline/anthropic/claude-sonnet-5.5"),
        [
            &[
                "--json",
                "--yolo",
                "--provider=cline",
                "--model=anthropic/claude-sonnet-5.5"
            ][..],
            &end
        ]
        .concat()
    );
    assert_eq!(
        with("bare"),
        [&["--json", "--yolo", "--model=bare"][..], &end].concat()
    );
    assert_eq!(
        with(DEFAULT_MODEL),
        [&["--json", "--yolo"][..], &end].concat()
    );
}

#[test]
fn effort_is_thinking() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let with = |effort: &str| RunRequest {
        effort: Some(effort.to_owned()),
        ..request()
    };
    assert!(args(&with("xhigh")).contains(&"--thinking=xhigh".to_owned()));
    assert!(driver(dir.path()).command(&with("max")).is_err());
    Ok(())
}

#[test]
fn a_prompt_is_never_a_flag_or_a_mistyped_command() {
    let prompt = |text: &str| {
        args(&RunRequest {
            prompt: text.to_owned(),
            ..request()
        })
    };
    assert_eq!(prompt("history")[2..], ["--", "history\n"]);
    assert_eq!(prompt("-x now")[2..], ["--", "-x now"]);
}

#[test]
fn a_later_turn_carries_the_conversation_and_never_forks() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = driver(dir.path());
    let id = Uuid::from_u128(7);
    let with = |session| RunRequest {
        session,
        append_system_prompt: Some("Be terse.".to_owned()),
        add_dirs: vec![PathBuf::from("/extra")],
        ..request()
    };
    let spec = driver
        .command(&with(Session::New(id)))
        .map_err(anyhow::Error::msg)?;
    let folder = dir.path().join("threads").join(id.to_string());
    assert_eq!(env(&spec, SESSIONS_ENV), Some(folder.clone()));
    let prompt = |spec: &CommandSpec| {
        spec.args
            .last()
            .map(|a| a.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    let first = prompt(&spec);
    assert!(first.contains("Be terse.") && first.contains("- /extra"));
    assert!(first.ends_with("\n\nfix the tests"));

    std::fs::create_dir_all(folder.join("1"))?;
    std::fs::write(
        folder.join("1/1.messages.json"),
        json!({"messages": [{"role": "user", "content": first}]}).to_string(),
    )?;
    let again = prompt(
        &driver
            .command(&with(Session::Resume(id.to_string())))
            .map_err(anyhow::Error::msg)?,
    );
    assert!(again.contains("User: fix the tests"), "{again}");
    assert_eq!(again.matches("Be terse.").count(), 1, "{again}");

    // A new session never reads an old one's, and an id is never a path.
    assert_eq!(
        prompt(
            &driver
                .command(&with(Session::New(id)))
                .map_err(anyhow::Error::msg)?
        ),
        first
    );
    assert!(
        driver
            .command(&with(Session::Resume("../x".to_owned())))
            .is_err()
    );
    assert!(
        driver
            .command(&with(Session::Fork {
                from: id.to_string(),
                new: Uuid::nil(),
            }))
            .is_err()
    );
    Ok(())
}

fn spec(name: &str, transport: McpResolvedTransport, tools: &[&str]) -> McpServerSpec {
    McpServerSpec {
        name: name.parse().expect("slug"),
        transport,
        allowed_tools: tools.iter().map(|t| (*t).to_owned()).collect(),
    }
}

fn plain_value(value: &str) -> McpResolvedValue {
    McpResolvedValue::Plain {
        value: value.to_owned(),
    }
}

fn secret(var: &str) -> McpResolvedValue {
    McpResolvedValue::Secret {
        var: var.to_owned(),
        prefix: Some("Bearer ".to_owned()),
        secret_ref: "mcp/x/y".to_owned(),
    }
}

fn stdio(env: &[(&str, McpResolvedValue)]) -> McpResolvedTransport {
    McpResolvedTransport::Stdio {
        command: "uvx".to_owned(),
        args: vec!["a b".to_owned()],
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    }
}

fn http(header: McpResolvedValue) -> McpResolvedTransport {
    McpResolvedTransport::Http {
        url: "https://example.com/mcp".to_owned(),
        headers: BTreeMap::from([("Authorization".to_owned(), header)]),
    }
}

#[test]
fn a_run_gets_its_servers_and_no_secret_is_written() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let mcp = McpResolution {
        included: vec![
            spec("plain", stdio(&[("A", plain_value("b"))]), &["*"]),
            spec("held", stdio(&[("KEY", secret("OT_MCP_HELD_KEY"))]), &["*"]),
            spec("open", http(plain_value("x")), &["*"]),
            spec("closed", http(secret("OT_MCP_CLOSED")), &["*"]),
            spec("limited", stdio(&[]), &["read"]),
        ],
        skipped: Vec::new(),
    };
    let command = |mcp| {
        driver(dir.path())
            .command(&RunRequest { mcp, ..request() })
            .map_err(anyhow::Error::msg)
    };
    let path = env(&command(Some(mcp))?, MCP_ENV).unwrap_or_default();
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&path)?)?,
        json!({"mcpServers": {
            "plain": {"type": "stdio", "command": "uvx", "args": ["a b"], "env": {"A": "b"}},
            "held": {"type": "stdio", "command": ot_platform::shell::sh_here(), "args": [
                "-c", r#"export KEY='Bearer '"${OT_MCP_HELD_KEY}"''; exec 'uvx' 'a b'"#,
            ]},
            "open": {
                "type": "streamableHttp", "url": "https://example.com/mcp",
                "headers": {"Authorization": "x"},
            },
        }})
    );
    // An empty set is none, and no set leaves Cline's own.
    let path = env(&command(Some(McpResolution::default()))?, MCP_ENV).unwrap_or_default();
    assert_eq!(std::fs::read_to_string(&path)?, r#"{"mcpServers":{}}"#);
    assert_eq!(env(&command(None)?, MCP_ENV), None);
    Ok(())
}

#[test]
fn the_models_are_those_set_up_in_cline() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = driver(dir.path());
    let ids = |driver: &ClineDriver| -> Vec<String> {
        let models = driver.capabilities().models;
        models.into_iter().map(|model| model.id).collect()
    };
    assert_eq!(ids(&driver), [DEFAULT_MODEL]);
    std::fs::write(
        dir.path().join("providers.json"),
        json!({"lastUsedProvider": "ollama", "providers": {
            "ollama": {"settings": {"apiKey": "k", "model": "qwen3.5:latest"}},
            "cline": {"settings": {"model": "anthropic/claude-sonnet-5.5"}},
            "openai": {"settings": {}},
        }})
        .to_string(),
    )?;
    assert_eq!(
        ids(&driver),
        [
            DEFAULT_MODEL,
            "cline/anthropic/claude-sonnet-5.5",
            "ollama/qwen3.5:latest"
        ]
    );
    assert_eq!(driver.unavailable(), None);
    assert!(parse_models("not json").is_empty());
    Ok(())
}

#[test]
fn the_settings_are_where_cline_looks() {
    let path = |vars: &[(&str, &str)]| {
        providers_path(|name| {
            let (_, value) = vars.iter().find(|(key, _)| *key == name)?;
            Some((*value).into())
        })
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default()
    };
    let home = (ot_platform::HOME_VAR, "/h");
    assert_eq!(path(&[home]), "/h/.cline/data/settings/providers.json");
    assert_eq!(
        path(&[home, ("CLINE_DIR", "/c")]),
        "/c/data/settings/providers.json"
    );
    assert_eq!(
        path(&[home, ("CLINE_DIR", "/c"), ("CLINE_DATA_DIR", "/d")]),
        "/d/settings/providers.json"
    );
    assert_eq!(path(&[home, ("CLINE_PROVIDER_SETTINGS_PATH", "/p")]), "/p");
    assert_eq!(path(&[]), "");
}

#[test]
fn an_old_cline_is_refused() {
    let driver = ClineDriver::default();
    assert_eq!(driver.unsupported_version("3.0.76"), None);
    assert!(driver.unsupported_version("2.18.0").is_some());
    assert_eq!(driver.unsupported_version("nightly"), None);
}

fn decode(lines: &[&str]) -> Vec<AgentEvent> {
    let mut decoder = ClineDecoder::default();
    lines
        .iter()
        .flat_map(|line| decoder.decode(line))
        .filter(|event| !matches!(event, AgentEvent::Other { .. }))
        .collect()
}

const COMPLETED: &str = r#"{"type":"run_result","finishReason":"completed","iterations":2,"text":"Submission recorded (verified): did it","usage":{"inputTokens":100,"outputTokens":7,"cacheReadTokens":60,"cacheWriteTokens":10,"totalCost":0.25},"model":{"id":"m","info":{"contextWindow":200000}}}"#;

#[test]
fn a_result_carries_tokens_cost_and_window() {
    assert_eq!(
        decode(&[
            r#"{"type":"agent_event","event":{"type":"usage","inputTokens":40,"outputTokens":3,"cacheReadTokens":30}}"#,
            COMPLETED,
        ]),
        [
            AgentEvent::Text("did it".to_owned()),
            AgentEvent::Finished {
                outcome: Outcome::Success,
                result: Some("did it".to_owned()),
                cost_usd: Some(0.25),
                turns: Some(2),
                usage: Some(TokenUsage {
                    input: 30,
                    output: 7,
                    cache_read: 60,
                    cache_creation: 10,
                }),
                last_call_usage: Some(TokenUsage {
                    input: 10,
                    output: 3,
                    cache_read: 30,
                    cache_creation: 0,
                }),
                context_window: Some(200_000),
            }
        ]
    );
}

#[test]
fn the_answer_is_the_text_the_model_stopped_on() {
    let text = |text: &str| {
        format!(
            r#"{{"type":"agent_event","event":{{"type":"content_end","contentType":"text","text":"{text}"}}}}"#
        )
    };
    let end = r#"{"type":"agent_event","event":{"type":"iteration_end","hadToolCalls":false}}"#;
    let tool = r#"{"type":"agent_event","event":{"type":"content_start","contentType":"tool","toolName":"editor","toolCallId":"1","input":{}}}"#;
    let events = decode(&[
        &text("Let me look."),
        tool,
        end,
        &text("It was the cache."),
        end,
        &text("As I said."),
        COMPLETED,
    ]);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Finished { result: Some(answer), .. }) if answer == "It was the cache."
    ));
    // Text before a tool is no answer: the summary is.
    let events = decode(&[&text("Let me look."), end, tool, end, COMPLETED]);
    assert!(matches!(
        events.last(),
        Some(AgentEvent::Finished { result: Some(answer), .. }) if answer == "did it"
    ));
}

#[test]
fn a_failed_tool_says_why() {
    let end = |fields: &str| {
        let line = format!(
            r#"{{"type":"agent_event","event":{{"type":"content_end","contentType":"tool","toolName":"t","toolCallId":"1",{fields}}}}}"#
        );
        match decode(&[&line]).pop() {
            Some(AgentEvent::ToolResult {
                output, is_error, ..
            }) => (output, is_error),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        end(r#""error":"it timed out""#),
        ("it timed out".to_owned(), true)
    );
    assert_eq!(
        end(r#""output":[{"query":"false","result":"","error":"Command failed","success":false}]"#),
        ("Command failed".to_owned(), true)
    );
    assert_eq!(
        end(
            r#""output":[{"result":"a","success":true},{"result":"","error":"b","success":false}]"#
        ),
        ("a\nb".to_owned(), false)
    );
    assert_eq!(
        end(r#""output":{"content":[{"type":"text","text":"hi"}]}"#),
        ("hi".to_owned(), false)
    );
    assert_eq!(
        end(r#""output":{"result":"","success":true}"#),
        (String::new(), false)
    );
}

/// Cline 3.0.77 compacts and retries once by itself; when that fails, an error step classed
/// `context_window_exceeded` comes before the `run_result` holding its own text (its bundle; no
/// overflowing run has been recorded).
#[test]
fn a_full_context_is_an_overflow() {
    let text = "The conversation still exceeds the model's context window after compacting it. Start a new session or switch to a model with a larger context window.";
    let step = |class: &str, message: &str| {
        json!({"type": "agent_event", "event": {"type": "error", "error": {"message": message, "name": "Error"}, "errorClass": class, "recoverable": false}})
            .to_string()
    };
    let result = |message: &str| {
        json!({"type": "run_result", "finishReason": "error", "iterations": 1, "text": message})
            .to_string()
    };
    let message = assert_context_overflow(
        &mut ClineDecoder::default(),
        &[&step("context_window_exceeded", text), &result(text)],
    );
    assert_eq!(message, text);
    // The class alone: a provider's raw error passed through.
    assert_context_overflow(
        &mut ClineDecoder::default(),
        &[
            &step(
                "context_window_exceeded",
                "400 input tokens exceed the limit",
            ),
            &result("400 input tokens exceed the limit"),
        ],
    );
    // The text alone, with no step before it.
    assert_context_overflow(&mut ClineDecoder::default(), &[&result(text)]);
    let bare = "The request exceeds the model's context window and there is no conversation history to compact \u{2014} the system prompt, tools, and current input alone are too large.";
    assert_context_overflow(&mut ClineDecoder::default(), &[&result(bare)]);
}

#[test]
fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
    for text in [
        "Rate limit exceeded",
        "free model limit reached",
        "fetch failed: connect ECONNREFUSED 127.0.0.1:11434",
        "Model reached the maximum output token limit before completing the turn",
    ] {
        let step = json!({"type": "agent_event", "event": {"type": "error", "error": {"message": text}, "errorClass": "unknown", "recoverable": false}}).to_string();
        let line = json!({"type": "run_result", "finishReason": "error", "text": text}).to_string();
        assert_not_context_overflow(&mut ClineDecoder::default(), &[&step, &line]);
    }
}

#[test]
fn a_spent_allowance_is_a_usage_limit() {
    for message in [
        "You have reached your 5-hour ClinePass limit. Please try again later.",
        "Free limit reached on model x. Try again in 3h",
        "Insufficient balance. Your Cline Credits balance is $0.00",
        "You've hit your usage limit",
    ] {
        let line = json!({"type": "run_result", "finishReason": "error", "text": message});
        assert_usage_limited(&mut ClineDecoder::default(), &[&line.to_string()]);
    }
}

#[test]
fn a_run_that_cannot_start_says_why() {
    let stderr =
        "(node:1) Warning: x\n{\"ts\":\"t\",\"type\":\"error\",\"message\":\"no such provider\"}\n";
    assert_eq!(
        ClineDriver::default().exit_without_result(Some(1), stderr),
        Outcome::Error {
            message: "no such provider".to_owned()
        }
    );
    assert!(matches!(
        ClineDriver::default().exit_without_result(Some(1), "boom"),
        Outcome::Error { message } if message.contains("boom")
    ));
}

#[test]
fn what_the_model_does_not_know_is_kept() {
    let mut decoder = ClineDecoder::default();
    let mut kinds = |line: &str| -> Vec<String> {
        decoder
            .decode(line)
            .into_iter()
            .map(|event| match event {
                AgentEvent::Other { kind, .. } => kind,
                other => format!("{other:?}"),
            })
            .collect()
    };
    assert_eq!(kinds("plain text"), ["noise"]);
    assert_eq!(kinds(r#"{"type":"party"}"#), ["unknown/event"]);
    assert_eq!(
        kinds(r#"{"type":"agent_event","event":{"type":"party"}}"#),
        ["unknown/step"]
    );
    assert_eq!(
        kinds(r#"{"type":"agent_event","event":{"type":"content_end"}}"#),
        ["malformed/content_end"]
    );
    assert_eq!(kinds(r#"{"type":"run_result"}"#), ["malformed/run_result"]);
}

#[test]
fn a_forgotten_session_takes_its_transcripts() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let driver = driver(dir.path());
    let (gone, kept) = (Uuid::from_u128(7), Uuid::from_u128(8));
    for id in [gone, kept] {
        let spec = driver
            .command(&RunRequest {
                session: Session::New(id),
                ..request()
            })
            .map_err(anyhow::Error::msg)?;
        let folder = env(&spec, SESSIONS_ENV).ok_or_else(|| anyhow::anyhow!("no folder"))?;
        std::fs::create_dir_all(folder.join("1"))?;
        std::fs::write(folder.join("1/1.messages.json"), "{}")?;
    }
    let threads = dir.path().join("threads");
    driver.forget_session(&gone.to_string())?;
    assert!(!threads.join(gone.to_string()).exists());
    assert!(threads.join(kept.to_string()).join("1").is_dir());
    // Gone already, or no folder an id OT gives out could name, is no error and removes nothing.
    driver.forget_session(&gone.to_string())?;
    driver.forget_session("..")?;
    assert!(threads.join(kept.to_string()).is_dir());
    Ok(())
}
