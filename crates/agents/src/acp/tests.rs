use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use uuid::Uuid;

use super::*;

fn run(asking: Asking) -> AcpRun {
    AcpRun {
        steer: false,
        commands: true,
        hidden_commands: &[],
        images: Vec::new(),
        cwd: PathBuf::from(ot_platform::abs!("/work")),
        session: Session::New(Uuid::nil()),
        prompt: "hi".to_owned(),
        mcp_servers: Vec::new(),
        mode: None,
        model: None,
        asking,
    }
}

fn parse(line: &str) -> Value {
    serde_json::from_str(line).expect("a JSON line")
}

/// Feed `line` and return the events and the parsed replies.
fn feed(decoder: &mut AcpDecoder, line: &Value) -> (Vec<AgentEvent>, Vec<Value>) {
    let events = decoder.decode(&line.to_string());
    let replies = decoder.replies().iter().map(|r| parse(r)).collect();
    (events, replies)
}

/// A decoder whose session `s1` is open and whose prompt (id 3) is out.
fn prompting(asking: Asking) -> AcpDecoder {
    let mut decoder = AcpDecoder::new(run(asking));
    feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
    );
    let (_, replies) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}),
    );
    assert_eq!(replies[0]["method"], "session/prompt");
    decoder
}

fn permission(id: Value, kind: &str, raw: Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": id, "method": "session/request_permission",
        "params": {
            "sessionId": "s1",
            "toolCall": {"toolCallId": "t1", "title": "Run it", "kind": kind, "rawInput": raw},
            "options": [
                {"optionId": "always", "name": "Always", "kind": "allow_always"},
                {"optionId": "once", "name": "Allow", "kind": "allow_once"},
                {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            ],
        },
    })
}

#[test]
fn the_prelude_initializes_without_offering_files_or_terminals() {
    let lines = prelude();
    assert_eq!(lines.len(), 1);
    let init = parse(&lines[0]);
    assert_eq!(init["id"], 1);
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["protocolVersion"], 1);
    assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
    assert_eq!(
        init["params"]["clientCapabilities"]["fs"]["writeTextFile"],
        false
    );
}

#[test]
fn a_new_session_sets_mode_and_model_then_prompts_and_finishes() {
    let mut decoder = AcpDecoder::new(AcpRun {
        mode: Some("default".to_owned()),
        model: Some("m1".to_owned()),
        ..run(Asking::App)
    });
    let (_, replies) = feed(&mut decoder, &json!({"jsonrpc":"2.0","id":1,"result":{}}));
    assert_eq!(replies[0]["method"], "session/new");
    assert_eq!(replies[0]["params"]["cwd"], ot_platform::abs!("/work"));
    assert_eq!(replies[0]["params"]["mcpServers"], json!([]));
    let (events, replies) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}),
    );
    assert_eq!(
        events,
        [AgentEvent::SessionStarted {
            session_id: "s1".to_owned(),
            model: Some("m1".to_owned()),
        }]
    );
    assert_eq!(replies[0]["method"], "session/set_mode");
    assert_eq!(replies[0]["params"]["modeId"], "default");
    let (_, replies) = feed(&mut decoder, &json!({"jsonrpc":"2.0","id":3,"result":{}}));
    assert_eq!(replies[0]["method"], "session/set_model");
    let (_, replies) = feed(&mut decoder, &json!({"jsonrpc":"2.0","id":4,"result":{}}));
    assert_eq!(replies[0]["method"], "session/prompt");
    assert_eq!(replies[0]["params"]["sessionId"], "s1");
    assert_eq!(replies[0]["params"]["prompt"][0]["text"], "hi");
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}),
    );
    assert_eq!(events, [AgentEvent::TextDelta("done".to_owned())]);
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn",
            "usage":{"inputTokens":10,"outputTokens":2}}}),
    );
    let [
        AgentEvent::Text(text),
        AgentEvent::Finished {
            outcome,
            result,
            usage,
            ..
        },
    ] = events.as_slice()
    else {
        panic!("want the text then the result, got {events:?}");
    };
    assert_eq!(text, "done");
    assert_eq!(outcome, &Outcome::Success);
    assert_eq!(result.as_deref(), Some("done"));
    assert_eq!(usage.map(|u| (u.input, u.output)), Some((10, 2)));
}

#[test]
fn a_resume_loads_the_session_and_skips_its_replay() {
    let mut decoder = AcpDecoder::new(AcpRun {
        session: Session::Resume("old".to_owned()),
        ..run(Asking::App)
    });
    let (_, replies) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"loadSession":true}}}),
    );
    assert_eq!(replies[0]["method"], "session/load");
    assert_eq!(replies[0]["params"]["sessionId"], "old");
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"old",
            "update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"before"}}}}),
    );
    assert!(matches!(events.as_slice(), [AgentEvent::Other { kind, .. }] if kind == "acp_replay"));
    let (events, replies) = feed(&mut decoder, &json!({"jsonrpc":"2.0","id":2,"result":null}));
    assert_eq!(
        events,
        [AgentEvent::SessionStarted {
            session_id: "old".to_owned(),
            model: None,
        }]
    );
    assert_eq!(replies[0]["method"], "session/prompt");
}

#[test]
fn an_agent_that_cannot_load_ends_a_resumed_run() {
    let mut decoder = AcpDecoder::new(AcpRun {
        session: Session::Resume("old".to_owned()),
        ..run(Asking::App)
    });
    let (events, replies) = feed(&mut decoder, &json!({"jsonrpc":"2.0","id":1,"result":{}}));
    assert!(replies.is_empty());
    assert!(matches!(
        events.as_slice(),
        [AgentEvent::Finished { outcome: Outcome::Error { message }, .. }] if message.contains("resume")
    ));
}

#[test]
fn an_error_answer_ends_the_run_with_its_message() {
    let mut decoder = prompting(Asking::App);
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"auth required"}}),
    );
    assert!(matches!(
        events.as_slice(),
        [AgentEvent::Finished { outcome: Outcome::Error { message }, .. }]
            if message.contains("auth required")
    ));
}

/// A prompt refused for a full context, in the agent's own text (Copilot 1.0.129's, from its
/// `runtime.node`) or the provider's in `data`: no ACP run of it has been recorded.
#[test]
fn a_prompt_refused_for_a_full_context_is_an_overflow() {
    for error in [
        json!({"code":-32603,"message":"The request still exceeds the model's context limit after automatic recovery"}),
        json!({"code":-32603,"message":"Internal error","data":{"message":"The input token count (1196265) exceeds the maximum number of tokens allowed (1048575)."}}),
    ] {
        let mut decoder = prompting(Asking::App);
        let (events, _) = feed(&mut decoder, &json!({"jsonrpc":"2.0","id":3,"error":error}));
        assert!(
            matches!(
                events.as_slice(),
                [AgentEvent::Finished {
                    outcome: Outcome::ContextOverflow { .. },
                    ..
                }]
            ),
            "{events:?}"
        );
    }
}

#[test]
fn a_prompt_refused_for_a_usage_limit_or_the_network_is_not_an_overflow() {
    for message in [
        "You've hit your weekly rate limit. Your limit resets in 3 days.",
        "You have exhausted your quota on this model.",
        "Connection to the API or proxy was refused (ECONNREFUSED).",
    ] {
        let mut decoder = prompting(Asking::App);
        let (events, _) = feed(
            &mut decoder,
            &json!({"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":message}}),
        );
        assert!(
            matches!(
                events.as_slice(),
                [AgentEvent::Finished {
                    outcome: Outcome::Error { .. },
                    ..
                }]
            ),
            "{events:?}"
        );
    }
}

#[test]
fn a_permission_request_reaches_the_app_as_a_bash_request() {
    let mut decoder = prompting(Asking::App);
    let (events, replies) = feed(
        &mut decoder,
        &permission(json!(7), "execute", json!({"command": "git log -3"})),
    );
    assert!(replies.is_empty(), "the app answers, not the decoder");
    let [
        AgentEvent::ToolCall { id, name, input },
        AgentEvent::PermissionRequested {
            request_id,
            tool,
            input: asked,
            tool_use_id,
            description,
            blocked_path,
        },
    ] = events.as_slice()
    else {
        panic!("want the tool call then the request, got {events:?}");
    };
    assert_eq!((id.as_str(), name.as_str()), ("t1", "Bash"));
    assert_eq!(input, &json!({"command": "git log -3"}));
    assert_eq!(tool, "Bash");
    assert_eq!(asked, input);
    assert_eq!(tool_use_id.as_deref(), Some("t1"));
    assert_eq!(description.as_deref(), Some("Run it"));
    assert_eq!(blocked_path, &None);

    let allow = permission_response(
        request_id,
        &PermissionDecision::Allow {
            input: asked.clone(),
        },
    )
    .expect("an answer");
    assert_eq!(
        parse(&allow),
        json!({"jsonrpc":"2.0","id":7,"result":{"outcome":{"outcome":"selected","optionId":"once"}}}),
        "allow_once, never allow_always"
    );
    let deny = permission_response(request_id, &PermissionDecision::Deny { message: None })
        .expect("an answer");
    assert_eq!(parse(&deny)["result"]["outcome"]["optionId"], "no");
    assert_eq!(
        permission_response("not-ours", &PermissionDecision::Deny { message: None }),
        None
    );
}

#[test]
fn a_request_with_only_allow_always_is_cancelled_on_allow() {
    let mut decoder = prompting(Asking::App);
    let mut request = permission(json!("r1"), "execute", json!({"command": "ls"}));
    request["params"]["options"] =
        json!([{"optionId": "always", "name": "Always", "kind": "allow_always"}]);
    let (events, _) = feed(&mut decoder, &request);
    let Some(AgentEvent::PermissionRequested { request_id, .. }) = events.last() else {
        panic!("want a request, got {events:?}");
    };
    let allow = permission_response(request_id, &PermissionDecision::Allow { input: json!({}) })
        .expect("an answer");
    assert_eq!(
        parse(&allow),
        json!({"jsonrpc":"2.0","id":"r1","result":{"outcome":{"outcome":"cancelled"}}})
    );
}

#[test]
fn full_access_allows_and_a_run_that_cannot_ask_rejects_by_itself() {
    let mut decoder = prompting(Asking::AllowAll);
    let (events, replies) = feed(
        &mut decoder,
        &permission(json!(7), "execute", json!({"command": "ls"})),
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionRequested { .. }))
    );
    assert_eq!(replies[0]["result"]["outcome"]["optionId"], "once");

    let mut decoder = prompting(Asking::RejectAll);
    let (events, replies) = feed(
        &mut decoder,
        &permission(json!(7), "execute", json!({"command": "ls"})),
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, AgentEvent::PermissionDenied { tool, .. } if tool == "Bash"))
    );
    assert_eq!(replies[0]["result"]["outcome"]["optionId"], "no");
}

#[test]
fn a_turn_the_agent_cancels_after_a_permission_answer_is_finished() {
    let mut decoder = prompting(Asking::App);
    feed(
        &mut decoder,
        &permission(json!(7), "execute", json!({"command": "ls"})),
    );
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}),
    );
    assert!(matches!(
        events.as_slice(),
        [AgentEvent::Finished {
            outcome: Outcome::Success,
            ..
        }]
    ));
    let mut decoder = prompting(Asking::App);
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}),
    );
    assert!(matches!(
        events.as_slice(),
        [AgentEvent::Finished {
            outcome: Outcome::Error { .. },
            ..
        }]
    ));
}

#[test]
fn a_request_the_client_does_not_serve_is_refused() {
    let mut decoder = prompting(Asking::App);
    let (_, replies) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":9,"method":"fs/read_text_file","params":{"path":"/etc/passwd"}}),
    );
    assert_eq!(replies[0]["id"], 9);
    assert_eq!(replies[0]["error"]["code"], -32601);
}

#[test]
fn a_request_s_reason_is_not_the_call_s_output() {
    let mut decoder = prompting(Asking::App);
    let mut request = permission(json!(0), "execute", json!({"command": "touch a"}));
    request["params"]["toolCall"]["content"] =
        json!([{"type":"content","content":{"type":"text","text":"Not in allowlist: touch"}}]);
    feed(&mut decoder, &request);
    let (events, _) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":
            {"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed",
             "rawOutput":{"exitCode":0,"stdout":"","stderr":""}}}}),
    );
    let [AgentEvent::ToolResult { output, .. }] = events.as_slice() else {
        panic!("want the result, got {events:?}");
    };
    assert!(!output.contains("allowlist"), "{output}");
}

#[test]
fn tool_calls_and_their_results_are_reported_once() {
    let mut decoder = prompting(Asking::App);
    let update = |value: Value| json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s1","update":value}});
    let (events, _) = feed(
        &mut decoder,
        &update(
            json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read a.rs",
            "kind":"read","status":"pending","locations":[{"path":ot_platform::abs!("/work/a.rs")}]}),
        ),
    );
    assert_eq!(
        events,
        [AgentEvent::ToolCall {
            id: "t1".to_owned(),
            name: "Read".to_owned(),
            input: json!({"file_path": ot_platform::abs!("/work/a.rs")}),
        }]
    );
    let (events, _) = feed(
        &mut decoder,
        &update(
            json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed",
            "content":[{"type":"content","content":{"type":"text","text":"fn main() {}"}}]}),
        ),
    );
    assert_eq!(
        events,
        [AgentEvent::ToolResult {
            id: "t1".to_owned(),
            output: "fn main() {}".to_owned(),
            is_error: false,
        }]
    );
    let (events, _) = feed(
        &mut decoder,
        &update(json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","status":"completed"})),
    );
    assert!(events.is_empty(), "{events:?}");
}

#[test]
fn from_request_follows_the_access_mode_and_refuses_what_acp_lacks() {
    let mut request = RunRequest::new("hi", Uuid::nil());
    assert!(AcpRun::from_request(&request).is_err(), "no cwd");
    request.cwd = Some(PathBuf::from(ot_platform::abs!("/work")));
    request.append_system_prompt = Some("Be terse.".to_owned());
    let acp = AcpRun::from_request(&request).expect("a run");
    assert_eq!(acp.asking, Asking::RejectAll);
    assert_eq!(acp.prompt, "Be terse.\n\nhi");
    request.permission_prompts = true;
    assert_eq!(
        AcpRun::from_request(&request).map(|r| r.asking),
        Ok(Asking::App)
    );
    request.permission = PermissionMode::Bypass;
    assert_eq!(
        AcpRun::from_request(&request).map(|r| r.asking),
        Ok(Asking::AllowAll)
    );
    request.session = Session::Fork {
        from: "a".to_owned(),
        new: Uuid::nil(),
    };
    assert!(AcpRun::from_request(&request).is_err());
}

mod tool_mapping {
    use super::*;

    fn map(kind: &str, raw: Value) -> HostTool {
        host_tool(
            &json!({"title": "t", "kind": kind, "rawInput": raw}),
            Path::new(ot_platform::abs!("/work")),
        )
    }

    #[test]
    fn a_plain_shell_call_is_bash() {
        let tool = map(
            "execute",
            json!({"command": "ls", "description": "list", "timeout": 5}),
        );
        assert_eq!(tool.name, "Bash");
        assert_eq!(tool.input, json!({"command": "ls", "description": "list"}));
        assert_eq!(tool.blocked_path, None);
    }

    #[test]
    fn each_agents_own_shell_fields_are_read() {
        let agy = map(
            "execute",
            json!({"CommandLine": "git log", "WaitMsBeforeAsync": 5000, "toolSummary": "log"}),
        );
        assert_eq!(
            (agy.name.as_str(), agy.input),
            ("Bash", json!({"command": "git log"}))
        );
        let copilot = map(
            "execute",
            json!({"command": "git log", "commands": ["git"]}),
        );
        assert_eq!(copilot.name, "Bash");
        let both = map(
            "execute",
            json!({"command": "ls", "CommandLine": "rm -rf x"}),
        );
        assert_eq!(both.name, "t", "two command lines are not guessed between");
    }

    #[test]
    fn a_shell_call_with_fields_that_change_what_runs_is_not_bash() {
        for raw in [
            json!({"command": "git tag", "env": {"GIT_EDITOR": "touch x"}}),
            json!({"command": ["ls"]}),
            json!({"cmd": "ls"}),
            json!({"command": "ls", "cwd": 5}),
        ] {
            let tool = map("execute", raw.clone());
            assert_eq!(tool.name, "t", "{raw}");
            assert_eq!(tool.input, raw);
        }
    }

    #[test]
    fn a_shell_call_elsewhere_names_the_folder_it_needs() {
        assert_eq!(
            map("execute", json!({"command": "ls", "cwd": "/etc"}))
                .blocked_path
                .as_deref(),
            Some("/etc")
        );
        assert_eq!(
            map(
                "execute",
                json!({"command": "ls", "workdir": ot_platform::abs!("/work/sub")})
            )
            .blocked_path,
            None
        );
        assert_eq!(
            map(
                "execute",
                json!({"command": "ls", "cwd": ot_platform::abs!("/work/../etc")})
            )
            .blocked_path
            .as_deref(),
            Some(ot_platform::abs!("/work/../etc"))
        );
    }

    #[test]
    fn a_file_call_names_one_path() {
        let edit = map("edit", json!({"filePath": "src/a.rs"}));
        assert_eq!(edit.name, "Edit");
        assert_eq!(
            edit.input,
            json!({"file_path": Path::new(ot_platform::abs!("/work")).join("src/a.rs")})
        );
        assert_eq!(edit.blocked_path, None);
        let outside = map("read", json!({"path": ot_platform::abs!("/etc/hosts")}));
        assert_eq!(outside.name, "Read");
        assert_eq!(
            outside.blocked_path.as_deref(),
            Some(ot_platform::abs!("/etc/hosts"))
        );
        let two = host_tool(
            &json!({"kind": "edit", "locations": [{"path": ot_platform::abs!("/work/a")}, {"path": ot_platform::abs!("/work/b")}]}),
            Path::new(ot_platform::abs!("/work")),
        );
        assert_eq!(two.name, "edit", "two files are not one Edit");
    }

    #[test]
    fn a_fetch_and_anything_else() {
        let fetch = map("fetch", json!({"url": "https://example.com"}));
        assert_eq!(fetch.name, "WebFetch");
        assert_eq!(fetch.input, json!({"url": "https://example.com"}));
        let other = host_tool(
            &json!({"kind": "think"}),
            Path::new(ot_platform::abs!("/work")),
        );
        assert_eq!((other.name.as_str(), other.input), ("think", json!({})));
    }
}

/// The `session/prompt` content an agent gets for one image, having advertised `takes`.
fn prompt_for_an_image(path: &std::path::Path, takes: bool) -> serde_json::Value {
    let mut decoder = AcpDecoder::new(AcpRun {
        images: vec![path.to_path_buf()],
        ..run(Asking::App)
    });
    feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":1,"result":
            {"agentCapabilities":{"promptCapabilities":{"image":takes}}}}),
    );
    let (_, replies) = feed(
        &mut decoder,
        &json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}),
    );
    replies[0]["params"]["prompt"].clone()
}

#[test]
fn an_image_is_a_block_of_the_prompt_or_a_path_in_it() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("shot.jpg");
    std::fs::write(&path, [0xff, 0xd8, 0xff, 0xe0])?;

    let blocks = prompt_for_an_image(&path, true);
    assert_eq!(blocks[0], json!({"type":"text","text":"hi"}));
    assert_eq!(
        blocks[1],
        json!({"type":"image","mimeType":"image/jpeg","data":"/9j/4A=="})
    );

    let blocks = prompt_for_an_image(&path, false);
    assert_eq!(blocks.as_array().map(Vec::len), Some(1));
    let text = blocks[0]["text"].as_str().unwrap_or_default();
    assert!(
        text.contains(&path.display().to_string()) && text.ends_with("hi"),
        "{text}"
    );
    Ok(())
}
