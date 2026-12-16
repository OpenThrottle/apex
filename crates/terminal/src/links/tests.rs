use super::*;

/// `(output, the local URLs found)`: plain text through [`local_urls`].
const TEXT: &[(&str, &[&str])] = &[
    // Hosts.
    ("http://localhost:5173/", &["http://localhost:5173/"]),
    ("http://127.0.0.1:8000", &["http://127.0.0.1:8000"]),
    ("http://0.0.0.0:3000/", &["http://0.0.0.0:3000/"]),
    ("http://[::1]:4000/", &["http://[::1]:4000/"]),
    (
        "http://app.localhost:1355/",
        &["http://app.localhost:1355/"],
    ),
    ("http://a.b-c.localhost/", &["http://a.b-c.localhost/"]),
    ("https://localhost:8443", &["https://localhost:8443"]),
    ("HTTP://LOCALHOST:3000", &["HTTP://LOCALHOST:3000"]),
    ("http://localhost", &["http://localhost"]),
    // Not local, or not a URL.
    ("http://192.168.1.4:5173/", &[]),
    ("https://example.com/localhost", &[]),
    ("http://localhost.example.com:3000", &[]),
    ("http://127.0.0.10:3000", &[]),
    ("http://notlocalhost:3000", &[]),
    ("http://.localhost:3000", &[]),
    ("http://[::2]:3000", &[]),
    ("ftp://localhost:21", &[]),
    ("localhost:3000", &[]),
    ("ws://localhost:24678", &[]),
    // Ports.
    ("http://localhost:1", &["http://localhost:1"]),
    ("http://localhost:65535", &["http://localhost:65535"]),
    ("http://localhost:65536", &[]),
    ("http://localhost:0", &[]),
    // A colon at the end is punctuation, as in "listening on http://localhost:".
    ("http://localhost:", &["http://localhost"]),
    ("http://localhost:80a", &[]),
    ("http://localhost:123456", &[]),
    // Paths, queries and fragments.
    (
        "http://localhost:3000/api/v1?x=1&y=2#top",
        &["http://localhost:3000/api/v1?x=1&y=2#top"],
    ),
    (
        "http://localhost:8080/docs/",
        &["http://localhost:8080/docs/"],
    ),
    ("http://localhost?q", &["http://localhost?q"]),
    (
        "http://localhost:3000/wiki/Rust_(language)",
        &["http://localhost:3000/wiki/Rust_(language)"],
    ),
    // Around it.
    (
        "  ➜  Local:   http://localhost:5173/",
        &["http://localhost:5173/"],
    ),
    (
        "Listening on http://localhost:3000.",
        &["http://localhost:3000"],
    ),
    ("(see http://localhost:3000)", &["http://localhost:3000"]),
    ("[http://localhost:3000]", &["http://localhost:3000"]),
    ("\"http://localhost:3000\"", &["http://localhost:3000"]),
    ("'http://localhost:3000/'", &["http://localhost:3000/"]),
    ("<http://localhost:3000>", &["http://localhost:3000"]),
    ("│ http://localhost:3000 │", &["http://localhost:3000"]),
    (
        "at http://localhost:3000, ready",
        &["http://localhost:3000"],
    ),
    ("url=http://localhost:3000;", &["http://localhost:3000"]),
    // Several, in order, each once.
    (
        "Local: http://localhost:5173/\nNetwork: http://192.168.1.4:5173/\nhttp://127.0.0.1:9229",
        &["http://localhost:5173/", "http://127.0.0.1:9229"],
    ),
    (
        "http://localhost:3000 then http://localhost:3000/ again",
        &["http://localhost:3000"],
    ),
    (
        "http://localhost:3000/a http://localhost:3000/b",
        &["http://localhost:3000/a", "http://localhost:3000/b"],
    ),
    ("nothing here", &[]),
    ("", &[]),
];

#[test]
fn local_urls_in_text() {
    for (text, want) in TEXT {
        assert_eq!(local_urls(text, []), *want, "in {text:?}");
    }
}

/// `(OSC 8 targets, the local URLs found)`.
const LINKS: &[(&[&str], &[&str])] = &[
    (&["http://localhost:3000/"], &["http://localhost:3000/"]),
    (&["https://example.com/"], &[]),
    (&["file:///tmp/x"], &[]),
    (
        &["http://127.0.0.1:1/", "http://127.0.0.1:1"],
        &["http://127.0.0.1:1/"],
    ),
];

#[test]
fn local_urls_in_osc8_targets() {
    for (links, want) in LINKS {
        assert_eq!(local_urls("", links.iter().copied()), *want, "in {links:?}");
    }
}

#[test]
fn text_comes_before_links_and_a_url_in_both_counts_once() {
    assert_eq!(
        local_urls(
            "http://localhost:1",
            ["http://localhost:2", "http://localhost:1/"]
        ),
        ["http://localhost:1", "http://localhost:2"]
    );
}

/// `(raw terminal output, the local URLs on the parsed screen)`: colours, cursor moves, titles and
/// OSC 8 hyperlinks as programs print them.
const SCREENS: &[(&str, &[&str])] = &[
    // Vite: the port in bold, the whole URL in cyan.
    (
        "  \x1b[32m➜\x1b[39m  \x1b[1mLocal\x1b[22m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m\r\n",
        &["http://localhost:5173/"],
    ),
    // Next.js.
    (
        "   \x1b[1m\x1b[38;2;173;127;168m▲ Next.js 15.0.0\x1b[39m\x1b[22m\r\n   - Local:        http://localhost:3000\r\n",
        &["http://localhost:3000"],
    ),
    // A title set and a line erased in the middle of it.
    (
        "\x1b]0;dev\x07Server at http://127.0.0.1:\x1b[K8000/\r\n",
        &["http://127.0.0.1:8000/"],
    ),
    // A URL wider than the screen wraps; the rows are joined.
    (
        "x http://localhost:3000/a/very/long/path/that/wraps\r\n",
        &["http://localhost:3000/a/very/long/path/that/wraps"],
    ),
    // Overwritten in place: only what is left on the screen counts.
    (
        "http://localhost:1111\rhttp://localhost:2222\r\n",
        &["http://localhost:2222"],
    ),
    // OSC 8: the target, whatever the text says.
    (
        "\x1b]8;;http://localhost:4321/\x1b\\open the app\x1b]8;;\x1b\\\r\n",
        &["http://localhost:4321/"],
    ),
    (
        "\x1b]8;id=1;http://0.0.0.0:8080\x07here\x1b]8;;\x07\r\n",
        &["http://0.0.0.0:8080"],
    ),
    // OSC 8 to a site that is not local: nothing.
    (
        "\x1b]8;;https://example.com/\x1b\\docs\x1b]8;;\x1b\\\r\n",
        &[],
    ),
    // Colour noise and no URL.
    (
        "\x1b[31merror\x1b[0m: \x1b[1mlocalhost\x1b[0m refused\r\n",
        &[],
    ),
];

#[test]
fn local_urls_on_the_parsed_screen() {
    for (output, want) in SCREENS {
        let mut screen = Screen::new(6, 40, 100);
        screen.feed(output.as_bytes());
        assert_eq!(scan(&screen), *want, "in {output:?}");
    }
}

#[test]
fn scan_reads_history_above_the_screen() {
    let mut screen = Screen::new(2, 40, 100);
    screen.feed(b"http://localhost:3000\r\none\r\ntwo\r\nthree\r\n");
    assert_eq!(scan(&screen), ["http://localhost:3000"]);
}

#[test]
fn merge_keeps_the_first_seen_and_drops_the_oldest_past_the_cap() {
    let mut seen = vec!["http://localhost:1".to_owned()];
    merge(
        &mut seen,
        vec![
            "http://localhost:1/".to_owned(),
            "http://localhost:2".to_owned(),
        ],
    );
    assert_eq!(seen, ["http://localhost:1", "http://localhost:2"]);
    merge(
        &mut seen,
        (3..=10).map(|p| format!("http://localhost:{p}")).collect(),
    );
    assert_eq!(seen.len(), MAX_LOCAL_URLS);
    assert_eq!(seen[0], "http://localhost:3");
    assert_eq!(seen[MAX_LOCAL_URLS - 1], "http://localhost:10");
}
