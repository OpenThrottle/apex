//! Validation at save (D13): an automation that cannot work fails when it is saved, not at 9am.

use ot_domain::{
    AutomationAction, AutomationDraft, AutomationSpec, ChatAccess, CronFields, Destination,
    ItemAuthors, MAX_KEEP_DAYS, MAX_KEEP_WORKTREES, MAX_RUN_TAGS, Overlap, TemplatePart,
    UnixMillis, WhenBusy, Workspace, template_parts,
};

use crate::AutomationError;
use crate::next::{next_fire, parse_date_time, parse_time, timestamp, zone};

/// The shortest interval, in minutes.
pub const MIN_INTERVAL_MINUTES: i64 = 5;
/// The longest interval, in minutes: seven days.
pub const MAX_INTERVAL_MINUTES: i64 = 7 * 24 * 60;
/// The longest a prompt's run may take before it is cancelled, in minutes.
pub const MAX_TIMEOUT_MINUTES: u32 = 240;
/// The longest a command may run, in minutes: a day, not counting time waiting on a question
/// (plan 735b50a9, C8).
pub const MAX_COMMAND_TIMEOUT_MINUTES: u32 = 24 * 60;
/// The most runs of one automation at once.
pub const MAX_PARALLEL_RUNS: u32 = 10;
/// The longest a tag may be, in characters.
pub const MAX_TAG_CHARS: usize = 50;
/// The most authors, and the most labels, an automation started by issues or pull requests names.
pub const MAX_ITEM_NAMES: usize = 50;
/// The longest an author or a label may be, in characters: an e-mail address fits.
pub const MAX_ITEM_NAME_CHARS: usize = 255;

/// Whether `spec` can fire in `tz`: a known zone, a well-formed time or date, at least one weekday,
/// a `once` still ahead of `now`, an interval of 5 minutes to 7 days, and a cron expression that
/// is well formed, not every minute, and does fire. For one that issues or pull requests start: usable
/// author and label names, and forks only with the checkout.
pub fn validate(
    spec: &AutomationSpec,
    zone_name: &str,
    now: UnixMillis,
) -> Result<(), AutomationError> {
    let tz = zone(zone_name)?;
    match spec {
        AutomationSpec::AtTime { time, weekdays } => {
            parse_time(time)?;
            if weekdays.is_empty() {
                return Err(AutomationError::NoWeekdays);
            }
        }
        AutomationSpec::Once { at } => {
            let civil = parse_date_time(at)?;
            let fire = tz
                .to_ambiguous_timestamp(civil)
                .compatible()
                .map_err(|_| AutomationError::OutOfRange)?;
            if fire.as_millisecond() <= timestamp(now)?.as_millisecond() {
                return Err(AutomationError::OnceInPast);
            }
        }
        AutomationSpec::Interval { every, unit } => {
            let minutes = i64::from(*every) * (unit.millis() / 60_000);
            if minutes < MIN_INTERVAL_MINUTES {
                return Err(AutomationError::IntervalTooShort {
                    min: MIN_INTERVAL_MINUTES,
                });
            }
            if minutes > MAX_INTERVAL_MINUTES {
                return Err(AutomationError::IntervalTooLong {
                    max: MAX_INTERVAL_MINUTES,
                });
            }
        }
        AutomationSpec::Cron { expression } => {
            // Parsing refuses a malformed pattern and an every-minute one (as v1 did); a search
            // refuses one that names a date that never comes.
            CronFields::parse(expression).map_err(AutomationError::BadCron)?;
            if next_fire(spec, zone_name, now, now)?.is_none() {
                return Err(AutomationError::CronNeverFires);
            }
        }
        // Nothing to check: a delivery starts it.
        AutomationSpec::Webhook => {}
        AutomationSpec::IssueOpened { authors, labels } => check_item_names(authors, labels)?,
        AutomationSpec::PullRequestOpened {
            authors,
            labels,
            check_out,
            from_forks,
        } => {
            check_item_names(authors, labels)?;
            if *from_forks && !check_out {
                return Err(AutomationError::ForksNeedCheckOut);
            }
        }
    }
    Ok(())
}

fn check_item_names(authors: &ItemAuthors, labels: &[String]) -> Result<(), AutomationError> {
    let names: &[String] = match authors {
        ItemAuthors::MeAnd { names } => names,
        ItemAuthors::Me | ItemAuthors::Anyone => &[],
    };
    for (one, many, list) in [("author", "authors", names), ("label", "labels", labels)] {
        if list.len() > MAX_ITEM_NAMES {
            return Err(AutomationError::TooManyNames {
                what: many,
                got: list.len(),
                max: MAX_ITEM_NAMES,
            });
        }
        for name in list {
            check_name(name, MAX_ITEM_NAME_CHARS).map_err(|reason| AutomationError::BadName {
                what: one,
                name: name.clone(),
                reason,
            })?;
        }
    }
    Ok(())
}

/// Whether `tags` may be a run's: at most [`MAX_RUN_TAGS`], each once, on one line, and of 1 to
/// [`MAX_TAG_CHARS`] characters.
pub fn check_tags(tags: &[String]) -> Result<(), AutomationError> {
    if tags.len() > MAX_RUN_TAGS {
        return Err(AutomationError::TooManyTags {
            got: tags.len(),
            max: MAX_RUN_TAGS,
        });
    }
    for (at, tag) in tags.iter().enumerate() {
        let bad = |reason| AutomationError::BadTag {
            tag: tag.clone(),
            reason,
        };
        check_name(tag, MAX_TAG_CHARS).map_err(bad)?;
        if tags[..at].contains(tag) {
            return Err(bad("it is there twice"));
        }
    }
    Ok(())
}

fn check_name(name: &str, max_chars: usize) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        Err("it is empty")
    } else if name.trim() != name {
        Err("it has spaces at its start or end")
    } else if name.chars().count() > max_chars {
        Err("it is too long")
    } else if name.chars().any(char::is_control) {
        Err("it has a line break or other control character")
    } else {
        Ok(())
    }
}

/// The access cap for an unattended run (D4): `fullAccess` only in a new worktree per run, since a
/// person is not watching; on an existing checkout it is capped at `autoAcceptEdits`.
pub const fn check_access(
    workspace: &Workspace,
    access: ChatAccess,
) -> Result<(), AutomationError> {
    match (workspace, access) {
        (Workspace::Checkout { .. }, ChatAccess::FullAccess) => {
            Err(AutomationError::FullAccessNeedsNewWorktree)
        }
        _ => Ok(()),
    }
}

/// The access a run actually gets (W8 of plan 01a2a1b8, A10 of a499dbeb). `outside`: its input came
/// from outside this computer (a webhook, an issue or a pull request) and is untrusted, so on an
/// existing checkout it never runs above `autoAcceptEdits`, whatever the automation says (Auto
/// included); `fullAccess` and Auto stay possible only on a new worktree per run. Other runs keep
/// theirs.
#[must_use]
pub const fn effective_access(
    outside: bool,
    workspace: &Workspace,
    access: ChatAccess,
) -> ChatAccess {
    match (outside, workspace) {
        (true, Workspace::Checkout { .. }) => access.capped_at(ChatAccess::AutoAcceptEdits),
        _ => access,
    }
}

/// The most allowed commands one automation may name.
pub const MAX_ALLOWED_COMMANDS: usize = 20;
/// The longest one allowed command, in characters.
pub const MAX_ALLOWED_COMMAND_CHARS: usize = 200;

/// Typographic quotes an editor or autocorrect substitutes for `'` and `"`.
const CURLY_QUOTES: [char; 6] = [
    '\u{2018}', '\u{2019}', '\u{201A}', '\u{201C}', '\u{201D}', '\u{201E}',
];

/// Programs that run whatever they are handed next, so allowing one with any arguments allows every
/// command and defeats the access cap (D4). Refused as the first word of a pattern.
const LAUNCHERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "fish",
    "ksh",
    "csh",
    "tcsh",
    "cmd",
    "wsl",
    "winpty",
    "start",
    "eval",
    "exec",
    "env",
    "sudo",
    "su",
    "doas",
    "xargs",
    "nohup",
    "time",
    "command",
    "builtin",
    "source",
    ".",
    "timeout",
    "nice",
    "ionice",
    "stdbuf",
    "unbuffer",
    "chroot",
    "watch",
    "ssh",
    "script",
    "caffeinate",
    "setsid",
    "flock",
    "osascript",
    "arch",
    "xcrun",
    "sandbox-exec",
];

/// Interpreters that run code handed to them as an argument (`python3 -c …`, `node -e …`). One is
/// allowed only with a literal script or subcommand as its second word, so the rule cannot reach
/// an inline program: `node scripts/post.js *` is fine, `node *` and `python3 -c *` are not.
const INTERPRETERS: &[&str] = &[
    "python",
    "node",
    "nodejs",
    "perl",
    "ruby",
    "php",
    "lua",
    "luajit",
    "tclsh",
    "wish",
    "awk",
    "gawk",
    "mawk",
    "nawk",
    "deno",
    "bun",
    "npx",
    "bunx",
    "pnpx",
    "uvx",
    "pipx",
    "swift",
    "jshell",
    "irb",
    "rscript",
    "r",
    "julia",
    "pwsh",
    "powershell",
];

/// Tools whose options or subcommands can run an arbitrary program (`git -c alias.x='!sh …'`,
/// `pnpm dlx`, `uv run`). One is allowed only with a literal subcommand as its second word, and
/// never with a subcommand that runs whatever follows it.
const SUBCOMMAND_TOOLS: &[(&str, &[&str])] = &[
    ("git", &[]),
    ("npm", &["exec", "x"]),
    ("pnpm", &["exec", "dlx", "x"]),
    ("yarn", &["exec", "dlx", "x"]),
    ("uv", &["run", "tool"]),
    ("poetry", &["run"]),
    ("bundle", &["exec"]),
    ("cargo", &[]),
    ("make", &[]),
];

/// The name a pattern's first word runs: its last path segment, without a version suffix, so
/// `/bin/sh`, `/usr/bin/env`, `python3.12` and `bash.exe` are judged as `sh`, `env`, `python` and
/// `bash`.
fn program_name(first: &str) -> &str {
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let base = [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .find_map(|extension| base.strip_suffix(extension))
        .unwrap_or(base);
    let trimmed = base.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.' || c == '-');
    if trimmed.is_empty() { base } else { trimmed }
}

/// Whether `commands` are in OT's format and safe to hand a driver as shell-command allow rules:
/// literal words with one space between them, optionally ending in a last word `*` (matched as
/// [`crate::command_matches`] says); at most
/// [`MAX_ALLOWED_COMMANDS`], each non-empty, trimmed, one line of at most
/// [`MAX_ALLOWED_COMMAND_CHARS`] characters, with no control characters or commas (a CLI may split
/// a list at them), balanced parentheses (one that closes early would end the `Bash(...)` rule),
/// no shell operators (`;`, `&`, `|`, backticks, `$(`) or curly quotes, which no command the agent
/// runs can match, and a literal first word that is not a shell or launcher: `*` or `bash *` would
/// allow everything, which is what full access is for.
pub fn check_allowed_commands(commands: &[String]) -> Result<(), AutomationError> {
    if commands.len() > MAX_ALLOWED_COMMANDS {
        return Err(AutomationError::TooManyAllowedCommands {
            got: commands.len(),
            max: MAX_ALLOWED_COMMANDS,
        });
    }
    for command in commands {
        check_allowed_command(command).map_err(|reason| AutomationError::BadAllowedCommand {
            command: command.clone(),
            reason: reason.to_owned(),
        })?;
    }
    Ok(())
}

fn check_allowed_command(command: &str) -> Result<(), &'static str> {
    if command.trim().is_empty() {
        return Err("it is empty");
    }
    if command.trim() != command {
        return Err("it has spaces at its start or end");
    }
    if command.chars().count() > MAX_ALLOWED_COMMAND_CHARS {
        return Err("it is too long");
    }
    if command.chars().any(char::is_control) {
        return Err("it has a line break or other control character");
    }
    if command.contains(',') {
        return Err("it has a comma");
    }
    // A driver splits a compound command and matches each part on its own, so a pattern holding
    // an operator never matches anything: allow each command on its own line instead.
    if command.contains([';', '&', '|', '`']) || command.contains("$(") {
        return Err(
            "it has a shell operator (`;`, `&&`, `||`, `|`, a backtick or `$(`); put each command on its own line",
        );
    }
    // A pasted or autocorrected quote never matches the straight quote the agent types.
    if command.contains(CURLY_QUOTES) {
        return Err("it has a curly quote; type straight quotes (' or \")");
    }
    let mut depth = 0usize;
    for ch in command.chars() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth = depth
                    .checked_sub(1)
                    .ok_or("its parentheses are unbalanced")?
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("its parentheses are unbalanced");
    }
    // OT's format (plan 01a2804e): literal words with one space between them, optionally
    // followed by a last word `*` that matches any arguments, or none. No other wildcard.
    if command.ends_with(":*") {
        return Err("`:*` is not accepted; end with a space and `*` instead, such as `git diff *`");
    }
    if command.contains("  ") {
        return Err("it has more than one space between two words");
    }
    let all: Vec<&str> = command.split(' ').collect();
    let literal_words = match all.split_last() {
        Some((&"*", rest)) if !rest.is_empty() => rest,
        _ => &all[..],
    };
    if literal_words.len() > 1 && literal_words[1..].iter().any(|word| word.contains('*')) {
        return Err("`*` may only be the last word, after a space, such as `git log *`");
    }
    let mut words = command.split(' ');
    let first = words.next().unwrap_or_default();
    if first.is_empty() || first.contains(['*', '?', '[']) {
        return Err("it must start with the command's own name, not a wildcard");
    }
    // Quotes, `\`, `$` and `=` would let a shell read the first word as another program
    // (`"sh"`, `\sh`, `$SHELL`, `FOO=1 sh`).
    if !first
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '/' | '-'))
    {
        return Err("its command name may hold only letters, digits and . _ + / -");
    }
    // macOS file systems ignore case, so `SH` runs `sh`.
    let program = program_name(first).to_ascii_lowercase();
    let program = program.as_str();
    let second = words.next().unwrap_or_default();
    let literal =
        !second.is_empty() && !second.starts_with('-') && !second.contains(['*', '?', '[']);
    if program == "." || LAUNCHERS.contains(&program) {
        return Err("a shell or launcher would allow every command");
    }
    if INTERPRETERS.contains(&program) && !literal {
        return Err("an interpreter needs a literal script after it, or it would run any code");
    }
    if let Some((_, runners)) = SUBCOMMAND_TOOLS.iter().find(|(tool, _)| *tool == program) {
        if !literal {
            return Err(
                "this tool needs a literal subcommand after it, or it could run any program",
            );
        }
        if runners.contains(&second.to_ascii_lowercase().as_str()) {
            return Err(
                "this subcommand runs whatever follows it, which would allow every command",
            );
        }
    }
    Ok(())
}

/// Every check that needs no database: the name, the prompt or command, the timeout, the spec, the
/// overlap, the access cap, and that continuing one chat uses an existing checkout. A command's
/// prompt-only fields are ignored. The repository and checkout being
/// registered is for the store to check. The driver, model and effort are checked against
/// `chat.capabilities` by the service.
pub fn validate_draft(draft: &AutomationDraft, now: UnixMillis) -> Result<(), AutomationError> {
    if draft.name.trim().is_empty() {
        return Err(AutomationError::EmptyName);
    }
    let max_timeout = match &draft.action {
        AutomationAction::Prompt => {
            if draft.prompt.trim().is_empty() {
                return Err(AutomationError::EmptyPrompt);
            }
            check_item_fields(draft)?;
            MAX_TIMEOUT_MINUTES
        }
        AutomationAction::Command { command } => {
            if command.trim().is_empty() {
                return Err(AutomationError::EmptyCommand);
            }
            if command.chars().any(|c| c.is_control() && c != '\t') {
                return Err(AutomationError::CommandNotOneLine);
            }
            MAX_COMMAND_TIMEOUT_MINUTES
        }
    };
    if !(1..=max_timeout).contains(&draft.timeout_minutes) {
        return Err(AutomationError::BadTimeout {
            got: draft.timeout_minutes,
            max: max_timeout,
        });
    }
    check_overlap(draft)?;
    match &draft.action {
        AutomationAction::Prompt => check_prompt_settings(draft)?,
        // Who sends a webhook or opens an issue may be a stranger, so its script's agents keep the
        // cap a prompt's have (C10). By the clock the ceiling is the user's to raise.
        AutomationAction::Command { .. } if draft.spec.outside_trigger().is_some() => {
            check_access(&draft.workspace, draft.agent_access)?;
        }
        AutomationAction::Command { .. } => {}
    }
    if !(1..=MAX_KEEP_WORKTREES).contains(&draft.keep_worktrees) {
        return Err(AutomationError::BadKeepWorktrees {
            got: draft.keep_worktrees,
            max: MAX_KEEP_WORKTREES,
        });
    }
    if let Some(days) = draft.keep_days
        && !(1..=MAX_KEEP_DAYS).contains(&days)
    {
        return Err(AutomationError::BadKeepDays {
            got: days,
            max: MAX_KEEP_DAYS,
        });
    }
    check_tags(&draft.tags)?;
    if matches!(
        draft.spec,
        AutomationSpec::PullRequestOpened {
            check_out: true,
            ..
        }
    ) && !matches!(draft.workspace, Workspace::NewWorktree { .. })
    {
        return Err(AutomationError::CheckOutNeedsNewWorktree);
    }
    validate(&draft.spec, &draft.timezone, now)
}

/// A prompt's `{{item.<name>}}` must be one its items have. Without an item it is only text.
fn check_item_fields(draft: &AutomationDraft) -> Result<(), AutomationError> {
    if !draft.spec.watches_items() {
        return Ok(());
    }
    let known = draft.spec.item_fields();
    for part in template_parts(&draft.prompt) {
        let TemplatePart::Placeholder(written) = part else {
            continue;
        };
        let written = written.trim();
        let known_name = match written.strip_prefix("item.") {
            Some(name) => known.contains(&name),
            None => written != "item",
        };
        if !known_name {
            return Err(AutomationError::UnknownItemField {
                name: written.to_owned(),
                known,
            });
        }
    }
    Ok(())
}

/// Several runs at once each need a worktree of their own, and one chat takes one turn at a time
/// (plan 735b50a9, C9).
fn check_overlap(draft: &AutomationDraft) -> Result<(), AutomationError> {
    let Overlap::Parallel { limit } = draft.overlap else {
        return Ok(());
    };
    if !(1..=MAX_PARALLEL_RUNS).contains(&limit) {
        return Err(AutomationError::BadOverlapLimit {
            got: limit,
            max: MAX_PARALLEL_RUNS,
        });
    }
    if draft.action == AutomationAction::Prompt && draft.destination == Destination::Chat {
        return Err(AutomationError::ParallelNeedsNewChat);
    }
    if !matches!(draft.workspace, Workspace::NewWorktree { .. }) {
        return Err(AutomationError::ParallelNeedsNewWorktree);
    }
    Ok(())
}

/// The settings only a prompt has.
fn check_prompt_settings(draft: &AutomationDraft) -> Result<(), AutomationError> {
    if draft.destination == Destination::Chat
        && matches!(draft.workspace, Workspace::NewWorktree { .. })
    {
        return Err(AutomationError::ChatNeedsCheckout);
    }
    if draft.when_busy == WhenBusy::Steer && draft.destination != Destination::Chat {
        return Err(AutomationError::SteerNeedsChat);
    }
    check_access(&draft.workspace, draft.access)?;
    check_allowed_commands(&draft.allowed_commands)
}

#[cfg(test)]
mod tests {
    use ot_domain::{CheckoutId, CronError, IntervalUnit, MisfirePolicy, RepositoryId, Weekday};

    use super::*;

    fn interval(every: u32, unit: IntervalUnit) -> AutomationSpec {
        AutomationSpec::Interval { every, unit }
    }

    #[test]
    fn an_unknown_item_name_is_refused_only_where_items_start_it() {
        let issue = AutomationSpec::IssueOpened {
            authors: ItemAuthors::Me,
            labels: Vec::new(),
        };
        let pull_request = AutomationSpec::PullRequestOpened {
            authors: ItemAuthors::Me,
            labels: Vec::new(),
            check_out: false,
            from_forks: false,
        };
        let check = |spec: &AutomationSpec, prompt: &str| {
            let mut draft = draft(worktree());
            draft.prompt = prompt.to_owned();
            draft.spec = spec.clone();
            validate_draft(&draft, UnixMillis(0)).map_err(|err| err.to_string())
        };
        for (spec, prompt) in [
            (&issue, ot_domain::NEW_ISSUE_PROMPT),
            (&pull_request, ot_domain::NEW_PULL_REQUEST_PROMPT),
            (&issue, "{{ item.title }} {{other}} {{items.x}} {{item.nope"),
            (&AutomationSpec::Webhook, "{{item.nope}}"),
        ] {
            assert_eq!(check(spec, prompt), Ok(()), "{prompt}");
        }
        for (spec, name) in [
            (&issue, "nope"),
            (&issue, "Title"),
            (&issue, "branch"),
            (&pull_request, "labels.0"),
        ] {
            let said = check(spec, &format!("About {{{{item.{name}}}}}")).expect_err(name);
            assert!(said.contains(&format!("{{{{item.{name}}}}}")), "{said}");
            assert!(said.contains("item.key, item.title"), "{said}");
        }
        assert!(check(&issue, "{{item}}").is_err());
    }

    #[test]
    fn interval_bounds() {
        let now = UnixMillis(0);
        assert_eq!(
            validate(&interval(4, IntervalUnit::Minutes), "UTC", now),
            Err(AutomationError::IntervalTooShort { min: 5 })
        );
        assert_eq!(
            validate(&interval(5, IntervalUnit::Minutes), "UTC", now),
            Ok(())
        );
        assert_eq!(
            validate(&interval(7, IntervalUnit::Days), "UTC", now),
            Ok(())
        );
        assert_eq!(
            validate(&interval(169, IntervalUnit::Hours), "UTC", now),
            Err(AutomationError::IntervalTooLong { max: 10_080 })
        );
        assert_eq!(
            validate(&interval(0, IntervalUnit::Hours), "UTC", now),
            Err(AutomationError::IntervalTooShort { min: 5 })
        );
    }

    #[test]
    fn spec_shape() {
        let now = UnixMillis(0);
        let at_time = |time: &str, weekdays: Vec<Weekday>| AutomationSpec::AtTime {
            time: time.to_owned(),
            weekdays,
        };
        assert_eq!(
            validate(&at_time("09:00", vec![Weekday::Mon]), "UTC", now),
            Ok(())
        );
        assert_eq!(
            validate(&at_time("9:00", vec![Weekday::Mon]), "UTC", now),
            Err(AutomationError::BadTime("9:00".to_owned()))
        );
        assert_eq!(
            validate(&at_time("25:00", vec![Weekday::Mon]), "UTC", now),
            Err(AutomationError::BadTime("25:00".to_owned()))
        );
        assert_eq!(
            validate(&at_time("09:00", vec![]), "UTC", now),
            Err(AutomationError::NoWeekdays)
        );
        assert_eq!(
            validate(&at_time("09:00", vec![Weekday::Mon]), "Nowhere/Land", now),
            Err(AutomationError::BadTimezone("Nowhere/Land".to_owned()))
        );
    }

    #[test]
    fn cron_is_checked_like_v1() {
        let now = UnixMillis(0);
        let cron = |expression: &str| AutomationSpec::Cron {
            expression: expression.to_owned(),
        };
        for ok in ["0 9 * * 1-5", "*/5 * * * *", "0,30 * * * *", "0 0 29 2 *"] {
            assert_eq!(validate(&cron(ok), "UTC", now), Ok(()), "{ok}");
        }
        for every_minute in ["* * * * *", "*/1 * * * *", "* 9 * * *", "0-59 * * * *"] {
            assert_eq!(
                validate(&cron(every_minute), "UTC", now),
                Err(AutomationError::BadCron(CronError::EveryMinute)),
                "{every_minute}"
            );
        }
        // Seconds (6 fields) and macros are not 5-field cron.
        assert_eq!(
            validate(&cron("0 0 9 * * *"), "UTC", now),
            Err(AutomationError::BadCron(CronError::FieldCount(6)))
        );
        assert!(matches!(
            validate(&cron("@daily"), "UTC", now),
            Err(AutomationError::BadCron(_))
        ));
        assert!(matches!(
            validate(&cron("61 * * * *"), "UTC", now),
            Err(AutomationError::BadCron(CronError::BadField { .. }))
        ));
        assert_eq!(
            validate(&cron("0 0 31 2 *"), "UTC", now),
            Err(AutomationError::CronNeverFires)
        );
        assert_eq!(
            validate(&cron("0 9 * * *"), "Nowhere/Land", now),
            Err(AutomationError::BadTimezone("Nowhere/Land".to_owned()))
        );
    }

    #[test]
    fn once_must_be_ahead() {
        let spec = AutomationSpec::Once {
            at: "1970-01-02T00:00".to_owned(),
        };
        assert_eq!(validate(&spec, "UTC", UnixMillis(0)), Ok(()));
        assert_eq!(
            validate(&spec, "UTC", UnixMillis(86_400_000)),
            Err(AutomationError::OnceInPast)
        );
        assert_eq!(
            validate(
                &AutomationSpec::Once {
                    at: "tomorrow".to_owned()
                },
                "UTC",
                UnixMillis(0)
            ),
            Err(AutomationError::BadDateTime("tomorrow".to_owned()))
        );
    }

    fn draft(workspace: Workspace) -> AutomationDraft {
        AutomationDraft {
            name: "Triage".to_owned(),
            prompt: "Look at the issues".to_owned(),
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::AutoAcceptEdits,
            destination: Destination::NewChat,
            when_busy: WhenBusy::Queue,
            compact_between_runs: true,
            workspace,
            spec: interval(30, IntervalUnit::Minutes),
            timezone: "UTC".to_owned(),
            misfire: MisfirePolicy::RunOnce,
            action: Default::default(),
            overlap: Default::default(),
            if_interrupted: Default::default(),
            agent_access: Default::default(),
            timeout_minutes: 15,
            notify_on_success: false,
            allowed_commands: Vec::new(),
            keep_worktrees: 5,
            keep_days: None,
            tags: Vec::new(),
        }
    }

    fn checkout() -> Workspace {
        Workspace::Checkout {
            repository_id: RepositoryId::new_v7(),
            checkout_id: CheckoutId::new_v7(),
        }
    }

    fn worktree() -> Workspace {
        Workspace::NewWorktree {
            repository_id: RepositoryId::new_v7(),
            base_branch: None,
            additional_repositories: Vec::new(),
        }
    }

    #[test]
    fn the_worktree_limits_are_bounded() {
        let now = UnixMillis(0);
        for got in [0, 51] {
            let mut bad = draft(worktree());
            bad.keep_worktrees = got;
            assert_eq!(
                validate_draft(&bad, now),
                Err(AutomationError::BadKeepWorktrees { got, max: 50 })
            );
        }
        for got in [0, 3651] {
            let mut bad = draft(worktree());
            bad.keep_days = Some(got);
            assert_eq!(
                validate_draft(&bad, now),
                Err(AutomationError::BadKeepDays { got, max: 3650 })
            );
        }
        let mut edge = draft(worktree());
        edge.keep_worktrees = 50;
        edge.keep_days = Some(1);
        assert_eq!(validate_draft(&edge, now), Ok(()));
    }

    #[test]
    fn a_draft_is_checked_whole() {
        let now = UnixMillis(0);
        assert_eq!(validate_draft(&draft(checkout()), now), Ok(()));

        let mut blank = draft(checkout());
        blank.name = "  ".to_owned();
        assert_eq!(validate_draft(&blank, now), Err(AutomationError::EmptyName));
        blank.name = "x".to_owned();
        blank.prompt = String::new();
        assert_eq!(
            validate_draft(&blank, now),
            Err(AutomationError::EmptyPrompt)
        );

        for got in [0, 241] {
            let mut slow = draft(checkout());
            slow.timeout_minutes = got;
            assert_eq!(
                validate_draft(&slow, now),
                Err(AutomationError::BadTimeout { got, max: 240 })
            );
        }

        let mut chat = draft(worktree());
        chat.destination = Destination::Chat;
        assert_eq!(
            validate_draft(&chat, now),
            Err(AutomationError::ChatNeedsCheckout)
        );
    }

    fn command(line: &str, workspace: Workspace) -> AutomationDraft {
        AutomationDraft {
            action: AutomationAction::Command {
                command: line.to_owned(),
            },
            prompt: String::new(),
            driver: String::new(),
            timeout_minutes: 60,
            ..draft(workspace)
        }
    }

    /// The draft is refused, and the message names the field.
    fn refused(draft: &AutomationDraft, want: AutomationError, names: &str) {
        let got = validate_draft(draft, UnixMillis(0));
        assert_eq!(got, Err(want.clone()));
        assert!(want.to_string().contains(names), "{want}");
    }

    #[test]
    fn a_command_is_one_line_of_at_most_a_day() {
        let now = UnixMillis(0);
        assert_eq!(validate_draft(&command("make", checkout()), now), Ok(()));
        for blank in ["", " \t "] {
            let blank = command(blank, checkout());
            refused(&blank, AutomationError::EmptyCommand, "command");
        }
        for lines in ["make\nrm -rf x", "make\r", "make\0"] {
            let lines = command(lines, checkout());
            refused(&lines, AutomationError::CommandNotOneLine, "command");
        }
        for (got, ok) in [(0, false), (1, true), (1440, true), (1441, false)] {
            let mut timed = command("make", checkout());
            timed.timeout_minutes = got;
            if ok {
                assert_eq!(validate_draft(&timed, now), Ok(()), "{got}");
            } else {
                let want = AutomationError::BadTimeout { got, max: 1440 };
                refused(&timed, want, "timeout");
            }
        }
        // What only a prompt has is not looked at.
        let mut leftovers = command("make", worktree());
        leftovers.destination = Destination::Chat;
        leftovers.access = ChatAccess::FullAccess;
        leftovers.allowed_commands = vec!["*".to_owned()];
        assert_eq!(validate_draft(&leftovers, now), Ok(()));
    }

    #[test]
    fn several_at_once_need_a_worktree_each_and_no_single_chat() {
        let now = UnixMillis(0);
        let parallel = |mut draft: AutomationDraft, limit| {
            draft.overlap = Overlap::Parallel { limit };
            draft
        };
        for ok in [command("make", worktree()), draft(worktree())] {
            assert_eq!(validate_draft(&parallel(ok, 10), now), Ok(()));
        }
        for bad in [command("make", checkout()), draft(checkout())] {
            let want = AutomationError::ParallelNeedsNewWorktree;
            refused(&parallel(bad, 2), want, "overlap");
        }
        for got in [0, 11] {
            let want = AutomationError::BadOverlapLimit { got, max: 10 };
            refused(&parallel(command("make", worktree()), got), want, "overlap");
        }
        for workspace in [checkout(), worktree()] {
            let mut chat = parallel(draft(workspace), 2);
            chat.destination = Destination::Chat;
            refused(&chat, AutomationError::ParallelNeedsNewChat, "overlap");
        }
        let mut queued = command("make", checkout());
        queued.overlap = Overlap::Queue;
        assert_eq!(validate_draft(&queued, now), Ok(()));
    }

    #[test]
    fn a_webhook_command_gives_agents_full_access_only_in_a_new_worktree() {
        let now = UnixMillis(0);
        let mut full = command("make", checkout());
        full.agent_access = ChatAccess::FullAccess;
        assert_eq!(validate_draft(&full, now), Ok(()), "by the clock");
        for spec in [AutomationSpec::Webhook, pull_request(false, false)] {
            full.spec = spec;
            assert_eq!(
                validate_draft(&full, now),
                Err(AutomationError::FullAccessNeedsNewWorktree)
            );
        }
        full.workspace = worktree();
        assert_eq!(validate_draft(&full, now), Ok(()));
    }

    fn pull_request(check_out: bool, from_forks: bool) -> AutomationSpec {
        AutomationSpec::PullRequestOpened {
            authors: ItemAuthors::Me,
            labels: Vec::new(),
            check_out,
            from_forks,
        }
    }

    #[test]
    fn checking_out_a_pull_request_needs_a_new_worktree_and_forks_need_the_checkout() {
        let now = UnixMillis(0);
        let check = |workspace, check_out, from_forks| {
            let mut draft = draft(workspace);
            draft.spec = pull_request(check_out, from_forks);
            validate_draft(&draft, now)
        };
        assert_eq!(check(checkout(), false, false), Ok(()));
        assert_eq!(
            check(checkout(), true, false),
            Err(AutomationError::CheckOutNeedsNewWorktree)
        );
        assert_eq!(
            check(worktree(), false, true),
            Err(AutomationError::ForksNeedCheckOut)
        );
        assert_eq!(check(worktree(), true, true), Ok(()));
    }

    #[test]
    fn tags_authors_and_labels_are_bounded() {
        let now = UnixMillis(0);
        let tagged = |tags: Vec<String>| {
            let mut draft = draft(checkout());
            draft.tags = tags;
            validate_draft(&draft, now)
        };
        let many = |n: usize| (0..n).map(|i| format!("t{i}")).collect::<Vec<_>>();
        assert_eq!(tagged(many(10)), Ok(()));
        assert_eq!(
            tagged(many(11)),
            Err(AutomationError::TooManyTags { got: 11, max: 10 })
        );
        assert_eq!(tagged(vec!["é".repeat(MAX_TAG_CHARS)]), Ok(()));
        for bad in ["", " ", " a", "a\nb", &"a".repeat(MAX_TAG_CHARS + 1)] {
            let got = tagged(vec![bad.to_owned()]);
            assert!(
                matches!(got, Err(AutomationError::BadTag { .. })),
                "{bad:?}: {got:?}"
            );
        }
        let twice = tagged(vec!["a".to_owned(), "a".to_owned()]);
        assert!(matches!(twice, Err(AutomationError::BadTag { .. })));

        for bad in ["", &"a".repeat(MAX_ITEM_NAME_CHARS + 1)] {
            let names = vec!["octocat".to_owned(), bad.to_owned()];
            let by_author = AutomationSpec::IssueOpened {
                authors: ItemAuthors::MeAnd {
                    names: names.clone(),
                },
                labels: Vec::new(),
            };
            let by_label = AutomationSpec::PullRequestOpened {
                authors: ItemAuthors::Anyone,
                labels: names,
                check_out: false,
                from_forks: false,
            };
            for (spec, which) in [(by_author, "author"), (by_label, "label")] {
                let got = validate(&spec, "UTC", now);
                assert!(
                    matches!(got, Err(AutomationError::BadName { what, .. }) if what == which),
                    "{bad:?}: {got:?}"
                );
            }
        }
    }

    #[test]
    fn steering_needs_a_chat_destination() {
        let now = UnixMillis(0);
        let mut steer = draft(checkout());
        steer.when_busy = WhenBusy::Steer;
        assert_eq!(
            validate_draft(&steer, now),
            Err(AutomationError::SteerNeedsChat)
        );
        steer.destination = Destination::Chat;
        assert_eq!(validate_draft(&steer, now), Ok(()));
    }

    #[test]
    fn full_access_needs_a_new_worktree() {
        let now = UnixMillis(0);
        let mut on_checkout = draft(checkout());
        on_checkout.access = ChatAccess::FullAccess;
        assert_eq!(
            validate_draft(&on_checkout, now),
            Err(AutomationError::FullAccessNeedsNewWorktree)
        );
        let mut in_worktree = draft(worktree());
        in_worktree.access = ChatAccess::FullAccess;
        assert_eq!(validate_draft(&in_worktree, now), Ok(()));
        // Supervised is allowed anywhere.
        on_checkout.access = ChatAccess::Supervised;
        assert_eq!(validate_draft(&on_checkout, now), Ok(()));
    }

    #[test]
    fn a_webhook_run_on_a_checkout_never_runs_above_auto_accept_edits() {
        use ChatAccess::{Auto, AutoAcceptEdits, FullAccess, Supervised};
        let on_checkout = checkout();
        let in_worktree = worktree();
        for access in [Supervised, AutoAcceptEdits, Auto, FullAccess] {
            let got = effective_access(true, &on_checkout, access);
            assert!(!got.exceeds(AutoAcceptEdits), "{access:?} gave {got:?}");
        }
        assert_eq!(effective_access(true, &on_checkout, Supervised), Supervised);
        assert_eq!(effective_access(true, &on_checkout, Auto), AutoAcceptEdits);
        // A new worktree per run keeps what the automation says; so does any other trigger.
        assert_eq!(effective_access(true, &in_worktree, FullAccess), FullAccess);
        assert_eq!(effective_access(false, &on_checkout, Auto), Auto);
    }

    #[test]
    fn allowed_commands_are_checked() {
        let ok = |commands: &[&str]| {
            let list: Vec<String> = commands.iter().map(|c| (*c).to_owned()).collect();
            check_allowed_commands(&list)
        };
        assert_eq!(ok(&[]), Ok(()));
        assert_eq!(
            ok(&[
                "pnpm run social:x-post *",
                "git status",
                "git diff *",
                "git diff",
                "ls *",
                "pnpm run social:x-post --dry-run=?",
                "echo (a)",
                "node scripts/post.js *",
                "python3.12 tools/report.py --since *",
                "npx prettier --check *",
                "/usr/local/bin/pnpm run build",
                "git log *",
                "cargo test *",
                "make build",
                "uv sync",
            ]),
            Ok(())
        );
        // A path or a version suffix does not hide a launcher or an interpreter.
        for bad in [
            "/bin/sh -c *",
            "/usr/bin/env *",
            "/usr/bin/sudo rm *",
            "timeout 60 *",
            "nice -n 10 *",
            "ssh host *",
            "osascript *",
            "python3 *",
            "python3.12 -c *",
            "/usr/bin/python3 -",
            "node",
            "node -e *",
            "perl *",
            "ruby -e *",
            "npx *",
            "awk *",
            "deno *",
            "bun -e *",
            "php -r *",
            "SH -c *",
            "/BIN/BASH -c *",
            "$SHELL -c *",
            "${SHELL} -c *",
            "\"sh\" -c *",
            "\\sh -c *",
            "FOO=1 sh -c *",
            "bash-5.2 -c *",
            "arch -arm64 *",
            "xcrun *",
            "git *",
            "git -c *",
            "pnpm *",
            "pnpm dlx *",
            "npm exec *",
            "yarn x *",
            "uv run *",
            "poetry run *",
            "bundle exec *",
            "cargo *",
            "make *",
        ] {
            assert!(
                matches!(ok(&[bad]), Err(AutomationError::BadAllowedCommand { .. })),
                "{bad:?}"
            );
        }
        // The two reasons a pattern can never match name themselves, so the editor can say why.
        let reason = |command: &str| match ok(&[command]) {
            Err(AutomationError::BadAllowedCommand { reason, .. }) => reason,
            other => panic!("{command:?}: {other:?}"),
        };
        for operator in [
            "pnpm run social:x-post;",
            "pnpm run a && pnpm run b",
            "pnpm run a || true",
            "git log | head",
            "git log `whoami`",
            "git log $(whoami)",
        ] {
            assert!(reason(operator).contains("shell operator"), "{operator:?}");
        }
        for quote in [
            "pnpm run social:x-post \u{201C}x\u{201D}",
            "pnpm run social:x-post \u{2018}x\u{2019}",
        ] {
            assert!(reason(quote).contains("curly quote"), "{quote:?}");
        }
        assert_eq!(program_name("/opt/homebrew/bin/python3.12"), "python");
        assert_eq!(program_name("7z"), "7z");
        for bad in [
            "",
            "   ",
            " pnpm run x",
            "pnpm run x ",
            "pnpm\nrm -rf /",
            "pnpm run x)",
            "pnpm (run x",
            "pnpm )(",
            "pnpm a,Bash(rm *)",
            "*",
            ":*",
            "git diff:*",
            "pnpm run social:x-post:*",
            "git  log *",
            "git log * --oneline",
            "git log*",
            "ls *.rs",
            "pnpm run social:x-post **",
            "* run",
            "bash -c *",
            "sudo rm *",
            "env FOO=1 pnpm",
            "pnpm run social:x-post;",
            "pnpm run social:x-post; echo \"EXIT_CODE=$?\"",
            "pnpm run social:x-post; echo \"EXIT_CODE=$?\u{201D}",
            "pnpm run social:x-metrics; rc=$?; echo \"EXIT_CODE=$rc\"; exit $rc",
            "pnpm run build && pnpm run test",
            "pnpm run build || true",
            "pnpm run build &",
            "git log | head",
            "git log `whoami`",
            "git log $(whoami)",
            "git commit -m \u{201C}x\u{201D}",
            "git commit -m \u{2018}x\u{2019}",
        ] {
            assert!(
                matches!(ok(&[bad]), Err(AutomationError::BadAllowedCommand { .. })),
                "{bad:?}"
            );
        }
        assert!(matches!(
            ok(&[&"a".repeat(MAX_ALLOWED_COMMAND_CHARS + 1)]),
            Err(AutomationError::BadAllowedCommand { .. })
        ));
        let many = vec!["git status".to_owned(); MAX_ALLOWED_COMMANDS + 1];
        assert!(matches!(
            check_allowed_commands(&many),
            Err(AutomationError::TooManyAllowedCommands { .. })
        ));
    }
}
