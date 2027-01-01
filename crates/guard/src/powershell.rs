//! A command line of PowerShell or `cmd`, read into the same simple commands as a POSIX shell's
//! ([`crate::shell`]), under the names the rules know: `Remove-Item -Recurse x` and `rd /s x` both
//! come out as `rm -r x`.
//!
//! Like the other reader this is not a shell, and for the same reason: it finds plain mistakes.
//! The two languages are read by one reader, since a tool's name often does not say which it runs.

use crate::shell::{self, Command, Word};

/// How deep a command line inside a command line (`powershell -Command "…"`) is followed.
const MAX_DEPTH: usize = 4;

/// The simple commands of `line`.
pub(crate) fn parse(line: &str) -> Vec<Command> {
    parse_at(line, 0)
}

fn parse_at(line: &str, depth: usize) -> Vec<Command> {
    let mut commands = Vec::new();
    for command in split(line) {
        match nested(&command).filter(|_| depth < MAX_DEPTH) {
            Some(Nested::Windows(line)) => commands.extend(parse_at(&line, depth + 1)),
            Some(Nested::Posix(line)) => commands.extend(shell::parse(&line)),
            None => commands.push(translate(command)),
        }
    }
    commands
}

#[derive(Default)]
struct Reader {
    commands: Vec<Command>,
    current: Command,
    text: String,
    quoted: bool,
    dynamic: bool,
    has_word: bool,
    redirect: bool,
}

impl Reader {
    fn finish_word(&mut self) {
        if !std::mem::take(&mut self.has_word) {
            return;
        }
        let word = Word {
            text: std::mem::take(&mut self.text),
            quoted: std::mem::take(&mut self.quoted),
            dynamic: std::mem::take(&mut self.dynamic),
        };
        if std::mem::take(&mut self.redirect) {
            self.current.redirects.push(word);
        } else {
            self.current.words.push(word);
        }
    }

    fn finish_command(&mut self) {
        self.finish_word();
        self.redirect = false;
        let command = std::mem::take(&mut self.current);
        if !command.words.is_empty() || !command.redirects.is_empty() {
            self.commands.push(command);
        }
    }

    fn push(&mut self, c: char) {
        self.text.push(c);
        self.has_word = true;
    }
}

/// The simple commands as written. A comma separates words too: `Remove-Item a, b` names two paths.
fn split(line: &str) -> Vec<Command> {
    let chars: Vec<char> = line.chars().collect();
    let mut r = Reader::default();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        match c {
            ' ' | '\t' | ',' => r.finish_word(),
            '\n' | '\r' | ';' | '|' | '(' | ')' | '{' | '}' => r.finish_command(),
            // `a && b`, and `a & b` of `cmd`. PowerShell's own `& program` starts a command too.
            '&' => r.finish_command(),
            '#' if !r.has_word => {
                while chars.get(i + 1).is_some_and(|c| *c != '\n') {
                    i += 1;
                }
            }
            // Both escape: PowerShell's, also at the end of a line, and `cmd`'s.
            '`' | '^' => {
                match next {
                    Some('\n') | None => {}
                    Some('\r') => i += 1,
                    Some(escaped) => r.push(escaped),
                }
                i += 1;
            }
            '\'' => {
                r.quoted = true;
                r.has_word = true;
                i += 1;
                while let Some(&c) = chars.get(i) {
                    if c == '\'' {
                        // Two are one in the text.
                        if chars.get(i + 1) != Some(&'\'') {
                            break;
                        }
                        i += 1;
                    }
                    r.text.push(c);
                    i += 1;
                }
            }
            '"' => {
                r.quoted = true;
                r.has_word = true;
                i += 1;
                while let Some(&c) = chars.get(i) {
                    match (c, chars.get(i + 1)) {
                        ('"', Some('"')) => {
                            r.text.push('"');
                            i += 1;
                        }
                        ('"', _) => break,
                        ('`', Some(escaped)) => {
                            r.text.push(*escaped);
                            i += 1;
                        }
                        ('$', Some('(')) => {
                            r.dynamic = true;
                            i = shell::close_paren(&chars, i + 2) - 1;
                        }
                        _ => r.text.push(c),
                    }
                    i += 1;
                }
            }
            '$' | '@' if next == Some('(') => {
                r.dynamic = true;
                r.has_word = true;
                i = shell::close_paren(&chars, i + 2);
                continue;
            }
            '<' | '>' => {
                // The number of a stream (`2>`), or `*` for all, is no argument.
                if !r.quoted && r.text.chars().all(|c| c.is_ascii_digit() || c == '*') {
                    r.text.clear();
                    r.has_word = false;
                }
                r.finish_word();
                if next == Some('>') {
                    i += 1;
                }
                if chars.get(i + 1) == Some(&'&') {
                    // `2>&1`: another stream, no file.
                    i += 2;
                } else {
                    r.redirect = true;
                }
            }
            other => r.push(other),
        }
        i += 1;
    }
    r.finish_command();
    r.commands
}

/// The name of the program `word`, as the tables here spell it.
fn name_of(word: &Word) -> String {
    let name = word.text.rsplit(['/', '\\']).next().unwrap_or(&word.text);
    let name = name.to_ascii_lowercase();
    for ending in [".exe", ".cmd", ".bat", ".com", ".ps1"] {
        if let Some(name) = name.strip_suffix(ending) {
            return name.to_owned();
        }
    }
    name
}

/// Whether `text` is PowerShell's parameter `whole` (`-recurse`), which may be cut short.
fn is_parameter(text: &str, whole: &str) -> bool {
    let text = text.to_ascii_lowercase();
    // `-Recurse:$true`
    let text = text.split(':').next().unwrap_or_default();
    text.len() > 1 && whole.starts_with(text)
}

enum Nested {
    Windows(String),
    Posix(String),
}

/// The command line `command` hands to another shell, when that is all it does.
fn nested(command: &Command) -> Option<Nested> {
    let (program, args) = command.words.split_first()?;
    let text_from = |from: usize| -> Option<String> {
        let words = args.get(from..).filter(|words| !words.is_empty())?;
        // One known only when it runs says nothing here.
        (!words.iter().any(|word| word.dynamic)).then(|| {
            let words: Vec<&str> = words.iter().map(|word| word.text.as_str()).collect();
            words.join(" ")
        })
    };
    let after = |is: &dyn Fn(&str) -> bool| {
        let at = args.iter().position(|word| is(&word.text))?;
        text_from(at + 1)
    };
    match name_of(program).as_str() {
        "powershell" | "pwsh" => after(&|text| is_parameter(text, "-command"))
            .or_else(|| {
                let first = args.first()?;
                (!first.text.starts_with('-'))
                    .then(|| text_from(0))
                    .flatten()
            })
            .map(Nested::Windows),
        "cmd" => after(&|text| matches!(text.to_ascii_lowercase().as_str(), "/c" | "/k"))
            .map(Nested::Windows),
        "invoke-expression" | "iex" => text_from(0).map(Nested::Windows),
        "bash" | "sh" | "zsh" => {
            after(&|text| text.starts_with('-') && !text.starts_with("--") && text.ends_with('c'))
                .map(Nested::Posix)
        }
        _ => None,
    }
}

/// `command` in the words of the rules: `/` in paths, the home folder as `$HOME`, and the POSIX name
/// of what deletes or asks for another user's rights.
fn translate(mut command: Command) -> Command {
    for word in command.words.iter_mut().chain(&mut command.redirects) {
        word.text = home_variable(&word.text.replace('\\', "/"));
    }
    // `$x = …` runs what is after it.
    if command
        .words
        .first()
        .is_some_and(|word| word.text.starts_with('$'))
        && command.words.get(1).is_some_and(|word| word.text == "=")
    {
        command.words.drain(..2);
    }
    let Some((program, args)) = command.words.split_first_mut() else {
        return command;
    };
    let name = name_of(program);
    let elevated = args.iter().any(|word| {
        let text = word.text.to_ascii_lowercase();
        text.trim_start_matches("-verb:") == "runas"
    });
    match name.as_str() {
        "remove-item" | "ri" | "rm" | "rmdir" | "rd" | "del" | "erase" => {
            "rm".clone_into(&mut program.text);
            for word in args.iter_mut().filter(|word| !word.quoted) {
                let text = word.text.as_str();
                if is_parameter(text, "-recurse") || text.eq_ignore_ascii_case("/s") {
                    "-r".clone_into(&mut word.text);
                } else if is_switch(text) || (text.starts_with('-') && !is_posix_cluster(text)) {
                    // `/q`, `-Force`, `-LiteralPath`: nothing to the rules, whose `r` they may hold.
                    "-f".clone_into(&mut word.text);
                }
            }
        }
        "runas" | "gsudo" | "sudo" => "sudo".clone_into(&mut program.text),
        "start-process" | "start" | "saps" if elevated => "sudo".clone_into(&mut program.text),
        "" => {}
        _ => program.text = name,
    }
    command
}

/// `/q`, `/s`: one letter after a slash is a switch of `cmd`, not a path.
fn is_switch(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next() == Some('/') && chars.next().is_some_and(char::is_alphabetic) && {
        let rest = chars.as_str();
        rest.is_empty() || rest.starts_with(':')
    }
}

/// `-rf`, as a user of both types it.
fn is_posix_cluster(text: &str) -> bool {
    text.len() > 1
        && text
            .chars()
            .skip(1)
            .all(|c| matches!(c, 'r' | 'R' | 'f' | 'v' | 'i'))
}

/// `text` with the ways to write the home folder at its start as `$HOME`.
fn home_variable(text: &str) -> String {
    const HOME: &[&str] = &[
        "$env:userprofile",
        "${env:userprofile}",
        "$env:home",
        "%userprofile%",
        "$home",
        "${home}",
    ];
    for name in HOME {
        if let Some(start) = text.get(..name.len())
            && start.eq_ignore_ascii_case(name)
        {
            return format!("$HOME{}", &text[name.len()..]);
        }
    }
    for (name, place) in [
        ("$env:appdata", "AppData/Roaming"),
        ("%appdata%", "AppData/Roaming"),
        ("$env:localappdata", "AppData/Local"),
        ("%localappdata%", "AppData/Local"),
    ] {
        if let Some(start) = text.get(..name.len())
            && start.eq_ignore_ascii_case(name)
        {
            return format!("$HOME/{place}{}", &text[name.len()..]);
        }
    }
    // Any other `%NAME%` is known when it runs, as `$NAME` is.
    if text.starts_with('%') && text.len() > 1 {
        return format!("${}", &text[1..]);
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(line: &str) -> Vec<String> {
        parse(line)
            .into_iter()
            .map(|c| {
                let words: Vec<String> = c.words.into_iter().map(|w| w.text).collect();
                words.join(" ")
            })
            .collect()
    }

    #[test]
    fn splits_and_unquotes_as_powershell_does() {
        assert_eq!(
            texts(
                "cd x; Get-Content 'it''s' | Select-String \"a`\"b\" # not this\n& 'C:\\a b\\t.exe' 1"
            ),
            ["cd x", "get-content it's", "select-string a\"b", "t 1"]
        );
        assert_eq!(texts("echo a`\n  b"), ["echo a b"]);
        let commands = parse("cat a 2>&1 > out.txt");
        assert_eq!(commands[0].words.len(), 2);
        assert_eq!(commands[0].redirects[0].text, "out.txt");
        assert!(parse("cat $(Get-Item x)")[0].words[1].dynamic);
    }

    #[test]
    fn deleting_is_rm_under_every_name() {
        assert_eq!(
            texts("Remove-Item -Recurse -Force build"),
            ["rm -r -f build"]
        );
        assert_eq!(texts("ri -r a, b"), ["rm -r a b"]);
        assert_eq!(texts("rm -rf a\\b"), ["rm -rf a/b"]);
        assert_eq!(texts("rd /s /q C:\\x"), ["rm -r -f C:/x"]);
        assert_eq!(texts("Remove-Item -LiteralPath a"), ["rm -f a"]);
    }

    #[test]
    fn a_shell_in_a_shell_is_read_too() {
        assert_eq!(
            texts("powershell -NoProfile -Command \"rd -r x\""),
            ["rm -r x"]
        );
        assert_eq!(texts("cmd /c del /s x"), ["rm -r x"]);
        assert_eq!(texts("bash -lc 'rm -r x'"), ["rm -r x"]);
    }

    #[test]
    fn another_users_rights_are_sudo() {
        for line in [
            "Start-Process pwsh -Verb RunAs",
            "saps x -verb:runas",
            "runas /user:admin x",
        ] {
            assert!(texts(line)[0].starts_with("sudo "), "{line}");
        }
        assert_eq!(texts("Start-Process notepad"), ["start-process notepad"]);
    }

    #[test]
    fn the_home_folder_is_known() {
        assert_eq!(
            texts("type $env:USERPROFILE\\.netrc"),
            ["type $HOME/.netrc"]
        );
        assert_eq!(texts("type %userprofile%\\.netrc"), ["type $HOME/.netrc"]);
        assert_eq!(texts("type %OTHER%\\x"), ["type $OTHER%/x"]);
    }
}
