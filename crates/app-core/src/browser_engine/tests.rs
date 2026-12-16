use super::*;

use BrowserEngine::{Native, Streamed};

fn here() -> EngineHost {
    EngineHost::local(Some("Studio.local".to_owned()))
}

#[test]
fn the_host_rule_on_this_machine() {
    let cases: &[(&str, BrowserEngine)] = &[
        // localhost and its subdomains, with and without ports.
        ("http://localhost", Native),
        ("http://localhost:3000/", Native),
        ("https://LOCALHOST:8443/app?x=1#top", Native),
        ("http://localhost.:5173", Native),
        ("http://app.localhost:5173/", Native),
        ("http://api.app.localhost", Native),
        // Loopback and unspecified IPv4.
        ("http://127.0.0.1:8080", Native),
        ("http://127.1.2.3/", Native),
        ("http://0.0.0.0:4000", Native),
        // IPv6 loopback, bracketed, with and without a port, and mapped forms.
        ("http://[::1]/", Native),
        ("http://[::1]:3000/path", Native),
        ("http://[0:0:0:0:0:0:0:1]:3000", Native),
        ("http://[::]:3000", Native),
        ("http://[::ffff:127.0.0.1]:3000", Native),
        // The host's own name, with or without .local, any case.
        ("http://studio:3000", Native),
        ("http://studio.local:3000", Native),
        ("http://STUDIO.LOCAL./", Native),
        // User info does not hide the host.
        ("http://user:pw@localhost:3000/", Native),
        ("http://localhost@example.com/", Streamed),
        // Public hosts and lookalikes.
        ("https://example.com", Streamed),
        ("https://localhost.example.com", Streamed),
        ("https://mylocalhost", Streamed),
        ("http://studio.example.com", Streamed),
        ("http://otherhost.local:3000", Streamed),
        ("http://128.0.0.1", Streamed),
        ("http://192.168.1.20:3000", Streamed),
        ("http://10.0.0.1", Streamed),
        ("http://[::2]:3000", Streamed),
        ("http://[::ffff:8.8.8.8]", Streamed),
        ("http://[fe80::1]", Streamed),
        // Not a web address: stays on the profile.
        ("file:///Users/me/index.html", Streamed),
        ("about:blank", Streamed),
        ("localhost:3000", Streamed),
        ("ws://localhost:3000", Streamed),
        ("http://", Streamed),
        ("http://:3000", Streamed),
        ("", Streamed),
    ];
    let host = here();
    for (url, want) in cases {
        assert_eq!(host.engine_for(url), *want, "{url}");
    }
}

#[test]
fn a_client_on_another_machine_streams_every_tab() {
    let remote = EngineHost::remote();
    for url in [
        "http://localhost:3000",
        "http://app.localhost",
        "http://127.0.0.1:8080",
        "http://[::1]:3000",
        "http://studio.local:3000",
        "https://example.com",
    ] {
        assert_eq!(remote.engine_for(url), Streamed, "{url}");
    }
    let named_but_remote = EngineHost {
        same_machine: false,
        tunnel: false,
        host_name: Some("studio".to_owned()),
    };
    assert_eq!(named_but_remote.engine_for("http://studio:3000"), Streamed);
}

#[test]
fn an_unknown_own_name_matches_only_the_fixed_local_hosts() {
    let host = EngineHost::local(None);
    assert_eq!(host.engine_for("http://localhost:3000"), Native);
    assert_eq!(host.engine_for("http://studio:3000"), Streamed);
    let empty = EngineHost::local(Some(String::new()));
    assert_eq!(empty.engine_for("http://local:3000"), Streamed);
}

#[test]
fn crossing_the_line_switches_the_engine() {
    let host = here();
    assert_eq!(host.switch(Native, "https://example.com"), Some(Streamed));
    assert_eq!(host.switch(Streamed, "http://localhost:3000"), Some(Native));
    assert_eq!(host.switch(Native, "http://127.0.0.1:5173/other"), None);
    assert_eq!(host.switch(Streamed, "https://github.com"), None);
    assert_eq!(
        EngineHost::remote().switch(Streamed, "http://localhost"),
        None
    );
}

#[test]
fn url_host_strips_port_brackets_and_user_info() {
    assert_eq!(url_host("http://localhost:3000/x"), Some("localhost"));
    assert_eq!(url_host("https://[::1]:443"), Some("::1"));
    assert_eq!(url_host("http://a:b@host?q"), Some("host"));
    assert_eq!(url_host("HTTP://Host#frag"), Some("Host"));
    assert_eq!(url_host("http://[::1"), None);
    assert_eq!(url_host("ftp://localhost"), None);
}

#[test]
fn each_engine_has_a_mark_for_the_address_bar() {
    assert_eq!(Native.label(), "Local");
    assert_eq!(Streamed.label(), "Signed-in profile");
    assert!(Native.detail().contains("do not apply"));
}

#[test]
fn a_paired_client_draws_plain_http_local_tabs_only_through_the_tunnel() {
    let tunneled = EngineHost::tunneled();
    assert!(tunneled.via_tunnel());
    for (url, want) in [
        ("http://localhost:5173/", Native),
        ("http://app.localhost:1355/", Native),
        ("http://127.0.0.1:3000", Native),
        ("http://[::1]:4000/", Native),
        // The tunnel speaks plain HTTP to the dev server.
        ("https://localhost:8443/", Streamed),
        ("https://example.com/", Streamed),
        ("http://192.168.1.20:3000", Streamed),
    ] {
        assert_eq!(tunneled.engine_for(url), want, "{url}");
    }
    // Without the tunnel a remote client streams everything; a local one never tunnels.
    assert_eq!(
        EngineHost::remote().engine_for("http://localhost:5173/"),
        Streamed
    );
    assert!(!EngineHost::local(None).via_tunnel());
    assert!(!EngineHost::remote().draws_natively());
}
