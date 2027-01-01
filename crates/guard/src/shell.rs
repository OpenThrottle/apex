//! Just enough of a shell command line to judge it: its simple commands and their words.
//!
//! This is not a shell. It splits at unquoted `&&`, `||`, `;`, `|`, `&`, `(`, `)` and line
//! breaks, removes quotes, drops heredoc bodies and comments, and keeps redirection targets apart
//! from arguments. A word that holds a command substitution (`$(…)`, a backtick, `<(…)`) is
//! marked [`Word::dynamic`]: what it stands for is only known when it runs, so it is never matched.

/// One word of a simple command, quotes removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Word {
    pub text: String,
    /// Some or all of it was inside quotes.
    pub quoted: bool,
    /// It holds a command substitution, so its value is unknown.
    pub dynamic: bool,
}

/// One simple command: its words in order, and the files its redirections name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Command {
    pub words: Vec<Word>,
    pub redirects: Vec<Word>,
}

/// What the next finished word is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Argument,
    /// The file of a redirection (`> f`, `< f`).
    Redirect,
    /// The text of a here-string (`<<< text`), not a file.
    Skip,
    /// A heredoc's delimiter; `true` when it was `<<-` (leading tabs stripped).
    Heredoc(bool),
}

struct Parser {
    commands: Vec<Command>,
    current: Command,
    text: String,
    quoted: bool,
    dynamic: bool,
    has_word: bool,
    next: Next,
    heredocs: Vec<(String, bool)>,
}

impl Parser {
    fn finish_word(&mut self) {
        if !self.has_word {
            return;
        }
        let word = Word {
            text: std::mem::take(&mut self.text),
            quoted: self.quoted,
            dynamic: self.dynamic,
        };
        self.quoted = false;
        self.dynamic = false;
        self.has_word = false;
        match std::mem::replace(&mut self.next, Next::Argument) {
            Next::Argument => self.current.words.push(word),
            Next::Redirect => self.current.redirects.push(word),
            Next::Skip => {}
            Next::Heredoc(strip) => self.heredocs.push((word.text, strip)),
        }
    }

    fn finish_command(&mut self) {
        self.finish_word();
        self.next = Next::Argument;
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

/// The index just past the `)` that closes the `(` before `start`, counting nesting and skipping
/// quoted text; the end of `chars` when it is never closed.
pub(crate) fn close_paren(chars: &[char], start: usize) -> usize {
    let mut depth = 1;
    let mut i = start;
    let mut quote: Option<char> = None;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {
                if c == '\\' {
                    i += 1;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => i += 1,
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        return i + 1;
                    }
                }
                _ => {}
            },
        }
        i += 1;
    }
    chars.len()
}

/// The simple commands of `line`.
pub(crate) fn parse(line: &str) -> Vec<Command> {
    read(line).0
}

/// The commands of a script, and the script without its heredoc bodies.
pub(crate) fn read(line: &str) -> (Vec<Command>, String) {
    let mut rest = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut p = Parser {
        commands: Vec::new(),
        current: Command::default(),
        text: String::new(),
        quoted: false,
        dynamic: false,
        has_word: false,
        next: Next::Argument,
        heredocs: Vec::new(),
    };
    let (mut i, mut kept) = (0, 0);
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            ' ' | '\t' => p.finish_word(),
            '\n' | '\r' => {
                p.finish_command();
                if c == '\r' && next == Some('\n') {
                    i += 1;
                }
                rest.extend(&chars[kept..=i]);
                i = skip_heredocs(&chars, i + 1, &mut p.heredocs);
                kept = i;
                continue;
            }
            '#' if !p.has_word => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '\\' => {
                match next {
                    Some('\n') => {}
                    Some(escaped) => p.push(escaped),
                    None => {}
                }
                i += 2;
                continue;
            }
            '\'' => {
                p.quoted = true;
                p.has_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    p.text.push(chars[i]);
                    i += 1;
                }
            }
            '"' => {
                p.quoted = true;
                p.has_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    match chars[i] {
                        '\\' if matches!(chars.get(i + 1), Some('"' | '\\' | '$' | '`')) => {
                            p.text.push(chars[i + 1]);
                            i += 1;
                        }
                        '`' => {
                            p.dynamic = true;
                            i += 1;
                            while i < chars.len() && chars[i] != '`' {
                                i += 1;
                            }
                        }
                        '$' if chars.get(i + 1) == Some(&'(') => {
                            p.dynamic = true;
                            i = close_paren(&chars, i + 2) - 1;
                        }
                        other => p.text.push(other),
                    }
                    i += 1;
                }
            }
            '`' => {
                p.dynamic = true;
                p.has_word = true;
                i += 1;
                while i < chars.len() && chars[i] != '`' {
                    i += 1;
                }
            }
            '$' if next == Some('(') => {
                p.dynamic = true;
                p.has_word = true;
                i = close_paren(&chars, i + 2);
                continue;
            }
            '<' | '>' if next == Some('(') => {
                p.finish_word();
                p.dynamic = true;
                p.has_word = true;
                i = close_paren(&chars, i + 2);
                continue;
            }
            '<' | '>' => {
                // A file-descriptor number written right before it (`2>`) is no argument.
                if p.has_word && !p.quoted && p.text.chars().all(|d| d.is_ascii_digit()) {
                    p.text.clear();
                    p.has_word = false;
                }
                p.finish_word();
                if c == '<' && next == Some('<') {
                    if chars.get(i + 2) == Some(&'<') {
                        p.next = Next::Skip;
                        i += 3;
                    } else if chars.get(i + 2) == Some(&'-') {
                        p.next = Next::Heredoc(true);
                        i += 3;
                    } else {
                        p.next = Next::Heredoc(false);
                        i += 2;
                    }
                    continue;
                }
                if next == Some('&') {
                    // `>&2`, `<&0`, `>&-`: a descriptor, no file.
                    i += 2;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') {
                        i += 1;
                    }
                    continue;
                }
                p.next = Next::Redirect;
                if matches!(next, Some('>' | '|')) {
                    i += 1;
                }
            }
            '&' if next == Some('>') => {
                p.finish_word();
                p.next = Next::Redirect;
                i += if chars.get(i + 2) == Some(&'>') { 3 } else { 2 };
                continue;
            }
            ';' | '&' | '|' | '(' | ')' => {
                p.finish_command();
                if matches!(
                    (c, next),
                    ('&', Some('&')) | ('|', Some('|' | '&')) | (';', Some(';'))
                ) {
                    i += 1;
                }
            }
            other => p.push(other),
        }
        i += 1;
    }
    p.finish_command();
    rest.extend(&chars[kept.min(chars.len())..]);
    (p.commands, rest)
}

/// Skip the bodies of the heredocs started on the line before `start`; the index of the first
/// character after them.
fn skip_heredocs(chars: &[char], start: usize, heredocs: &mut Vec<(String, bool)>) -> usize {
    let mut i = start;
    for (delimiter, strip_tabs) in heredocs.drain(..) {
        while i < chars.len() {
            let end = chars[i..]
                .iter()
                .position(|&c| c == '\n')
                .map_or(chars.len(), |n| i + n);
            let line: String = chars[i..end].iter().collect();
            let line = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                line.as_str()
            };
            let done = line.trim_end_matches('\r') == delimiter;
            i = end + 1;
            if done {
                break;
            }
        }
    }
    i.min(chars.len())
}

/// Words that only change how the command after them runs.
const PREFIXES: &[&str] = &[
    "command", "exec", "nohup", "time", "builtin", "!", "{", "}", "then", "do", "else", "if",
    "elif", "while", "until",
];

/// Whether `text` is a `NAME=value` assignment.
pub(crate) fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| {
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The program `command` runs (its file name, as `sudo` for `/usr/bin/sudo`) and the words after
/// it, past `NAME=value` assignments, `env` and its options, and words such as `command` or
/// `nohup`. None when there is none, or it is only known at run time.
pub(crate) fn program(command: &Command) -> Option<(&str, &[Word])> {
    let words = &command.words;
    let mut i = 0;
    while let Some(word) = words.get(i) {
        if word.dynamic {
            return None;
        }
        let text = word.text.as_str();
        if is_assignment(text) || PREFIXES.contains(&text) {
            i += 1;
            continue;
        }
        let name = text.rsplit('/').next().unwrap_or(text);
        if name == "env" {
            i += 1;
            while let Some(option) = words.get(i) {
                let option = option.text.as_str();
                if option == "-u" || option == "-C" || option == "-S" {
                    i += 2;
                } else if option.starts_with('-') || is_assignment(option) {
                    i += 1;
                } else {
                    break;
                }
            }
            continue;
        }
        return Some((name, &words[i + 1..]));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(line: &str) -> Vec<Vec<String>> {
        parse(line)
            .into_iter()
            .map(|c| c.words.into_iter().map(|w| w.text).collect())
            .collect()
    }

    #[test]
    fn splits_at_operators_outside_quotes() {
        assert_eq!(
            texts("cd x && cat 'a b' | grep \"c;d\"; echo e || f & (g)"),
            vec![
                vec!["cd", "x"],
                vec!["cat", "a b"],
                vec!["grep", "c;d"],
                vec!["echo", "e"],
                vec!["f"],
                vec!["g"],
            ]
        );
    }

    #[test]
    fn keeps_redirection_targets_apart_and_drops_descriptors() {
        let commands = parse("cat < ~/.ssh/id 2>&1 > out.txt");
        assert_eq!(commands.len(), 1);
        let words: Vec<_> = commands[0].words.iter().map(|w| w.text.as_str()).collect();
        let redirects: Vec<_> = commands[0]
            .redirects
            .iter()
            .map(|w| w.text.as_str())
            .collect();
        assert_eq!(words, ["cat"]);
        assert_eq!(redirects, ["~/.ssh/id", "out.txt"]);
    }

    #[test]
    fn drops_heredoc_bodies_and_comments() {
        assert_eq!(
            texts("cat > f <<'EOF'\nsudo rm -rf /\n.env\nEOF\necho done # sudo"),
            vec![vec!["cat"], vec!["echo", "done"]]
        );
        assert_eq!(
            texts("cat <<-END\n\tsudo x\n\tEND\nls"),
            vec![vec!["cat"], vec!["ls"]]
        );
    }

    #[test]
    fn marks_substitutions_dynamic() {
        let commands = parse("cat $(echo ~/.ssh/id) \"x`y`\" plain");
        let words = &commands[0].words;
        assert_eq!(words.len(), 4);
        assert!(words[1].dynamic && words[2].dynamic);
        assert!(!words[3].dynamic);
    }

    #[test]
    fn finds_the_program_past_assignments_and_env() {
        let commands = parse("FOO=1 env -i BAR=2 /usr/bin/sudo ls");
        let (name, rest) = program(&commands[0]).expect("a program");
        assert_eq!(name, "sudo");
        assert_eq!(rest[0].text, "ls");
        let quoted = parse("LIST=\"sudo zzx\"");
        assert_eq!(program(&quoted[0]), None);
    }
}
