//! OT's allowed-command format (plan 01a2804e): what an automation's `allowedCommands` entry matches,
//! the entry a card's "Allow on every run" scope becomes, and the rewrite of entries saved in the
//! older format.
//!
//! An entry is literal words with one space between them, optionally followed by a last word `*`
//! ([`check_allowed_commands`] refuses anything else). Without the `*` it matches exactly that
//! command; with it, that command alone or followed by any arguments. Matching is by whole words,
//! so `ls *` matches `ls` and `ls -la` but never `lsof`. There are no other wildcards.
//!
//! A compound command is split at `&&`, `||`, `;`, `|`, `&` and line breaks outside quotes, and is
//! allowed only when every part matches some entry. A command that holds a substitution (`$(…)`,
//! a backtick, `<(…)` or `>(…)`) or a redirection other than `N>&M` or `>&M` never matches: either would
//! run or write something no entry names.

use ot_domain::{RuleKind, RuleSpec};

use crate::{AutomationError, check_allowed_commands};

/// The last word of an entry that matches any arguments, or none.
pub const ANY_ARGUMENTS: &str = "*";

/// Whether `entry` allows `part`, one simple command (no operator). `part`'s words are compared
/// as written, quotes included, with runs of blanks between them read as one space.
#[must_use]
pub fn entry_matches(entry: &str, part: &str) -> bool {
    let Some(words) = words_of(part) else {
        return false;
    };
    let command = words.join(" ");
    match entry.strip_suffix(" *") {
        Some(stem) if !stem.is_empty() => {
            command == stem
                || command
                    .strip_prefix(stem)
                    .is_some_and(|rest| rest.starts_with(' '))
        }
        _ => command == entry,
    }
}

/// Whether `entries` allow `command`: it is split into its simple commands, and each must match
/// some entry (see the module docs). An empty command, an unclosed quote, a substitution or a
/// file redirection is never allowed.
#[must_use]
pub fn command_matches(entries: &[String], command: &str) -> bool {
    let Some(parts) = split_command(command) else {
        return false;
    };
    !parts.is_empty()
        && parts
            .iter()
            .all(|part| entries.iter().any(|entry| entry_matches(entry, part)))
}

/// The simple commands of `command`, split at unquoted `&&`, `||`, `;`, `|`, `&` and line breaks,
/// each trimmed, empty ones left out. None when it cannot be trusted: an unclosed quote, a
/// substitution, or a redirection that is not `N>&M`.
fn split_command(command: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = command.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut single = false;
    let mut double = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if single {
            single = c != '\'';
            current.push(c);
            i += 1;
            continue;
        }
        match c {
            '\\' => {
                current.push(c);
                if let Some(escaped) = next {
                    current.push(escaped);
                    i += 1;
                }
            }
            '`' => return None,
            '$' if next == Some('(') => return None,
            '"' => {
                double = !double;
                current.push(c);
            }
            _ if double => current.push(c),
            '\'' => {
                single = true;
                current.push(c);
            }
            '<' | '>' if next == Some('(') => return None,
            '<' => return None,
            '>' => {
                // Only a file-descriptor duplication such as `2>&1` or `>&2` writes no file.
                let fd_after = chars.get(i + 2).is_some_and(char::is_ascii_digit);
                if !(next == Some('&') && fd_after) {
                    return None;
                }
                current.extend([c, '&', chars[i + 2]]);
                i += 3;
                continue;
            }
            ';' | '\n' | '\r' | '&' | '|' => {
                parts.push(std::mem::take(&mut current));
                if matches!((c, next), ('&', Some('&')) | ('|', Some('|'))) {
                    i += 1;
                }
            }
            _ => current.push(c),
        }
        i += 1;
    }
    if single || double {
        return None;
    }
    parts.push(current);
    Some(
        parts
            .into_iter()
            .map(|part| part.trim().to_owned())
            .filter(|part| !part.is_empty())
            .collect(),
    )
}

/// The words of one simple command as written, split at blanks outside quotes. None when a quote
/// is not closed.
fn words_of(part: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut escaped = false;
    for c in part.chars() {
        if escaped {
            word.push(c);
            escaped = false;
            continue;
        }
        match (quote, c) {
            (Some(q), _) if c == q => {
                quote = None;
                word.push(c);
            }
            (Some('"'), '\\') | (None, '\\') => {
                escaped = true;
                word.push(c);
            }
            (Some(_), _) => word.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.push(c);
            }
            (None, _) if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            (None, _) => word.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

/// The `allowedCommands` entry a card's scope becomes: an exact command is itself, a prefix
/// (`pnpm run social:x-post`) and a command family (`cargo test`) are their words followed by
/// ` *`. None for a rule that is not a shell command (a file, site or tool input). An entry
/// [`check_allowed_commands`] refuses is an error carrying its reason, and so is an exact command
/// whose last word is `*`, which as an entry would allow any arguments.
#[must_use]
pub fn entry_for_rule(spec: &RuleSpec) -> Option<Result<String, AutomationError>> {
    let entry = match spec.kind {
        RuleKind::ExactCommand => {
            if spec.value == ANY_ARGUMENTS || spec.value.ends_with(" *") {
                return Some(Err(AutomationError::BadAllowedCommand {
                    command: spec.value.clone(),
                    reason: "its last word `*` would allow any arguments, not this exact command"
                        .to_owned(),
                }));
            }
            spec.value.clone()
        }
        RuleKind::Prefix | RuleKind::Command => format!("{} {ANY_ARGUMENTS}", spec.value),
        RuleKind::Target | RuleKind::Input | RuleKind::Folder | RuleKind::Site => return None,
    };
    Some(check_allowed_commands(std::slice::from_ref(&entry)).map(|()| entry))
}

/// An entry saved before OT's format, in that format: blanks between words become one space, a
/// trailing `:*` or a `*` glued to the last word becomes a last word `*` (`git diff:*` and
/// `git diff*` become `git diff *`), and an entry already in the format is kept as it is. None
/// when the result is still refused (a `*` inside a word, a shell operator, a launcher): it
/// cannot be rewritten and is dropped.
#[must_use]
pub fn migrate_allowed_command(entry: &str) -> Option<String> {
    let spaced: Vec<&str> = entry.split(' ').filter(|word| !word.is_empty()).collect();
    let mut rewritten = spaced.join(" ");
    if let Some(stem) = rewritten
        .strip_suffix(":*")
        .or_else(|| rewritten.strip_suffix('*'))
    {
        let stem = stem.trim_end();
        if !stem.is_empty() {
            rewritten = format!("{stem} {ANY_ARGUMENTS}");
        }
    }
    check_allowed_commands(std::slice::from_ref(&rewritten))
        .is_ok()
        .then_some(rewritten)
}

/// A whole saved list rewritten with [`migrate_allowed_command`], in order and without
/// duplicates, and the entries that were dropped.
#[must_use]
pub fn migrate_allowed_commands(entries: &[String]) -> (Vec<String>, Vec<String>) {
    let mut kept: Vec<String> = Vec::new();
    let mut dropped = Vec::new();
    for entry in entries {
        match migrate_allowed_command(entry) {
            Some(rewritten) => {
                if !kept.contains(&rewritten) {
                    kept.push(rewritten);
                }
            }
            None => dropped.push(entry.clone()),
        }
    }
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|e| (*e).to_owned()).collect()
    }

    #[test]
    fn an_entry_matches_by_whole_words() {
        // A last `*` matches the bare command and any arguments.
        assert!(entry_matches("ls *", "ls"));
        assert!(entry_matches("ls *", "ls -la /tmp"));
        assert!(entry_matches("ls *", "ls   -la"));
        // Matching stops at a word boundary.
        assert!(!entry_matches("ls *", "lsof"));
        assert!(!entry_matches("ls *", "lsof -i"));
        assert!(!entry_matches(
            "pnpm run social:x-post *",
            "pnpm run social:x-posts"
        ));
        assert!(entry_matches(
            "pnpm run social:x-post *",
            "pnpm run social:x-post --dry-run"
        ));
        // Without it, only the command itself.
        assert!(entry_matches("git status", "git status"));
        assert!(entry_matches("git status", "  git  status "));
        assert!(!entry_matches("git status", "git status -s"));
        assert!(!entry_matches("git status", "git"));
        // `*` is no wildcard anywhere else, and words are compared as written.
        assert!(!entry_matches("git log", "git log *"));
        assert!(entry_matches("git log *", "git log \"a b\""));
        assert!(!entry_matches("git log *", "FOO=1 git log"));
        assert!(!entry_matches("*", "ls"));
        assert!(!entry_matches(" *", "ls"));
        // A quote that is not closed is never matched.
        assert!(!entry_matches("echo *", "echo \"a"));
    }

    #[test]
    fn every_part_of_a_compound_command_must_be_allowed() {
        let entries = list(&["git status", "git log *", "cargo test *"]);
        assert!(command_matches(&entries, "git status"));
        assert!(command_matches(&entries, "git status && git log -1"));
        assert!(command_matches(
            &entries,
            "git status; git log -1 || git status"
        ));
        assert!(command_matches(&entries, "git log | git status"));
        assert!(command_matches(&entries, "git status\ngit log --oneline"));
        assert!(command_matches(&entries, "git status & git log"));
        assert!(command_matches(&entries, "cargo test 2>&1 | git status"));
        assert!(command_matches(&entries, "git log >&2"));
        assert!(command_matches(&entries, "git status;"));
        assert!(!command_matches(&entries, "git status && rm -rf /"));
        assert!(!command_matches(&entries, "git status; curl x"));
        assert!(!command_matches(&entries, "git log | sh"));
        assert!(!command_matches(&entries, "git status\nrm x"));
        assert!(!command_matches(&entries, ""));
        assert!(!command_matches(&entries, " ; "));
        assert!(!command_matches(&[], "git status"));
        // An operator inside quotes does not split the command.
        assert!(command_matches(&entries, "git log --grep \"a; b && c\""));
        assert!(command_matches(&entries, "git log --grep 'a | rm x'"));
        assert!(!command_matches(&entries, "git log --grep \"a"));
    }

    #[test]
    fn a_substitution_or_a_file_redirection_never_matches() {
        let entries = list(&["git log *", "echo *"]);
        for command in [
            "git log $(whoami)",
            "git log `whoami`",
            "git log \"$(whoami)\"",
            "git log \"`whoami`\"",
            "echo <(cat /etc/passwd)",
            "echo >(tee x)",
            "git log > out.txt",
            "git log >> out.txt",
            "git log < in.txt",
            "git log 2> err.txt",
            "echo x <<EOF",
        ] {
            assert!(!command_matches(&entries, command), "{command:?}");
        }
        // Inside single quotes these are literal text.
        assert!(command_matches(&entries, "echo '$(whoami) `x` > y'"));
    }

    fn spec(kind: RuleKind, value: &str) -> RuleSpec {
        RuleSpec {
            tool: "Bash".to_owned(),
            kind,
            value: value.to_owned(),
        }
    }

    fn reason(result: Option<Result<String, AutomationError>>) -> String {
        match result {
            Some(Err(AutomationError::BadAllowedCommand { reason, .. })) => reason,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_scope_maps_to_an_entry() {
        assert_eq!(
            entry_for_rule(&spec(RuleKind::Command, "cargo test")),
            Some(Ok("cargo test *".to_owned()))
        );
        assert_eq!(
            entry_for_rule(&spec(RuleKind::Prefix, "pnpm run social:x-post")),
            Some(Ok("pnpm run social:x-post *".to_owned()))
        );
        assert_eq!(
            entry_for_rule(&spec(RuleKind::ExactCommand, "git push origin main")),
            Some(Ok("git push origin main".to_owned()))
        );
        // The entry matches what the scope did.
        let family = entry_for_rule(&spec(RuleKind::Command, "cargo test"))
            .and_then(Result::ok)
            .unwrap_or_default();
        assert!(command_matches(&[family], "cargo test -p ot-automation"));
        for (kind, value) in [
            (RuleKind::Target, "/w/a.rs"),
            (RuleKind::Folder, "/w/src"),
            (RuleKind::Site, "x.com"),
            (RuleKind::Input, "{}"),
        ] {
            assert_eq!(entry_for_rule(&spec(kind, value)), None, "{kind:?}");
        }
    }

    #[test]
    fn a_refused_scope_carries_the_checks_reason() {
        assert!(
            reason(entry_for_rule(&spec(
                RuleKind::ExactCommand,
                "pnpm run build && pnpm run test"
            )))
            .contains("shell operator")
        );
        assert!(
            reason(entry_for_rule(&spec(
                RuleKind::ExactCommand,
                "env FOO=1 pnpm run build"
            )))
            .contains("launcher")
        );
        assert!(
            reason(entry_for_rule(&spec(
                RuleKind::ExactCommand,
                "git commit -m \u{201C}x\u{201D}"
            )))
            .contains("curly quote")
        );
        // An exact command ending in a shell glob would widen to any arguments.
        assert!(
            reason(entry_for_rule(&spec(RuleKind::ExactCommand, "ls *"))).contains("last word")
        );
        assert!(reason(entry_for_rule(&spec(RuleKind::ExactCommand, "ls *.rs"))).contains('*'));
    }

    #[test]
    fn saved_entries_are_rewritten_or_dropped() {
        assert_eq!(
            migrate_allowed_command("git diff:*"),
            Some("git diff *".to_owned())
        );
        assert_eq!(
            migrate_allowed_command("pnpm run social:x-post:*"),
            Some("pnpm run social:x-post *".to_owned())
        );
        assert_eq!(
            migrate_allowed_command("git diff *"),
            Some("git diff *".to_owned())
        );
        assert_eq!(
            migrate_allowed_command("git status"),
            Some("git status".to_owned())
        );
        assert_eq!(
            migrate_allowed_command("git log*"),
            Some("git log *".to_owned())
        );
        assert_eq!(
            migrate_allowed_command("git  log   *"),
            Some("git log *".to_owned())
        );
        assert_eq!(migrate_allowed_command("git log * --oneline"), None);
        assert_eq!(migrate_allowed_command("ls *.rs"), None);
        assert_eq!(migrate_allowed_command(":*"), None);
        assert_eq!(migrate_allowed_command("pnpm run x; echo $?"), None);
        assert_eq!(migrate_allowed_command("bash:*"), None);
        // An entry in the format is a fixed point, so running the rewrite again changes nothing.
        let (kept, dropped) = migrate_allowed_commands(&list(&[
            "git diff:*",
            "git diff *",
            "git status",
            "git log * --oneline",
        ]));
        assert_eq!(kept, list(&["git diff *", "git status"]));
        assert_eq!(dropped, list(&["git log * --oneline"]));
        assert_eq!(migrate_allowed_commands(&kept), (kept.clone(), Vec::new()));
    }
}
