//! What an agent needs to triage a problem with OpenThrottle (plan 01a2c5bb): a masked report, a
//! playbook and the source code of the installed version, in a folder of their own.
//!
//! ```text
//! <data folder>/triage/
//!   source.git/        the one clone every triage's source is checked out from
//!   <seconds>/         one triage
//!     report.md        ot doctor and the end of otd's log, masked
//!     playbook.md      how to go about it, for any agent
//!     source/          the code at the installed version, when it could be fetched
//! ```
//!
//! `otd` (`triage.prepare`) and `ot triage` both call it, and nothing here needs a running daemon:
//! without one `ot doctor` says so, and the log is read from its file.

mod folder;
mod report;
mod source;

pub use folder::{SOURCE_CLONE, TRIAGE_FOLDER, expired, new_folder, root};
pub use report::{Build, Log, Report, doctor, head_chars, log_tail, os_description, tail_chars};
pub use source::{Source, SourceRequest, forget_removed};

/// Where the source comes from unless told otherwise.
pub const SOURCE_URL: &str = "https://github.com/OpenThrottle/apex.git";
/// How an agent goes about a triage. It names no agent's own tools.
pub const PLAYBOOK: &str = include_str!("playbook.md");
pub const PLAYBOOK_FILE: &str = "playbook.md";
pub const REPORT_FILE: &str = "report.md";
/// The folder inside a triage folder that holds the source.
pub const SOURCE_FOLDER: &str = "source";

#[cfg(test)]
mod tests {
    use super::PLAYBOOK;

    #[test]
    fn the_playbook_is_for_any_agent_and_asks_first() {
        for needed in [
            "Ask before you change anything",
            "Ask before you post anything",
            "Do not open OpenThrottle's database",
            "I did not find the cause",
            "--state all",
            "report.md",
            "source/",
        ] {
            assert!(PLAYBOOK.contains(needed), "{needed}");
        }
        for tool in ["WebFetch", "TodoWrite", "AskUserQuestion", "Claude Code"] {
            assert!(!PLAYBOOK.contains(tool), "{tool}");
        }
    }
}
