//! What a credential looks like, and masking text that holds one. Pure functions, shared by
//! webhook prompts and `ot triage`.
//!
//! Two levels of confidence:
//! - [`known_key`] names the provider. It is for offering to do something with a pasted key, so it
//!   would rather miss one than be wrong.
//! - [`looks_like_token`] is for masking, so it would rather mask a harmless word.

/// What a masked secret is replaced with.
pub const MASK: &str = "[redacted]";

/// Whose key a word is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Anthropic,
    OpenRouter,
    OpenAi,
    GitHub,
    GitLab,
    Slack,
    Stripe,
    /// An access key id, the half of an AWS key pair that has a recognisable shape.
    AwsAccessKeyId,
    Google,
}

impl KeyKind {
    /// What to call it on screen.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Anthropic => "Anthropic API key",
            Self::OpenRouter => "OpenRouter API key",
            Self::OpenAi => "OpenAI API key",
            Self::GitHub => "GitHub token",
            Self::GitLab => "GitLab token",
            Self::Slack => "Slack token",
            Self::Stripe => "Stripe secret key",
            Self::AwsAccessKeyId => "AWS access key ID",
            Self::Google => "Google API key",
        }
    }

    /// The environment variable it is usually kept in.
    #[must_use]
    pub const fn variable(self) -> &'static str {
        match self {
            Self::Anthropic => "ANTHROPIC_API_KEY",
            Self::OpenRouter => "OPENROUTER_API_KEY",
            Self::OpenAi => "OPENAI_API_KEY",
            Self::GitHub => "GITHUB_TOKEN",
            Self::GitLab => "GITLAB_TOKEN",
            Self::Slack => "SLACK_TOKEN",
            Self::Stripe => "STRIPE_SECRET_KEY",
            Self::AwsAccessKeyId => "AWS_ACCESS_KEY_ID",
            Self::Google => "GOOGLE_API_KEY",
        }
    }
}

/// A prefix, the fewest characters after it, and whose key it starts. A longer prefix comes before
/// a shorter one it begins with; the first that matches decides.
const KNOWN: &[(&str, usize, KeyKind)] = &[
    ("sk-ant-", 16, KeyKind::Anthropic),
    ("sk-or-", 16, KeyKind::OpenRouter),
    ("sk-proj-", 20, KeyKind::OpenAi),
    ("sk-svcacct-", 20, KeyKind::OpenAi),
    ("sk-admin-", 20, KeyKind::OpenAi),
    ("sk-", 20, KeyKind::OpenAi),
    ("github_pat_", 20, KeyKind::GitHub),
    ("ghp_", 20, KeyKind::GitHub),
    ("gho_", 20, KeyKind::GitHub),
    ("ghu_", 20, KeyKind::GitHub),
    ("ghs_", 20, KeyKind::GitHub),
    ("ghr_", 20, KeyKind::GitHub),
    ("glpat-", 20, KeyKind::GitLab),
    ("xoxb-", 16, KeyKind::Slack),
    ("xoxp-", 16, KeyKind::Slack),
    ("xoxa-", 16, KeyKind::Slack),
    ("xoxs-", 16, KeyKind::Slack),
    ("xapp-", 16, KeyKind::Slack),
    ("sk_live_", 16, KeyKind::Stripe),
    ("sk_test_", 16, KeyKind::Stripe),
    ("rk_live_", 16, KeyKind::Stripe),
    ("rk_test_", 16, KeyKind::Stripe),
    ("AIza", 35, KeyKind::Google),
];

/// The fewest characters a [`known_key`] starts with, for a quick look at whether a text may hold one
/// at all.
pub fn key_prefixes() -> impl Iterator<Item = &'static str> {
    let prefixes = KNOWN.iter().map(|(prefix, ..)| *prefix);
    prefixes.chain(["AKIA", "ASIA"])
}

/// `key`, a [`known_key`], as it may be shown: the prefix its format always has, and its last four
/// characters.
#[must_use]
pub fn key_hint(key: &str) -> String {
    let prefix = key_prefixes()
        .find(|prefix| key.starts_with(prefix))
        .unwrap_or_default();
    let body: Vec<char> = key[prefix.len()..].chars().collect();
    // Of a short one, four characters would be much of it.
    let shown = if body.len() >= 16 {
        body.len() - 4
    } else {
        body.len()
    };
    let end: String = body[shown..].iter().collect();
    format!("{prefix}\u{2026}{end}")
}

/// Whose key `word` is, for well-known formats only. `word` is the key alone, with no quotes or
/// punctuation around it.
#[must_use]
pub fn known_key(word: &str) -> Option<KeyKind> {
    if is_aws_access_key_id(word) {
        return Some(KeyKind::AwsAccessKeyId);
    }
    let (prefix, body, min, kind) = KNOWN.iter().find_map(|(prefix, min, kind)| {
        word.strip_prefix(prefix)
            .map(|body| (*prefix, body, *min, *kind))
    })?;
    // `sk-` alone is short enough to start an ordinary hyphenated name, so nothing but letters and
    // digits may follow it. GitLab's and GitHub's newer tokens have dots in them.
    let allowed =
        |c: char| c.is_ascii_alphanumeric() || (prefix != "sk-" && matches!(c, '_' | '-' | '.'));
    let whole = body.len() >= min
        && body.chars().all(allowed)
        && !body.ends_with('.')
        // A placeholder (`sk-ant-your-key-goes-here`) rarely has a digit; a real key nearly always.
        && body.contains(|c: char| c.is_ascii_digit());
    whole.then_some(kind)
}

fn is_aws_access_key_id(word: &str) -> bool {
    (word.starts_with("AKIA") || word.starts_with("ASIA"))
        && word.len() == 20
        && word
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Prefixes worth masking, each with the shortest whole word that counts.
const MASKED: &[(&str, usize)] = &[
    ("sk-", 16),
    ("sess-", 16),
    ("ghp_", 16),
    ("gho_", 16),
    ("ghu_", 16),
    ("ghs_", 16),
    ("ghr_", 16),
    ("github_pat_", 16),
    ("glpat-", 16),
    ("xoxb-", 16),
    ("xoxp-", 16),
    ("xoxa-", 20),
    ("xoxs-", 20),
    ("pk_live_", 20),
    ("sk_live_", 20),
    ("rk_live_", 20),
    ("AKIA", 16),
    ("AIza", 35),
    // A JWT: `{"` in base64.
    ("eyJ", 20),
];

/// Whether `word` should be masked: a [`known_key`], anything with a token's prefix, a JWT, or a
/// long word mixing upper case, lower case and digits. A commit id, a UUID and a path are not.
#[must_use]
pub fn looks_like_token(word: &str) -> bool {
    known_key(word).is_some()
        || MASKED
            .iter()
            .any(|(prefix, min)| word.len() >= *min && word.starts_with(prefix))
        || (word.len() >= 32
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            && word.contains(|c: char| c.is_ascii_uppercase())
            && word.contains(|c: char| c.is_ascii_lowercase())
            && word.contains(|c: char| c.is_ascii_digit()))
}

/// `text` with its secrets masked and everything else, line breaks included, as it was: each word
/// that [`looks_like_token`], the value after `Bearer`, and the value of a `key=value`,
/// `key: value` or `"key":"value"` whose key names a secret. JSON stays readable: only the value
/// goes.
#[must_use]
pub fn redact_tokens(text: &str) -> String {
    let is_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.');
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut after_bearer = false;
    while let Some(start) = rest.find(is_word) {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let end = rest.find(|c| !is_word(c)).unwrap_or(rest.len());
        let word = rest[..end].trim_end_matches('.');
        let tail = &rest[word.len()..end];
        let masked = after_bearer && word.len() >= 8 || looks_like_token(word);
        out.push_str(if masked { MASK } else { word });
        out.push_str(tail);
        rest = &rest[end..];
        // Only whitespace between "Bearer" and its value keeps the flag.
        after_bearer = word.eq_ignore_ascii_case("bearer") && rest.starts_with(' ');
        if !masked
            && tail.is_empty()
            && names_secret(word)
            && let Some((from, to)) = value_after_key(rest)
        {
            out.push_str(&rest[..from]);
            out.push_str(MASK);
            rest = &rest[to..];
        }
    }
    out.push_str(rest);
    out
}

/// Where the value is in `rest`, the text right after a key: past the key's closing quote, the
/// separator, spaces and the value's own opening quote. `None` when no value follows.
fn value_after_key(rest: &str) -> Option<(usize, usize)> {
    // `\"` is a quote in JSON that is itself inside a JSON string.
    let quote = |text: &str| {
        ["\\\"", "\"", "'"]
            .into_iter()
            .find(|quote| text.starts_with(quote))
    };
    let key_quote = quote(rest);
    let after_key = &rest[key_quote.map_or(0, str::len)..];
    let after_sep = after_key.strip_prefix(['=', ':'])?;
    if after_sep.starts_with("//") {
        return None;
    }
    let value = after_sep.trim_start_matches(' ');
    if let Some(open) = quote(value) {
        let body = &value[open.len()..];
        // `"about the token:","next":…`: that quote ends the text, it does not open a value.
        let closes = key_quote.is_none() && body.starts_with([',', '}', ']']);
        if closes {
            return None;
        }
        if let Some(len) = quoted_len(body, open) {
            let from = rest.len() - body.len();
            return (len > 0).then_some((from, from + len));
        }
    }
    let from = rest.len() - value.len();
    let json = key_quote.is_some();
    if json && value.starts_with(['{', '[']) {
        return None;
    }
    // Skip a stray opening quote, so that it does not end the value it starts.
    let skip = quote(value).map_or(0, str::len);
    let len = value[skip..]
        .find(|c: char| c.is_whitespace() || c == '"' || (json && matches!(c, ',' | '}' | ']')))
        .map_or(value.len(), |at| skip + at);
    let value = value[..len].trim_end_matches(['\\', '\'', ',', ';', ')']);
    // `token: Bearer abc`: the value is the word after, which the Bearer rule masks.
    (!value.is_empty() && !value.eq_ignore_ascii_case("bearer"))
        .then_some((from, from + value.len()))
}

/// How much of `body` comes before the quote closing `open`, when that is on the same line.
fn quoted_len(body: &str, open: &str) -> Option<usize> {
    let line = body.split('\n').next().unwrap_or_default();
    if open.starts_with('\\') {
        return line.find(open);
    }
    let mut escaped = false;
    line.char_indices()
        .find(|(_, c)| {
            let closes = !escaped && open.starts_with(*c);
            escaped = !escaped && *c == '\\';
            closes
        })
        .map(|(at, _)| at)
}

/// Whether a key called `name` holds a secret.
fn names_secret(name: &str) -> bool {
    const NAMES: [&str; 6] = ["token", "secret", "password", "passwd", "api_key", "apikey"];
    let lower = name.to_ascii_lowercase();
    NAMES.iter().any(|name| lower.contains(name))
}

/// A report for other people to read: `home` shortened to `~`, then everything [`redact_tokens`]
/// masks, and more when in doubt: the whole rest of the word after `password=`, and the word after
/// `Bearer` or `password:` however short.
#[must_use]
pub fn redact(text: &str, home: &str) -> String {
    let text = if home.len() > 1 {
        text.replace(home, "~")
    } else {
        text.to_owned()
    };
    redact_tokens(&text)
        .lines()
        .map(redact_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn redact_line(line: &str) -> String {
    let mut out = Vec::new();
    let mut mask_next = false;
    for word in line.split(' ') {
        let bare = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')'));
        if bare.eq_ignore_ascii_case("bearer") {
            mask_next = true;
            out.push(word.to_owned());
        } else if mask_next && !word.is_empty() {
            out.push(MASK.to_owned());
            mask_next = false;
        } else if looks_like_token(bare) {
            out.push(word.replace(bare, MASK));
        } else if let Some((key, sep)) = secret_key(bare) {
            if bare.len() > key.len() + sep.len() {
                out.push(word.replace(bare, &format!("{key}{sep}{MASK}")));
            } else {
                // `password: hunter2`: the value is the next word.
                mask_next = true;
                out.push(word.to_owned());
            }
        } else {
            out.push(word.to_owned());
        }
    }
    out.join(" ")
}

/// `word`'s key and separator when it is `key=…` or `key:…` and the key names a secret.
fn secret_key(word: &str) -> Option<(&str, &str)> {
    let at = word.find(['=', ':'])?;
    let (key, rest) = word.split_at(at);
    (names_secret(key) && !rest[1..].starts_with("//")).then(|| (key, &rest[..1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "9fceb02d0ae598e95dc970b74767f19372d61af8";
    const UUID: &str = "01a23a7f-f7d6-70e5-97f7-beeb32703882";

    #[test]
    fn a_hint_shows_the_prefix_and_the_end_alone() {
        let body = "a1B2c3D4e5F6g7H8i9J0";
        assert_eq!(key_hint(&format!("ghp_{body}")), "ghp_\u{2026}i9J0");
        assert_eq!(key_hint(&format!("sk-ant-{body}")), "sk-ant-\u{2026}i9J0");
        assert_eq!(key_hint("hunter2"), "\u{2026}");
        for prefix in key_prefixes() {
            assert!(key_hint(&format!("{prefix}{body}")).starts_with(prefix));
        }
    }

    #[test]
    fn each_known_key_is_named() {
        let body = "a1B2c3D4e5F6g7H8i9J0k1L2m3N4o5P6q7R";
        assert_eq!(body.len(), 35);
        for (prefix, kind, variable) in [
            ("sk-ant-api03-", KeyKind::Anthropic, "ANTHROPIC_API_KEY"),
            ("sk-or-v1-", KeyKind::OpenRouter, "OPENROUTER_API_KEY"),
            ("sk-proj-", KeyKind::OpenAi, "OPENAI_API_KEY"),
            ("sk-", KeyKind::OpenAi, "OPENAI_API_KEY"),
            ("ghp_", KeyKind::GitHub, "GITHUB_TOKEN"),
            ("gho_", KeyKind::GitHub, "GITHUB_TOKEN"),
            ("ghu_", KeyKind::GitHub, "GITHUB_TOKEN"),
            ("ghs_", KeyKind::GitHub, "GITHUB_TOKEN"),
            ("ghr_", KeyKind::GitHub, "GITHUB_TOKEN"),
            ("github_pat_", KeyKind::GitHub, "GITHUB_TOKEN"),
            ("glpat-", KeyKind::GitLab, "GITLAB_TOKEN"),
            ("xoxb-", KeyKind::Slack, "SLACK_TOKEN"),
            ("xoxp-", KeyKind::Slack, "SLACK_TOKEN"),
            ("sk_live_", KeyKind::Stripe, "STRIPE_SECRET_KEY"),
            ("rk_test_", KeyKind::Stripe, "STRIPE_SECRET_KEY"),
            ("AIza", KeyKind::Google, "GOOGLE_API_KEY"),
        ] {
            let key = format!("{prefix}{body}");
            assert_eq!(known_key(&key), Some(kind), "{prefix}");
            assert_eq!(kind.variable(), variable);
            assert!(!kind.label().is_empty());
            assert!(looks_like_token(&key), "{prefix}");
        }
        for id in ["AKIAIOSFODNN7EXAMPLE", "ASIAIOSFODNNAEXAMPLE"] {
            assert_eq!(known_key(id), Some(KeyKind::AwsAccessKeyId));
            assert!(looks_like_token(id));
        }
        assert_eq!(KeyKind::AwsAccessKeyId.variable(), "AWS_ACCESS_KEY_ID");
    }

    #[test]
    fn no_prefix_is_hidden_by_a_shorter_one_before_it() {
        for (at, (prefix, ..)) in KNOWN.iter().enumerate() {
            for (earlier, ..) in &KNOWN[..at] {
                assert!(!prefix.starts_with(earlier), "{earlier} hides {prefix}");
            }
        }
        // Too short for an Anthropic key does not make it an OpenAI one.
        assert_eq!(known_key("sk-ant-a1b2c3"), None);
    }

    #[test]
    fn ordinary_words_are_not_known_keys() {
        for word in [
            SHA,
            UUID,
            "/Users/pat/Development/Project2/crates/domain/src/lib.rs",
            "crates/domain/src/secret_shape.rs",
            "sk-",
            "sk-learn-contrib-2-extra-datasets",
            "sk-ant-your-key-goes-here",
            "AKIAsomething",
            "Zm9vYmFyQmF6MTIzNDU2Nzg5MEFiQ2RFZkdoSWo",
            "",
        ] {
            assert_eq!(known_key(word), None, "{word}");
        }
    }

    #[test]
    fn masking_takes_more_but_not_ids_or_paths() {
        for word in [
            "sk-ant-012345678",
            "sess-0123456789ab",
            "AKIA-not-quite-one",
            "xoxs-0123456789abcdef",
            "pk_live_0123456789abcdef",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.dBjftJeZ4CVP",
            "Zm9vYmFyQmF6MTIzNDU2Nzg5MEFiQ2RFZkdoSWo",
        ] {
            assert!(looks_like_token(word), "{word}");
        }
        for word in [
            SHA,
            UUID,
            "/Users/Pat/Development/Project2/crates/domain",
            "sk-short",
            "ghp_",
        ] {
            assert!(!looks_like_token(word), "{word}");
        }
    }

    #[test]
    fn a_named_value_is_masked_and_its_surroundings_kept() {
        for (text, masked) in [
            ("password=swordfish ok", "password=[redacted] ok"),
            ("token: hunter2\r\nnext\n", "token: [redacted]\r\nnext\n"),
            (
                r#"{"api_key":"a b\"c","n":1}"#,
                r#"{"api_key":"[redacted]","n":1}"#,
            ),
            (r#"{"token":12,"n":1}"#, r#"{"token":[redacted],"n":1}"#),
            (
                r#"{"url":"https://x.io/?token=abc","n":1}"#,
                r#"{"url":"https://x.io/?token=[redacted]","n":1}"#,
            ),
            (
                r#"{"body":"{\"secret\":\"abc\",\"n\":1}"}"#,
                r#"{"body":"{\"secret\":\"[redacted]\",\"n\":1}"}"#,
            ),
            ("password=\"abc", "password=[redacted]"),
            ("token: Bearer opaque12345", "token: Bearer [redacted]"),
        ] {
            assert_eq!(redact_tokens(text), masked);
        }
        for text in [
            r#"{"secret_scanning":{"status":"enabled"}}"#,
            r#"{"title":"about the token:","n":1}"#,
            "tokens counted: 12",
            "token://host token:",
            "",
        ] {
            assert_eq!(redact_tokens(text), text);
        }
    }

    #[test]
    fn a_report_masks_what_either_masker_did() {
        let key = "ghp_0123456789abcdefghij";
        let out = redact(
            &format!(
                "/Users/Pat/Development/Project2/crates/x {SHA} {UUID}\n\
                 Bearer abc then token: Bearer abc\n\
                 {{\"key\":\"{key}\"}} password=a,\"b"
            ),
            "/Users/Pat",
        );
        assert_eq!(
            out,
            format!(
                "~/Development/Project2/crates/x {SHA} {UUID}\n\
                 Bearer [redacted] then token: Bearer [redacted]\n\
                 {{\"key\":\"[redacted]\"}} password=[redacted]"
            )
        );
    }
}
