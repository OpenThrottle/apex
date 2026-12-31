//! The built-in `ot-mcp`'s optional toolsets (plan 01a28f12): named groups of its tools that a
//! launcher turns on or off with `--toolsets`. The core tools (plans, tasks, plan output,
//! messages and runs, the work ledger, context, search, health and visuals) are always on. Every
//! optional set is on by default, so a client that starts `ot-mcp` with no `--toolsets` sees every
//! tool. Both `ot-mcp` (which serves the sets) and otd (which picks them for the runs it starts:
//! [`McpToolsets::none`] for loop runs and delegated chats) read this one grammar, so a list otd
//! passes is one `ot-mcp` accepts.

use std::fmt;
use std::str::FromStr;

/// One optional group of tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum McpToolset {
    /// The issue trackers: create, read, label, assign, transition and comment on issues.
    Issues,
    /// Projects, their folders, and repositories (list, add, clone, create).
    Projects,
    /// The app's chats: list, read, their changes, rewind, send and wait.
    Chats,
    /// Starting other agents: `delegate_chat`, `delegate_task`, `delegate_plan`, `delegate_chain`.
    Delegation,
    /// Automations: `create_automation` and its siblings. What an agent creates stays
    /// disabled until the user approves it in an app.
    Automations,
    /// Notes.
    Notes,
    /// The project terminals: list and read.
    Terminals,
    /// What happened: activity by date, the event log, task outcomes, skill usage.
    Activity,
    /// Pull requests on the user's forge: list, read, comment, review, open and merge.
    PullRequests,
    /// The app's themes: list, read, publish and set the machine's default.
    Themes,
}

impl McpToolset {
    /// Every optional set, in the order the instructions name them.
    pub const ALL: [Self; 10] = [
        Self::Issues,
        Self::Projects,
        Self::Chats,
        Self::Delegation,
        Self::Automations,
        Self::Notes,
        Self::Terminals,
        Self::Activity,
        Self::PullRequests,
        Self::Themes,
    ];

    /// The name `--toolsets` takes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Issues => "issues",
            Self::Projects => "projects",
            Self::Chats => "chats",
            Self::Delegation => "delegation",
            Self::Automations => "automations",
            Self::Notes => "notes",
            Self::Terminals => "terminals",
            Self::Activity => "activity",
            Self::PullRequests => "pullrequests",
            Self::Themes => "themes",
        }
    }

    /// What the set is for, as `ot-mcp`'s instructions say it when it is not loaded.
    #[must_use]
    pub const fn about(self) -> &'static str {
        match self {
            Self::Issues => {
                "issue trackers: create, read, update, label, assign, transition, comment"
            }
            Self::Projects => "projects, project folders and repositories",
            Self::Chats => "the app's chats: list, read, changes, rewind, send, wait",
            Self::Delegation => {
                "start another agent: delegate_chat, delegate_task, delegate_plan, delegate_chain"
            }
            Self::Automations => "automations: create, list, update, delete, run now",
            Self::Notes => "notes",
            Self::Terminals => "project terminals: list, read",
            Self::Activity => "activity by date, events, task outcomes, skill usage",
            Self::PullRequests => {
                "pull requests: list, read, diffs, threads, comment, review, open, merge"
            }
            Self::Themes => "the app's colour themes: list, read, publish, set",
        }
    }

    /// The set a name picks. `scheduling` is what `automations` was called before plan 73054dd5: a
    /// saved agent configuration, chat or plan may still say it.
    fn named(name: &str) -> Option<Self> {
        let name = if name == "scheduling" {
            "automations"
        } else {
            name
        };
        Self::ALL.into_iter().find(|set| set.name() == name)
    }

    const fn bit(self) -> u16 {
        1 << self as u8
    }
}

/// Which optional toolsets are on. The core tools are always on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct McpToolsets(u16);

impl McpToolsets {
    /// Every optional set on: `ot-mcp`'s default.
    #[must_use]
    pub const fn all() -> Self {
        Self(u16::MAX >> (16 - McpToolset::ALL.len()))
    }

    /// Core only.
    #[must_use]
    pub const fn none() -> Self {
        Self(0)
    }

    #[must_use]
    pub const fn has(self, set: McpToolset) -> bool {
        self.0 & set.bit() != 0
    }

    #[must_use]
    pub const fn with(self, set: McpToolset) -> Self {
        Self(self.0 | set.bit())
    }

    #[must_use]
    pub const fn without(self, set: McpToolset) -> Self {
        Self(self.0 & !set.bit())
    }

    /// The sets on in both: what a child may have when `ceiling` is what its parent has.
    #[must_use]
    pub const fn within(self, ceiling: Self) -> Self {
        Self(self.0 & ceiling.0)
    }

    /// Whether every optional set is on (`ot-mcp` needs no `--toolsets` then).
    #[must_use]
    pub const fn is_all(self) -> bool {
        self.0 == Self::all().0
    }

    /// The optional sets that are on, in [`McpToolset::ALL`]'s order.
    pub fn on(self) -> impl Iterator<Item = McpToolset> {
        McpToolset::ALL
            .into_iter()
            .filter(move |set| self.has(*set))
    }

    /// The optional sets that are off, in [`McpToolset::ALL`]'s order.
    pub fn off(self) -> impl Iterator<Item = McpToolset> {
        McpToolset::ALL
            .into_iter()
            .filter(move |set| !self.has(*set))
    }

    /// `text` (the `--toolsets` grammar) applied left to right to `self`: a name or `all` turns
    /// a set on, `-name` turns it off, and `none` turns every one off (the core stays). A name
    /// this grammar does not know is an error, so a typo cannot silently change what is on.
    ///
    /// # Errors
    /// An unknown name, naming the valid ones.
    pub fn apply(self, text: &str) -> Result<Self, String> {
        let mut sets = self;
        for name in text
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            let lower = name.to_ascii_lowercase();
            let (off, bare) = match lower.strip_prefix('-') {
                Some(bare) => (true, bare),
                None => (false, lower.as_str()),
            };
            sets = match (off, bare, McpToolset::named(bare)) {
                (false, "all", _) => Self::all(),
                (false, "none", _) => Self::none(),
                (false, _, Some(set)) => sets.with(set),
                (true, _, Some(set)) => sets.without(set),
                _ => {
                    return Err(format!(
                        "unknown toolset {name:?}; known: {}, all, none (prefix a name with - to turn it off)",
                        known_mcp_toolsets()
                    ));
                }
            };
        }
        Ok(sets)
    }
}

/// The names `--toolsets` takes, comma-separated, for an error and the instructions.
#[must_use]
pub fn known_mcp_toolsets() -> String {
    McpToolset::ALL
        .into_iter()
        .map(McpToolset::name)
        .collect::<Vec<_>>()
        .join(", ")
}

impl Default for McpToolsets {
    fn default() -> Self {
        Self::all()
    }
}

impl FromStr for McpToolsets {
    type Err = String;

    /// [`McpToolsets::apply`] to the default (every set on), as `ot-mcp --toolsets` reads it.
    fn from_str(text: &str) -> Result<Self, String> {
        Self::all().apply(text)
    }
}

/// The `--toolsets` value that gives exactly these sets: `all`, or `none` followed by each set
/// that is on (`none,issues,activity`). It parses back to the same sets.
impl fmt::Display for McpToolsets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_all() {
            return f.write_str("all");
        }
        f.write_str("none")?;
        for set in self.on() {
            write!(f, ",{}", set.name())?;
        }
        Ok(())
    }
}

impl fmt::Debug for McpToolsets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set()
            .entries(self.on().map(McpToolset::name))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_set_is_on_by_default() {
        assert_eq!(McpToolsets::default(), McpToolsets::all());
        assert_eq!("".parse(), Ok(McpToolsets::all()));
        assert_eq!("all".parse(), Ok(McpToolsets::all()));
        assert_eq!(" Automations , ".parse(), Ok(McpToolsets::all()));
        for set in McpToolset::ALL {
            assert!(McpToolsets::all().has(set), "{set:?}");
            assert!(!McpToolsets::none().has(set), "{set:?}");
        }
        assert_eq!(McpToolsets::all().off().count(), 0);
    }

    #[test]
    fn none_leaves_the_core_and_names_add_back() {
        assert_eq!("none".parse(), Ok(McpToolsets::none()));
        assert_eq!(" NONE ".parse(), Ok(McpToolsets::none()));
        assert_eq!(
            "none,issues,activity".parse(),
            Ok(McpToolsets::none()
                .with(McpToolset::Issues)
                .with(McpToolset::Activity))
        );
        assert_eq!(
            "-automations".parse(),
            Ok(McpToolsets::all().without(McpToolset::Automations))
        );
        assert_eq!("none,all".parse(), Ok(McpToolsets::all()));
        assert_eq!("issues,none".parse(), Ok(McpToolsets::none()));
        assert_eq!(
            McpToolsets::none().apply("notes"),
            Ok(McpToolsets::none().with(McpToolset::Notes))
        );
        let sets: McpToolsets = "none,notes".parse().unwrap();
        assert_eq!(
            sets.off().collect::<Vec<_>>(),
            [
                McpToolset::Issues,
                McpToolset::Projects,
                McpToolset::Chats,
                McpToolset::Delegation,
                McpToolset::Automations,
                McpToolset::Terminals,
                McpToolset::Activity,
                McpToolset::PullRequests,
                McpToolset::Themes,
            ]
        );
    }

    #[test]
    fn a_saved_list_with_the_former_name_still_applies() {
        let only = McpToolsets::none().with(McpToolset::Automations);
        assert_eq!("none,scheduling".parse(), Ok(only));
        assert_eq!(only.to_string(), "none,automations");
        assert_eq!(
            "-Scheduling".parse(),
            Ok(McpToolsets::all().without(McpToolset::Automations))
        );
    }

    #[test]
    fn every_name_round_trips() {
        for set in McpToolset::ALL {
            assert_eq!(
                format!("none,{}", set.name()).parse(),
                Ok(McpToolsets::none().with(set))
            );
            assert_eq!(
                format!("-{}", set.name()).parse(),
                Ok(McpToolsets::all().without(set))
            );
        }
    }

    #[test]
    fn the_display_form_parses_back_to_the_same_sets() {
        assert_eq!(McpToolsets::all().to_string(), "all");
        assert_eq!(McpToolsets::none().to_string(), "none");
        let some = McpToolsets::none()
            .with(McpToolset::Activity)
            .with(McpToolset::Issues);
        assert_eq!(some.to_string(), "none,issues,activity");
        let most = McpToolsets::all().without(McpToolset::Chats);
        for sets in [McpToolsets::all(), McpToolsets::none(), some, most] {
            assert_eq!(sets.to_string().parse(), Ok(sets));
        }
    }

    #[test]
    fn within_keeps_only_what_the_ceiling_has() {
        let parent = McpToolsets::none().with(McpToolset::Issues);
        let asked = McpToolsets::none()
            .with(McpToolset::Issues)
            .with(McpToolset::Notes);
        assert_eq!(asked.within(parent), parent);
        assert_eq!(asked.within(McpToolsets::all()), asked);
        assert_eq!(
            McpToolsets::all().within(McpToolsets::none()),
            McpToolsets::none()
        );
    }

    #[test]
    fn an_unknown_name_is_an_error_that_lists_the_valid_ones() {
        for text in ["blog", "-blog", "none,blog", "-all", "-none", "core"] {
            let err = text.parse::<McpToolsets>().unwrap_err();
            assert!(
                err.contains(
                    "known: issues, projects, chats, delegation, automations, notes, terminals, activity, pullrequests, themes, all, none"
                ),
                "{text}: {err}"
            );
        }
    }
}
