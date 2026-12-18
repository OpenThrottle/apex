//! How each agent takes one of a schedule's allowed commands (plan 01a2804e, decisions Q3, Q9,
//! Q10 and Q16).
//!
//! An entry is in OT's own format (`ot_schedule::check_allowed_commands`): literal words,
//! optionally followed by ` *`. A driver that can ask the app
//! ([`DriverCapabilities::permission_prompts`](ot_api::domain::DriverCapabilities::permission_prompts))
//! has every entry enforced by the app's own matcher, so the entry means exactly what it says. A
//! driver that cannot ask hands the entry to its CLI's native allow-list instead
//! ([`AgentDriver::native_allowed_command`]), which may only be able to express a wider grant.

use crate::AgentDriver;

/// What one allowed-command entry grants on a driver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AllowedCommandForm {
    /// Exactly the entry, as OT's matcher reads it.
    Exact,
    /// More than the entry: the CLI can only express `effective`, also in OT's format, which the
    /// card and the schedule editor show ("On Copilot this allows every `npm run` command").
    Widened { effective: String },
    /// The driver cannot grant the entry, so it is refused for this agent.
    Unsupported,
}

/// What `entry` grants on `driver`: [`AllowedCommandForm::Exact`] when the driver can ask the app,
/// which enforces the entry itself; otherwise its CLI's native form
/// ([`AgentDriver::native_allowed_command`]), where a widened form that is no longer a safe
/// allowed command (`ot_schedule::check_allowed_commands`), or no wider than the entry, becomes
/// [`AllowedCommandForm::Unsupported`] or [`AllowedCommandForm::Exact`] respectively.
///
/// The caller has checked `entry` itself; the store refuses a bad one before it gets here.
pub fn express_allowed_command(driver: &dyn AgentDriver, entry: &str) -> AllowedCommandForm {
    if driver.capabilities().permission_prompts {
        return AllowedCommandForm::Exact;
    }
    match driver.native_allowed_command(entry) {
        AllowedCommandForm::Widened { effective } if effective == entry => {
            AllowedCommandForm::Exact
        }
        AllowedCommandForm::Widened { effective } => {
            if ot_schedule::check_allowed_commands(std::slice::from_ref(&effective)).is_ok() {
                AllowedCommandForm::Widened { effective }
            } else {
                AllowedCommandForm::Unsupported
            }
        }
        form => form,
    }
}

#[cfg(test)]
mod tests {
    use ot_api::domain::DriverCapabilities;

    use super::*;
    use crate::{CommandSpec, Decoder, RunRequest};

    #[derive(Debug)]
    /// A driver that cannot ask the app and whose CLI widens every entry to `widened`.
    struct Widening {
        widened: &'static str,
    }

    impl AgentDriver for Widening {
        fn id(&self) -> &'static str {
            "widening"
        }

        fn capabilities(&self) -> DriverCapabilities {
            DriverCapabilities {
                id: self.id().to_owned(),
                permission_prompts: false,
                ..crate::claude::ClaudeDriver::default().capabilities()
            }
        }

        fn native_allowed_command(&self, _entry: &str) -> AllowedCommandForm {
            AllowedCommandForm::Widened {
                effective: self.widened.to_owned(),
            }
        }

        fn command(&self, _request: &RunRequest) -> Result<CommandSpec, String> {
            Err("not run".to_owned())
        }

        fn decoder(&self) -> Box<dyn Decoder> {
            crate::claude::ClaudeDriver::default().decoder()
        }
    }

    #[test]
    fn claude_expresses_every_entry_exactly() {
        let claude = crate::claude::ClaudeDriver::default();
        for entry in ["git status", "pnpm run social:x-post *", "ls *"] {
            assert_eq!(
                express_allowed_command(&claude, entry),
                AllowedCommandForm::Exact
            );
        }
    }

    #[test]
    fn a_widened_form_that_is_still_safe_is_shown_as_widened() {
        let copilot_like = Widening {
            widened: "npm run *",
        };
        assert_eq!(
            express_allowed_command(&copilot_like, "npm run build"),
            AllowedCommandForm::Widened {
                effective: "npm run *".to_owned()
            }
        );
    }

    #[test]
    fn a_widened_form_that_fails_the_check_is_unsupported() {
        // Widening `bash deploy.sh` to its first word would allow any script.
        let first_word = Widening { widened: "bash *" };
        assert_eq!(
            express_allowed_command(&first_word, "bash deploy.sh"),
            AllowedCommandForm::Unsupported
        );
        let anything = Widening { widened: "*" };
        assert_eq!(
            express_allowed_command(&anything, "git status"),
            AllowedCommandForm::Unsupported
        );
    }

    #[test]
    fn a_widened_form_equal_to_the_entry_is_exact() {
        let same = Widening {
            widened: "git status",
        };
        assert_eq!(
            express_allowed_command(&same, "git status"),
            AllowedCommandForm::Exact
        );
    }

    #[test]
    fn every_driver_but_claude_is_unsupported_for_now() {
        let drivers = crate::Drivers::standard();
        for caps in drivers.capabilities() {
            let form = drivers
                .express_allowed_command(&caps.id, "git status")
                .expect("a registered driver");
            if caps.id == "claude" || caps.id == "opencode" {
                assert_eq!(form, AllowedCommandForm::Exact, "{}", caps.id);
            } else if caps.id == "antigravity" {
                assert_eq!(
                    form,
                    AllowedCommandForm::Widened {
                        effective: "git status *".to_owned()
                    }
                );
            } else {
                assert_eq!(form, AllowedCommandForm::Unsupported, "{}", caps.id);
            }
        }
        assert_eq!(drivers.express_allowed_command("nope", "git status"), None);
    }
}
