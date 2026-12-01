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
            seed: &[],
            extra_dirs: &[],
            expect_absent: &[],
            expect_failure: false,
            turns,
        }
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

/// Every scenario, in v1's order.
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
        assert_eq!(stems.len(), 15, "{stems:?}");
        assert!(stems.contains(&"fork.turn-2".to_owned()));
        assert!(stems.contains(&"multi-dir".to_owned()));
        assert!(stems.contains(&"full-access".to_owned()));
        assert!(stems.contains(&"resume.turn-1".to_owned()));
        assert!(stems.contains(&"resume.turn-2".to_owned()));
        assert!(stems.contains(&"simple-turn".to_owned()));
    }
}
