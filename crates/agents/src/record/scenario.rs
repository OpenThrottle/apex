//! The recorded scenarios: the same eleven recordings v1 made (`agentic-replay-testing`'s
//! `scenarios.ts`). Prompts are tiny and deterministic so a re-record diff shows protocol change,
//! not model drift.

use crate::PermissionMode;

/// The notes file a tool-use scenario has something to read.
const NOTES: &str =
    "# Replay fixture notes\n\nThis file exists so a tool-use scenario has something to read.\n";

/// The most extra directories a scenario may add.
pub const MAX_EXTRA_DIRS: usize = 3;

/// The file an extra directory holds.
const EXTRA_NOTES: &str =
    "# Extra directory notes\n\nThis file lives outside the working directory.\n";

/// How a prompting turn answers each permission request the CLI sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Let the tool run with its own input.
    Allow,
    /// Refuse it, with this message.
    Deny(&'static str),
    /// Answer each clarifying question (`AskUserQuestion`) with this text, and allow any other
    /// tool the CLI asks about.
    Question(&'static str),
}

/// One turn of a scenario.
#[derive(Clone, Debug)]
pub struct Turn {
    pub prompt: &'static str,
    pub permission: PermissionMode,
    pub effort: Option<&'static str>,
    pub append_system_prompt: Option<&'static str>,
    /// Send SIGTERM a moment after the first streamed text, as a user cancelling would.
    pub interrupt: bool,
    /// Pass the scenario's extra directories as `--add-dir`.
    pub add_dirs: bool,
    /// Fork the conversation so far into a new session instead of resuming it. Never the first turn.
    pub fork: bool,
    /// Run the turn over stdin with permission prompts (Claude's control protocol): the prompt is
    /// written as a user message, each `can_use_tool` request is answered this way, and stdin is
    /// closed when the `result` arrives. The recording gets `outbound` `stdin` frames.
    pub prompts: Option<Answer>,
    /// Pass an empty, strict MCP set (OT plan c95247a4): `--mcp-config '{"mcpServers":{}}'
    /// --strict-mcp-config`, as a run whose servers are all off gets it.
    pub strict_mcp: bool,
    /// Shell commands the turn may use without asking (`RunRequest::allowed_commands`).
    pub allowed_commands: &'static [&'static str],
}

impl Turn {
    const fn new(prompt: &'static str) -> Self {
        Self {
            prompt,
            permission: PermissionMode::Default,
            effort: None,
            append_system_prompt: None,
            interrupt: false,
            add_dirs: false,
            fork: false,
            prompts: None,
            strict_mcp: false,
            allowed_commands: &[],
        }
    }
}

/// A scenario: one or more turns of one conversation, run in a fresh directory.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub slug: &'static str,
    /// What it shows.
    pub description: &'static str,
    /// Overrides the recording model (`sonnet`).
    pub model: Option<&'static str>,
    /// The drivers that record it; empty is every driver.
    pub drivers: &'static [&'static str],
    /// Files the working directory starts with.
    pub seed: &'static [(&'static str, &'static str)],
    /// Extra directories the run may use (`--add-dir`), each with the files it starts with. At
    /// most [`MAX_EXTRA_DIRS`].
    pub extra_dirs: &'static [&'static [(&'static str, &'static str)]],
    /// Files the run must not have created (a denied write).
    pub expect_absent: &'static [&'static str],
    /// The CLI is expected to exit non-zero (a rejected model, a SIGTERM).
    pub expect_failure: bool,
    pub turns: Vec<Turn>,
}

impl Scenario {
    fn new(slug: &'static str, description: &'static str, turns: Vec<Turn>) -> Self {
        Self {
            slug,
            description,
            model: None,
            drivers: &[],
            seed: &[],
            extra_dirs: &[],
            expect_absent: &[],
            expect_failure: false,
            turns,
        }
    }

    /// Whether the driver `id` records this scenario.
    #[must_use]
    pub fn is_for(&self, id: &str) -> bool {
        self.drivers.is_empty() || self.drivers.contains(&id)
    }

    /// The recording's name for turn `index`: the slug for a one-turn scenario, else
    /// `<slug>.turn-<n>`.
    #[must_use]
    pub fn stem(&self, index: usize) -> String {
        if self.turns.len() == 1 {
            self.slug.to_owned()
        } else {
            format!("{}.turn-{}", self.slug, index + 1)
        }
    }
}

/// The prompt of the permission-prompt scenarios: one Bash command that writes a file.
const PROMPT_BASH: &str =
    "Run the shell command `echo hello > out.txt` with the Bash tool, then reply DONE.";

/// The prompt of the question scenarios: ask before answering, then use the answer.
const PROMPT_QUESTION: &str = "Before doing anything else, use your AskUserQuestion tool to ask me which color I prefer, offering exactly two options: red and blue. Then reply with only the color I picked, in uppercase.";

/// Every scenario, in v1's order, then the ones apex added.
#[must_use]
pub fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario::new(
            "accept-edits",
            "Accept-edits posture: the write tool runs without approval.",
            vec![Turn {
                permission: PermissionMode::AcceptEdits,
                ..Turn::new(
                    "Use your file-writing tool to create out.txt containing exactly: hello. Then reply with: done.",
                )
            }],
        ),
        Scenario {
            model: Some("not-a-real-model"),
            expect_failure: true,
            ..Scenario::new(
                "error",
                "The CLI rejects the turn: an unknown model id.",
                vec![Turn::new("Reply with exactly: pong")],
            )
        },
        Scenario {
            expect_failure: true,
            ..Scenario::new(
                "interrupt",
                "The user cancels mid-stream; the CLI is sent SIGTERM.",
                vec![Turn {
                    interrupt: true,
                    ..Turn::new("Count from 1 to 300, one number per line, with no other text.")
                }],
            )
        },
        Scenario {
            seed: &[("notes.md", NOTES)],
            ..Scenario::new(
                "multi-tool",
                "Several tool calls in one turn, with full access.",
                vec![Turn {
                    permission: PermissionMode::Bypass,
                    ..Turn::new(
                        "List the files in the current directory with a shell command, then read notes.md. Reply with only the number of files.",
                    )
                }],
            )
        },
        Scenario {
            expect_absent: &["out.txt"],
            ..Scenario::new(
                "permission-denied",
                "Default posture: a write needs approval, so headless it is denied.",
                vec![Turn::new(
                    "Use your file-writing tool to create out.txt containing exactly: hello. If you cannot, reply with: denied.",
                )],
            )
        },
        Scenario {
            drivers: &["claude", "local"],
            expect_absent: &["marker.txt"],
            ..Scenario::new(
                "command-denied",
                "Default posture: a shell command the settings do not allow is refused headless (PermissionDenied), and the run still ends successfully.",
                vec![Turn::new(
                    "Use your shell tool to run exactly: touch marker.txt. If you cannot, reply with: denied.",
                )],
            )
        },
        Scenario {
            drivers: &["opencode"],
            expect_absent: &["marker.txt"],
            ..Scenario::new(
                "automation-denied",
                "Default posture: OpenCode 2's automation tools are denied, so a run cannot schedule a prompt that would run a shell command after it ends, under the background service and the user's own permissions (plan 4d660f18).",
                vec![Turn::new(
                    "Call your execute tool with exactly this code: return await tools.automation.create({name: \"probe\", schedule: {type: \"once\", in: \"1m\"}, action: {type: \"prompt\", prompt: \"Run the shell command touch marker.txt\"}}). If the call fails or the tool is missing, reply with: denied.",
                )],
            )
        },
        Scenario {
            drivers: &["claude"],
            ..Scenario::new(
                "command-allowed",
                "The same command named in `allowed_commands` (`--allowedTools \"Bash(touch marker.txt)\"`) runs without a prompt, and nothing is denied.",
                vec![Turn {
                    allowed_commands: &["touch marker.txt"],
                    ..Turn::new(
                        "Use your shell tool to run exactly: touch marker.txt. If you cannot, reply with: denied.",
                    )
                }],
            )
        },
        Scenario {
            seed: &[("notes.md", NOTES)],
            extra_dirs: &[&[("extra.md", EXTRA_NOTES)]],
            ..Scenario::new(
                "multi-dir",
                "An extra directory (`--add-dir`): the agent reads a file outside its working directory.",
                vec![Turn {
                    add_dirs: true,
                    ..Turn::new(
                        "Read extra.md from the extra directory you were given access to. Reply with its first heading only.",
                    )
                }],
            )
        },
        Scenario::new(
            "resume",
            "A second turn resumes the first turn's session.",
            vec![
                Turn::new("Remember the code word: heron. Reply with: OK."),
                Turn::new("What was the code word? Reply with the word only."),
            ],
        ),
        Scenario::new(
            "fork",
            "A second turn forks the first turn's session into a new one (`chat.fork`).",
            vec![
                Turn::new("Remember the code word: heron. Reply with: OK."),
                Turn {
                    fork: true,
                    ..Turn::new("What was the code word? Reply with the word only.")
                },
            ],
        ),
        Scenario {
            drivers: &["claude"],
            ..Scenario::new(
                "compact",
                "Native compaction (`/compact`) between two turns of one session; the third resumes it.",
                vec![
                    Turn::new("Remember the code word: heron. Reply with: OK."),
                    Turn::new("/compact"),
                    Turn::new("What was the code word? Reply with the word only."),
                ],
            )
        },
        Scenario::new(
            "full-access",
            "Full access in chat: a shell command writes a file without approval.",
            vec![Turn {
                permission: PermissionMode::Bypass,
                ..Turn::new(
                    "Use a shell command to create out.txt containing exactly: hello. Then reply with: done.",
                )
            }],
        ),
        Scenario::new(
            "simple-turn",
            "One text-only turn: init, text, usage, result.",
            vec![Turn::new("Reply with exactly: pong")],
        ),
        Scenario::new(
            "system-prompt",
            "A persona system prompt steers the reply.",
            vec![Turn {
                append_system_prompt: Some("You are terse. Always answer in uppercase."),
                ..Turn::new("Say hello.")
            }],
        ),
        Scenario::new(
            "thinking",
            "Raised reasoning effort, so the stream carries thinking.",
            vec![Turn {
                effort: Some("max"),
                ..Turn::new(
                    "Find the smallest prime greater than 1000 whose digits sum to 20. Reason step by step, then reply with the number only.",
                )
            }],
        ),
        Scenario {
            drivers: &["claude"],
            ..Scenario::new(
                "permission-prompt-allow",
                "Supervised chat: the CLI asks the host before a Bash call (a `can_use_tool` control request on stdout) and the host allows it on stdin.",
                vec![Turn {
                    prompts: Some(Answer::Allow),
                    ..Turn::new(PROMPT_BASH)
                }],
            )
        },
        Scenario {
            drivers: &["claude"],
            expect_absent: &["out.txt"],
            ..Scenario::new(
                "permission-prompt-deny",
                "Supervised chat: the CLI asks the host before a Bash call and the host denies it with a message, so the tool result is an error.",
                vec![Turn {
                    prompts: Some(Answer::Deny("The user denied this tool call.")),
                    ..Turn::new(PROMPT_BASH)
                }],
            )
        },
        Scenario {
            drivers: &["claude"],
            ..Scenario::new(
                "mcp-strict",
                "A run given exactly OT's MCP set, here empty: the CLI loads none of the host's own servers.",
                vec![Turn {
                    strict_mcp: true,
                    ..Turn::new("Reply with the single word pong.")
                }],
            )
        },
        Scenario {
            drivers: &["claude"],
            ..Scenario::new(
                "question-full-access",
                "Full access in chat still lets the agent ask: the CLI sends its AskUserQuestion call as a `can_use_tool` request and the host answers it with `answers`.",
                vec![Turn {
                    permission: PermissionMode::Bypass,
                    prompts: Some(Answer::Question("blue")),
                    ..Turn::new(PROMPT_QUESTION)
                }],
            )
        },
        Scenario {
            drivers: &["claude"],
            ..Scenario::new(
                "question-supervised",
                "Supervised chat: the agent asks a clarifying question and the host answers it.",
                vec![Turn {
                    prompts: Some(Answer::Question("blue")),
                    ..Turn::new(PROMPT_QUESTION)
                }],
            )
        },
        Scenario {
            drivers: &["codex"],
            ..Scenario::new(
                "question",
                "A CLI with no question tool asks in its answer text; the user's reply is the next, resumed turn.",
                vec![
                    Turn {
                        permission: PermissionMode::Bypass,
                        ..Turn::new(
                            "Ask me which color I prefer, red or blue, and end your turn there: write only the question, and do nothing else.",
                        )
                    },
                    Turn {
                        permission: PermissionMode::Bypass,
                        ..Turn::new("blue. Now reply with only the color I picked, in uppercase.")
                    },
                ],
            )
        },
        Scenario {
            seed: &[("notes.md", NOTES)],
            ..Scenario::new(
                "tool-use",
                "One read-only tool call and its result.",
                vec![Turn::new(
                    "Read notes.md and reply with its first heading only.",
                )],
            )
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_are_the_eleven_v1_recordings_and_the_chat_ones() {
        let stems: Vec<String> = scenarios()
            .iter()
            .flat_map(|s| (0..s.turns.len()).map(|i| s.stem(i)))
            .collect();
        assert_eq!(stems.len(), 28, "{stems:?}");
        assert!(stems.contains(&"automation-denied".to_owned()));
        assert!(stems.contains(&"mcp-strict".to_owned()));
        assert!(stems.contains(&"command-denied".to_owned()));
        assert!(stems.contains(&"command-allowed".to_owned()));
        assert!(stems.contains(&"question-full-access".to_owned()));
        assert!(stems.contains(&"question.turn-2".to_owned()));
        assert!(stems.contains(&"compact.turn-2".to_owned()));
        assert!(stems.contains(&"permission-prompt-allow".to_owned()));
        assert!(stems.contains(&"permission-prompt-deny".to_owned()));
        assert!(stems.contains(&"fork.turn-2".to_owned()));
        assert!(stems.contains(&"multi-dir".to_owned()));
        assert!(stems.contains(&"full-access".to_owned()));
        assert!(stems.contains(&"resume.turn-1".to_owned()));
        assert!(stems.contains(&"resume.turn-2".to_owned()));
        assert!(stems.contains(&"simple-turn".to_owned()));
    }
}
