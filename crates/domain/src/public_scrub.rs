//! Scrubbing text an agent wrote before it may be published (OT plan 01a2d21b): secrets, paths,
//! URLs, email addresses, mentions, and the names of the user and of their work. It would rather
//! mask a harmless word.

use crate::secret_shape::redact;

/// What the user would not want published.
#[derive(Clone, Debug, Default)]
pub struct PrivateTerms {
    /// The home folder.
    pub home: String,
    /// Registered folders and remotes, masked wherever they appear.
    pub places: Vec<String>,
    /// People, repositories, projects and folders, masked as whole words in any case.
    pub names: Vec<String>,
}

const PATH: &str = "[path]";
const URL: &str = "[url]";
const EMAIL: &str = "[email]";
const NAME: &str = "[name]";

/// Names that are OpenThrottle's own: public, and what the report is about.
const PUBLIC: &[&str] = &[
    "openthrottle",
    "apex",
    "general",
    "ot",
    "otd",
    "ot-mcp",
    "ot-app",
];

/// `text` with everything in `private` and everything shaped like a secret, path, address or
/// mention taken out.
#[must_use]
pub fn scrub_public(text: &str, private: &PrivateTerms) -> String {
    let mut text = text.to_owned();
    let mut places: Vec<&str> = private.places.iter().map(|p| p.trim()).collect();
    places.retain(|place| place.len() > 3);
    places.sort_by_key(|place| std::cmp::Reverse(place.len()));
    for place in places {
        text = text.replace(place, PATH);
    }
    let text = text
        .split('\n')
        .map(|line| {
            line.split(' ')
                .map(|word| scrub_word(word, &private.home))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let text = redact(&text, &private.home);
    quiet_mentions(&mask_names(&text, &private.names))
}

/// A whole word that is a URL, a remote, an email address or a path.
fn scrub_word(word: &str, home: &str) -> String {
    const AROUND: &[char] = &[
        '"', '\'', '`', ',', ';', ':', '(', ')', '<', '>', '.', '!', '?',
    ];
    let bare = word.trim_matches(AROUND);
    // `key=/some/path`: judge the value.
    let value = bare.rsplit_once('=').map_or(bare, |(_, value)| value);
    let value = value.trim_matches(AROUND);
    let mask = if value.contains("://") || is_scp_remote(value) {
        URL
    } else if is_email(value) {
        EMAIL
    } else if is_path(value, home) {
        PATH
    } else {
        return word.to_owned();
    };
    word.replacen(value, mask, 1)
}

/// `user@host:path`, as git remotes are written.
fn is_scp_remote(word: &str) -> bool {
    word.split_once('@').is_some_and(|(user, rest)| {
        !user.is_empty()
            && rest
                .split_once(':')
                .is_some_and(|(host, path)| host.contains('.') && !path.is_empty())
    })
}

fn is_email(word: &str) -> bool {
    word.split_once('@').is_some_and(|(local, host)| {
        !local.is_empty()
            && host
                .split_once('.')
                .is_some_and(|(name, rest)| !name.is_empty() && !rest.is_empty())
    })
}

/// An absolute or home path. A lone `/command` is not one.
fn is_path(word: &str, home: &str) -> bool {
    let absolute = word
        .strip_prefix('/')
        .is_some_and(|rest| rest.contains('/'));
    let windows = word.get(1..3) == Some(":\\");
    absolute || windows || word.starts_with("~/") || (home.len() > 1 && word.contains(home))
}

/// `text` with every whole-word occurrence of a name, in any case, masked.
fn mask_names(text: &str, names: &[String]) -> String {
    let mut names: Vec<Vec<char>> = names
        .iter()
        .map(|name| name.trim())
        .filter(|name| name.chars().count() >= 3)
        .filter(|name| {
            !PUBLIC
                .iter()
                .any(|public| name.eq_ignore_ascii_case(public))
        })
        .map(|name| name.chars().map(lower).collect())
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let chars: Vec<char> = text.chars().collect();
    let boundary = |at: Option<&char>| at.is_none_or(|c| !c.is_alphanumeric());
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < chars.len() {
        let found = boundary(at.checked_sub(1).and_then(|before| chars.get(before)))
            .then(|| {
                names.iter().find(|name| {
                    let end = at + name.len();
                    chars
                        .get(at..end)
                        .is_some_and(|part| part.iter().map(|c| lower(*c)).eq(name.iter().copied()))
                        && boundary(chars.get(end))
                })
            })
            .flatten();
        match found {
            Some(name) => {
                out.push_str(NAME);
                at += name.len();
            }
            None => {
                out.push(chars[at]);
                at += 1;
            }
        }
    }
    out
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// `@someone` wrapped in backticks, so that filing notifies nobody.
fn quiet_mentions(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let len = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/')))
            .unwrap_or(tail.len());
        let quoted = out.ends_with('`');
        if len > 0 && !quoted {
            out.push_str(&format!("`@{}`", &tail[..len]));
        } else {
            out.push('@');
            out.push_str(&tail[..len]);
        }
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn private() -> PrivateTerms {
        PrivateTerms {
            home: "/Users/pat".to_owned(),
            places: vec![
                "/Volumes/My Work/rocket".to_owned(),
                "github.com/acme/rocket".to_owned(),
            ],
            names: [
                "Pat Example",
                "Pat",
                "acme",
                "rocket",
                "Moon Shot",
                "apex",
                "ot",
            ]
            .map(str::to_owned)
            .to_vec(),
        }
    }

    #[test]
    fn private_things_are_taken_out() {
        let token = "ghp_a1B2c3D4e5F6g7H8i9J0k1L2m3N4";
        for (text, clean) in [
            ("in /Users/pat/code/x now", "in [path] now"),
            (
                "(~/code/x)",
                "(~/code/x)".replace("~/code/x", PATH).as_str(),
            ),
            ("dir=/etc/acme.d/x.", "dir=[path]."),
            ("see /Volumes/My Work/rocket/src", "see [path]/src"),
            ("at github.com/acme/rocket", "at [path]"),
            (
                "clone git@github.com:acme/rocket.git or https://x.io/a",
                "clone [url] or [url]",
            ),
            ("mail pat@example.com, please", "mail [email], please"),
            ("ACME's Rocket and moon shot", "[name]'s [name] and [name]"),
            ("Pat Example asked rocket-ui", "[name] asked [name]-ui"),
            ("ping @octocat and `@types`", "ping `@octocat` and `@types`"),
        ] {
            assert_eq!(scrub_public(text, &private()), clean, "{text}");
        }
        assert!(!scrub_public(&format!("used {token}"), &private()).contains(token));
    }

    #[test]
    fn what_the_report_is_about_stays() {
        let text = "ot plan list and /usage-limits in apex: patience, ot-mcp, general";
        assert_eq!(scrub_public(text, &private()), text);
    }
}
