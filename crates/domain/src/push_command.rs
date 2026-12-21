//! Finding the `git push`es in a shell command an agent asks to run (OT plan 01a29438, P4), so
//! its permission card can name the hooks they would run. This only informs the card: it answers
//! nothing, so a push it misses (`sh -c "git push"`, an alias, a script) just gets no line.

/// One `git push` in a command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PushCommand {
    /// The folders the line moves through to reach it (`cd a && git -C b push` is `a`, `b`), each
    /// relative to the one before; empty when it runs where the line does.
    pub folders: Vec<String>,
    /// `--no-verify`: `pre-push` is skipped.
    pub no_verify: bool,
}

/// The words of each command of `line`, quotes removed.
fn segments(line: &str) -> Vec<Vec<String>> {
    let mut all = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut word: Option<String> = None;
    let mut quote: Option<char> = None;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('"') | None, '\\') => {
                if let Some(next) = chars.next()
                    && next != '\n'
                {
                    word.get_or_insert_default().push(next);
                }
            }
            (Some(_), _) => word.get_or_insert_default().push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ' ' | '\t') => words.extend(word.take()),
            (None, ';' | '&' | '|' | '\n' | '(' | ')' | '`') => {
                words.extend(word.take());
                all.push(std::mem::take(&mut words));
            }
            (None, _) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    all.push(words);
    all
}

/// Whether `word` is a `NAME=value` prefix.
fn assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// Every `git push` of `line`, in order.
#[must_use]
pub fn git_pushes(line: &str) -> Vec<PushCommand> {
    let mut pushes = Vec::new();
    let mut moved: Vec<String> = Vec::new();
    for segment in segments(line) {
        let mut words = segment.iter().map(String::as_str).skip_while(|word| {
            assignment(word)
                || matches!(
                    *word,
                    "env"
                        | "command"
                        | "time"
                        | "nohup"
                        | "then"
                        | "do"
                        | "else"
                        | "if"
                        | "!"
                        | "{"
                )
        });
        let Some(program) = words.next() else {
            continue;
        };
        if program == "cd" {
            moved.extend(words.next().map(str::to_owned));
            continue;
        }
        if program.rsplit('/').next() != Some("git") {
            continue;
        }
        let mut folders = moved.clone();
        while let Some(word) = words.next() {
            match word {
                "-C" => folders.extend(words.next().map(str::to_owned)),
                "-c" | "--git-dir" | "--work-tree" | "--namespace" | "--config-env" => {
                    words.next();
                }
                "push" => {
                    pushes.push(PushCommand {
                        folders,
                        no_verify: words.any(|word| word == "--no-verify"),
                    });
                    break;
                }
                option if option.starts_with('-') => {}
                _ => break,
            }
        }
    }
    pushes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folders(line: &str) -> Vec<Vec<String>> {
        git_pushes(line).into_iter().map(|p| p.folders).collect()
    }

    #[test]
    fn a_push_is_found_however_it_is_written() {
        for line in [
            "git push",
            "git push --force-with-lease origin HEAD",
            "/usr/bin/git push",
            "GIT_SSH_COMMAND=\"ssh -v\" git push",
            "env A=1 git -c push.default=current push",
            "git commit -m x && git push 2>&1 | tail -1",
            "if true; then git push; fi",
            "echo $(git push)",
        ] {
            assert_eq!(git_pushes(line).len(), 1, "{line}");
        }
    }

    #[test]
    fn other_commands_are_not_pushes() {
        for line in [
            "git status",
            "git stash push",
            "git commit -m 'then git push'",
            "echo git push",
            "cargo push",
            "git log --grep push",
        ] {
            assert!(git_pushes(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn the_folders_and_no_verify_are_read() {
        assert_eq!(folders("cd a && git -C 'b c' push"), [["a", "b c"]]);
        assert!(git_pushes("git push --no-verify")[0].no_verify);
        assert!(!git_pushes("git push")[0].no_verify);
    }
}
