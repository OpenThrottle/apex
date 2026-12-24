use crate::default_browser::{DefaultBrowserStatus, PreviousBrowser};
use crate::link_prefs::OpenLinksIn;
use ot_client::domain::UnixMillis;

use super::*;

use BrowserEngine::{Native, Streamed};

const CHAT: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";
const APEX: &str = "01a27bad-0000-7000-8000-000000000001";
const GITLAB: &str = "01a27bad-0000-7000-8000-000000000002";
const ENTERPRISE: &str = "01a27bad-0000-7000-8000-000000000003";
const BITBUCKET: &str = "01a27bad-0000-7000-8000-000000000004";
const AZURE: &str = "01a27bad-0000-7000-8000-000000000005";

fn repo(id: &str, remote: Option<&str>) -> Repository {
    Repository {
        id: id.parse().expect("repository id"),
        name: "r".to_owned(),
        remote_url: remote.map(str::to_owned),
        default_branch: Some("main".to_owned()),
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
        archived_at: None,
    }
}

/// The repositories OT knows in these tests, by their normalized remotes.
fn known() -> Vec<Repository> {
    vec![
        repo(APEX, Some("https://github.com/OpenThrottle/apex")),
        repo(GITLAB, Some("https://gitlab.com/group/sub/project")),
        repo(ENTERPRISE, Some("https://git.corp.example/team/service")),
        repo(BITBUCKET, Some("https://bitbucket.org/ws/repo")),
        repo(AZURE, Some("https://dev.azure.com/org/proj/_git/repo")),
        repo(
            "01a27bad-0000-7000-8000-000000000006",
            None, // local-only
        ),
    ]
}

fn id(text: &str) -> RepositoryId {
    text.parse().expect("repository id")
}

fn pr(forge: Forge, repository: Option<&str>, number: u64) -> LinkKind {
    LinkKind::PullRequest {
        forge,
        repository_id: repository.map(id),
        number,
    }
}

#[test]
fn every_link_kind_is_classified() {
    let repositories = known();
    let thread = LinkKind::Thread {
        chat_id: CHAT.parse().expect("chat id"),
    };
    let cases: Vec<(String, LinkKind)> = vec![
        // OT thread links, as Copy Link writes them, in any case and with a trailing slash.
        (format!("openthrottle://chat/{CHAT}"), thread.clone()),
        (format!(" OpenThrottle://Chat/{CHAT}/ "), thread),
        // A linked machine's thread, as the `@` menu writes it; an empty machine is no link.
        (
            format!("openthrottle://chat/{CHAT}?machine=studio"),
            LinkKind::ThreadElsewhere {
                chat_id: CHAT.parse().expect("chat id"),
                machine: "studio".to_owned(),
            },
        ),
        (
            format!("openthrottle://chat/{CHAT}?machine="),
            LinkKind::Unknown,
        ),
        // GitHub: a known repository (any case), a page of the PR, a query and a fragment.
        (
            "https://github.com/OpenThrottle/apex/pull/245".to_owned(),
            pr(Forge::GitHub, Some(APEX), 245),
        ),
        (
            "https://GitHub.com/openthrottle/APEX/pull/245/files?w=1#diff".to_owned(),
            pr(Forge::GitHub, Some(APEX), 245),
        ),
        // GitLab: a nested group's merge request, and its diffs page.
        (
            "https://gitlab.com/group/sub/project/-/merge_requests/12".to_owned(),
            pr(Forge::GitLab, Some(GITLAB), 12),
        ),
        (
            "https://gitlab.com/group/sub/project/-/merge_requests/12/diffs".to_owned(),
            pr(Forge::GitLab, Some(GITLAB), 12),
        ),
        // A GitHub Enterprise host is a PR only because OT knows its repository.
        (
            "https://git.corp.example/team/service/pull/3".to_owned(),
            pr(Forge::GitHub, Some(ENTERPRISE), 3),
        ),
        (
            "https://bitbucket.org/ws/repo/pull-requests/9".to_owned(),
            pr(Forge::Bitbucket, Some(BITBUCKET), 9),
        ),
        (
            "https://dev.azure.com/org/proj/_git/repo/pullrequest/77".to_owned(),
            pr(Forge::AzureDevOps, Some(AZURE), 77),
        ),
        // A PR of a repository OT does not know, on a public forge's host.
        (
            "https://github.com/rust-lang/rust/pull/1".to_owned(),
            pr(Forge::GitHub, None, 1),
        ),
        (
            "https://gitlab.com/other/project/-/merge_requests/4".to_owned(),
            pr(Forge::GitLab, None, 4),
        ),
        // PR-shaped on a host OT knows nothing on, or not a PR at all: a page.
        (
            "https://example.com/a/b/pull/3".to_owned(),
            LinkKind::PublicPage,
        ),
        (
            "https://github.com/OpenThrottle/apex/pulls".to_owned(),
            LinkKind::PublicPage,
        ),
        (
            "https://github.com/OpenThrottle/apex/pull/0".to_owned(),
            LinkKind::PublicPage,
        ),
        (
            "https://github.com/OpenThrottle/apex/pull/abc".to_owned(),
            LinkKind::PublicPage,
        ),
        (
            "https://github.com/OpenThrottle/apex/issues/5".to_owned(),
            LinkKind::PublicPage,
        ),
        // The old prompt form is gone, with no alias.
        ("openthrottle://prompt?text=x".to_owned(), LinkKind::Unknown),
        ("openthrottle://prompt".to_owned(), LinkKind::Unknown),
        // Local pages, public pages.
        ("http://localhost:5173/".to_owned(), LinkKind::LocalPage),
        ("http://127.0.0.1:8000/x".to_owned(), LinkKind::LocalPage),
        ("http://studio.local:3000".to_owned(), LinkKind::LocalPage),
        ("https://example.com/".to_owned(), LinkKind::PublicPage),
        ("HTTPS://Example.com".to_owned(), LinkKind::PublicPage),
        // Other schemes.
        (
            "mailto:someone@example.com".to_owned(),
            LinkKind::OtherScheme,
        ),
        ("tel:+15551234".to_owned(), LinkKind::OtherScheme),
        (
            "zoommtg://zoom.us/join?confno=1".to_owned(),
            LinkKind::OtherScheme,
        ),
        ("file:///etc/hosts".to_owned(), LinkKind::OtherScheme),
        // Nothing the app opens.
        ("openthrottle://chat/nope".to_owned(), LinkKind::Unknown),
        ("openthrottle://plan/1".to_owned(), LinkKind::Unknown),
        ("docs/decisions/README.md".to_owned(), LinkKind::Unknown),
        ("https://".to_owned(), LinkKind::Unknown),
        (String::new(), LinkKind::Unknown),
        ("https://exa\nmple.com".to_owned(), LinkKind::Unknown),
    ];
    for (url, want) in cases {
        assert_eq!(
            classify(&url, &repositories, Some("Studio")),
            want,
            "{url:?}"
        );
    }
}

fn route_with(url: &str, features: LinkFeatures, host: &EngineHost) -> LinkDestination {
    let repositories = known();
    route(
        url,
        &LinkContext {
            repositories: &repositories,
            features,
            engine_host: host,
            open_links_in: OpenLinksIn::OpenThrottle,
            default_browser: None,
        },
    )
}

fn tab(url: &str, engine: BrowserEngine) -> LinkDestination {
    LinkDestination::BrowserTab {
        url: url.to_owned(),
        engine,
    }
}

#[test]
fn every_link_kind_goes_to_its_destination_in_this_build() {
    let here = EngineHost::local(Some("studio".to_owned()));
    let chat_link = format!("openthrottle://chat/{CHAT}");
    let elsewhere_link = format!("{chat_link}?machine=studio");
    let thread_prompt = format!("{chat_link}?prompt=hi");
    let cases: Vec<(&str, LinkDestination)> = vec![
        (
            &chat_link,
            LinkDestination::Thread {
                chat_id: CHAT.parse().expect("chat id"),
            },
        ),
        // A PR of a known repository (GitHub, GitLab) opens the PR page; one of an unknown
        // repository opens as a tab.
        (
            "https://github.com/OpenThrottle/apex/pull/245",
            LinkDestination::PullRequest {
                repository_id: id(APEX),
                number: 245,
                url: "https://github.com/OpenThrottle/apex/pull/245".to_owned(),
            },
        ),
        (
            "https://gitlab.com/group/sub/project/-/merge_requests/12",
            LinkDestination::PullRequest {
                repository_id: id(GITLAB),
                number: 12,
                url: "https://gitlab.com/group/sub/project/-/merge_requests/12".to_owned(),
            },
        ),
        (
            "https://github.com/rust-lang/rust/pull/1",
            tab("https://github.com/rust-lang/rust/pull/1", Streamed),
        ),
        // Prompt links open as unsent drafts (plan 01a29e9e).
        (
            "openthrottle://new?prompt=hi",
            LinkDestination::Draft(
                parse_prompt_link("openthrottle://new?prompt=hi").expect("link"),
            ),
        ),
        (
            &thread_prompt,
            LinkDestination::Draft(parse_prompt_link(&thread_prompt).expect("link")),
        ),
        (
            &elsewhere_link,
            LinkDestination::ThreadElsewhere {
                chat_id: CHAT.parse().expect("chat id"),
                machine: "studio".to_owned(),
            },
        ),
        // Pages, drawn by the engine rule.
        (
            "http://localhost:3000/",
            tab("http://localhost:3000/", Native),
        ),
        ("http://studio:3000/", tab("http://studio:3000/", Native)),
        (
            "https://example.com/",
            tab("https://example.com/", Streamed),
        ),
        // Other schemes go to the previous default browser.
        (
            "mailto:someone@example.com",
            LinkDestination::PreviousBrowser {
                url: "mailto:someone@example.com".to_owned(),
            },
        ),
        ("openthrottle://plan/1", LinkDestination::Nothing),
        ("README.md", LinkDestination::Nothing),
    ];
    for (url, want) in cases {
        assert_eq!(
            route_with(url, LinkFeatures::SHIPPED, &here),
            want,
            "{url:?}"
        );
    }
}

#[test]
fn the_pr_page_and_prompt_links_take_their_links_once_they_exist() {
    let here = EngineHost::local(None);
    let all = LinkFeatures {
        pull_request_page: true,
        prompt_links: true,
    };
    let cases: Vec<(&str, LinkDestination)> = vec![
        (
            "https://github.com/OpenThrottle/apex/pull/245/files",
            LinkDestination::PullRequest {
                repository_id: id(APEX),
                number: 245,
                url: "https://github.com/OpenThrottle/apex/pull/245/files".to_owned(),
            },
        ),
        (
            "https://gitlab.com/group/sub/project/-/merge_requests/12",
            LinkDestination::PullRequest {
                repository_id: id(GITLAB),
                number: 12,
                url: "https://gitlab.com/group/sub/project/-/merge_requests/12".to_owned(),
            },
        ),
        // OT does not know the repository: still a tab.
        (
            "https://github.com/rust-lang/rust/pull/1",
            tab("https://github.com/rust-lang/rust/pull/1", Streamed),
        ),
        (
            "openthrottle://new?prompt=Ship+it",
            LinkDestination::Draft(new_prompt("Ship it", None, None, None, None)),
        ),
    ];
    for (url, want) in cases {
        assert_eq!(route_with(url, all, &here), want, "{url:?}");
    }
}

#[test]
fn a_client_on_another_machine_streams_local_pages() {
    assert_eq!(
        route_with(
            "http://localhost:3000/",
            LinkFeatures::SHIPPED,
            &EngineHost::remote()
        ),
        tab("http://localhost:3000/", Streamed)
    );
}

fn route_in(
    url: &str,
    open_links_in: OpenLinksIn,
    default_browser: Option<&DefaultBrowserStatus>,
) -> LinkDestination {
    let repositories = known();
    let host = EngineHost::local(Some("studio".to_owned()));
    route(
        url,
        &LinkContext {
            repositories: &repositories,
            features: LinkFeatures::SHIPPED,
            engine_host: &host,
            open_links_in,
            default_browser,
        },
    )
}

#[test]
fn web_pages_follow_the_setting_and_nothing_else_does() {
    let status = |is_default: bool, previous: bool| DefaultBrowserStatus {
        can_register: true,
        is_default,
        current: Some(if is_default { "OpenThrottle" } else { "Chrome" }.to_owned()),
        previous: previous.then(|| PreviousBrowser {
            bundle_id: "com.apple.Safari".to_owned(),
            name: "Safari".to_owned(),
        }),
    };
    let elsewhere = status(false, false);
    let ours = status(true, true);
    let ours_alone = status(true, false);
    let pages = [
        "http://localhost:3000/",
        "https://example.com/",
        // A PR of an unknown repository is a page; one of a known repository opens the PR page
        // whatever the setting says.
        "https://github.com/rust-lang/rust/pull/1",
    ];
    for url in pages {
        let as_before = route_with(
            url,
            LinkFeatures::SHIPPED,
            &EngineHost::local(Some("studio".to_owned())),
        );
        assert!(matches!(as_before, LinkDestination::BrowserTab { .. }));
        let system = LinkDestination::SystemBrowser {
            url: url.to_owned(),
        };
        let previous = LinkDestination::PreviousBrowser {
            url: url.to_owned(),
        };
        for status in [None, Some(&elsewhere), Some(&ours), Some(&ours_alone)] {
            assert_eq!(route_in(url, OpenLinksIn::OpenThrottle, status), as_before);
        }
        for (status, want) in [
            (None, &system),
            (Some(&elsewhere), &system),
            (Some(&ours), &previous),
            (Some(&ours_alone), &as_before),
        ] {
            assert_eq!(&route_in(url, OpenLinksIn::SystemBrowser, status), want);
        }
    }
    let others = [
        format!("openthrottle://chat/{CHAT}"),
        "openthrottle://new?prompt=hi".to_owned(),
        format!("openthrottle://chat/{CHAT}?prompt=hi"),
        "openthrottle://plan/1".to_owned(),
        "mailto:someone@example.com".to_owned(),
        "README.md".to_owned(),
    ];
    for url in &others {
        for status in [&elsewhere, &ours, &ours_alone] {
            assert_eq!(
                route_in(url, OpenLinksIn::SystemBrowser, Some(status)),
                route_in(url, OpenLinksIn::OpenThrottle, Some(status)),
                "{url}"
            );
        }
    }
}

fn new_prompt(
    prompt: &str,
    repo: Option<&str>,
    provider: Option<&str>,
    model: Option<&str>,
    pr: Option<&str>,
) -> PromptLink {
    PromptLink {
        target: PromptTarget::New {
            repo: repo.map(str::to_owned),
            provider: provider.map(str::to_owned),
            model: model.map(str::to_owned),
            pr: pr.map(str::to_owned),
        },
        prompt: prompt.to_owned(),
        stripped: 0,
    }
}

fn classify_here(url: &str) -> LinkKind {
    classify(url, &known(), None)
}

#[test]
fn a_new_thread_prompt_link_carries_each_raw_parameter() {
    assert_eq!(
        classify_here(
            "openthrottle://new?prompt=hi+there&repo=OpenThrottle/apex&provider=codex&model=gpt-5&pr=12"
        ),
        LinkKind::Prompt(new_prompt(
            "hi there",
            Some("OpenThrottle/apex"),
            Some("codex"),
            Some("gpt-5"),
            Some("12"),
        ))
    );
    let cases = [
        // Percent-decoded, any scheme case, a trailing slash, a fragment dropped.
        (
            "OpenThrottle://New/?prompt=caf%C3%A9%20%2B%20%23tea#top",
            new_prompt("café + #tea", None, None, None, None),
        ),
        // Unknown parameters are ignored, a repeated one keeps the first, empty ones are absent.
        (
            "openthrottle://new?utm=x&model=a&model=b&repo=&prompt=x&prompt=y",
            new_prompt("x", None, None, Some("a"), None),
        ),
        // No prompt: an empty draft. `pr` without `repo` is kept, to be named as ignored.
        (
            "openthrottle://new?pr=7",
            new_prompt("", None, None, None, Some("7")),
        ),
        ("openthrottle://new", new_prompt("", None, None, None, None)),
        // A malformed parameter other than the prompt is dropped, never the link.
        (
            "openthrottle://new?prompt=go&model=%zz",
            new_prompt("go", None, None, None, None),
        ),
    ];
    for (url, want) in cases {
        assert_eq!(classify_here(url), LinkKind::Prompt(want), "{url}");
    }
    for url in [
        "openthrottle://newer?prompt=x",
        "openthrottle://new/x?prompt=x",
        "openthrottle://new?prompt=%zz",
        "openthrottle://new?prompt=%FF",
    ] {
        assert_eq!(classify_here(url), LinkKind::Unknown, "{url}");
    }
}

#[test]
fn a_thread_prompt_link_names_its_thread_and_a_bare_one_is_still_a_thread() {
    let chat_id: ChatId = CHAT.parse().expect("chat id");
    let thread_prompt = |prompt: &str| {
        LinkKind::Prompt(PromptLink {
            target: PromptTarget::Thread(chat_id),
            prompt: prompt.to_owned(),
            stripped: 0,
        })
    };
    assert_eq!(
        classify_here(&format!("openthrottle://chat/{CHAT}?prompt=x")),
        thread_prompt("x")
    );
    assert_eq!(
        classify_here(&format!(
            "openthrottle://chat/{CHAT}/?repo=r&prompt=Look+here"
        )),
        thread_prompt("Look here")
    );
    assert_eq!(
        classify_here(&format!("openthrottle://chat/{CHAT}")),
        LinkKind::Thread { chat_id }
    );
    // A blank prompt, another machine's thread or a bad id is no prompt link.
    for url in [
        format!("openthrottle://chat/{CHAT}?prompt="),
        format!("openthrottle://chat/{CHAT}?prompt=%E2%80%8B+"),
        format!("openthrottle://chat/{CHAT}?prompt=x&machine=studio"),
        "openthrottle://chat/not-an-id?prompt=x".to_owned(),
    ] {
        assert_eq!(classify_here(&url), LinkKind::Unknown, "{url}");
    }
    assert_eq!(
        classify_here(&format!(
            "openthrottle://chat/{CHAT}?machine=studio&prompt=x"
        )),
        LinkKind::ThreadElsewhere {
            chat_id,
            machine: "studio".to_owned(),
        }
    );
}

#[test]
fn a_prompt_link_loses_its_hidden_characters_and_counts_them() {
    // A zero-width space, a right-to-left override and a tag character, percent-encoded.
    let url = "openthrottle://new?prompt=a%E2%80%8Bb%E2%80%AEc%F3%A0%80%81d&repo=x%E2%80%8B";
    let LinkKind::Prompt(link) = classify_here(url) else {
        panic!("not a prompt link");
    };
    assert_eq!(link.prompt, "abcd");
    assert_eq!(link.stripped, 3);
    // Only the prompt is stripped: the other values are matched later, as written.
    assert!(matches!(
        link.target,
        PromptTarget::New { repo: Some(ref repo), .. } if repo == "x\u{200B}"
    ));
}

#[test]
fn strip_hidden_removes_zero_width_characters() {
    assert_eq!(
        strip_hidden("a\u{200B}b\u{200C}c\u{200D}d\u{2060}e\u{FEFF}f"),
        ("abcdef".to_owned(), 5)
    );
}

#[test]
fn strip_hidden_removes_bidi_controls() {
    let controls: String = ('\u{202A}'..='\u{202E}')
        .chain('\u{2066}'..='\u{2069}')
        .collect();
    assert_eq!(
        strip_hidden(&format!("safe{controls}text")),
        ("safetext".to_owned(), 9)
    );
}

#[test]
fn strip_hidden_removes_tag_characters() {
    let tags: String = ['\u{E0000}', '\u{E0041}', '\u{E007F}']
        .into_iter()
        .collect();
    assert_eq!(
        strip_hidden(&format!("run{tags} it")),
        ("run it".to_owned(), 3)
    );
}

#[test]
fn strip_hidden_keeps_ordinary_text() {
    // Emoji (with a variation selector), CJK, accented letters and right-to-left scripts. An
    // emoji joined by U+200D does lose its joiner: that character is on the list.
    for text in [
        "Fix the flaky test",
        "🚀 ship it 🎉",
        "修复测试",
        "café naïve Ångström",
        "❤\u{FE0F}",
        "שלום عربى",
        "",
    ] {
        assert_eq!(strip_hidden(text), (text.to_owned(), 0), "{text}");
    }
}
