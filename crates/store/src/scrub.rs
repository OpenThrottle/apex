//! Finding a secret's value in text, whole or split across stream chunks (plan 01a2c5bb).
//!
//! A value is looked for as it is, JSON-escaped (once and twice), URL-encoded and in base64, which
//! covers the ways a shell, a tool or an agent usually repeats it. A value changed in any other way
//! is not found.

use std::borrow::Cow;
use std::collections::HashSet;

use ot_api::domain::MIN_SCRUBBED_CHARS;
use serde_json::Value;

/// The shortest cut-off end of a value removed from the start of an output tail. A shorter one is
/// too likely to be something else.
const MIN_FRAGMENT: usize = 4;
/// The line lengths `base64` and `openssl` wrap their output at.
const BASE64_WRAPS: [usize; 2] = [76, 64];

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

struct Pattern {
    text: String,
    /// What replaces it, an index into [`Scrubber::labels`].
    label: usize,
}

/// Replaces the values it was made for with `[secret NAME]`.
pub struct Scrubber {
    /// Longest first.
    patterns: Vec<Pattern>,
    /// The patterns that start with each byte, longest first.
    by_first: Vec<Vec<usize>>,
    labels: Vec<String>,
}

/// Names only: a value must never reach a log through `{:?}`.
impl std::fmt::Debug for Scrubber {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Scrubber")
            .field("labels", &self.labels)
            .finish_non_exhaustive()
    }
}

impl Scrubber {
    /// A scrubber for each `(name, value)`; `None` when every value is too short to look for.
    pub(crate) fn new<'a>(secrets: impl IntoIterator<Item = (&'a str, &'a str)>) -> Option<Self> {
        let mut labels = Vec::new();
        let mut seen = HashSet::new();
        let mut patterns = Vec::new();
        for (name, value) in secrets {
            let forms = forms(value);
            if forms.is_empty() {
                continue;
            }
            labels.push(format!("[secret {name}]"));
            for text in forms {
                if seen.insert(text.clone()) {
                    patterns.push(Pattern {
                        text,
                        label: labels.len() - 1,
                    });
                }
            }
        }
        if patterns.is_empty() {
            return None;
        }
        patterns.sort_by_key(|pattern| std::cmp::Reverse(pattern.text.len()));
        let mut by_first = vec![Vec::new(); 256];
        for (at, pattern) in patterns.iter().enumerate() {
            if let Some(first) = pattern.text.bytes().next() {
                by_first[usize::from(first)].push(at);
            }
        }
        Some(Self {
            patterns,
            by_first,
            labels,
        })
    }

    /// The longest pattern at the start of `rest`.
    fn at_start(&self, rest: &[u8]) -> Option<&Pattern> {
        let first = *rest.first()?;
        self.by_first[usize::from(first)]
            .iter()
            .map(|at| &self.patterns[*at])
            .find(|pattern| rest.starts_with(pattern.text.as_bytes()))
    }

    /// The first match at or after `from`: where it starts, and the pattern.
    fn next_match(&self, text: &[u8], from: usize) -> Option<(usize, &Pattern)> {
        (from..text.len()).find_map(|at| Some((at, self.at_start(&text[at..])?)))
    }

    /// Where an unfinished value may begin, at or after `from`: the first place from which the rest
    /// of `text` is the start of a longer pattern. The end of `text` when there is none.
    fn unfinished(&self, text: &[u8], from: usize) -> usize {
        let longest = self.patterns.first().map_or(0, |p| p.text.len());
        let from = from.max(text.len().saturating_sub(longest.saturating_sub(1)));
        (from..text.len())
            .find(|at| {
                let rest = &text[*at..];
                self.by_first[usize::from(rest[0])].iter().any(|pattern| {
                    let pattern = self.patterns[*pattern].text.as_bytes();
                    pattern.len() > rest.len() && pattern.starts_with(rest)
                })
            })
            .unwrap_or(text.len())
    }

    /// `text` with every value replaced.
    #[must_use]
    pub fn text<'t>(&self, text: &'t str) -> Cow<'t, str> {
        match self.bytes(text.as_bytes()) {
            Cow::Borrowed(_) => Cow::Borrowed(text),
            // A pattern is text, so what is left around it is still whole characters.
            Cow::Owned(bytes) => Cow::Owned(String::from_utf8_lossy(&bytes).into_owned()),
        }
    }

    /// [`Self::text`] for bytes that may not be text (a log line).
    pub(crate) fn bytes<'t>(&self, text: &'t [u8]) -> Cow<'t, [u8]> {
        let mut out = Vec::new();
        let mut done = 0;
        while let Some((at, pattern)) = self.next_match(text, done) {
            out.extend_from_slice(&text[done..at]);
            out.extend_from_slice(self.labels[pattern.label].as_bytes());
            done = at + pattern.text.len();
        }
        if done == 0 {
            return Cow::Borrowed(text);
        }
        out.extend_from_slice(&text[done..]);
        Cow::Owned(out)
    }

    /// `text` in place.
    pub fn string(&self, text: &mut String) {
        if let Cow::Owned(clean) = self.text(text) {
            *text = clean;
        }
    }

    /// The part of a stream that can be shown now, scrubbed, and the end that may be the start of a
    /// value and has to wait for the next piece.
    pub(crate) fn stream(&self, text: &str) -> (String, String) {
        let bytes = text.as_bytes();
        let mut hold = self.unfinished(bytes, 0);
        let mut done = 0;
        // A whole value that the cut would split is finished: look for an unfinished one after it.
        while let Some((at, pattern)) = self.next_match(bytes, done) {
            if at >= hold {
                break;
            }
            done = at + pattern.text.len();
            if done > hold {
                hold = self.unfinished(bytes, done);
            }
        }
        let (show, rest) = text.split_at(hold);
        (self.text(show).into_owned(), rest.to_owned())
    }

    /// The latest lines of a running command, which may begin or end inside a value.
    pub(crate) fn tail(&self, text: &str) -> String {
        let bytes = text.as_bytes();
        // Only a real cut: a whole value at the start is an ordinary match.
        let cut = if self.at_start(bytes).is_some() {
            None
        } else {
            self.patterns
                .iter()
                .filter_map(|pattern| {
                    let value = pattern.text.as_bytes();
                    let most = value.len().saturating_sub(1).min(bytes.len());
                    (MIN_FRAGMENT..=most)
                        .rev()
                        .find(|len| value.ends_with(&bytes[..*len]))
                        .map(|len| (len, pattern.label))
                })
                .max()
        };
        match cut {
            Some((len, label)) if text.is_char_boundary(len) => {
                format!("{}{}", self.labels[label], self.stream(&text[len..]).0)
            }
            _ => self.stream(text).0,
        }
    }

    /// Every string of an event's payload, in place. The fields that say what the event is (ids,
    /// states) are left alone, so that a secret that happens to be `completed` breaks no event.
    pub fn payload(&self, value: &mut Value) {
        self.value(value, true);
    }

    /// Every string and key of arbitrary JSON (a tool's input), in place.
    pub fn json(&self, value: &mut Value) {
        self.value(value, false);
    }

    fn value(&self, value: &mut Value, ours: bool) {
        match value {
            Value::String(text) => self.string(text),
            Value::Array(items) => {
                for item in items {
                    self.value(item, ours);
                }
            }
            Value::Object(fields) => {
                // Our own field names are read by name; a tool's are its own.
                if !ours
                    && fields
                        .keys()
                        .any(|key| matches!(self.text(key), Cow::Owned(_)))
                {
                    *fields = std::mem::take(fields)
                        .into_iter()
                        .map(|(key, value)| (self.text(&key).into_owned(), value))
                        .collect();
                }
                for (key, field) in fields {
                    if ours && (field.is_string() && is_structural(key) || key == "servers") {
                        continue;
                    }
                    // A tool's input is the tool's own JSON, whatever its keys are called, and
                    // answers are kept by the text of their question.
                    let ours = ours && !matches!(key.as_str(), "input" | "answers" | "files");
                    self.value(field, ours);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
}

/// A field of a chat event that holds an id or one of a fixed set of words.
fn is_structural(key: &str) -> bool {
    matches!(
        key,
        "id" | "kind"
            | "type"
            | "status"
            | "state"
            | "behavior"
            | "by"
            | "access"
            | "driver"
            | "endReason"
            | "mime"
    ) || key.ends_with("Id")
}

/// Every form `value` is looked for in; none when it is too short.
fn forms(value: &str) -> Vec<String> {
    // Commands drop or add a newline at the end, so the value is looked for without the blank
    // space around it.
    let value = value.trim();
    if value.chars().count() < MIN_SCRUBBED_CHARS {
        return Vec::new();
    }
    let mut raw = vec![value.to_owned()];
    if value.contains('\n') {
        // A terminal ends its lines with both.
        raw.push(value.replace("\r\n", "\n").replace('\n', "\r\n"));
        raw.push(value.replace("\r\n", "\n"));
        // A file shown with line numbers, or as a diff, has something between the lines.
        raw.extend(
            value
                .lines()
                .map(str::trim)
                .filter(|line| line.chars().count() >= MIN_SCRUBBED_CHARS)
                // `-----BEGIN PRIVATE KEY-----` is in every key.
                .filter(|line| !line.starts_with("-----"))
                .map(str::to_owned),
        );
    }
    let mut forms = Vec::new();
    for raw in &raw {
        for escaped in json_escapes(raw) {
            forms.extend(json_escapes(&escaped));
            forms.push(escaped);
        }
        forms.extend(url_encodings(raw));
    }
    forms.extend(base64_forms(value.as_bytes()));
    forms.append(&mut raw);
    forms.retain(|form| form.len() >= MIN_SCRUBBED_CHARS);
    forms.sort_unstable();
    forms.dedup();
    forms
}

/// `text` as JSON writers put it in a string: as is, with `/` escaped (PHP), and with everything
/// past ASCII escaped (Python).
fn json_escapes(text: &str) -> Vec<String> {
    let quoted = Value::from(text).to_string();
    let plain = quoted[1..quoted.len() - 1].to_owned();
    let mut ascii = String::with_capacity(plain.len());
    for c in plain.chars() {
        if c.is_ascii() {
            ascii.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                ascii.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    vec![plain.replace('/', "\\/"), plain, ascii]
}

/// `text` percent-encoded the ways the usual encoders do it, which differ in what they leave alone.
fn url_encodings(text: &str) -> Vec<String> {
    // Everything; `encodeURIComponent`; Python's `quote`; `encodeURI`; a form.
    let encoders = [
        ("-_.~", false),
        ("-_.~!'()*", false),
        ("-_.~/", false),
        ("-_.~!'()*;/?:@&=+$,#", false),
        ("-_.*", true),
    ];
    let mut encoded = Vec::new();
    for (kept, form) in encoders {
        for upper in [true, false] {
            let mut out = String::with_capacity(text.len());
            for byte in text.bytes() {
                if byte.is_ascii_alphanumeric() || kept.as_bytes().contains(&byte) {
                    out.push(char::from(byte));
                } else if form && byte == b' ' {
                    out.push('+');
                } else if upper {
                    out.push_str(&format!("%{byte:02X}"));
                } else {
                    out.push_str(&format!("%{byte:02x}"));
                }
            }
            encoded.push(out);
        }
    }
    encoded
}

/// The base64 of `value` wherever it sits in what was encoded (`user:value`, a newline after it):
/// the characters that depend on it alone, for each of the three ways its bytes can line up, in both
/// alphabets, and broken into lines.
fn base64_forms(value: &[u8]) -> Vec<String> {
    let mut forms = Vec::new();
    for before in 0..3_usize {
        let bits: Vec<u8> = std::iter::repeat_n(0, before)
            .chain(value.iter().copied())
            .collect();
        // The first characters mix in what came before, and the last one what follows.
        let first = (before * 8).div_ceil(6);
        let last = bits.len() * 8 / 6;
        let encoded: String = (first..last)
            .map(|at| {
                let bit = at * 6;
                let high = u16::from(bits[bit / 8]) << 8;
                let low = bits.get(bit / 8 + 1).copied().map_or(0, u16::from);
                let six = ((high | low) >> (10 - bit % 8)) & 0x3f;
                char::from(BASE64[usize::from(six)])
            })
            .collect();
        if before == 0 {
            for wrap in BASE64_WRAPS {
                if encoded.len() > wrap {
                    let lines: Vec<&str> = encoded
                        .as_bytes()
                        .chunks(wrap)
                        .filter_map(|line| std::str::from_utf8(line).ok())
                        .collect();
                    forms.push(lines.join("\n"));
                    forms.push(lines.join("\r\n"));
                    forms.push(lines.join("\\n"));
                    forms.extend(lines.into_iter().map(str::to_owned));
                }
            }
        }
        forms.push(encoded.replace('+', "-").replace('/', "_"));
        forms.push(encoded);
    }
    forms
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALUE: &str = "sk-l\u{ef}ve/9+Qz \"7\"&x";

    fn scrubber(value: &str) -> Scrubber {
        Scrubber::new([("KEY", value)]).expect("long enough")
    }

    /// What `text` becomes, which must not hold `value`.
    fn clean(value: &str, text: &str) -> String {
        scrubber(value).text(text).into_owned()
    }

    #[test]
    fn a_value_is_found_as_it_is_and_in_each_encoding() {
        let json = Value::from(VALUE).to_string();
        let twice = Value::from(json.clone()).to_string();
        for (text, want) in [
            (format!("a {VALUE} b"), "a [secret KEY] b"),
            (json, "\"[secret KEY]\""),
            (twice, "\"\\\"[secret KEY]\\\"\""),
            (
                "k=sk-l%C3%AFve%2F9%2BQz%20%227%22%26x".to_owned(),
                "k=[secret KEY]",
            ),
            (
                "k=sk-l%c3%afve%2f9%2bQz+%227%22%26x".to_owned(),
                "k=[secret KEY]",
            ),
            (
                "\"sk-l\\u00efve/9+Qz \\\"7\\\"&x\"".to_owned(),
                "\"[secret KEY]\"",
            ),
            ("nothing here".to_owned(), "nothing here"),
        ] {
            assert_eq!(clean(VALUE, &text), want, "{text}");
        }
    }

    #[test]
    fn base64_is_found_wherever_the_value_sits_in_it() {
        // `printf %s VALUE | base64`, then the same after `u:`, `me:` and `you:`.
        for encoded in [
            "aHVudGVyMi1odW50ZXIy",
            "dTpodW50ZXIyLWh1bnRlcjI=",
            "bWU6aHVudGVyMi1odW50ZXIy",
            "eW91Omh1bnRlcjItaHVudGVyMgo=",
        ] {
            let text = clean("hunter2-hunter2", encoded);
            assert!(text.contains("[secret KEY]"), "{encoded} became {text}");
            assert!(text.len() < "[secret KEY]".len() + 10, "{text}");
        }
    }

    #[test]
    fn a_long_base64_is_found_in_wrapped_lines() {
        let value = "0123456789abcdef".repeat(8);
        let whole = base64_forms(value.as_bytes())
            .into_iter()
            .find(|form| form.len() > 160 && !form.contains(['\n', '\r', '\\']))
            .expect("the whole value");
        let wrapped = format!("{}\n{}\n{}", &whole[..76], &whole[76..152], &whole[152..]);
        assert_eq!(clean(&value, &wrapped), "[secret KEY]");
        let numbered = format!("1 {}\n2 {}", &whole[..76], &whole[76..152]);
        assert_eq!(clean(&value, &numbered), "1 [secret KEY]\n2 [secret KEY]");
    }

    #[test]
    fn a_multi_line_value_is_found_whole_and_line_by_line() {
        let key = "-----BEGIN KEY-----\nMIIEvQIBADANBgkq\nhkiG9w0BAQEFAASC\n-----END KEY-----\n";
        assert_eq!(clean(key, &format!("x\n{key}y")), "x\n[secret KEY]\ny");
        assert_eq!(clean(key, &key.replace('\n', "\r\n")), "[secret KEY]\r\n");
        let json = serde_json::json!({ "key": key }).to_string();
        assert_eq!(clean(key, &json), "{\"key\":\"[secret KEY]\\n\"}");
        let numbered = "1\t-----BEGIN KEY-----\n2\tMIIEvQIBADANBgkq\n3\thkiG9w0BAQEFAASC\n";
        assert_eq!(
            clean(key, numbered),
            "1\t-----BEGIN KEY-----\n2\t[secret KEY]\n3\t[secret KEY]\n"
        );
    }

    #[test]
    fn a_short_value_is_not_looked_for() {
        assert!(Scrubber::new([("PIN", "1234567")]).is_none());
        assert!(Scrubber::new([("PIN", "1234567\n")]).is_none());
        assert!(Scrubber::new([("PIN", "12345678")]).is_some());
    }

    #[test]
    fn a_stream_cut_anywhere_never_shows_the_value() {
        // Ends as it begins, so a cut inside a whole match is possible too.
        for value in [VALUE, "abcabcabcabc", "aXXXXXXXa"] {
            let scrubber = scrubber(value);
            let text = format!("begin {value}{value} middle {value} end");
            let whole = scrubber.text(&text).into_owned();
            let cuts: Vec<usize> = (0..=text.len())
                .filter(|at| text.is_char_boundary(*at))
                .collect();
            for first in &cuts {
                for second in cuts.iter().filter(|second| *second >= first) {
                    let mut shown = String::new();
                    let mut held = String::new();
                    for piece in [&text[..*first], &text[*first..*second], &text[*second..]] {
                        let (show, rest) = scrubber.stream(&format!("{held}{piece}"));
                        shown.push_str(&show);
                        held = rest;
                    }
                    assert_eq!(format!("{shown}{held}"), whole, "{first} {second}");
                }
            }
        }
    }

    #[test]
    fn a_value_that_begins_another_waits_for_the_longer_one() {
        let scrubber = Scrubber::new([("A", "abcdefgh"), ("B", "abcdefghijkl")]).expect("both");
        let (show, held) = scrubber.stream("x abcdefgh");
        assert_eq!((show.as_str(), held.as_str()), ("x ", "abcdefgh"));
        assert_eq!(scrubber.stream("abcdefghijkl.").0, "[secret B].");
        assert_eq!(scrubber.stream("abcdefgh.").0, "[secret A].");
    }

    #[test]
    fn a_tail_cut_inside_a_value_shows_neither_end_of_it() {
        let scrubber = scrubber("hunter2-hunter3");
        assert_eq!(scrubber.tail("-hunter3\nok"), "[secret KEY]\nok");
        assert_eq!(scrubber.tail("ok\nhunter2-hun"), "ok\n");
        assert_eq!(scrubber.tail("hunter2-hunter3 ok"), "[secret KEY] ok");
        assert_eq!(scrubber.tail("plain"), "plain");
    }

    #[test]
    fn a_payload_keeps_the_words_it_is_read_by() {
        let scrubber = scrubber("COMPLETED");
        let mut payload = serde_json::json!({
            "turn": { "status": "COMPLETED", "prompt": "say COMPLETED" },
            "COMPLETED": 1,
            "input": { "status": "COMPLETED", "COMPLETED": 1 },
        });
        scrubber.payload(&mut payload);
        assert_eq!(
            payload,
            serde_json::json!({
                "turn": { "status": "COMPLETED", "prompt": "say [secret KEY]" },
                "COMPLETED": 1,
                "input": { "status": "[secret KEY]", "[secret KEY]": 1 },
            })
        );
    }

    #[test]
    fn debug_output_has_no_value() {
        assert!(!format!("{:?}", scrubber(VALUE)).contains("ve/9"));
    }
}
