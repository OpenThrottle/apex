//! The scripted driver: an agent that needs no CLI, no network and no model, for running the real
//! plan runner (worktree, commits, the review gate) in a sandbox or a test.
//!
//! Each turn runs `/bin/sh` in the task's worktree. The first turn writes `scripted.txt`; a turn
//! that resumes a session (a review's fix turn) appends one canned line to it. The runner then
//! commits the change and settles the turn as for any driver, so a review round goes back to
//! AWAITING through the normal path. It reads no recording: the shell prints the two lines the
//! decoder below understands, and nothing else leaves the process.
//!
//! **A browsing turn** (plan 01a27bad). A prompt `scripted-browse <url> [<url>…]` on a turn that
//! was given the browser server (a thread with the browser on) runs that server, `ot-mcp
//! --browser`, as an agent would: it calls its `open` tool with each address over MCP, a tab each,
//! and keeps the server, and so the tabs, open for [`BROWSE_HOLD_SECS`] before the turn ends. otd learns the tab as the agent's, so a
//! sandbox has an agent tab to watch with no agent CLI.
//!
//! **A devices turn** (plan 01a2a1bd). The prompt `scripted-devices <id> [<id>…]` does the same with
//! `ot-mcp --devices` and its `device_open`, on a thread that may use devices: a sandbox with devices
//! its agent opened.
//!
//! **A visual turn.** The prompt `scripted-visual` ends the turn with a finished `show_visual`
//! call drawing [`VISUAL_HTML`], so a thread has a visual to attach.
//!
//! **A replying turn** (plan 01a29437). The prompt `scripted-reply <topic>` answers with a canned
//! Markdown reply naming the topic, so a thread has replies to read and quote.
//!
//! **An asking turn** (plan 01a29438). The prompt `scripted-ask` asks to run [`ASK_COMMAND`],
//! waits [`ASK_AGAIN_SECS`], asks again and stays running, so a sandbox has a permission card to
//! answer and a second request for a saved rule to cover. Nothing runs either command.
//! `scripted-ask-tall` replies at length, waits [`TALL_ASK_SECS`], asks to run a long script, and as long
//! again after that asks a question with many options: cards taller than a small window.
//! `scripted-ask-tall <NAME>` asks for that secret instead. `scripted-push` asks once to run [`PUSH_COMMAND`], for the card that names a push's hooks.
//!
//! **A turn that asks for secrets** (plan 01a2c5bb). The prompt `scripted-ask-secret <NAME> [<NAME>…]`
//! calls the real `request_secret` of the turn's own `ot-mcp` for each name in turn, as an agent would:
//! it asks again while the answer is pending, then says how it went, and never prints a value.
//!
//! **A links turn.** The prompt `scripted-links <url>` replies with Markdown that links to the
//! address, so a thread has a link to right-click.
//!
//! **A questioning turn** (plan 01a29437). The prompt `scripted-question` asks one question with
//! two options and stays running, so a sandbox has a question card to answer.
//!
//! **A steering turn** (plan 01a29437). The prompt `scripted-steer` stays running until a message
//! is steered into it (`chat.steer`), says so and ends.
//!
//! **A goal turn** (plan 01a29437). A goal whose criteria are `scripted-goal <n>` (`/goal
//! scripted-goal 3`) takes `n` turns: each takes [`GOAL_TURN_SECS`] and reports what is left, and
//! the nth says it is met. `scripted-ask-goal` asks a question instead and stays running.
//!
//! **A subagents turn** (OT plan 95d8cd91). The prompt `scripted-subagents` starts two subagents at
//! once, each with its own steps, and ends them: a thread whose agent has subagents of its own.
//!
//! **A steps turn.** The prompt `scripted-steps` thinks, reads, runs a command that passes and one
//! that fails, with text between them and a final reply: a turn with an activity line.
//!
//! **A tools turn.** The prompt `scripted-tools` reports a step of every kind and calls of tools with
//! long, short and malformed names, keeps one MCP call in flight for [`TOOLS_CALL_SECS`], then asks to
//! use an MCP tool and stays running.
//!
//! **A limited turn** (plan 01a29ab9). The prompt `scripted-limit <minutes>` stops on a `5h`
//! usage limit that resets that many minutes from now; `scripted-limit unknown` on one that does
//! not say when: a thread with a usage-limit card and no agent account to spend.
//!
//! **An edits turn.** The prompt `scripted-edits` writes [`EDITS_FILES`] and reports edit steps as
//! Claude (`Edit`) and Codex (`file_change`, two files) name them, plus one of a file it left
//! unchanged and one outside the repository: the steps "Open diff" is offered on.
//!
//! **A secrets turn** (plan 01a2c5ba). A prompt that starts with `scripted-secrets` runs a command, writes
//! [`SECRETS_FILE`] and replies, each with made-up values of every kind that broadcast mode hides.

use std::sync::Arc;

use ot_store::domain::OutputTail;

use ot_agents::{
    AgentDriver, AgentEvent, ChatAccess, CommandSpec, Decoder, DriverCapabilities, Outcome,
    PermissionMode, RunRequest, Session, Steer,
};
use ot_store::domain::{AgentCommand, Question, QuestionOption};

/// The file every turn changes, in the task's worktree.
pub const SCRIPTED_FILE: &str = "scripted.txt";

/// The session id every scripted turn reports.
const SESSION: &str = "scripted-session";

/// The one line a review's fix turn adds.
pub const FIX_LINE: &str = "scripted fix for review";

/// What a browsing turn's prompt starts with, before the address.
pub(crate) const BROWSE_PREFIX: &str = "scripted-browse ";

/// What a devices turn's prompt starts with, before the devices' ids.
pub(crate) const DEVICES_PREFIX: &str = "scripted-devices ";

/// What a visual turn's prompt is: the agent draws [`VISUAL_HTML`] with `show_visual`.
pub(crate) const VISUAL_PROMPT: &str = "scripted-visual";

/// What a replying turn's prompt starts with, before the topic.
pub(crate) const REPLY_PREFIX: &str = "scripted-reply ";

/// What an asking turn's prompt is.
pub(crate) const ASK_PROMPT: &str = "scripted-ask";

/// The command an asking turn asks to run, twice.
pub(crate) const ASK_COMMAND: &str = "cargo test --workspace";

/// What the prompt of a turn that asks with tall cards starts with, before a secret's name, if any.
pub(crate) const ASK_TALL_PROMPT: &str = "scripted-ask-tall";

/// How long such a turn waits before each of its requests, long enough to scroll its reply.
pub(crate) const TALL_ASK_SECS: u32 = 10;

/// The shell of a turn that asks with tall cards up to its first request: a long reply and the wait.
fn tall_reply() -> String {
    let reply: Vec<String> = (1..=14)
        .map(|n| {
            format!(
                "**Finding {n}.** The migration touches a table that older builds still read, so the \
                 order of its steps matters: what reads the old column has to go first."
            )
        })
        .collect();
    format!(
        "printf '%s\n' {}; sleep {TALL_ASK_SECS}",
        quoted(&format!("md {}", reply.join("\\n\\n")))
    )
}

/// The script a turn with tall cards asks to run: one line per step.
fn tall_command() -> String {
    (1..=36)
        .map(|n| format!("echo 'step {n}' && ./migrate.sh --step {n}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// What the prompt of a turn that asks for secrets starts with, before their names.
pub(crate) const ASK_SECRET_PREFIX: &str = "scripted-ask-secret ";

/// What a pushing turn's prompt is.
pub(crate) const PUSH_PROMPT: &str = "scripted-push";

/// The command a pushing turn asks to run.
pub(crate) const PUSH_COMMAND: &str = "git push origin main";

/// What a questioning turn's prompt is.
pub(crate) const QUESTION_PROMPT: &str = "scripted-question";

/// What a steering turn's prompt is.
pub(crate) const STEER_PROMPT: &str = "scripted-steer";

/// `scripted-limit <minutes|unknown>`: a turn that stops on a usage limit.
const LIMIT_PREFIX: &str = "scripted-limit ";

/// What a goal's criteria start with, before the number of turns it takes.
const GOAL_PREFIX: &str = "scripted-goal ";

/// What a goal whose turn asks a question reads.
const GOAL_ASKS: &str = "scripted-ask-goal";

/// How long a goal turn takes, long enough to see it run.
const GOAL_TURN_SECS: u32 = 4;

/// How long after its first request an asking turn makes its second.
pub(crate) const ASK_AGAIN_SECS: u32 = 30;

/// What a links turn's prompt starts with, before the address.
pub(crate) const LINKS_PREFIX: &str = "scripted-links ";

/// What a subagents turn's prompt is.
pub(crate) const SUBAGENTS_PROMPT: &str = "scripted-subagents";

/// What a steps turn's prompt is.
pub(crate) const STEPS_PROMPT: &str = "scripted-steps";

/// A turn with a command that prints nothing for a while, then one that prints a line a second
/// and stays running: what a live output tail looks like, and a step with none.
pub(crate) const SLOW_PROMPT: &str = "scripted-slow";
const SLOW_SCRIPT: &str = r#"printf 'session scripted-session\nrun s1 cargo build --workspace\n'
sleep 20
printf 'ran s1 Finished\nrun s2 cargo nextest run --workspace\n'
tail='Starting 1181 tests across 42 binaries'
i=0
while [ $i -lt 120 ]; do
  i=$((i+1))
  tail=$tail'\n        PASS [   0.014s] ot-agents replays::case_'$i
  printf 'output s2 %s\n' "$tail"
  sleep 1
done
printf 'ran s2 ok\ndone\n'
"#;

/// What a tables turn's prompt is: a reply with a table of wide characters and mixed
/// alignment, and one too wide for the window.
pub(crate) const TABLES_PROMPT: &str = "scripted-tables";
const TABLES_LINES: &str = "session scripted-session
md \
    Here is what each driver does:\\n\
    \\n\
    | Driver | Status | Tests | Note |\\n\
    |:---|:---:|---:|---|\\n\
    | **Claude Code** | ✅ | 1181 | `stream-json`, see [the docs](https://example.com) |\\n\
    | Codex | ⚠️ | 42 | ~~partial~~ 部分的な出力 |\\n\
    | Gemini 🚀 | 👩‍💻 | 7 | plain |\\n\
    \\n\
    And the same run by week:\\n\
    \\n\
    | Driver | W1 | W2 | W3 | W4 | W5 | W6 | W7 | W8 | W9 | W10 | W11 | W12 | W13 | W14 | W15 | W16 | W17 | W18 | W19 | W20 | W21 | W22 | W23 | W24 | W25 | W26 | W27 | W28 | W29 | W30 | W31 | W32 | W33 | W34 | W35 | W36 | W37 | W38 | W39 | W40 | Total |\\n\
    |---|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|--:|\\n\
    | claude-code-headless-driver | 101 | 102 | 103 | 104 | 105 | 106 | 107 | 108 | 109 | 110 | 111 | 112 | 113 | 114 | 115 | 116 | 117 | 118 | 119 | 120 | 121 | 122 | 123 | 124 | 125 | 126 | 127 | 128 | 129 | 130 | 131 | 132 | 133 | 134 | 135 | 136 | 137 | 138 | 139 | 140 | 4,820 |\\n\
    | codex-app-server-driver | 201 | 202 | 203 | 204 | 205 | 206 | 207 | 208 | 209 | 210 | 211 | 212 | 213 | 214 | 215 | 216 | 217 | 218 | 219 | 220 | 221 | 222 | 223 | 224 | 225 | 226 | 227 | 228 | 229 | 230 | 231 | 232 | 233 | 234 | 235 | 236 | 237 | 238 | 239 | 240 | 8,820 |\\n\
    \ndone\n";

/// What a math turn's prompt is: a reply with math in every form, prices, a table, a formula wider
/// than the window and TeX that cannot be read. (No `\n` may start a TeX command here: `md` reads it
/// as a line break.)
pub(crate) const MATH_PROMPT: &str = "scripted-math";
const MATH_LINES: &str = r"session scripted-session
md A body at rest has energy $E = mc^2$, and \(a^2 + b^2 = c^2\) holds for \(\triangle ABC\). It costs $5 and $10, and `$code$` stays code.\n\n$$\nx = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}\n$$\n\n\[\n\begin{aligned}\n\int_0^\infty e^{-x^2}\,dx &= \frac{\sqrt{\pi}}{2} \\\n\sum_{k=1}^{m} k &= \frac{m(m+1)}{2}\n\end{aligned}\n\]\n\n```math\nA = \begin{pmatrix} a & b \\ c & d \end{pmatrix}, \quad f(x) = \begin{cases} 1 & x < 0 \\ 2 & \text{otherwise} \end{cases}\n```\n\n| Name | Formula |\n|---|---|\n| Mean | $\bar{x} = \frac{1}{m}\sum_{i=1}^{m} x_i$ |\n| Root | $\sqrt{x + 1}$ |\n\n$$S = a_1 + a_2 + a_3 + a_4 + a_5 + a_6 + a_7 + a_8 + a_9 + a_{10} + a_{11} + a_{12} + a_{13} + a_{14} + a_{15} + a_{16} + a_{17} + a_{18} + a_{19} + a_{20} + a_{21} + a_{22} + a_{23} + a_{24} + a_{25} + a_{26} + a_{27} + a_{28}$$\n\n$$\boxed{\overline{ab} + \lim_{x \to 0} \sin x = 1}$$\n\nThis one cannot be read: $\frac{1}{\oops}$.
done
";

/// What a secrets turn's prompt starts with; what follows is for the thread's title.
pub(crate) const SECRETS_PREFIX: &str = "scripted-secrets";
/// The file a secrets turn writes, under the working directory.
pub(crate) const SECRETS_FILE: &str = "src/config.py";
/// Every value here is made up. The bold in the middle of the second key splits it over two elements.
const SECRETS_FILE_TEXT: &str = r#"# Settings
MAIL = "ada@example.com"
HOST = "192.0.2.44"
HOST6 = "2001:db8::8a2e:370:7334"
API_KEY = "sk-made-up-0123456789"
DB_PASSWORD = "correct horse battery"
RETRIES = 3
"#;
const SECRETS_LINES: &str = r#"session scripted-session
run step-env printenv GITHUB_TOKEN
ran step-env ghp_madeup0123456789
run step-curl curl -H 'Authorization: Bearer made.up-0123456789' http://192.0.2.44/v1
ran step-curl token: made-up-0001
edit edit-1 Write {"file_path":"src/config.py","content":"x"}
md Wrote to ada@example.com and grace@example.org from 192.0.2.44 and 2001:db8::8a2e:370:7334.\n\n- The key is sk-made-up-0123456789, the other one is sk-made**up98**76543210, and `npm_madeup0123456789` publishes.\n- It costs $1,250.00 a month, or 40 EUR a day.\n\n| Name | Value |\n|---|---|\n| Slack | xoxb-0000-madeup |\n| Google | AIza-madeup-0123 |\n| AWS | AKIAIOSFODNN7EXAMPLE |\n| GitHub | github_pat_madeup0123 |\n\n```python\napi_key="glpat-madeup-0123"\npassword = "hunter2"\nretries = 3\n```\n\nNothing else changed: 3 files, version 1.2.3, at 10:20:30.
done
"#;

/// What a tools turn's prompt is.
pub(crate) const TOOLS_PROMPT: &str = "scripted-tools";

/// How long a tools turn's last call runs before the turn asks to use a tool.
const TOOLS_CALL_SECS: u32 = 15;

/// The steps a tools turn starts with: one of every kind, and tools named in each way agents name them.
const TOOLS_LINES: &str = r#"session scripted-session
think The plan names its run, so register that first.
edit read-1 Read {"file_path":"crates/app-core/src/conversation/activity.rs"}
edit tool-1 mcp__openthrottle__register_plan_run {"planId":"01a2d481-7c1e-7a90-b0f4-5d1c2e3f4a5b","machineName":"studio"}
edit search-1 Grep {"pattern":"act-kind"}
edit tool-2 mcp__claude_ai_Linear_Workspace__list_issue_comments_with_attachments {"issue":"OT-1234 Tool calls: names overlap the next column"}
edit edit-1 Edit {"file_path":"src/lib.rs","old_string":"a","new_string":"b"}
edit web-1 WebFetch {"url":"https://example.com/docs"}
edit tool-3 TodoWrite {"note":"three things left"}
edit tool-4 mcp__malformed {}
run run-1 cargo test -p notes
ran run-1 ok
"#;

/// What an edits turn's prompt is.
pub(crate) const EDITS_PROMPT: &str = "scripted-edits";

/// The files an edits turn writes, under the working directory.
pub(crate) const EDITS_FILES: [&str; 3] = ["src/lib.rs", "src/app.rs", "src/notes.txt"];

/// The lines an edits turn prints: `edit <id> <tool> <input>`.
const EDITS_LINES: &str = r#"session scripted-session
edit edit-1 Edit {"file_path":"src/lib.rs","old_string":"","new_string":"scripted work"}
edit edit-2 file_change {"changes":[{"path":"src/app.rs","kind":"add"},{"path":"src/notes.txt","kind":"add"}]}
edit edit-3 Edit {"file_path":"src/reverted.rs","old_string":"a","new_string":"b"}
edit edit-4 Write {"file_path":"/etc/hosts","content":"x"}
say Edited the files.
done
"#;

/// The lines a steps turn prints; `think`, `say`, `run` and `ran`/`failed` are read below.
const STEPS_LINES: &str = "session scripted-session
think The notes say which tests matter, so read them first.
say I will read the notes, then run the tests.
run step-ls ls -la
ran step-ls notes.md scripted.txt
run step-test cargo test -p notes
failed step-test 2 failed
say Two tests fail. Running the linter too.
run step-lint cargo clippy
ran step-lint Finished, no warnings.
say **Done.** The linter is clean; two tests in `notes` still fail.
done
";

/// The lines a subagents turn prints: two subagents started together, their steps interleaved,
/// then both ended. `subagent <verb> <id> <rest>`; the decoder below reads them.
const SUBAGENT_LINES: &str = "session scripted-session
subagent start folders List the files in this folder
subagent start date Print today's date
subagent tool folders tool-ls ls -la
subagent tool date tool-date date
subagent result folders tool-ls notes.md scripted.txt
subagent result date tool-date Sun Dec 20 2026
subagent text folders Two files: notes.md and scripted.txt.
subagent text date Today is Sunday, December 20, 2026.
subagent end folders
subagent end date
done
";

/// The HTML a visual turn's `show_visual` call carries. A sandbox that wants the call's visual
/// kept (`visual.record`) records this same text.
pub(crate) const VISUAL_HTML: &str =
    "<title>Scripted tabs</title><h1>Tabs</h1><p>Pinned and plain</p>";

/// How long a browsing turn keeps its tab open.
pub(crate) const BROWSE_HOLD_SECS: u32 = 300;

/// `text` in single quotes for `/bin/sh`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// The shell words that start the `ot-mcp` server of `request` with `flag`, with its environment: `None` when
/// the turn was not given one.
fn ot_server(request: &RunRequest, flag: &str) -> Option<String> {
    server_where(request, |_, args| args.contains(&flag))
}

/// The shell words that start the first stdio server of `request` whose name and arguments `wanted`
/// takes.
fn server_where(request: &RunRequest, wanted: impl Fn(&str, &[&str]) -> bool) -> Option<String> {
    let mcp = request.mcp.as_ref()?;
    mcp.included.iter().find_map(|spec| {
        let spec = serde_json::to_value(spec).ok()?;
        let transport = spec.get("transport")?;
        if transport.get("kind")?.as_str()? != "stdio" {
            return None;
        }
        let args: Vec<&str> = transport
            .get("args")?
            .as_array()?
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        let name = spec.get("name").and_then(serde_json::Value::as_str);
        if !wanted(name.unwrap_or_default(), &args) {
            return None;
        }
        let mut words = vec!["env".to_owned()];
        for (name, value) in transport.get("env")?.as_object()? {
            let text = match value.get("kind")?.as_str()? {
                "plain" => quoted(value.get("value")?.as_str()?),
                // The daemon puts the secret in this env var of the agent process.
                _ => format!(
                    "{}\"${}\"",
                    quoted(
                        value
                            .get("prefix")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("")
                    ),
                    value.get("var")?.as_str()?
                ),
            };
            words.push(format!("{name}={text}"));
        }
        words.push(quoted(transport.get("command")?.as_str()?));
        words.extend(args.into_iter().map(quoted));
        Some(words.join(" "))
    })
}

/// The shell of a turn that opens things over MCP: call `server`'s `tool` with each of `values` as its
/// `argument`, hold what it opened, then end.
fn open_each(server: &str, tool: &str, argument: &str, values: &[&str]) -> String {
    let message = |value: serde_json::Value| quoted(&value.to_string());
    let initialize = message(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "scripted", "version": "1" }
        }
    }));
    let initialized = message(serde_json::json!({
        "jsonrpc": "2.0", "method": "notifications/initialized"
    }));
    let open: Vec<String> = values
        .iter()
        .zip(2_u32..)
        .map(|(value, id)| {
            message(serde_json::json!({
                "jsonrpc": "2.0", "id": id, "method": "tools/call",
                "params": { "name": tool, "arguments": { argument: value } }
            }))
        })
        .collect();
    let open = open.join(" ");
    format!(
        "printf 'session {SESSION}\\n'; \
         {{ printf '%s\\n' {initialize}; sleep 1; printf '%s\\n' {initialized} {open}; \
         sleep {BROWSE_HOLD_SECS}; }} | {server} >/dev/null 2>&1; printf 'done\\n'"
    )
}

/// The shell of a turn that asks for each of `names` with `server`'s `request_secret` (see the module
/// docs), after running `first`. The server answers a call at a time, over two pipes.
fn ask_secrets(server: &str, names: &[&str], first: &str) -> String {
    let message = |value: serde_json::Value| quoted(&value.to_string());
    let initialize = message(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "scripted", "version": "1" }
        }
    }));
    let initialized = message(serde_json::json!({
        "jsonrpc": "2.0", "method": "notifications/initialized"
    }));
    let asks: Vec<String> = names
        .iter()
        .map(|name| {
            let call = message(serde_json::json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": { "name": "request_secret", "arguments": {
                    "name": name,
                    "reason": "I need it to run the payment tests against the **sandbox** account. \
                               I only read it inside the test command.",
                } }
            }));
            format!("ask {name} {call}")
        })
        .collect();
    let asks = asks.join("; ");
    format!(
        r#"pipes=$(mktemp -d); mkfifo "$pipes/in" "$pipes/out"
{server} <"$pipes/in" >"$pipes/out" 2>/dev/null &
exec 3>"$pipes/in" 4<"$pipes/out"; rm -r "$pipes"
answer() {{ while read -r line <&4; do case "$line" in *'"result"'*|*'"error"'*) return 0;; esac; done; return 1; }}
ask() {{
  while printf '%s\n' "$2" >&3 && answer; do
    case "$line" in
    *'"status":"pending"'*) continue;;
    *'"status":"file"'*)
      file=$(printf '%s' "$line" | sed 's/.*"path":"\([^"]*\)".*/\1/')
      printf 'say I have %s: its private file holds %s characters.\n' "$1" "$(wc -c <"$file" | tr -d ' ')";;
    *'"status":"declined"'*) printf 'say I go on without %s.\n' "$1";;
    *) printf 'say I could not ask for %s.\n' "$1";;
    esac
    return
  done
}}
printf 'session {SESSION}\n'
{first}
printf '%s\n' {initialize} >&3; answer; printf '%s\n' {initialized} >&3
{asks}
exec 3>&-
printf 'done\n'"#
    )
}

/// Which turn of how many a goal turn's prompt is, when it is a `scripted-goal`.
fn goal_turn(prompt: &str) -> Option<(u32, u32)> {
    let number = |after: &str| {
        let rest = prompt.split_once(after)?.1;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    Some((number("goal turn ")?, number(GOAL_PREFIX)?))
}

/// The scripted driver, answering to `id`.
#[derive(Clone, Copy, Debug)]
pub struct ScriptedDriver {
    id: &'static str,
}

impl ScriptedDriver {
    /// A driver registered under `id` (`claude`, to stand in for the default driver).
    #[must_use]
    pub const fn new(id: &'static str) -> Self {
        Self { id }
    }

    /// As `new`, ready for [`ot_agents::Drivers::with`].
    #[must_use]
    pub fn shared(id: &'static str) -> Arc<dyn AgentDriver> {
        Arc::new(Self::new(id))
    }
}

impl AgentDriver for ScriptedDriver {
    fn id(&self) -> &'static str {
        self.id
    }

    fn capabilities(&self) -> DriverCapabilities {
        DriverCapabilities {
            id: self.id.to_owned(),
            name: self.id.to_owned(),
            models: Vec::new(),
            efforts: Vec::new(),
            default_effort: String::new(),
            // It ignores access, so a chat on it may name any (a browsing turn, plan 01a27bad).
            access_modes: ChatAccess::ALL.to_vec(),
            max_targets: 1,
            target_required: false,
            // `scripted-b` forks, so `/fork` can be seen both ways.
            fork: self.id == "scripted-b",
            permission_prompts: false,
            // Only a steering turn ([`STEER_PROMPT`]) takes the message.
            steer: true,
            native_compact: false,
            allowed_commands: false,
            hide_skills: false,
            no_tools: false,
            mcp: true,
            images: false,
            native_subagents: false,
        }
    }

    fn steers_run(&self, _access: PermissionMode, _unattended: bool) -> bool {
        true
    }

    fn duplex_for(&self, request: &RunRequest) -> bool {
        request.steerable && request.prompt.trim() == STEER_PROMPT
    }

    fn stdin_prelude(&self, request: &RunRequest) -> Vec<String> {
        if request.prompt.trim() == STEER_PROMPT {
            vec!["go".to_owned()]
        } else {
            Vec::new()
        }
    }

    fn command(&self, request: &RunRequest) -> Result<CommandSpec, String> {
        if let Some(when) = request.prompt.trim().strip_prefix(LIMIT_PREFIX) {
            let resets = match when.trim().parse::<u32>() {
                Ok(minutes) => format!("$(( $(date +%s) + {} ))", u64::from(minutes) * 60),
                Err(_) => "none".to_owned(),
            };
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf 'session {SESSION}\nlimited %s\n' \"{resets}\"").into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == STEER_PROMPT {
            // Reads the prelude, then the steered message's id, then answers.
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\nreply parser\nready\n'; read -r go; \
                         read -r id; printf 'steered %s\nsteer-reply\ndone\n' \"$id\""
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if let Some(urls) = request.prompt.trim().strip_prefix(BROWSE_PREFIX.trim_end()) {
            let server = ot_server(request, "--browser")
                .ok_or("a scripted browsing turn needs the thread's browser on")?;
            let urls: Vec<&str> = urls.split_whitespace().collect();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), open_each(&server, "open", "url", &urls).into()],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if let Some(ids) = request.prompt.trim().strip_prefix(DEVICES_PREFIX) {
            let server = ot_server(request, "--devices")
                .ok_or("a scripted devices turn needs the thread's devices on")?;
            let ids: Vec<&str> = ids.split_whitespace().collect();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    open_each(&server, "device_open", "device", &ids).into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == ASK_TALL_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\n'; {}; printf 'asktall ask-1\\n'; \
                         sleep {TALL_ASK_SECS}; printf 'questiontall question-1\\n'; \
                         sleep {BROWSE_HOLD_SECS}; printf 'done\\n'",
                        tall_reply()
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        let prompt = request.prompt.trim();
        let tall = prompt.strip_prefix(ASK_TALL_PROMPT);
        if let Some(names) = tall.or_else(|| prompt.strip_prefix(ASK_SECRET_PREFIX)) {
            let server = server_where(request, |name, _| name == "openthrottle").ok_or(
                "a scripted turn that asks for secrets needs OpenThrottle's own MCP server",
            )?;
            let names: Vec<&str> = names.split_whitespace().collect();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    ask_secrets(
                        &server,
                        &names,
                        &tall.map_or_else(|| ":".to_owned(), |_| tall_reply()),
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        // Background text asking for the next message (`composer.suggest`): a sandbox that sets
        // text generation to this driver has a suggestion with no model.
        if request.no_tools && request.prompt.contains(SUGGEST_MARKER) {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf 'session {SESSION}\\nsuggestion\\ngoal-done\\n'").into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        // Background text naming a branch (`Settings › Worktrees`): the semantic name serves every
        // naming mode, as each cleans what it is given.
        let names_a_branch = |system: &str| system.starts_with(BRANCH_MARKER);
        if request.no_tools
            && request
                .append_system_prompt
                .as_deref()
                .is_some_and(names_a_branch)
        {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf 'session {SESSION}\\nbranchname\\ngoal-done\\n'").into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        // Background text writing a pull request's review guide (`pullRequests.generateGuide`): a
        // sandbox that sets text generation to this driver gets a guide of the fake forge's pull
        // request with no model.
        if request.no_tools && request.prompt.contains(GUIDE_MARKER) {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf 'session {SESSION}\\nreviewguide\\ngoal-done\\n'").into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == PUSH_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\npush push-1\\n'; \
                         sleep {BROWSE_HOLD_SECS}; printf 'done\\n'"
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if let Some(url) = request.prompt.trim().strip_prefix(LINKS_PREFIX) {
            let reply = format!("say The steps are in [the setup guide]({url}).");
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\n'; printf '%s\\n' {}; printf 'done\\n'",
                        quoted(&reply)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if let Some((turn, takes)) = goal_turn(&request.prompt) {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\n'; sleep {GOAL_TURN_SECS}; \
                         printf 'goal {turn} {takes}\\ngoal-done\\n'"
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == QUESTION_PROMPT || request.prompt.starts_with(GOAL_ASKS) {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\nquestion question-1\\n'; \
                         sleep {BROWSE_HOLD_SECS}; printf 'done\\n'"
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == SUBAGENTS_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf '%s' {}", quoted(SUBAGENT_LINES)).into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == STEPS_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf '%s' {}", quoted(STEPS_LINES)).into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == TABLES_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf '%s' {}", quoted(TABLES_LINES)).into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == MATH_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf '%s' {}", quoted(MATH_LINES)).into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == SLOW_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec!["-c".into(), SLOW_SCRIPT.into()],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.starts_with(SECRETS_PREFIX) {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "mkdir -p src; printf '%s' {} > {SECRETS_FILE}; printf '%s' {}",
                        quoted(SECRETS_FILE_TEXT),
                        quoted(SECRETS_LINES)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == TOOLS_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf '%s' {}; printf 'using tool-5\\n'; sleep {TOOLS_CALL_SECS}; \
                         printf 'asktool ask-1\\n'; sleep {BROWSE_HOLD_SECS}; printf 'done\\n'",
                        quoted(TOOLS_LINES)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == EDITS_PROMPT {
            let files = EDITS_FILES.join(" ");
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "mkdir -p src; for f in {files}; do echo 'scripted work' >> $f; done; \
                         printf '%s' {}",
                        quoted(EDITS_LINES)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == ASK_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\nask ask-1\\n'; sleep {ASK_AGAIN_SECS}; \
                         printf 'ask ask-2\\n'; sleep {BROWSE_HOLD_SECS}; printf 'done\\n'"
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == VISUAL_PROMPT {
            let input = serde_json::json!({ "html": VISUAL_HTML }).to_string();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\ntool visual-1 %s\\nresult visual-1\\ndone\\n' {}",
                        quoted(&input)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if request.prompt.trim() == COMMANDS_PROMPT {
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!("printf 'session {SESSION}\\ncommands\\ndone\\n'").into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        if let Some(topic) = request.prompt.trim().strip_prefix(REPLY_PREFIX) {
            // Only the first line: the rest of a prompt may carry chips.
            let topic = topic.lines().next().unwrap_or_default();
            return Ok(CommandSpec {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    format!(
                        "printf 'session {SESSION}\\nreply %s\\ndone\\n' {}",
                        quoted(topic)
                    )
                    .into(),
                ],
                cwd: request.cwd.clone(),
                env: Vec::new(),
            });
        }
        let change = if matches!(request.session, Session::Resume(_)) {
            format!("echo '{FIX_LINE}' >> {SCRIPTED_FILE}")
        } else {
            format!("echo 'scripted work' > {SCRIPTED_FILE}")
        };
        Ok(CommandSpec {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                format!("{change}; printf 'session {SESSION}\\ndone\\n'").into(),
            ],
            cwd: request.cwd.clone(),
            env: Vec::new(),
        })
    }

    fn decoder(&self) -> Box<dyn Decoder> {
        Box::new(ScriptedDecoder::default())
    }
}

/// What the prompt for a suggested next message holds.
const SUGGEST_MARKER: &str = "The user's last message:";

/// What the instructions for a branch name start with.
const BRANCH_MARKER: &str = "You name git branches.";

/// The branch name the scripted driver writes.
const BRANCH_NAME: &str = "fix/flaky-login-test";

/// What the prompt for a pull request's review guide starts with.
const GUIDE_MARKER: &str = "Write the review guide for pull request";

/// The guide the scripted driver writes: for the fake forge's pull request, whose `src/main.rs` has
/// one hunk and `docs/guide.md` two. The answer is one line, as a decoded line must be.
const GUIDE: &str = r#"{"summary":"Stops the launch crash: the fix is in main, the docs follow it.","steps":[{"path":"src/main.rs","hunk":1,"why":"The launch path no longer panics: read this first, the rest follows from it.","lookClosely":"Only a comment is added here: check the panic is really gone and not just described."},{"path":"docs/guide.md","hunk":1,"why":"The install steps now name otd and ot-app.","lookClosely":null},{"path":"docs/guide.md","hunk":2,"why":"The closing lines of the notes.","lookClosely":"A new Thanks line is added to the notes: check it is meant."}]}"#;

/// The next message the scripted driver suggests.
const SUGGESTION: &str = "Add a test for the parser";

/// The prompt whose turn reports [`SCRIPTED_COMMANDS`], as a CLI reports its own.
const COMMANDS_PROMPT: &str = "scripted-commands";

const SCRIPTED_COMMANDS: &[(&str, &str)] = &[
    ("probe", "Say the probe word (project)"),
    (
        "release-notes",
        "Draft the notes for what changed since the last tag",
    ),
    ("compact", "The app's own wins over this one"),
];

#[derive(Default)]
struct ScriptedDecoder {
    /// A steering turn's shell is waiting for a message.
    ready: bool,
}

impl Decoder for ScriptedDecoder {
    fn steer(&mut self, steer: &Steer) -> Option<String> {
        std::mem::take(&mut self.ready).then(|| steer.id.clone())
    }

    fn decode(&mut self, line: &str) -> Vec<AgentEvent> {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("session") => vec![AgentEvent::SessionStarted {
                session_id: words.next().unwrap_or_default().to_owned(),
                model: None,
            }],
            Some("subagent") => decode_subagent(line),
            Some(verb @ ("think" | "say" | "run" | "ran" | "failed")) => decode_step(verb, line),
            Some("edit") => decode_edit(line),
            // `md <text>`: one reply of several lines, `\n` between them.
            Some("md") => vec![AgentEvent::Text(
                line.strip_prefix("md ")
                    .unwrap_or_default()
                    .replace("\\n", "\n"),
            )],
            // `output <id> <tail>`: a running call's output so far, `\n` between its lines.
            Some("output") => {
                let id = words.next().unwrap_or_default().to_owned();
                let text = line.splitn(3, ' ').nth(2).unwrap_or_default();
                vec![AgentEvent::ToolOutput {
                    id,
                    output: OutputTail::of(&text.replace("\\n", "\n")).text(),
                }]
            }
            Some("commands") => vec![AgentEvent::Commands(
                SCRIPTED_COMMANDS
                    .iter()
                    .filter_map(|(name, description)| AgentCommand::reported(name, description))
                    .collect(),
            )],
            Some("ready") => {
                self.ready = true;
                Vec::new()
            }
            Some("steered") => vec![AgentEvent::Steered {
                id: words.next().unwrap_or_default().to_owned(),
                taken: true,
            }],
            // The turn's result is the generated text, so it ends with `goal-done`, which has none.
            Some("suggestion") => vec![AgentEvent::Text(SUGGESTION.to_owned())],
            Some("branchname") => vec![AgentEvent::Text(BRANCH_NAME.to_owned())],
            Some("reviewguide") => vec![AgentEvent::Text(GUIDE.to_owned())],
            Some("steer-reply") => vec![AgentEvent::Text(
                "Noted: I will take that into account from here.".to_owned(),
            )],
            Some("goal") => {
                let mut number = || words.next().and_then(|w| w.parse::<u32>().ok());
                let (turn, takes) = (number().unwrap_or(1), number().unwrap_or(1));
                let text = if turn >= takes {
                    format!("Step {turn} is done, and every check passes.\n\nGOAL: MET")
                } else {
                    format!(
                        "Step {turn} is done.\n\nGOAL: NOT MET - {} of {takes} steps",
                        takes - turn
                    )
                };
                vec![AgentEvent::Text(text)]
            }
            Some("reply") => {
                let topic = line.trim_start().strip_prefix("reply ").unwrap_or_default();
                vec![AgentEvent::Text(format!(
                    "Here is how the {topic} works today. It reads the input one token at a time \
                     and builds the tree as it goes, so a mistake is reported where it happens.\n\n\
                     - The {topic} never looks more than one token ahead.\n\
                     - Errors carry the line and the column.\n\n\
                     Changing that would mean buffering the whole input first."
                ))]
            }
            Some("tool") => {
                let id = words.next().unwrap_or_default().to_owned();
                let rest = line.trim_start().splitn(3, char::is_whitespace).nth(2);
                vec![AgentEvent::ToolCall {
                    id,
                    name: "mcp__openthrottle-apex__show_visual".to_owned(),
                    input: rest
                        .and_then(|json| serde_json::from_str(json).ok())
                        .unwrap_or_default(),
                }]
            }
            Some("result") => vec![AgentEvent::ToolResult {
                id: words.next().unwrap_or_default().to_owned(),
                output: "Shown.".to_owned(),
                is_error: false,
            }],
            Some(verb @ ("ask" | "asktall")) => vec![AgentEvent::PermissionRequested {
                request_id: words.next().unwrap_or_default().to_owned(),
                tool: "Bash".to_owned(),
                input: serde_json::json!({
                    "command": if verb == "ask" { ASK_COMMAND.to_owned() } else { tall_command() }
                }),
                tool_use_id: None,
                description: Some("Run the tests".to_owned()),
                blocked_path: None,
            }],
            // A call of an MCP tool that stays in flight, and a request to use one.
            Some("using") => vec![AgentEvent::ToolCall {
                id: words.next().unwrap_or_default().to_owned(),
                name: "mcp__openthrottle__get_plan_context".to_owned(),
                input: serde_json::json!({ "planId": "01a2d481" }),
            }],
            Some("asktool") => vec![AgentEvent::PermissionRequested {
                request_id: words.next().unwrap_or_default().to_owned(),
                tool: "mcp__openthrottle__settle_plan_run".to_owned(),
                input: serde_json::json!({ "planId": "01a2d481", "status": "COMPLETED" }),
                tool_use_id: None,
                description: None,
                blocked_path: None,
            }],
            Some("push") => vec![AgentEvent::PermissionRequested {
                request_id: words.next().unwrap_or_default().to_owned(),
                tool: "Bash".to_owned(),
                input: serde_json::json!({ "command": PUSH_COMMAND }),
                tool_use_id: None,
                description: Some("Push the branch".to_owned()),
                blocked_path: None,
            }],
            Some("question") => {
                let questions = vec![Question {
                    question: "Which layout should the report use?".to_owned(),
                    header: Some("Layout".to_owned()),
                    options: ["Like the screenshot", "Like the notes"]
                        .map(|label| QuestionOption {
                            label: label.to_owned(),
                            description: None,
                        })
                        .to_vec(),
                    multi_select: false,
                }];
                vec![AgentEvent::QuestionAsked {
                    request_id: words.next().unwrap_or_default().to_owned(),
                    input: serde_json::json!({ "questions": questions }),
                    questions,
                    tool_use_id: None,
                }]
            }
            Some("questiontall") => {
                let questions = vec![Question {
                    question: "Which step should run first?".to_owned(),
                    header: Some("Order".to_owned()),
                    options: (1..=9)
                        .map(|n| QuestionOption {
                            label: format!("Step {n}"),
                            description: Some(format!(
                                "Runs step {n} before the others, then goes on in the usual order \
                                 and stops at the first one that fails, so the table is never half \
                                 migrated."
                            )),
                        })
                        .collect(),
                    multi_select: true,
                }];
                vec![AgentEvent::QuestionAsked {
                    request_id: words.next().unwrap_or_default().to_owned(),
                    input: serde_json::json!({ "questions": questions }),
                    questions,
                    tool_use_id: None,
                }]
            }
            // No result of its own: the goal reads the reply above, as for a CLI that sends none.
            Some("goal-done") => vec![AgentEvent::Finished {
                outcome: Outcome::Success,
                result: None,
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            }],
            // `limited <unix seconds|none>`: the turn stops on a five-hour usage limit.
            Some("limited") => vec![AgentEvent::Finished {
                outcome: Outcome::UsageLimited(ot_agents::UsageLimit {
                    window: Some("5h".to_owned()),
                    resets_at: words.next().and_then(|w| w.parse().ok()),
                }),
                result: None,
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            }],
            Some("done") => vec![AgentEvent::Finished {
                outcome: Outcome::Success,
                result: Some("scripted turn done".to_owned()),
                cost_usd: None,
                turns: None,
                usage: None,
                last_call_usage: None,
                context_window: None,
            }],
            _ => Vec::new(),
        }
    }
}

/// One line of an edits turn: a finished call of `tool` with `input`.
fn decode_edit(line: &str) -> Vec<AgentEvent> {
    let mut words = line.trim().splitn(4, ' ').skip(1);
    let (Some(id), Some(name), Some(input)) = (words.next(), words.next(), words.next()) else {
        return Vec::new();
    };
    vec![
        AgentEvent::ToolCall {
            id: id.to_owned(),
            name: name.to_owned(),
            input: serde_json::from_str(input).unwrap_or_default(),
        },
        AgentEvent::ToolResult {
            id: id.to_owned(),
            output: "Done.".to_owned(),
            is_error: false,
        },
    ]
}

/// One line of a steps turn: `think <text>`, `say <text>`, `run <id> <command>`, and its
/// result, `ran <id> <output>` or `failed <id> <output>`.
fn decode_step(verb: &str, line: &str) -> Vec<AgentEvent> {
    let rest = line.trim().strip_prefix(verb).unwrap_or_default().trim();
    let (id, tail) = rest.split_once(' ').unwrap_or((rest, ""));
    vec![match verb {
        "think" => AgentEvent::Thinking(rest.to_owned()),
        "say" => AgentEvent::Text(rest.to_owned()),
        "run" => AgentEvent::ToolCall {
            id: id.to_owned(),
            name: "Bash".to_owned(),
            input: serde_json::json!({ "command": tail }),
        },
        _ => AgentEvent::ToolResult {
            id: id.to_owned(),
            output: tail.to_owned(),
            is_error: verb == "failed",
        },
    }]
}

/// One `subagent <verb> <id> <rest>` line of a subagents turn.
fn decode_subagent(line: &str) -> Vec<AgentEvent> {
    let mut words = line.trim().splitn(4, ' ').skip(1);
    let (Some(verb), Some(id)) = (words.next(), words.next()) else {
        return Vec::new();
    };
    let id = id.to_owned();
    let rest = words.next().unwrap_or_default().to_owned();
    let step = |event: AgentEvent| {
        vec![AgentEvent::Subagent {
            id: id.clone(),
            event: Box::new(event),
        }]
    };
    match verb {
        "start" => vec![AgentEvent::SubagentStarted {
            id: id.clone(),
            parent: None,
            call_id: None,
            prompt: Some(rest.clone()),
            title: rest,
        }],
        "tool" => {
            let (call, command) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            step(AgentEvent::ToolCall {
                id: call.to_owned(),
                name: "Bash".to_owned(),
                input: serde_json::json!({ "command": command }),
            })
        }
        "result" => {
            let (call, output) = rest.split_once(' ').unwrap_or((rest.as_str(), ""));
            step(AgentEvent::ToolResult {
                id: call.to_owned(),
                output: output.to_owned(),
                is_error: false,
            })
        }
        "text" => step(AgentEvent::Text(rest)),
        "end" => vec![AgentEvent::SubagentEnded {
            id,
            outcome: ot_agents::SubagentOutcome::Completed,
        }],
        _ => Vec::new(),
    }
}
