//! Each driver's form of the unattended-run guard's rules (plan 01a28f12, D3), as
//! [`crate::allowed_command`] gives each driver a form of an automation's allowed commands.
//!
//! The rules and the matcher are `ot-guard`'s and know no driver. What lives here is how each
//! driver puts them in front of its CLI's tool calls ([`GuardMechanism`]: a pre-tool hook that
//! runs [`ot_guard::HOOK_COMMAND`], otd answering the CLI's permission requests, Pi's run
//! extension, Hermes' sandbox) and how faithfully that enforces each [`Rule`] ([`GuardForm`]). A
//! hook is only ever one driver's front for the shared matcher (ADR-05: hooks are `ot`
//! subcommands), never the feature itself.
//!
//! A form is the one designed for the driver. Until a live run of its CLI has shown the mechanism
//! refusing a call ([`DriverGuard::verified_live`]), [`DriverGuard::form`] reports every rule as
//! [`GuardForm::Unsupported`], so a run's start notice never implies coverage it has not seen.

use ot_guard::{GuardForm, Rule, SECRET_PATHS, SecretPath};

/// How a driver puts the guard in front of its CLI's tool calls, and what it needs to do so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GuardMechanism {
    /// A pre-tool hook that runs [`ot_guard::HOOK_COMMAND`], written into the run's worktree as `file` (an
    /// untracked file kept out of commits, as `ot-loop`'s Claude settings are), on `events`, with
    /// `args` added to the CLI's command line.
    Hook {
        file: &'static str,
        events: &'static [&'static str],
        args: &'static [&'static str],
    },
    /// The run is supervised and the CLI asks the app before the `ask` tools; otd answers every
    /// request with the matcher's verdict, and no person is ever asked.
    AskApp { ask: &'static [&'static str] },
    /// The run's extension (`file`) asks [`ot_guard::HOOK_COMMAND`] before each of `tools`.
    Extension {
        file: &'static str,
        tools: &'static [&'static str],
    },
    /// The CLI's own rules: `read_denies` and `.env` files matching `env_file_regex` made
    /// unreadable for every process of the run by its sandbox profile, and `deny_commands`
    /// globs its CLI refuses even in its full-auto mode.
    Native {
        read_denies: &'static [SecretPath],
        env_file_regex: &'static str,
        deny_commands: &'static [&'static str],
    },
    /// Nothing can refuse a tool call on this driver.
    None,
}

impl GuardMechanism {
    /// What a [`Self::Hook`] form writes into the run's worktree for `command` (the hook
    /// command line, `'<ot>' hook pre-tool-use`): the worktree-relative file and its JSON. Cursor
    /// takes `{"version": 1, "hooks": {<event>: [{"command"}]}}`; every other hook form takes
    /// Claude Code's shape, `{"hooks": {<event>: [{"matcher": "*", "hooks": [{"type": "command",
    /// "command"}]}]}}`. `None` for a form with no hook file.
    #[must_use]
    pub fn hook_file(&self, command: &str) -> Option<(&'static str, serde_json::Value)> {
        let Self::Hook { file, events, .. } = self else {
            return None;
        };
        let mut hooks = serde_json::Map::new();
        for event in *events {
            let entry = if file.starts_with(".cursor/") {
                serde_json::json!([{ "command": command }])
            } else {
                serde_json::json!([{
                    "matcher": "*",
                    "hooks": [{ "type": "command", "command": command }],
                }])
            };
            hooks.insert((*event).to_owned(), entry);
        }
        let body = if file.starts_with(".cursor/") {
            serde_json::json!({ "version": 1, "hooks": hooks })
        } else {
            serde_json::json!({ "hooks": hooks })
        };
        Some((file, body))
    }
}

/// One driver's form of the guard.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriverGuard {
    pub mechanism: GuardMechanism,
    /// The designed form of each rule, in [`Rule::ALL`] order.
    designed: [GuardForm; Rule::ALL.len()],
    /// A live run of the CLI has shown the mechanism refusing a call.
    pub verified_live: bool,
}

/// Where a rule sits in [`Rule::ALL`].
fn index(rule: Rule) -> usize {
    Rule::ALL
        .iter()
        .position(|candidate| *candidate == rule)
        .unwrap_or_default()
}

impl DriverGuard {
    /// The form designed for `rule`, whether or not it has been seen working.
    #[must_use]
    pub fn designed(&self, rule: Rule) -> &GuardForm {
        &self.designed[index(rule)]
    }

    /// The form a run reports for `rule`: the designed one once [`Self::verified_live`], and
    /// [`GuardForm::Unsupported`] before.
    #[must_use]
    pub fn form(&self, rule: Rule) -> GuardForm {
        if self.verified_live {
            self.designed(rule).clone()
        } else {
            GuardForm::Unsupported
        }
    }

    /// The first plan-output line of a run on `driver`: each rule as enforced, widened (and how)
    /// or not enforced, and what the guard never sees.
    #[must_use]
    pub fn notice(&self, driver: &str) -> String {
        let mut enforced = Vec::new();
        let mut widened = Vec::new();
        let mut not_enforced = Vec::new();
        for rule in Rule::ALL {
            match self.form(rule) {
                GuardForm::Exact => enforced.push(rule.id().to_owned()),
                GuardForm::Widened { effective } => {
                    widened.push(format!("{} ({effective})", rule.id()));
                }
                GuardForm::Unsupported => not_enforced.push(rule.id().to_owned()),
            }
        }
        let list = |items: &[String]| {
            if items.is_empty() {
                "none".to_owned()
            } else {
                items.join(", ")
            }
        };
        format!(
            "[guard] {driver}: enforced {}; widened {}; not enforced {}. A guardrail, not a \
             boundary: words only known at run time, shell redirections and programs that open \
             files themselves are not judged.",
            list(&enforced),
            list(&widened),
            list(&not_enforced)
        )
    }
}

const E: GuardForm = GuardForm::Exact;
const U: GuardForm = GuardForm::Unsupported;

fn widened(effective: &str) -> GuardForm {
    GuardForm::Widened {
        effective: effective.to_owned(),
    }
}

/// An asking driver's file-read tool does not ask the app inside the worktree.
const ACP_ENV: &str = "a `.env` inside the worktree is refused only through the shell: the \
                       file-read tool reads it without asking";

/// The `approvals.deny` globs Hermes checks before `--yolo`: literal spellings of the command
/// rules (plan 01a28f12, D3).
pub const HERMES_DENY_COMMANDS: &[&str] = &[
    "sudo *",
    "doas *",
    "rm -rf /",
    "rm -rf /*",
    "rm -rf ~",
    "rm -rf ~/*",
    "git push --force*",
    "git push -f*",
    "git push --mirror*",
    "git push --delete*",
    "security find-generic-password*-w*",
    "security find-internet-password*-w*",
    "security dump-keychain*",
];

/// The `.env` files Hermes' sandbox profile makes unreadable. Its regex has no look-ahead, so
/// this also covers `.env.example` and the like: broader than the matcher.
pub const HERMES_ENV_FILE_REGEX: &str = r"/\.env(\.[^/]+)?$";

/// The guard of the driver named `id` (an id of [`crate::Drivers::standard`]); `None` for a
/// driver with no declared form, which a test forbids for every registered one.
#[must_use]
pub fn driver_guard(id: &str) -> Option<DriverGuard> {
    driver_guard_on(id, cfg!(target_os = "macos"))
}

/// [`driver_guard`] as it is on macOS (`macos`) or elsewhere, for [`coverage_table`].
fn driver_guard_on(id: &str, macos: bool) -> Option<DriverGuard> {
    let all = |form: GuardForm| std::array::from_fn(|_| form.clone());
    let guard = match id {
        "claude" => DriverGuard {
            mechanism: GuardMechanism::Hook {
                file: ".claude/settings.local.json",
                events: &["PreToolUse"],
                args: &[],
            },
            designed: all(E),
            verified_live: false,
        },
        "opencode" => {
            // Its supervised inline config asks for `edit` and `bash` only: `read` inside the
            // worktree runs unasked, and one outside is refused by `external_directory`.
            let mut designed = all(E);
            designed[index(Rule::EnvFile)] = widened(ACP_ENV);
            DriverGuard {
                mechanism: GuardMechanism::AskApp {
                    ask: &["edit", "bash"],
                },
                designed,
                verified_live: false,
            }
        }
        "antigravity" | "copilot" => {
            let mut designed = all(E);
            designed[index(Rule::EnvFile)] = widened(ACP_ENV);
            DriverGuard {
                mechanism: GuardMechanism::AskApp { ask: &[] },
                designed,
                verified_live: false,
            }
        }
        "pi" => DriverGuard {
            mechanism: GuardMechanism::Extension {
                file: "pi/extension.mjs",
                tools: &["bash", "read", "grep", "find", "edit", "write"],
            },
            designed: all(E),
            // Its extension already refuses calls this way for `roots` and `allowedCommands`.
            verified_live: true,
        },
        "hermes" => {
            let reads = widened(
                "its sandbox makes the file unreadable for every process of the run, so git \
                 over ssh with a key on disk fails too",
            );
            let commands = widened(
                "`approvals.deny` globs refuse literal spellings only (`rm -rf /`, `sudo *`)",
            );
            let mut designed = all(commands);
            for rule in [
                Rule::EnvFile,
                Rule::Ssh,
                Rule::Credentials,
                Rule::OpenThrottle,
            ] {
                designed[index(rule)] = reads.clone();
            }
            designed[index(Rule::Keychain)] = widened(
                "keychain files are unreadable in its sandbox and `security … -w` is refused \
                 by literal spelling",
            );
            designed[index(Rule::WriteOutside)] = U;
            DriverGuard {
                mechanism: GuardMechanism::Native {
                    read_denies: SECRET_PATHS,
                    env_file_regex: HERMES_ENV_FILE_REGEX,
                    deny_commands: HERMES_DENY_COMMANDS,
                },
                designed,
                verified_live: false,
            }
        }
        "codex" => DriverGuard {
            mechanism: GuardMechanism::Hook {
                file: ".codex/hooks.json",
                events: &["PreToolUse"],
                args: &["--dangerously-bypass-hook-trust"],
            },
            designed: all(E),
            verified_live: false,
        },
        "cursor" => {
            // Its CLI fires no hooks on Linux (forum reports), and it has no before-write hook.
            let mut designed = all(if macos { E } else { U });
            designed[index(Rule::WriteOutside)] = U;
            DriverGuard {
                mechanism: GuardMechanism::Hook {
                    file: ".cursor/hooks.json",
                    events: &["beforeShellExecution", "beforeReadFile"],
                    args: &[],
                },
                designed,
                verified_live: false,
            }
        }
        "grok" => DriverGuard {
            mechanism: GuardMechanism::Hook {
                file: ".grok/hooks/ot-guard.json",
                events: &["preToolUse"],
                args: &[],
            },
            designed: all(E),
            verified_live: false,
        },
        // No pre-tool hook and full access only (Goose), `--yolo` only (Cline), and OpenCode's
        // CLI untested live (`local`, which takes OpenCode's form once a live test covers it).
        "goose" | "cline" | crate::local::ID => DriverGuard {
            mechanism: GuardMechanism::None,
            designed: all(U),
            verified_live: false,
        },
        _ => return None,
    };
    Some(guard)
}

/// The order [`coverage_table`] lists drivers in: by how much of the guard they can enforce.
const TABLE_ORDER: &[&str] = &[
    "claude",
    "opencode",
    "antigravity",
    "copilot",
    "pi",
    "hermes",
    "codex",
    "cursor",
    "grok",
    "goose",
    "cline",
    crate::local::ID,
];

/// One cell of [`coverage_table`]: `E`, `W` or `U`.
fn letter(form: &GuardForm) -> &'static str {
    match form {
        GuardForm::Exact => "E",
        GuardForm::Widened { .. } => "W",
        GuardForm::Unsupported => "U",
    }
}

/// The *Guard by agent* coverage table in `crates/AGENTS.md`, as Markdown: one row per driver of
/// `drivers`, one column per [`Rule`], each cell the designed form (`E`, `W` or `U`; a form that
/// differs off macOS says so, as Cursor's does), and whether the form has been seen working live, which is what
/// decides if a run reports the designed form or `U`. A test checks the docs carry exactly this.
#[must_use]
pub fn coverage_table(drivers: &crate::Drivers) -> String {
    let mut rows: Vec<(String, String)> = drivers
        .capabilities()
        .into_iter()
        .map(|caps| (caps.id, caps.name))
        .collect();
    rows.sort_by_key(|(id, _)| {
        TABLE_ORDER
            .iter()
            .position(|known| known == id)
            .unwrap_or(TABLE_ORDER.len())
    });
    let mut table = String::from("| Agent |");
    for rule in Rule::ALL {
        table.push_str(&format!(" `{}` |", rule.id()));
    }
    table.push_str(" Live-verified |\n|---|");
    table.push_str(&"---|".repeat(Rule::ALL.len()));
    table.push_str("---|\n");
    for (id, name) in rows {
        let (Some(mac), Some(other)) = (driver_guard_on(&id, true), driver_guard_on(&id, false))
        else {
            table.push_str(&format!("| {name} (`{id}`) | no form declared |\n"));
            continue;
        };
        table.push_str(&format!("| {name} (`{id}`) |"));
        for rule in Rule::ALL {
            let (mac, other) = (letter(mac.designed(rule)), letter(other.designed(rule)));
            if mac == other {
                table.push_str(&format!(" {mac} |"));
            } else {
                table.push_str(&format!(" {mac}, {other} off macOS |"));
            }
        }
        let live = if mac.verified_live { "yes" } else { "no" };
        table.push_str(&format!(" {live} |\n"));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_registered_driver_declares_a_form_of_every_rule() {
        let drivers = crate::Drivers::standard();
        let ids: Vec<String> = drivers.capabilities().into_iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), 12, "{ids:?}");
        for id in &ids {
            let guard = driver_guard(id).unwrap_or_else(|| {
                panic!("driver `{id}` has no guard form: add it to driver_guard in guard.rs")
            });
            if guard.mechanism == GuardMechanism::None {
                assert!(
                    Rule::ALL.iter().all(|rule| *guard.designed(*rule) == U),
                    "{id}: nothing can enforce a rule without a mechanism"
                );
            }
        }
        assert_eq!(driver_guard("nope"), None);
    }

    /// The *Guard by agent* table in `crates/AGENTS.md`, between its markers.
    fn documented_table() -> String {
        let docs = include_str!("../../AGENTS.md");
        let start = "<!-- guard-coverage:start (generated: guard::coverage_table) -->\n";
        let end = "<!-- guard-coverage:end -->";
        let from = docs
            .find(start)
            .expect("crates/AGENTS.md has no guard coverage start marker");
        let rest = &docs[from + start.len()..];
        let to = rest
            .find(end)
            .expect("crates/AGENTS.md has no guard coverage end marker");
        rest[..to].to_owned()
    }

    #[test]
    fn the_documented_coverage_table_is_the_code_s() {
        let drivers = crate::Drivers::standard();
        let table = coverage_table(&drivers);
        assert!(!table.contains("no form declared"), "{table}");
        assert_eq!(table.lines().count(), 2 + 12, "{table}");
        assert_eq!(
            documented_table(),
            table,
            "crates/AGENTS.md's *Guard by agent* table is out of date; replace the lines between \
             its markers with:\n{table}"
        );
    }

    #[test]
    fn a_form_not_seen_live_is_reported_unsupported() {
        let claude = driver_guard("claude").expect("claude");
        assert_eq!(claude.designed(Rule::Sudo), &E);
        assert_eq!(claude.form(Rule::Sudo), U);
        let pi = driver_guard("pi").expect("pi");
        assert!(Rule::ALL.iter().all(|rule| pi.form(*rule) == E));
    }

    #[test]
    fn the_designed_table_matches_the_plan() {
        let exact_everywhere = ["claude", "pi", "codex", "grok"];
        for id in exact_everywhere {
            let guard = driver_guard(id).expect(id);
            assert!(
                Rule::ALL.iter().all(|rule| *guard.designed(*rule) == E),
                "{id}"
            );
        }
        for id in ["opencode", "antigravity", "copilot"] {
            let guard = driver_guard(id).expect(id);
            assert!(matches!(
                guard.designed(Rule::EnvFile),
                GuardForm::Widened { .. }
            ));
            assert!(
                Rule::ALL[1..]
                    .iter()
                    .all(|rule| *guard.designed(*rule) == E),
                "{id}"
            );
        }
        let hermes = driver_guard("hermes").expect("hermes");
        assert_eq!(hermes.designed(Rule::WriteOutside), &U);
        assert!(
            Rule::ALL[..8]
                .iter()
                .all(|rule| matches!(hermes.designed(*rule), GuardForm::Widened { .. }))
        );
        let cursor = driver_guard("cursor").expect("cursor");
        assert_eq!(cursor.designed(Rule::WriteOutside), &U);
    }

    #[test]
    fn each_hook_form_names_the_command_on_its_events() {
        let command = "'/opt/ot' hook pre-tool-use";
        for id in ["claude", "codex", "cursor", "grok"] {
            let guard = driver_guard(id).expect(id);
            let (file, body) = guard.mechanism.hook_file(command).expect(id);
            let GuardMechanism::Hook { events, .. } = guard.mechanism else {
                panic!("{id} is no hook form");
            };
            for event in events {
                let entry = &body["hooks"][*event][0];
                let named = entry["command"]
                    .as_str()
                    .or_else(|| entry["hooks"][0]["command"].as_str());
                assert_eq!(named, Some(command), "{id} {file} {event}: {body}");
            }
        }
        assert_eq!(
            driver_guard("cursor")
                .and_then(|guard| guard.mechanism.hook_file("x"))
                .map(|(_, body)| body["version"].clone()),
            Some(serde_json::json!(1))
        );
        assert_eq!(
            driver_guard("opencode").and_then(|g| g.mechanism.hook_file("x")),
            None
        );
    }

    #[test]
    fn the_notice_lists_every_rule_once() {
        let notice = driver_guard("pi").expect("pi").notice("pi");
        assert!(
            notice.starts_with("[guard] pi: enforced secret.env-file,"),
            "{notice}"
        );
        assert!(notice.contains("not enforced none"), "{notice}");
        let goose = driver_guard("goose").expect("goose").notice("goose");
        assert!(goose.contains("enforced none; widened none; not enforced secret.env-file"));
        for rule in Rule::ALL {
            assert_eq!(goose.matches(rule.id()).count(), 1, "{goose}");
        }
    }
}
