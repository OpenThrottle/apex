use uuid::Uuid;

use super::*;
use crate::testing::{assert_context_overflow, assert_not_context_overflow, assert_usage_limited};

fn request() -> RunRequest {
    RunRequest {
        permission: PermissionMode::Bypass,
        ..RunRequest::new("hi", Uuid::nil())
    }
}

fn env_of(spec: &CommandSpec) -> HashMap<String, String> {
    spec.env
        .iter()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

fn command(request: &RunRequest) -> anyhow::Result<CommandSpec> {
    GooseDriver::default()
        .command(request)
        .map_err(anyhow::Error::msg)
}

#[test]
fn less_than_full_access_is_refused_even_without_tools() -> anyhow::Result<()> {
    // Goose keeps `load_skill` on in every run, so a run without tools is no run with less access.
    assert!(!GooseDriver::default().capabilities().no_tools);
    for permission in [PermissionMode::Default, PermissionMode::AcceptEdits] {
        for no_tools in [false, true] {
            let request = RunRequest {
                permission,
                no_tools,
                ..request()
            };
            assert!(
                GooseDriver::default()
                    .command(&request)
                    .is_err_and(|why| why.contains("full access"))
            );
        }
    }
    assert_eq!(env_of(&command(&request())?)["GOOSE_MODE"], "auto");
    Ok(())
}

#[test]
fn a_session_is_named_or_resumed_by_name_and_never_forked() {
    let id = Uuid::from_u128(7);
    let with = |session| RunRequest {
        session,
        ..request()
    };
    let name = format!("--name={id}");
    let new = GooseDriver::args(&with(Session::New(id)));
    assert!(new.contains(&name) && !new.contains(&"--resume".to_owned()));
    let resumed = GooseDriver::args(&with(Session::Resume(id.to_string())));
    assert!(resumed.contains(&name) && resumed.contains(&"--resume".to_owned()));
    assert!(
        GooseDriver::default()
            .command(&with(Session::Fork {
                from: "a".to_owned(),
                new: id
            }))
            .is_err()
    );
}

#[test]
fn a_model_names_its_provider_and_free_text_is_never_a_flag() {
    let args = |model: &str| {
        GooseDriver::args(&RunRequest {
            model: Some(model.to_owned()),
            prompt: "--help".to_owned(),
            append_system_prompt: Some("-x\n".to_owned()),
            add_dirs: vec![PathBuf::from("/extra")],
            ..request()
        })
    };
    let default = args(DEFAULT_MODEL);
    assert!(
        !default.iter().any(|a| a.contains("--model")),
        "{default:?}"
    );
    assert_eq!(default.last().map(String::as_str), Some("--text=--help"));
    assert!(default.contains(
        &"--system=-x\n\nYou may also read and edit files in these directories, outside your working directory:\n- /extra"
            .to_owned()
    ));
    let routed = args("openrouter/anthropic/claude-sonnet-5.5");
    assert!(routed.contains(&"--provider=openrouter".to_owned()));
    assert!(routed.contains(&"--model=anthropic/claude-sonnet-5.5".to_owned()));
    let bare = args("gpt-6-luna");
    assert!(bare.contains(&"--model=gpt-6-luna".to_owned()));
    assert!(!bare.iter().any(|a| a.starts_with("--provider")));
}

#[test]
fn effort_is_goose_thinking_effort() -> anyhow::Result<()> {
    let with = |effort: &str| RunRequest {
        effort: Some(effort.to_owned()),
        ..request()
    };
    assert_eq!(
        env_of(&command(&with("max"))?)["GOOSE_THINKING_EFFORT"],
        "max"
    );
    assert!(GooseDriver::default().command(&with("xhigh")).is_err());
    assert!(!env_of(&command(&request())?).contains_key("GOOSE_THINKING_EFFORT"));
    Ok(())
}

fn spec(name: &str, transport: McpResolvedTransport, tools: &[&str]) -> McpServerSpec {
    McpServerSpec {
        name: name.parse().expect("slug"),
        transport,
        allowed_tools: tools.iter().map(|t| (*t).to_owned()).collect(),
    }
}

fn plain(value: &str) -> McpResolvedValue {
    McpResolvedValue::Plain {
        value: value.to_owned(),
    }
}

fn secret(var: &str, prefix: Option<&str>) -> McpResolvedValue {
    McpResolvedValue::Secret {
        var: var.to_owned(),
        prefix: prefix.map(str::to_owned),
        secret_ref: "mcp/x/y".to_owned(),
    }
}

fn stdio(command: &str, args: &[&str], env: &[(&str, McpResolvedValue)]) -> McpResolvedTransport {
    McpResolvedTransport::Stdio {
        command: command.to_owned(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        env: env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    }
}

fn servers() -> McpResolution {
    McpResolution {
        included: vec![
            spec(
                "openthrottle",
                stdio("/x/ot-mcp", &["-v"], &[("OTD_SOCKET", plain("/s"))]),
                &["*"],
            ),
            spec(
                "my-docs",
                McpResolvedTransport::Http {
                    url: "https://example.com/mcp".to_owned(),
                    headers: BTreeMap::from([(
                        "Authorization".to_owned(),
                        secret("OT_MCP_MY_DOCS_AUTHORIZATION", Some("Bearer ")),
                    )]),
                },
                &["read"],
            ),
            spec(
                "developer",
                stdio(
                    "uvx",
                    &["a b"],
                    &[("KEY", secret("OT_MCP_DEVELOPER_KEY", None))],
                ),
                &["*"],
            ),
            spec("silent", stdio("x", &[], &[]), &[]),
        ],
        skipped: Vec::new(),
    }
}

#[test]
fn a_run_gets_the_builtins_and_exactly_its_servers() -> anyhow::Result<()> {
    let set = servers();
    let spec = command(&RunRequest {
        mcp: Some(set.clone()),
        ..request()
    })?;
    let env = env_of(&spec);
    let extensions: Value = serde_json::from_str(&env[EXTENSIONS_ENV])?;
    let gates: Vec<String> = set.included.iter().map(gate).collect();
    assert_eq!(
        extensions,
        json!({
            "developer": {"enabled": true, "type": "platform", "name": "developer"},
            "analyze": {"enabled": true, "type": "platform", "name": "analyze"},
            "summon": {"enabled": true, "type": "platform", "name": "summon"},
            "openthrottle": {
                "enabled": true, "type": "stdio", "name": "openthrottle",
                "cmd": "/x/ot-mcp", "args": ["-v"], "envs": {"OTD_SOCKET": "/s"},
                "env_keys": [gates[0]],
            },
            "my-docs": {
                "enabled": true, "type": "streamable_http", "name": "my-docs",
                "uri": "https://example.com/mcp",
                "headers": {"Authorization": "Bearer ${OT_MCP_MY_DOCS_AUTHORIZATION}"},
                "env_keys": ["OT_MCP_MY_DOCS_AUTHORIZATION", gates[1]],
                "available_tools": ["read"],
            },
            // One of Goose's own names, and a secret only a shell can fill in.
            "ot-developer": {
                "enabled": true, "type": "stdio", "name": "ot-developer",
                "cmd": ot_platform::shell::sh_here(),
                "args": ["-c", "export KEY=''\"${OT_MCP_DEVELOPER_KEY}\"''; exec 'uvx' 'a b'"],
                "env_keys": [gates[2]],
            },
        }),
        "a server with no tool allowed is left out"
    );
    for gate in &gates[..3] {
        assert_eq!(env[gate], "1");
    }
    assert!(!env.contains_key(&gates[3]));
    // Nothing is said of a run whose MCP setup is Goose's own.
    assert!(!env_of(&command(&request())?).contains_key(EXTENSIONS_ENV));
    Ok(())
}

#[test]
fn a_gate_is_the_servers_own_and_changes_with_it() {
    let one = spec("a-b", stdio("x", &[], &[]), &["*"]);
    let name = gate(&one);
    assert!(name.starts_with("OT_GOOSE_A_B_"), "{name}");
    // Goose looks the variable up in upper case.
    assert_eq!(name, name.to_uppercase());
    assert_eq!(gate(&one.clone()), name);
    assert_ne!(gate(&spec("a-b", stdio("y", &[], &[]), &["*"])), name);
    assert_ne!(gate(&spec("a-b", stdio("x", &[], &[]), &["t"])), name);
    // A secret saved again under another reference is the same server.
    let with = |secret_ref: &str| {
        let McpResolvedValue::Secret { var, prefix, .. } = secret("V", None) else {
            unreachable!()
        };
        let value = McpResolvedValue::Secret {
            var,
            prefix,
            secret_ref: secret_ref.to_owned(),
        };
        gate(&spec("a-b", stdio("x", &[], &[("K", value)]), &["*"]))
    };
    assert_eq!(with("one"), with("two"));
}

#[cfg(unix)]
#[test]
fn the_shell_line_means_each_word_literally_but_for_its_references() -> anyhow::Result<()> {
    let env = BTreeMap::from([
        ("A".to_owned(), secret("TOKEN", Some("Bearer $(x) "))),
        ("B".to_owned(), plain("it's $HOME `x` ${1}")),
    ]);
    let args = [
        "-c".to_owned(),
        "printf '%s\\n' \"$A\" \"$B\" \"$0\" \"$1\"".to_owned(),
        "key=${TOKEN}!".to_owned(),
        "a;b 'c'".to_owned(),
    ];
    let line = shell_line("sh", &args, &env).ok_or_else(|| anyhow::anyhow!("has references"))?;
    let out = std::process::Command::new("sh")
        .args(["-c", &line])
        .env("TOKEN", "s$(p) \"q\"")
        .output()?;
    assert_eq!(
        String::from_utf8(out.stdout)?,
        "Bearer $(x) s$(p) \"q\"\nit's $HOME `x` ${1}\nkey=s$(p) \"q\"!\na;b 'c'\n"
    );
    assert_eq!(shell_line("x", &["$A".to_owned()], &BTreeMap::new()), None);
    Ok(())
}

#[test]
fn a_repositorys_plugins_are_turned_off() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let (cwd, user) = (dir.path().join("cwd"), dir.path().join("user"));
    for plugin in [cwd.join(".agents"), user.join(".agents/plugins/mine")] {
        std::fs::create_dir_all(plugin)?;
    }
    assert_eq!(disabled_plugins(&cwd, Some(&user)), None, "it has none");
    let theirs = cwd.join(".agents").join("plugins").join("theirs");
    std::fs::create_dir_all(&theirs)?;
    let plugins = disabled_plugins(&cwd, Some(&user)).unwrap_or_default();
    for path in [
        theirs.clone(),
        ot_platform::files::canonicalize(theirs)?,
        user.join(".agents").join("plugins").join("mine"),
    ] {
        assert_eq!(
            plugins[path.to_string_lossy().as_ref()],
            json!({"enabled": false}),
            "{plugins}"
        );
    }
    let spec = command(&RunRequest {
        cwd: Some(cwd),
        ..request()
    })?;
    assert!(env_of(&spec)[PLUGINS_ENV].contains("theirs"));
    Ok(())
}

const INFO: &str = "goose Version:\n  Version:                  1.63.0\n\ngoose Configuration:\n  extensions:\n    providers:\n      model: no\n  active_provider: anthropic\n  GOOSE_MODEL: 'claude-sonnet-5-5'\n  providers:\n    openai:\n      enabled: true\n      model: gpt-6-luna\n      configured: true\n    anthropic:\n      enabled: true\n";

#[test]
fn the_models_of_gooses_config_follow_its_default() {
    let driver = GooseDriver::default();
    let ids = || -> Vec<String> {
        let models = driver.capabilities().models;
        assert_eq!(models.iter().filter(|m| m.is_default).count(), 1);
        models.into_iter().map(|m| m.id).collect()
    };
    assert_eq!(ids(), ["default"], "before it was asked");
    driver.models_listed(INFO);
    let listed = [
        "default",
        "anthropic/claude-sonnet-5-5",
        "openai/gpt-6-luna",
    ];
    assert_eq!(ids(), listed);
    driver.models_listed("error: something else\n");
    assert_eq!(ids(), listed, "an answer that is no config changes nothing");
    assert_eq!(driver.unavailable(), None);
    assert_eq!(
        parse_models(
            "goose Configuration:\n  GOOSE_PROVIDER: ollama\n  GOOSE_MODEL: qwen3.5:latest\n"
        ),
        Some(vec!["ollama/qwen3.5:latest".to_owned()])
    );
}

#[test]
fn a_goose_with_no_provider_is_unavailable_and_says_why() {
    let driver = GooseDriver::default();
    assert_eq!(driver.unavailable(), None, "not asked yet");
    driver.models_listed("goose Configuration:\n  extensions:\n    todo:\n      enabled: false\n");
    if std::env::var_os("GOOSE_PROVIDER").is_none() {
        assert!(
            driver
                .unavailable()
                .is_some_and(|why| why.contains("goose configure"))
        );
    }
}

#[test]
fn an_old_goose_and_the_other_goose_are_refused() {
    let driver = GooseDriver::default();
    for (version, ok) in [
        ("1.63.0", true),
        (" 1.53.0", true),
        ("2.0.0", true),
        ("1.52.1", false),
        ("goose version: v3.30.2", false),
        ("nightly", true),
    ] {
        assert_eq!(
            driver.unsupported_version(version).is_none(),
            ok,
            "{version}"
        );
    }
}

fn content(id: &str, role: &str, block: Value) -> String {
    json!({"type": "message", "message": {
        "id": id, "role": role, "created": 1, "content": [block],
        "metadata": {"userVisible": true, "agentVisible": true},
    }})
    .to_string()
}

fn text(id: &str, text: &str) -> String {
    content(id, "assistant", json!({"type": "text", "text": text}))
}

fn complete(input: u64, output: u64, cost: Option<f64>) -> String {
    json!({"type": "complete", "total_tokens": input + output, "input_tokens": input,
        "output_tokens": output, "cache_read_input_tokens": input / 2, "cost_usd": cost})
    .to_string()
}

fn decode(decoder: &mut dyn Decoder, lines: &[String]) -> Vec<AgentEvent> {
    lines.iter().flat_map(|line| decoder.decode(line)).collect()
}

#[test]
fn streamed_pieces_come_whole_when_the_message_or_its_kind_changes() {
    let thinking = |t: &str| content("a", "assistant", json!({"type": "thinking", "thinking": t}));
    let events = decode(
        &mut GooseDecoder::default(),
        &[
            thinking("hm"),
            thinking("m"),
            text("a", "one "),
            text("a", "two"),
            text("b", "three"),
            complete(10, 1, None),
        ],
    );
    let whole: Vec<String> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Thinking(t) => Some(format!("thinking {t}")),
            AgentEvent::Text(t) => Some(format!("text {t}")),
            AgentEvent::Finished { result, turns, .. } => Some(format!("{result:?} {turns:?}")),
            _ => None,
        })
        .collect();
    assert_eq!(
        whole,
        [
            "thinking hmm",
            "text one two",
            "text three",
            "Some(\"three\") Some(2)"
        ]
    );
}

/// What a run of `driver` in the session `name` reports for a `complete` line.
fn reported(
    driver: &GooseDriver,
    session: Session,
    line: &str,
) -> (Option<String>, Option<TokenUsage>, Option<f64>) {
    let spec = driver
        .command(&RunRequest {
            session,
            ..request()
        })
        .expect("a command");
    let events = decode(
        driver.decoder_for(&spec).as_mut(),
        &[text("a", "x"), line.to_owned()],
    );
    let id = events.iter().find_map(|event| match event {
        AgentEvent::SessionStarted { session_id, .. } => Some(session_id.clone()),
        _ => None,
    });
    match events.last() {
        Some(AgentEvent::Finished {
            usage, cost_usd, ..
        }) => (id, *usage, *cost_usd),
        last => panic!("not finished: {last:?}"),
    }
}

#[test]
fn a_run_reports_its_session_and_only_its_own_usage() {
    let driver = GooseDriver::default();
    let id = Uuid::from_u128(7);
    let resume = || Session::Resume(id.to_string());
    let usage = |input, cache_read, output| {
        Some(TokenUsage {
            input,
            output,
            cache_read,
            cache_creation: 0,
        })
    };
    let name = Some(id.to_string());
    assert_eq!(
        reported(&driver, Session::New(id), &complete(100, 10, Some(0.5))),
        (name.clone(), usage(50, 50, 10), Some(0.5))
    );
    assert_eq!(
        reported(&driver, resume(), &complete(300, 25, Some(0.75))),
        (name.clone(), usage(100, 100, 15), Some(0.25))
    );
    // A restarted daemon does not know what came before.
    let restarted = GooseDriver::default();
    assert_eq!(
        reported(&restarted, resume(), &complete(400, 30, Some(1.0))),
        (name.clone(), None, None)
    );
    assert_eq!(
        reported(&restarted, resume(), &complete(420, 31, Some(1.5))),
        (name, usage(10, 10, 1), Some(0.5))
    );
}

fn failed(message: &str) -> String {
    json!({"type": "error", "error": message}).to_string()
}

#[test]
fn a_spent_plan_is_a_usage_limit() {
    let credits = content(
        "a",
        "assistant",
        json!({"type": "error", "kind": "creditsExhausted", "message": "top up"}),
    );
    assert_usage_limited(
        &mut GooseDecoder::default(),
        &[&credits, &failed("please top up")],
    );
    for text in [
        "Ran into this error: Credits exhausted: add credits",
        "Rate limit exceeded: You have hit your ChatGPT usage limit (plus plan).",
        "Rate limit exceeded: insufficient_quota",
    ] {
        assert_usage_limited(&mut GooseDecoder::default(), &[&failed(text)]);
    }
    assert!(!is_usage_limit("Rate limit exceeded: 429, retry in 2s"));
}

/// goose 1.64.0 reports spent credits as a notification and then ends the run as if it were done.
/// The notification is the one a live run sent.
#[test]
fn spent_credits_are_a_usage_limit_even_when_the_run_completes() {
    for block in [
        json!({"type": "systemNotification", "notificationType": "creditsExhausted", "msg": "Please check your account with your provider to add more credits, then resend your message to continue."}),
        json!({"type": "error", "kind": "creditsExhausted", "message": "top up"}),
    ] {
        assert_usage_limited(
            &mut GooseDecoder::default(),
            &[&content("a", "assistant", block), &complete(0, 0, None)],
        );
    }
}

/// goose 1.64.0 compacts by itself; a conversation it cannot fit is an error block of kind
/// `contextLengthExceeded` with its own text, then the final `error`. The texts are its binary's;
/// no overflowing run has been recorded.
#[test]
fn a_full_context_is_an_overflow() {
    let text = "The conversation is too long for the model's context window. Please resend your message to try again.";
    let block = content(
        "a",
        "assistant",
        json!({"type": "error", "kind": "contextLengthExceeded", "message": text}),
    );
    let message = assert_context_overflow(&mut GooseDecoder::default(), &[&block, &failed(text)]);
    assert_eq!(message, text);
    // The kind alone is enough.
    let block = content(
        "a",
        "assistant",
        json!({"type": "error", "kind": "contextLengthExceeded", "message": "too long"}),
    );
    assert_context_overflow(&mut GooseDecoder::default(), &[&block, &failed("too long")]);
    // A `complete` after one means that Goose compacted and went on.
    let recovered = decode(
        &mut GooseDecoder::default(),
        &[block, self::text("b", "went on"), complete(1, 1, None)],
    );
    assert!(matches!(
        recovered.last(),
        Some(AgentEvent::Finished {
            outcome: Outcome::Success,
            ..
        })
    ));
    // And the texts alone, for a compaction that failed and is reported as `other`.
    for text in [
        text,
        "Ran into this error trying to compact: Failed to compact: context limit exceeded even after removing all tool responses. Please try again or create a new session",
        "Ran into this error: Context length exceeded: prompt is too long: 210000 tokens > 200000 maximum",
    ] {
        assert_context_overflow(&mut GooseDecoder::default(), &[&failed(text)]);
    }
}

#[test]
fn a_usage_limit_or_a_network_error_is_not_an_overflow() {
    for text in [
        "Ran into this error: Credits exhausted: add credits",
        "Rate limit exceeded: 429, retry in 2s",
        "Ran into this error: Network error \u{2014} check your internet connection.",
        "Ran into this error: Provider server error \u{2014} the service may be temporarily down.",
    ] {
        assert_not_context_overflow(&mut GooseDecoder::default(), &[&failed(text)]);
    }
}

#[test]
fn a_run_ends_once_and_a_failure_says_why() {
    let ends = |lines: &[String]| -> Vec<Outcome> {
        decode(&mut GooseDecoder::default(), lines)
            .into_iter()
            .filter_map(|event| match event {
                AgentEvent::Finished { outcome, .. } => Some(outcome),
                _ => None,
            })
            .collect()
    };
    let error = |message: &str| Outcome::Error {
        message: message.to_owned(),
    };
    assert_eq!(ends(&[failed("no"), failed("no")]), [error("no")]);
    // Before the first event, as plain text on stdout.
    assert_eq!(
        ends(&[
            String::new(),
            "  error: No provider configured. Run 'goose configure' first.".to_owned()
        ]),
        [error(
            "No provider configured. Run 'goose configure' first."
        )]
    );
    assert_eq!(
        ends(&[
            text("a", "x"),
            "error: not ours".to_owned(),
            complete(1, 1, None)
        ]),
        [Outcome::Success]
    );
    let cut = json!({"type": "message", "message": {"id": "a", "role": "assistant", "content": [],
        "metadata": {"outputTokenLimitReached": true}}})
    .to_string();
    assert!(matches!(
        ends(&[cut.clone(), complete(1, 1, None)])[..],
        [Outcome::Error { .. }]
    ));
    assert_eq!(
        ends(&[cut, text("b", "went on"), complete(1, 1, None)]),
        [Outcome::Success]
    );
}

#[test]
fn a_tool_call_fails_by_its_result_and_a_hook_refuses_it() {
    let call = |call: Value| {
        content(
            "a",
            "assistant",
            json!({"type": "toolRequest", "id": "c", "toolCall": call}),
        )
    };
    let result = |result: Value| {
        content(
            "b",
            "user",
            json!({"type": "toolResponse", "id": "c", "toolResult": result}),
        )
    };
    let ok =
        json!({"status": "success", "value": {"name": "shell", "arguments": {"command": "ls"}}});
    let events = decode(
        &mut GooseDecoder::default(),
        &[
            call(ok.clone()),
            result(json!({"status": "success", "value": {
                "content": [{"type": "text", "text": "Failed"}], "isError": true}})),
        ],
    );
    assert_eq!(
        events,
        [
            AgentEvent::ToolCall {
                id: "c".to_owned(),
                name: "shell".to_owned(),
                input: json!({"command": "ls"}),
            },
            AgentEvent::ToolResult {
                id: "c".to_owned(),
                output: "Failed".to_owned(),
                is_error: true,
            },
        ]
    );
    let refusal = "Tool call denied by policy hook `p`: no";
    let events = decode(
        &mut GooseDecoder::default(),
        &[
            call(ok),
            result(json!({"status": "error", "error": refusal})),
        ],
    );
    assert_eq!(
        events.last(),
        Some(&AgentEvent::PermissionDenied {
            tool: "shell".to_owned(),
            message: refusal.to_owned(),
        })
    );
}

#[test]
fn what_the_model_does_not_know_is_kept() {
    let events = decode(
        &mut GooseDecoder::default(),
        &[
            json!({"type": "later"}).to_string(),
            content("a", "assistant", json!({"type": "later"})),
            content("a", "assistant", json!({"type": "toolRequest"})),
        ],
    );
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::Other { kind, .. } => Some(kind.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        ["unknown/event", "unknown/content", "malformed/toolRequest"]
    );
}
